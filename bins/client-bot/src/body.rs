// SPDX-License-Identifier: AGPL-3.0-or-later
//! The light bot's body (plan step 4): one bot's client side with no socket. The caller passes
//! the server's messages ([`Body::receive`]) and the time ([`Body::tick`]) and the body sends
//! what the client sends:
//!
//! - the answers the client owes the server ([`crate::world::Answer`]): the level ack (5181),
//!   the phasing ack (6745), the time ask once in the game (4248) and the throttle flag (998);
//! - one input (1589) a frame, at the client's input rate: 30 a second, 20 while the server
//!   throttles the input (own state data bit 5; Observed: the input step `FUN_14486d870` sets
//!   the rate `0x1e`, or `0x14` while throttled), each with the frame time of its rate (mask
//!   bit 5), the view (bit 6; a turn writes the mouse inputs one frame before the turned view,
//!   [`MOUSE_YAW_INPUTS`]), the camera on its boom behind the server's place (bit 7,
//!   [`crate::camera`]), the action slots of its controls ([`ClientControls::slots_after`]), and
//!   the records back to the newest one the server answered, at most
//!   [`MAX_HISTORY_RECORDS`] (`nw_messages::client_input` module text: the newest record's
//!   counter less the newest own state number the client had received was the record count
//!   less 1);
//! - the frames and the other messages of the recipes it plays ([`Body::play`]);
//! - the game master lines of its setup, in area chat ([`Body::say`]).
//!
//! Between recipes each frame holds the steady controls the brain sets ([`Body::steer`]). The
//! body never computes its own place: it reads it from the server ([`World::own_place`]).

use std::collections::VecDeque;

use nw_carrier::MESSAGE_CHANNEL;
use nw_messages::client_input::{INPUT_FRAME_S, INPUT_RATE_HZ, MAX_HISTORY_RECORDS};
use nw_messages::facet::component;
use nw_messages::social::SocialFacet;
use nw_messages::social::chat::{ChatCall, ChatChannel};
use nw_messages::{
    Bit8, BodyCodec, ClientControls, ClientFacetMsg, ClientInputMsg, ClientOptionMsg, FacetHeader,
    InputDevice, InputHead, InputRecord, MessageError, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
};
use nw_rep_client::rep::{Received, RepClient, RepError};
use thiserror::Error;

use crate::camera::camera_of;
use crate::recipe::{Recipe, RecipeError, RecipeStatus, Step};
use crate::sends::{Choices, Known, OwnSend, Prepared, PreparedSends, SendError};
use crate::world::{Answer, World, WorldError};

/// The input rate while the server throttles the input, records a second (Observed: the input
/// step `FUN_14486d870` sets `0x14`).
pub const THROTTLED_RATE_HZ: u32 = 20;
/// The frame time of a throttled record, s (Observed: `0x3d4ccccd`, 0.05 s, in 49,244 newest
/// records of the five retail captures of the `nw_messages::client_input` module text).
pub const THROTTLED_FRAME_S: f32 = 1.0 / THROTTLED_RATE_HZ as f32;
/// The carrier channel of the input (Observed in the retail captures: channel 1, the
/// unreliable stream of the client's movement).
pub const INPUT_CHANNEL: u8 = 1;
/// Whether the input goes reliable (Observed: the retail inputs go unreliable).
pub const INPUT_RELIABLE: bool = false;
/// The inputs of a frame whose view turns left or right with the mouse: the client's inputs 7
/// `rotateyaw`, 107 `rotate_yaw_mouse` and 439 `rotate_character` (the client's input list).
/// Observed in a retail capture of 32,471 frames: these three alone in 1,217 frames, with the
/// pitch inputs in 6,058 more; the view of the next frame turned.
pub const MOUSE_YAW_INPUTS: [u32; 3] = [7, 107, 439];
/// The inputs of a frame whose view turns up or down with the mouse: the client's inputs 171
/// `rotate_pitch_mouse` and 585 `rotatepitch`. Observed alone in 1,257 frames of that capture.
pub const MOUSE_PITCH_INPUTS: [u32; 2] = [171, 585];
/// Microseconds in a second.
const MICROS_PER_SECOND: u64 = 1_000_000;
/// Microseconds in a millisecond.
const MICROS_PER_MS: u64 = 1_000;
/// The counter of the first record.
const FIRST_COUNTER: u16 = 1;
/// The view pitch of a bot that looks ahead, radians: a little down toward the ground ahead
/// (our choice; the retail resting pitch varies with the player's mouse).
pub const LOOK_AHEAD_PITCH: f32 = 0.3;

/// What failed in the body.
#[derive(Debug, Error)]
pub enum BodyError {
    /// The client side failed.
    #[error(transparent)]
    Rep(#[from] RepError),
    /// A server message did not read.
    #[error(transparent)]
    World(#[from] WorldError),
    /// A message did not encode.
    #[error(transparent)]
    Message(#[from] MessageError),
    /// A recipe message did not go out.
    #[error(transparent)]
    Send(#[from] SendError),
    /// A recipe does not read.
    #[error(transparent)]
    Recipe(#[from] RecipeError),
    /// A recipe cannot be played.
    #[error("recipe {recipe}: {reason}")]
    Play {
        /// The recipe.
        recipe: String,
        /// Why.
        reason: String,
    },
}

/// A recipe that cannot be played, and why.
fn refused(recipe: &Recipe, reason: &str) -> BodyError {
    BodyError::Play {
        recipe: recipe.name.clone(),
        reason: reason.to_owned(),
    }
}

/// The played frame that the messages after retail frame `after_frame` of `recipe` follow.
fn place_after(
    recipe: &Recipe,
    queued: &[QueuedFrame],
    retail_to_queued: &[usize],
    after_frame: u32,
) -> Result<usize, BodyError> {
    let index = usize::try_from(after_frame).unwrap_or(usize::MAX);
    let place = retail_to_queued
        .get(index)
        .copied()
        .ok_or_else(|| refused(recipe, "a message follows no frame"))?;
    let last = queued
        .len()
        .checked_sub(1)
        .ok_or_else(|| refused(recipe, "the recipe plays no frame"))?;
    Ok(place.min(last))
}

/// One frame of a recipe waiting to go out, with the messages that follow it.
#[derive(Debug, Clone)]
struct QueuedFrame {
    controls: ClientControls,
    interaction: bool,
    sends: Vec<Prepared>,
}

/// The controls of each frame while no recipe plays.
#[derive(Debug, Clone, PartialEq)]
pub struct Steady {
    /// The controls.
    pub controls: ClientControls,
    /// The view's yaw and pitch.
    pub view: [f32; 2],
}

/// One bot's client side.
#[derive(Debug)]
pub struct Body {
    world: World,
    device: InputDevice,
    head: InputHead,
    counter: u16,
    /// The full records sent, newest first, at most [`MAX_HISTORY_RECORDS`].
    history: VecDeque<InputRecord>,
    before: ClientControls,
    /// The view of the last frame sent.
    last_view: Option<[f32; 2]>,
    steady: Steady,
    interaction: Option<Bit8>,
    queue: VecDeque<QueuedFrame>,
    next_frame_us: Option<u64>,
    owed: Vec<Answer>,
    frames_sent: u64,
}

impl Body {
    /// A body on `device` whose inputs carry the head `head` (the head of a retail input: its
    /// meaning is Unknown, `nw_rep_client::rewrite::SENT_AS_RECORDED`).
    pub fn new(device: InputDevice, head: InputHead) -> Self {
        Self {
            world: World::default(),
            device,
            head,
            counter: FIRST_COUNTER,
            history: VecDeque::with_capacity(MAX_HISTORY_RECORDS),
            before: ClientControls::new(device),
            last_view: None,
            steady: Steady {
                controls: ClientControls::new(device),
                view: [0.0, LOOK_AHEAD_PITCH],
            },
            interaction: None,
            queue: VecDeque::new(),
            next_frame_us: None,
            owed: Vec::new(),
            frames_sent: 0,
        }
    }

    /// What the bot read of the world.
    pub const fn world(&self) -> &World {
        &self.world
    }

    /// What the bot read of the world, to take its interaction answers.
    pub const fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// The device of the bot.
    pub const fn device(&self) -> InputDevice {
        self.device
    }

    /// The inputs sent so far.
    pub const fn frames_sent(&self) -> u64 {
        self.frames_sent
    }

    /// Whether no recipe frame waits to go out.
    pub fn idle(&self) -> bool {
        self.queue.is_empty()
    }

    /// The steady controls and view of the frames while no recipe plays.
    pub fn steer(&mut self, steady: Steady) {
        self.steady = steady;
    }

    /// The steady controls and view.
    pub const fn steady(&self) -> &Steady {
        &self.steady
    }

    /// Queues the frames and messages of the built recipe `recipe`: each run at its retail
    /// length, a run marked `stretch` at `stretch_frames` when given; each message after its
    /// frame, with the bot's values of `known` in a field that names the other player and the
    /// bot's `choices` (its value of an own-choice message, the types it leaves out, the object
    /// its interaction frames name). The view stays the steady one.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError::Play`] for an unknown recipe, one played on another device, or one
    /// whose message was not prepared, names a player the bot does not know or needs a value
    /// the choices do not give, and [`BodyError::Recipe`] for a name that does not read.
    pub fn play(
        &mut self,
        recipe: &Recipe,
        sends: &PreparedSends,
        known: &Known,
        stretch_frames: Option<u32>,
        choices: &Choices,
    ) -> Result<(), BodyError> {
        let (mut queued, retail_to_queued) = self.frames_of(recipe, stretch_frames)?;
        for (type_index, record, after_frame) in recipe.sends() {
            if !choices.sends(type_index) {
                continue;
            }
            let template = sends
                .get(recipe, record, type_index)
                .ok_or_else(|| refused(recipe, "a message of the recipe was not prepared"))?;
            let prepared = match choices.fill(type_index) {
                Some(fill) => template.with_fill(fill.clone()),
                None => template.filled(known).ok_or_else(|| {
                    refused(recipe, "a message needs a value the bot does not know")
                })?,
            };
            let place = place_after(recipe, &queued, &retail_to_queued, after_frame)?;
            queued[place].sends.push(prepared);
        }
        self.interaction.clone_from(&choices.interaction);
        self.queue.extend(queued);
        Ok(())
    }

    /// Plays the frames of `recipe` with the bot's own messages `own` in place of the recipe's
    /// messages: all of them, in order, after the frame of the recipe's first message. Each is
    /// the recipe's first retail message of its type, with the bot's value in its field.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError::Play`] for an unknown recipe, one played on another device, one with
    /// no message, or a message type the recipe does not send, and [`BodyError::Recipe`] for a
    /// name that does not read.
    pub fn play_own(
        &mut self,
        recipe: &Recipe,
        sends: &PreparedSends,
        own: &[OwnSend],
    ) -> Result<(), BodyError> {
        let (mut queued, retail_to_queued) = self.frames_of(recipe, None)?;
        let recipe_sends = recipe.sends();
        let (_, _, after_frame) = *recipe_sends
            .first()
            .ok_or_else(|| refused(recipe, "the recipe sends no message"))?;
        let place = place_after(recipe, &queued, &retail_to_queued, after_frame)?;
        for send in own {
            let template = recipe_sends
                .iter()
                .find(|(type_index, _, _)| *type_index == send.type_index)
                .and_then(|(type_index, record, _)| sends.get(recipe, *record, *type_index))
                .ok_or_else(|| refused(recipe, "the recipe sends no message of this type"))?;
            let prepared = match &send.fill {
                Some(fill) => template.with_fill(fill.clone()),
                None => template.clone(),
            };
            queued[place].sends.push(prepared);
        }
        self.queue.extend(queued);
        Ok(())
    }

    /// The frames of `recipe` (its stretched runs `stretch_frames` long, when given) and, for
    /// each retail frame, the index of its played frame.
    fn frames_of(
        &self,
        recipe: &Recipe,
        stretch_frames: Option<u32>,
    ) -> Result<(Vec<QueuedFrame>, Vec<usize>), BodyError> {
        if recipe.status != RecipeStatus::Built {
            return Err(refused(recipe, "the recipe is not built"));
        }
        if recipe.device() != self.device {
            return Err(refused(recipe, "the recipe is of another device"));
        }
        let frames = recipe.frames()?;
        let mut queued: Vec<QueuedFrame> = Vec::with_capacity(frames.len());
        let mut retail_to_queued: Vec<usize> = Vec::with_capacity(frames.len());
        let mut at = 0_usize;
        for step in &recipe.steps {
            let Step::Frames {
                frames: count,
                stretch,
                ..
            } = step
            else {
                continue;
            };
            let count = usize::try_from(*count).unwrap_or(usize::MAX);
            let played = match (stretch, stretch_frames) {
                (true, Some(frames)) => usize::try_from(frames).unwrap_or(usize::MAX),
                _ => count,
            };
            for index in 0..count {
                // A stretched run maps each retail frame onto its share of the played run.
                retail_to_queued.push(queued.len() + index * played / count.max(1));
            }
            for _ in 0..played {
                let frame = &frames[at];
                queued.push(QueuedFrame {
                    controls: frame.controls.clone(),
                    interaction: frame.interaction,
                    sends: Vec::new(),
                });
            }
            at += count;
        }
        Ok((queued, retail_to_queued))
    }

    /// Says `line` in area chat, as the client's chat box sends it (1291): a game master line
    /// (`!level`) is one. Returns whether it went out: nothing goes out before the own entity is
    /// known.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when the call does not encode or go out.
    pub fn say(&mut self, client: &mut RepClient, line: &str) -> Result<bool, BodyError> {
        let Some(entity) = self.world.own_entity() else {
            return Ok(false);
        };
        let call = ChatCall::Send {
            channel: ChatChannel::Area.wire(),
            body: line.to_owned(),
            recipient_name: String::new(),
            links: Vec::new(),
        };
        let body = call.encode(SocialFacet::Chat.header(entity))?;
        client.send_message(MESSAGE_CHANNEL, true, call.type_index(), body)?;
        Ok(true)
    }

    /// Reads one server message and sends the answers the client owes for it.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when the message does not read or an answer does not go out.
    pub fn receive(
        &mut self,
        client: &mut RepClient,
        received: &Received,
    ) -> Result<(), BodyError> {
        let answers = self.world.read(received)?;
        self.owed.extend(answers);
        self.pay_answers(client)
    }

    fn pay_answers(&mut self, client: &mut RepClient) -> Result<(), BodyError> {
        let Some(entity) = self.world.own_entity() else {
            return Ok(());
        };
        let header = |component: u64| FacetHeader {
            target: entity.wrapping_add(component),
            entity,
        };
        for answer in std::mem::take(&mut self.owed) {
            let (type_index, body) = match answer {
                Answer::LevelInfo { client_context } => {
                    let call = ClientFacetMsg::AckLevelInfo {
                        header: header(component::PLAYER),
                        client_context,
                    };
                    (call.type_index(), call.encode()?)
                }
                Answer::Phasing { sequence } => {
                    let call = ClientOptionMsg::PhasingAck {
                        header: header(component::GRID_TRACKING),
                        sequence,
                    };
                    (call.type_index(), call.encode())
                }
                Answer::InGame => {
                    let call = ClientFacetMsg::TimeSyncRequest {
                        header: header(component::TIME),
                    };
                    (call.type_index(), call.encode()?)
                }
                Answer::Throttle { throttled } => {
                    let call = ClientFacetMsg::SetInputsThrottled {
                        header: header(component::ACTION_LIST),
                        throttled,
                    };
                    (call.type_index(), call.encode()?)
                }
            };
            client.send_message(MESSAGE_CHANNEL, true, type_index, body)?;
        }
        Ok(())
    }

    /// Sends every frame due at `now_ms` (and the recipe messages after them): none before the
    /// client is in the game.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when a frame or a message does not go out.
    pub fn tick(&mut self, client: &mut RepClient, now_ms: u64) -> Result<(), BodyError> {
        self.pay_answers(client)?;
        let Some(entity) = self.world.own_entity().filter(|_| self.world.in_game()) else {
            return Ok(());
        };
        let Some(place) = self.world.own_place() else {
            return Ok(());
        };
        let now_us = now_ms.saturating_mul(MICROS_PER_MS);
        let next = *self.next_frame_us.get_or_insert(now_us);
        if now_us < next {
            return Ok(());
        }
        let (rate, frame_s) = if self.world.throttled() {
            (THROTTLED_RATE_HZ, THROTTLED_FRAME_S)
        } else {
            (INPUT_RATE_HZ, INPUT_FRAME_S)
        };
        // One frame a tick: a late tick does not send a burst of frames (the client's input
        // step runs once a frame).
        self.next_frame_us = Some(next.max(now_us) + MICROS_PER_SECOND / u64::from(rate));
        let queued = self.queue.pop_front();
        let (controls, interaction, sends) = match queued {
            Some(frame) => (frame.controls, frame.interaction, frame.sends),
            None => (
                self.steady
                    .controls
                    .clone()
                    .with_recorded(&self.turn_inputs()),
                false,
                Vec::new(),
            ),
        };
        // The record holds the view before this frame's turn; the next record holds the turned
        // view (Observed: a frame's turn inputs foretold the view change to the next frame in
        // 27,907 of 31,333 retail frames, 89 %; the view changes of the rest are Unknown).
        let view = self.last_view.unwrap_or(self.steady.view);
        self.last_view = Some(self.steady.view);
        let [yaw, pitch] = view;
        let Some(camera) = camera_of([place.x, place.y, place.z()], yaw, pitch) else {
            return Ok(());
        };
        let record =
            InputRecord::frame(self.counter, frame_s, view, camera, &controls, &self.before);
        self.before = controls;
        self.history.push_front(record);
        self.history.truncate(MAX_HISTORY_RECORDS);
        let count = self.history_count();
        let mut input = ClientInputMsg::history(self.history.iter().take(count).cloned().collect());
        input.component = entity.wrapping_add(component::ACTION_LIST);
        input.u64_at_8 = entity;
        input.head = self.head.clone();
        if interaction && let Some(body) = &self.interaction {
            input = input.interacting(body.clone());
        }
        if self.queue.is_empty() {
            // The interaction of a recipe ends with its last frame.
            self.interaction = None;
        }
        client.send_message(
            INPUT_CHANNEL,
            INPUT_RELIABLE,
            RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
            input.encode()?,
        )?;
        self.counter = self.counter.wrapping_add(1);
        self.frames_sent += 1;
        for send in sends {
            send.send(client, entity)?;
        }
        Ok(())
    }

    /// The mouse inputs of a frame whose view differs from the last frame's.
    fn turn_inputs(&self) -> Vec<u32> {
        let Some([last_yaw, last_pitch]) = self.last_view else {
            return Vec::new();
        };
        let [yaw, pitch] = self.steady.view;
        let mut inputs = Vec::new();
        if yaw != last_yaw {
            inputs.extend(MOUSE_YAW_INPUTS);
        }
        if pitch != last_pitch {
            inputs.extend(MOUSE_PITCH_INPUTS);
        }
        inputs
    }

    /// How many records the next input holds: from the newest back to the newest one the
    /// server answered, at least 1, at most the records kept.
    fn history_count(&self) -> usize {
        let newest = self.counter;
        let kept = self.history.len();
        self.world
            .own_state_number()
            .map_or(kept, |answered| {
                usize::from(newest.wrapping_sub(answered)).saturating_add(1)
            })
            .clamp(1, kept.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turning_view_writes_the_mouse_inputs_of_its_axes() {
        let mut body = Body::new(InputDevice::Keys, InputHead::default());
        assert!(body.turn_inputs().is_empty(), "no frame went out yet");
        let start = body.steady().view;
        body.last_view = Some(start);
        assert!(body.turn_inputs().is_empty(), "a still view");
        let turn = |yaw: f32, pitch: f32| Steady {
            controls: ClientControls::new(InputDevice::Keys),
            view: [start[0] + yaw, start[1] + pitch],
        };
        body.steer(turn(0.1, 0.0));
        assert_eq!(body.turn_inputs(), MOUSE_YAW_INPUTS);
        body.steer(turn(0.0, 0.1));
        assert_eq!(body.turn_inputs(), MOUSE_PITCH_INPUTS);
        body.steer(turn(0.1, 0.1));
        assert_eq!(
            body.turn_inputs(),
            [MOUSE_YAW_INPUTS.as_slice(), MOUSE_PITCH_INPUTS.as_slice()].concat()
        );
    }
}
