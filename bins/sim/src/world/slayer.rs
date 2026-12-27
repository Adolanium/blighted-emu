// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slayer state of a player: the action each of its four Slayer layers plays, which the client
//! and the other players see in the ALC children 13 to 24, and the time into the first slot's
//! sequence (children 2 and 3) and into each upper slot's.
//!
//! The player's script ([`nw_sim_core::slayer_script`], run by [`super::script_step`]) is its only
//! source. Each input record runs the client's own compiled script ([`SlayerTrack::took`]); its
//! layer 0 becomes the own state's first slot and its layers 1 to 3 the upper slots
//! ([`SlayerTrack::advance`]), and the other players get the same layers. A server event (a hit,
//! a death, a ride, a gather) sets a fact that the script reads, and the script plays it.
//!
//! The sequence time of a layer is the runner's own clip time ([`Layer::time_s`]): it starts again
//! with each new sequence, inside one state too, and a slowed swing counts slower
//! ([`SequenceClock`] has the wire form).

use nw_bus::RunnerMotion;
use nw_content::player_slayer::CLIENT_SEQUENCE_OFFSET;
use nw_formats::mannequin::AccuracyBonus;
use nw_messages::{
    AlcPosture, RemoteUpper, RemoteUpperClocks, SPAWN_MOVEMENT, SequenceClock, SequenceTime,
    SlayerState, SlotChange, UPPER_SLOTS, UpperSequenceTimes, UpperSlots,
};
use nw_sim_core::slayer_script::layers::Layer;

use super::accuracy::AccuracyAfter;
use super::script_step::ScriptTags;

const CLEARED_SLOT: u64 = 0;
/// The settings mask of a client whose player changed no option (Observed: the most common mask of
/// message 2515 in 440 retail captures, 35 of 55 players; findings `2026-12-03-player-settings.md`
/// of the research repository).
const UNCHANGED_CLIENT_SETTINGS: u32 = 0x97c9;
/// The upper slot change `slots` of one own state with the slayer script flags `marker`, when
/// it carries them: a flags change alone keeps the slots unchanged. The flags go to the own
/// client only: the retail scan of the flags read the own states, not what the players who see
/// the loader got. Observed (all 1,252 retail ledgers, 2026-12-18 scan, 449 musket loads): the
/// bit came one record after the press and held until after the shot, and a load over the other
/// one swapped the bits in one record (16 of 16).
fn with_flags(slots: Option<UpperSlots>, marker: Option<u64>) -> Option<UpperSlots> {
    match marker {
        None => slots,
        marker => Some(UpperSlots {
            marker,
            ..slots.unwrap_or_default()
        }),
    }
}
/// How many own states carry one slayer change (Observed: retail sent a follow-up in the state
/// that started it and the next one, 15c1 and 15c2 at 206528 to 206577 ms).
const ECHO_STATES: u8 = 2;
/// A slayer state number on the wire is the client's own number plus this.
const CLIENT_STATE_OFFSET: u64 = 1;
/// The Slayer layers the script runner plays: the first slot's (0) and the upper slots' (1 to 3).
const SCRIPT_LAYERS: usize = 4;
/// The runner's layer of the first slot (children 13 to 15).
pub(super) const BODY_LAYER: usize = 0;

/// The wire states of the first slot that the remote view and the weapon accuracy read: the
/// client's layer 0 states plus [`CLIENT_STATE_OFFSET`].
pub(super) mod body_state {
    /// `Sprint_Start`, `Sprint` and the sprint turns (`13=1a`).
    pub(in crate::world) const SPRINT: u64 = 0x1a;
    /// `Strafe` (the `Nav` moves) and `Nav_Stop` (`13=1b`).
    pub(in crate::world) const NAV: u64 = 0x1b;
    /// `Idle`, `Turn_InPlace` and `Idle_PostureTransition` (`13=1f`).
    pub(in crate::world) const IDLE: u64 = 0x1f;
    /// `JumpV2`, `Jump_Standing` and `Jump_Strafe` (`13=0e`).
    pub(in crate::world) const JUMP: u64 = 0x0e;
    /// The swim (`13=06`, `FUN_142405410`).
    pub(in crate::world) const SWIM: u64 = 0x06;
    /// `Dodge_Roll`, its load kinds and `Dodge_Stunlock` (`13=07`).
    pub(in crate::world) const DODGE: u64 = 0x07;
    /// The `Ability_*` fragments (`13=08`).
    pub(in crate::world) const ABILITY: u64 = 0x08;
    /// The emotes and `Gather` (`13=09`).
    pub(in crate::world) const EMOTE: u64 = 0x09;
    /// The `Attack_*` fragments (`13=0a`).
    pub(in crate::world) const ATTACK: u64 = 0x0a;
}

/// The upper layer whose rest starts again with the body ([`UPPER_REST_RESTART_BODY_STATES`]):
/// the second slot (children 16 to 18).
const UPPER_REST_RESTART_LAYER: usize = BODY_LAYER + 1;
/// The first-slot wire states whose start also starts the second slot's rest again (`17` takes
/// the body's start record while `16=2d` stays). Observed (retail census of the own states, the
/// ledgers of `seqmine-2026-11-17/attackseq3`, a body start with the second slot at rest before
/// and after): the rest started again in 91,286 of 91,476 starts of state 7, 48,323 of 49,703 of
/// 8, 9,513 of 9,537 of 9 and 81,687 of 81,780 of 10; the moves kept it (26: 15,652 of 196,158,
/// 27: 7,815 of 119,259, 31: 8,621 of 64,810). The 1,380 state 8 starts that kept it share no
/// ability and no state before them. No client function is known for it.
const UPPER_REST_RESTART_BODY_STATES: [u64; 4] = [
    body_state::DODGE,
    body_state::ABILITY,
    body_state::EMOTE,
    body_state::ATTACK,
];

/// Seconds from a jump's start through which the players who see the player still get its floor
/// bit (child 41 bit `0x10`) set (Observed, `retail-2026-11-19-towns-duels`: the other players'
/// floor bit cleared 103/166/235 ms after the jump's start, p10/50/90 of 170 jumps; 164 to 167 ms
/// at the median for each of the five most common jump sequences, moving or standing, with the
/// body 0.34 m up then at the median). Ours cleared it at the body's lift, 0/52/66 ms (live
/// 2026-11-19c and 19e).
const JUMP_FLOOR_S: f32 = 0.165;
/// Seconds from a dodge's start through which the players who see the player get its dodge bit
/// (child 41 bit `0x02`) cleared (Observed, `retail-2026-11-19-towns-duels`: the other players'
/// bit set again 384/400/415 ms after the dodge's start, p10/50/90 of 251 dodges;
/// [`nw_messages::RemoteMoveFlags::dodging`]).
const DODGE_FLAG_S: f32 = 0.4;

/// The weapon accuracy of a player's movement ([`nw_messages::RemoteStep::movement_accuracy`],
/// Observed by the movement state retail played): the move start and run, a back move, the other
/// moves (stops, block and aim walks), standing still or in a jump. Another state keeps the last
/// value (Unknown: the dodge's, the fall's and the attacks' own; retail mostly kept it).
/// A movement bonus of the fragments goes before it ([`super::accuracy`]).
/// Inferred: the runner's first-slot state names the same moves ([`accuracy_of`]).
const RUN_ACCURACY: f32 = -5.0;
const BACK_ACCURACY: f32 = -7.0;
const WALK_ACCURACY: f32 = -2.0;
const STILL_ACCURACY: f32 = 0.0;
/// The player's script as its own states send it: what it played after the newest record, and
/// what the own states sent of it.
#[derive(Debug, Clone, PartialEq)]
struct ScriptDrive {
    /// The weapon accuracy bonus its fragments left ([`super::accuracy`]).
    accuracy: AccuracyBonus,
    /// The layers it played after the newest record; empty before it read one.
    plays: Vec<Layer>,
    /// Its tags after the newest record.
    tags: ScriptTags,
    /// The record counter in which each layer's fragment started.
    started: [u16; SCRIPT_LAYERS],
    /// What the own states sent of each layer; `None` for nothing sent.
    sent: [Option<Layer>; SCRIPT_LAYERS],
    /// Whether the own states cleared each layer's slot last: the client shows no upper action
    /// there, not the rest the spawn state gave it, so the rest starts again when it comes back.
    cleared: [bool; SCRIPT_LAYERS],
    /// Whether each layer's rest started again with the body since the last own state
    /// ([`UPPER_REST_RESTART_BODY_STATES`]).
    rest_restarted: [bool; SCRIPT_LAYERS],
    /// Seconds into each layer's sequence as the own states send them ([`clip_seconds`]).
    clip_s: [f32; SCRIPT_LAYERS],
    /// The frame time of the record that started the first slot's fragment, s.
    body_start_s: f32,
    /// The player's settings mask (message 2515).
    settings: u32,
    /// The client climbs and vaults on its own (message 4272).
    auto_traverse: bool,
    /// The slayer script flags the own states sent last ([`ScriptTags::wire`]); 0 after a
    /// spawn, as the client's new state starts.
    flags_sent: u64,
}

impl Default for ScriptDrive {
    fn default() -> Self {
        Self {
            accuracy: AccuracyBonus::default(),
            plays: Vec::new(),
            tags: ScriptTags::default(),
            started: [0; SCRIPT_LAYERS],
            sent: Default::default(),
            cleared: [false; SCRIPT_LAYERS],
            rest_restarted: [false; SCRIPT_LAYERS],
            clip_s: [0.0; SCRIPT_LAYERS],
            body_start_s: 0.0,
            settings: UNCHANGED_CLIENT_SETTINGS,
            auto_traverse: false,
            flags_sent: 0,
        }
    }
}

/// What layer `layer` plays in `plays`, a sequence or its rest; `None` with no state.
fn layer_play(plays: &[Layer], layer: usize) -> Option<&Layer> {
    plays
        .iter()
        .find(|play| usize::from(play.layer) == layer && play.state.is_some())
}

/// Seconds into the sequence of a layer after a record of `frame_s` seconds, `sent_s` before it:
/// the runner's clip time. A sequence that goes on adds what the runner added, for the first own
/// state may have set the client's time apart from it ([`SlayerTrack::spawned`]). The runner
/// counts no time for a rest or a stopped layer, so the records do.
///
/// The client writes the sent time straight into its layer's clip time (`FUN_146083e80`).
/// Live 2026-12-24, void blade: the third light sent the time since the first (1.03 s instead of
/// 0.03 s), so the client ended the swing at once and played on without it.
fn clip_seconds(before: Option<&Layer>, now: Option<&Layer>, sent_s: f32, frame_s: f32) -> f32 {
    match (before, now.filter(|now| !upper_at_rest(now))) {
        (Some(before), Some(now)) if before.run == now.run && before.sequence == now.sequence => {
            sent_s + (now.time_s - before.time_s)
        }
        (_, Some(now)) => now.time_s,
        (_, None) => sent_s + frame_s,
    }
}

/// Whether `play` of layer `layer` is what the first own state gave the client, whose first
/// slot carried the stand of [`nw_messages::AlcState::spawn`] ([`SPAWN_MOVEMENT`]): that
/// movement, an upper slot at rest.
fn spawn_plays(play: &Layer, layer: usize) -> bool {
    if layer == BODY_LAYER {
        (wire_state(play.state), wire_sequence(play.sequence)) == SPAWN_MOVEMENT
    } else {
        upper_at_rest(play)
    }
}

/// Whether an upper layer's `play` is the layer at rest, as every first own state shows it.
const fn upper_at_rest(play: &Layer) -> bool {
    play.sequence.is_none()
}

/// The wire state of the runner's layer state `state`; the cleared slot for none.
fn wire_state(state: Option<u32>) -> u64 {
    state.map_or(CLEARED_SLOT, |state| u64::from(state) + CLIENT_STATE_OFFSET)
}

/// Whether the script's body layer `body` is in the swim.
pub(super) fn swims(body: &Layer) -> bool {
    wire_state(body.state) == body_state::SWIM
}

/// The wire sequence of the runner's layer sequence `sequence`; the cleared slot for none (the
/// upper layer at rest: retail ended a second slot with `16=2d 18=00`).
fn wire_sequence(sequence: Option<u32>) -> u64 {
    sequence.map_or(CLEARED_SLOT, |sequence| {
        u64::from(sequence) + CLIENT_SEQUENCE_OFFSET
    })
}

/// The weapon accuracy of the first-slot wire state `state` with the script's tags `tags`
/// ([`RUN_ACCURACY`]); `None` for a state that keeps the last value.
const fn accuracy_of(state: u64, tags: ScriptTags) -> Option<f32> {
    match state {
        body_state::SPRINT => Some(RUN_ACCURACY),
        body_state::NAV if tags.back => Some(BACK_ACCURACY),
        body_state::NAV => Some(WALK_ACCURACY),
        body_state::IDLE | body_state::JUMP => Some(STILL_ACCURACY),
        _ => None,
    }
}

/// Seconds into the sequence of each upper slot that plays, for the players who see this one
/// ([`nw_messages::RemoteUpperClocks`]): a slot's time starts at 0 in the own state that first
/// sends a new state or sequence of it, goes on with the records' frame times, and goes on
/// through the states that send its end. Observed (`retail-2026-11-19-towns-duels`, other
/// players): a new second-slot sequence without a new start (child 18 alone) took the byte back
/// in 510 of 626 cases; the end state (`16=0` or `16=45`) carried child 4 in 2,281 of 2,803.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct UpperSeconds {
    /// Seconds into each slot's sequence while it plays, second slot first.
    seconds: [Option<f32>; UPPER_SLOTS],
    /// The slot's end went out: its time stops once no state sends that end any more.
    ending: [bool; UPPER_SLOTS],
}

impl UpperSeconds {
    /// One input record of `frame_s` seconds went by.
    fn advance(&mut self, frame_s: f32) {
        for seconds in self.seconds.iter_mut().flatten() {
            *seconds += frame_s;
        }
    }

    /// An own state went out with the slot changes `changes` (second slot first, `None` for a
    /// slot it leaves alone), which it sends for the first time when `first`. A change whose
    /// state or sequence is the cleared one is an end: a stopped layer's clear, or the upper
    /// layer at rest.
    fn after(&mut self, changes: [Option<SlotChange>; UPPER_SLOTS], first: bool) {
        for (slot, change) in changes.into_iter().enumerate() {
            let change =
                change.filter(|change| change.state.is_some() || change.sequence.is_some());
            match change {
                Some(change) if first => {
                    let ends =
                        change.state == Some(CLEARED_SLOT) || change.sequence == Some(CLEARED_SLOT);
                    self.ending[slot] = ends;
                    if !ends {
                        self.seconds[slot] = Some(0.0);
                    }
                }
                Some(_) => {}
                None if self.ending[slot] => {
                    self.seconds[slot] = None;
                    self.ending[slot] = false;
                }
                None => {}
            }
        }
    }
}

/// What one own state carries of the slayer state.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct SlayerDue {
    /// The slayer state, when it changed or echoes.
    pub(super) state: Option<SlayerState>,
    /// The time into its sequence.
    pub(super) time: Option<SequenceTime>,
    /// The slots past the first, when they changed or echo.
    pub(super) slots: Option<UpperSlots>,
    /// The time into the sequence of each slot past the first that plays
    /// ([`nw_messages::AlcState::with_upper_times`]).
    pub(super) upper_times: UpperSequenceTimes,
}

/// One player's slayer state.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct SlayerTrack {
    /// What the player's script plays.
    script: ScriptDrive,
    /// The counter of the newest record.
    newest_counter: u16,
    /// The frame time of the newest record, s.
    newest_frame_s: f32,
    /// The sequence time the client has; `None` before its first own state.
    clock: Option<SequenceClock>,
    /// The upper slots' sequence clocks as the player's own client has them.
    own_upper: RemoteUpperClocks,
    /// The time into each upper slot's sequence.
    upper_seconds: UpperSeconds,
    /// The newest first-slot change, and how many more own states carry it.
    current: Option<SlayerState>,
    repeats: u8,
    /// The newest upper slot change, and how many more own states carry it.
    upper_current: Option<UpperSlots>,
    upper_repeats: u8,
    /// The newest upper slot change came after the newest first-slot start.
    upper_after_state: bool,
    /// How many more own states carry the newest slayer script flags change.
    flags_repeats: u8,
    /// The last upper slot change sent, untimed, and the own state that sent it first
    /// ([`SlayerTrack::timed`]).
    upper_first: Option<(UpperSlots, u16)>,
    /// The upper slots of the newest tick's own state, for the players who see this one; kept
    /// after the own state took them, until the next tick.
    remote: Option<RemoteUpper>,
    /// The newest first-slot change as the players who see this one get it.
    remote_action: Option<SlayerState>,
    /// The first-slot state the newest start plays in.
    played_state: Option<u64>,
    /// The weapon accuracy of the movement the newest start plays ([`RUN_ACCURACY`]).
    accuracy: f32,
    /// The weapon accuracy bonus of a start that only the next own state gives
    /// ([`AccuracyAfter::at_start`]).
    accuracy_at_start: Option<AccuracyBonus>,
    /// The weapon accuracy bonus of the newest tick's own state.
    accuracy_sent: AccuracyBonus,
    /// What this tick's own state carries, until that state takes it.
    due: SlayerDue,
}

impl SlayerTrack {
    /// The player's client took its first own state ([`nw_messages::AlcState::spawn`]), whose
    /// first slot carried the stand ([`SPAWN_MOVEMENT`]): at a login or a level change. Its slots
    /// and sequence time start there. The runner goes on: a layer that plays what the first
    /// state gave the client (the stand, an upper layer at rest) goes on unsent, its first slot at
    /// the spawn's sequence time; another goes out in the next own state. Retail: the own state
    /// after the spawn state carried no new start, and its sequence time ran on from the spawn's.
    pub(super) fn spawned(&mut self) {
        let script = std::mem::take(&mut self.script);
        *self = Self {
            clock: Some(SequenceClock::after_spawn()),
            played_state: Some(SPAWN_MOVEMENT.0),
            own_upper: RemoteUpperClocks::after_spawn(),
            ..Self::default()
        };
        let sent: [Option<Layer>; SCRIPT_LAYERS] = std::array::from_fn(|layer| {
            layer_play(&script.plays, layer)
                .filter(|play| spawn_plays(play, layer))
                .copied()
        });
        let mut clip_s = script.clip_s;
        if layer_play(&script.plays, BODY_LAYER).is_none() || sent[BODY_LAYER].is_some() {
            clip_s[BODY_LAYER] = SequenceClock::spawn_seconds();
        }
        self.script = ScriptDrive {
            sent,
            cleared: [false; SCRIPT_LAYERS],
            clip_s,
            flags_sent: 0,
            ..script
        };
    }

    /// The player's client took the first own state of this sim after a sim change
    /// ([`nw_messages::AlcState::migration`]): that state carries no slayer slot, and the client
    /// keeps the slots the sim before sent. The next own state sends each layer that plays again,
    /// with the record it started in, and the sequence time with its absolute part. Observed
    /// (`Playthrough_Part_21`, 695,461 ms, the state after the sim change): every slot child
    /// again, the first slot's start `14=42ab` the record of the sim before, and `3=4491`.
    pub(super) fn migrated(&mut self) {
        let script = std::mem::take(&mut self.script);
        *self = Self {
            clock: Some(SequenceClock::default()),
            accuracy: self.accuracy,
            accuracy_sent: self.accuracy_sent,
            remote_action: self.remote_action,
            newest_counter: self.newest_counter,
            newest_frame_s: self.newest_frame_s,
            ..Self::default()
        };
        self.script = ScriptDrive {
            sent: Default::default(),
            cleared: [false; SCRIPT_LAYERS],
            ..script
        };
    }

    /// What the player's script plays as a handoff carries it to the next sim
    /// ([`Self::go_on_from`]).
    pub(super) fn carried(&self) -> RunnerMotion {
        RunnerMotion {
            plays: self.script.plays.clone(),
            started: self.script.started.to_vec(),
            clip_s: self.script.clip_s.to_vec(),
            body_start_s: self.script.body_start_s,
            newest_frame_s: self.newest_frame_s,
            accuracy: self.script.accuracy,
            settings: self.script.settings,
            auto_traverse: self.script.auto_traverse,
        }
    }

    /// The own states go on from `motion`, which a handoff carried from the sim before, after
    /// that sim's newest record `counter`: with the layers it played, not from a stand. The own spawn state of this sim then sends the layers it
    /// plays ([`Self::spawned`]), each with the record it started in.
    pub(super) fn go_on_from(&mut self, motion: RunnerMotion, counter: Option<u16>) {
        let mut started = [0; SCRIPT_LAYERS];
        for (layer, start) in started.iter_mut().zip(motion.started) {
            *layer = start;
        }
        let mut clip_s = [0.0; SCRIPT_LAYERS];
        for (layer, seconds) in clip_s.iter_mut().zip(motion.clip_s) {
            *layer = seconds;
        }
        self.script = ScriptDrive {
            tags: ScriptTags::default(),
            accuracy: motion.accuracy,
            plays: motion.plays,
            started,
            sent: Default::default(),
            cleared: [false; SCRIPT_LAYERS],
            rest_restarted: [false; SCRIPT_LAYERS],
            clip_s,
            body_start_s: motion.body_start_s,
            settings: motion.settings,
            auto_traverse: motion.auto_traverse,
            flags_sent: 0,
        };
        if let Some(counter) = counter {
            self.newest_counter = counter;
        }
        self.newest_frame_s = motion.newest_frame_s;
    }

    /// The player's settings mask (message 2515; [`UNCHANGED_CLIENT_SETTINGS`] before one came).
    pub(super) const fn settings(&self) -> u32 {
        self.script.settings
    }

    /// The client sent the player's settings mask `settings` (message 2515).
    pub(super) fn set_settings(&mut self, settings: u32) {
        self.script.settings = settings;
    }

    /// Whether the client climbs and vaults on its own (message 4272; off before one came).
    pub(super) const fn auto_traverse(&self) -> bool {
        self.script.auto_traverse
    }

    /// The client sent its auto traversal option `enabled` (message 4272).
    pub(super) const fn set_auto_traverse(&mut self, enabled: bool) {
        self.script.auto_traverse = enabled;
    }

    /// The runner played `plays` with its tags `tags` after record `counter` of `frame_s`
    /// seconds: a layer whose sequence started there starts in that record, and the clocks go on
    /// by the frame. Gives whether the full body started one.
    pub(super) fn took(
        &mut self,
        plays: &[Layer],
        tags: ScriptTags,
        (counter, frame_s): (u16, f32),
    ) -> bool {
        self.script.tags = tags;
        let mut body_started = false;
        self.newest_counter = counter;
        self.newest_frame_s = frame_s;
        let mut body_restarts_rest = false;
        for layer in 0..SCRIPT_LAYERS {
            let now = layer_play(plays, layer);
            let before = layer_play(&self.script.plays, layer);
            let fresh = now.is_some_and(|now| before.is_none_or(|before| now.starts_after(before)));
            self.script.clip_s[layer] = if fresh {
                clip_seconds(None, now, 0.0, frame_s)
            } else {
                clip_seconds(before, now, self.script.clip_s[layer], frame_s)
            };
            if fresh || (now.is_none() && before.is_some()) {
                self.script.started[layer] = counter;
            }
            if layer == BODY_LAYER {
                body_restarts_rest = fresh
                    && now.is_some_and(|now| {
                        UPPER_REST_RESTART_BODY_STATES.contains(&wire_state(now.state))
                    });
            } else if layer == UPPER_REST_RESTART_LAYER
                && body_restarts_rest
                && !fresh
                && now.is_some_and(upper_at_rest)
            {
                self.script.started[layer] = counter;
                self.script.clip_s[layer] = frame_s;
                self.script.rest_restarted[layer] = true;
            }
            if layer == BODY_LAYER {
                if fresh {
                    self.script.body_start_s = frame_s;
                }
                body_started = fresh;
            }
        }
        self.upper_seconds.advance(frame_s);
        self.script.plays = plays.to_vec();
        body_started
    }

    /// The tags of the player's script after its newest record.
    pub(super) const fn script_tags(&self) -> ScriptTags {
        self.script.tags
    }

    /// The frame time of the newest record the script runner read, s: the client's, cut to the
    /// longest input frame ([`super::MAX_INPUT_FRAME_S`]); 0 before the first.
    pub(super) const fn newest_frame_s(&self) -> f32 {
        self.newest_frame_s
    }

    /// The weapon accuracy bonus its fragments left.
    pub(super) const fn weapon_accuracy(&self) -> AccuracyBonus {
        self.script.accuracy
    }

    /// Its fragments leave the weapon accuracy bonus `after`; what a start gives goes out in the
    /// next own state.
    pub(super) fn set_weapon_accuracy(&mut self, after: AccuracyAfter) {
        self.script.accuracy = after.held;
        self.accuracy_at_start = after.at_start.or(self.accuracy_at_start);
    }

    /// The layers that play after the newest record, the newest start first, of two that started
    /// in one record the upper one; each with whether it started in that record.
    pub(super) fn newest_first(&self) -> Vec<(Layer, bool)> {
        let mut layers = self.script.plays.clone();
        layers.sort_by_key(|play| {
            let started = self.script.started.get(usize::from(play.layer));
            (
                started.map(|&started| self.newest_counter.wrapping_sub(started)),
                std::cmp::Reverse(play.layer),
            )
        });
        layers
            .into_iter()
            .map(|play| {
                let started = self.script.started.get(usize::from(play.layer));
                let fresh = play.sequence.is_some() && started == Some(&self.newest_counter);
                (play, fresh)
            })
            .collect()
    }

    /// The layers the player's script played after the newest record.
    pub(super) fn layers(&self) -> &[Layer] {
        &self.script.plays
    }

    /// The own state's first slot and upper slots from the script runner's layers: a layer whose
    /// fragment started (or whose state changed) since the last own state starts again, in the
    /// record it started in; a layer whose sequence alone changed sends the sequence; an upper
    /// layer that stopped clears its slot. Gives the first slot's change with the start record's
    /// frame time when it starts, and the upper slot change.
    fn script_due(&mut self) -> (Option<(SlayerState, Option<f32>)>, Option<UpperSlots>) {
        let plays = &self.script.plays;
        let body = layer_play(plays, BODY_LAYER).and_then(|now| {
            let sent = self.script.sent[BODY_LAYER].as_ref();
            if sent.is_none_or(|sent| now.starts_after(sent)) {
                Some((
                    SlayerState {
                        state: Some(wire_state(now.state)),
                        started: Some(self.script.started[BODY_LAYER]),
                        sequence: wire_sequence(now.sequence),
                        second: None,
                    },
                    Some(self.script.body_start_s),
                ))
            } else if sent.is_some_and(|sent| sent.sequence != now.sequence) {
                Some((
                    SlayerState {
                        state: None,
                        started: None,
                        sequence: wire_sequence(now.sequence),
                        second: None,
                    },
                    None,
                ))
            } else {
                None
            }
        });
        let mut slots = [SlotChange::default(); UPPER_SLOTS];
        let mut changed = false;
        for (slot, layer) in slots.iter_mut().zip(BODY_LAYER + 1..SCRIPT_LAYERS) {
            let sent = self.script.sent[layer].as_ref();
            let cleared = self.script.cleared[layer];
            let restarted = std::mem::take(&mut self.script.rest_restarted[layer]);
            let now = layer_play(plays, layer);
            // Nothing sent yet: the first own state shows each upper slot at rest
            // ([`upper_at_rest`]), so the rest is no change. After a cleared slot the rest starts
            // again (retail `16=2d 18=00`).
            let change = match now {
                Some(now)
                    if cleared
                        || restarted
                        || sent.map_or(!upper_at_rest(now), |sent| now.starts_after(sent)) =>
                {
                    Some(SlotChange {
                        state: Some(wire_state(now.state)),
                        started: Some(self.script.started[layer]),
                        sequence: Some(wire_sequence(now.sequence)),
                    })
                }
                Some(now) if sent.is_some_and(|sent| sent.sequence != now.sequence) => {
                    Some(SlotChange {
                        sequence: Some(wire_sequence(now.sequence)),
                        ..SlotChange::default()
                    })
                }
                None if sent.is_some() => Some(SlotChange {
                    state: Some(CLEARED_SLOT),
                    started: Some(self.script.started[layer]),
                    sequence: Some(CLEARED_SLOT),
                }),
                _ => None,
            };
            self.script.cleared[layer] = now.is_none() && (cleared || sent.is_some());
            if let Some(change) = change {
                *slot = change;
                changed = true;
            }
        }
        self.script.sent = std::array::from_fn(|layer| layer_play(plays, layer).copied());
        let [second, third, fourth] = slots;
        let upper = changed.then_some(UpperSlots {
            second,
            third,
            fourth,
            ..UpperSlots::default()
        });
        (body, upper)
    }

    /// The slayer script flags of the next own state, of the runner's flags `flags`
    /// ([`ScriptTags::wire`]): `flags` when they changed since the last own state that sent
    /// them, else the last change once more ([`ECHO_STATES`]).
    fn next_flags(&mut self, flags: u64) -> Option<u64> {
        if flags != self.script.flags_sent {
            self.script.flags_sent = flags;
            self.flags_repeats = ECHO_STATES - 1;
            return Some(flags);
        }
        if self.flags_repeats == 0 {
            return None;
        }
        self.flags_repeats -= 1;
        Some(flags)
    }

    /// Seconds into the first slot's sequence: the runner's layer 0's.
    const fn body_seconds(&self) -> f32 {
        self.script.clip_s[BODY_LAYER]
    }

    /// Moves on to the tick whose own state is numbered `number` at state time `state_ms`: its
    /// first slot is a newly started one, else the last change once more ([`ECHO_STATES`]); its
    /// upper slots so too; its sequence times go with every own state. The players who see this
    /// one get the newest start at once ([`SlayerTrack::remote_action`]).
    pub(super) fn advance(&mut self, number: u16, state_ms: u64) {
        self.accuracy_sent = self
            .accuracy_at_start
            .take()
            .unwrap_or(self.script.accuracy);
        let (body, upper) = self.script_due();
        let (state, started) = match body {
            Some((state, started)) => (self.start(state), started),
            None if self.repeats > 0 => {
                self.repeats -= 1;
                (self.current, None)
            }
            None => (None, None),
        };
        let seconds = self.body_seconds();
        let time = self
            .clock
            .as_mut()
            .map(|clock| clock.time(seconds, started, state_ms));
        let slots = self
            .next_upper(upper)
            .map(|slots| self.timed(slots, number));
        let first = self.upper_first.is_some_and(|(_, first)| first == number);
        self.upper_seconds.after(
            slots.map_or([None; UPPER_SLOTS], |slots| {
                [Some(slots.second), Some(slots.third), Some(slots.fourth)]
            }),
            first,
        );
        self.remote = slots.map(|slots| RemoteUpper {
            slots,
            after_state: self.upper_after_state,
        });
        let upper_times = self.own_upper.times(self.own_upper_seconds());
        let flags = self.next_flags(self.script.tags.wire);
        self.due = SlayerDue {
            state,
            time,
            slots: with_flags(slots, flags),
            upper_times,
        };
    }

    /// Seconds into each upper slot's sequence as the own client counts them, as the first slot's
    /// ([`SlayerTrack::body_seconds`]); `None` for a slot whose time ended. Observed (patched
    /// client trace, live play 2026-12-17, 833 take-overs): the client took the sent times as its
    /// own clip times; the first slot's time matched the records since its start in 679 of 801
    /// take-overs, while the upper slots' times, counted from the own state that first sent the
    /// change, came 1 record short in 803 of 1,215 and 4 records short in 94 of the aim slot's; the
    /// late clip then ended 1 record after the server's, the next chained hip shot made a new
    /// take-over, and each take-over played the shot and its sound again.
    fn own_upper_seconds(&self) -> [Option<f32>; UPPER_SLOTS] {
        std::array::from_fn(|slot| {
            self.upper_seconds.seconds[slot].map(|_| self.script.clip_s[slot + 1])
        })
    }

    /// The upper slot change of the next own state: `upper` when it is new, else the last once
    /// more ([`ECHO_STATES`]).
    fn next_upper(&mut self, upper: Option<UpperSlots>) -> Option<UpperSlots> {
        if let Some(upper) = upper {
            self.upper_current = Some(upper);
            self.upper_repeats = ECHO_STATES - 1;
            self.upper_after_state = true;
            return Some(upper);
        }
        if self.upper_repeats == 0 {
            return None;
        }
        self.upper_repeats -= 1;
        self.upper_current
    }

    /// `slots` as own state `number` sends them, with the time since the state that sent the
    /// same change first: the echoes of a change count on from its start (retail: `7f`, `81`,
    /// `83` over a start and its echoes; [`UpperSlots::time`]).
    fn timed(&mut self, slots: UpperSlots, number: u16) -> UpperSlots {
        let first = match self.upper_first {
            Some((sent, first)) if sent == slots => first,
            _ => {
                self.upper_first = Some((slots, number));
                number
            }
        };
        slots.at_seconds(f32::from(number.wrapping_sub(first)) * self.newest_frame_s)
    }

    /// Starts `state` in the first slot, for the own client and the players who see this one.
    /// A start in the state the start before it played in leaves the state (child 13) out.
    /// Observed (1,214 retail ledgers, the own starts that answer an action the client named in
    /// row 1, `echostate.txt` of 2026-12-02): 44,440 of the 44,869 whose named state was not the
    /// state the server sent last carried child 13; 33,058 of the 33,845 in the same state
    /// carried none. Other players (`11-Savage-Divide-ab1760f2e3180cab/EXP-Savage-Divide`, the
    /// starts with child 14): 3,042 of the 3,921 starts named a new state in child 13 and 233
    /// the same one again.
    fn start(&mut self, state: SlayerState) -> Option<SlayerState> {
        let played = state.state.or(self.played_state);
        if let Some(accuracy) = played.and_then(|played| accuracy_of(played, self.script.tags)) {
            self.accuracy = accuracy;
        }
        let state = SlayerState {
            state: state.state.filter(|own| Some(*own) != self.played_state),
            ..state
        };
        self.played_state = played;
        self.remote_action = Some(state);
        self.upper_after_state = false;
        self.current = Some(state);
        self.repeats = ECHO_STATES - 1;
        self.current
    }

    /// What this tick's own state carries, once.
    pub(super) fn take_due(&mut self) -> SlayerDue {
        std::mem::take(&mut self.due)
    }

    /// The newest first-slot change as the players who see this one get it: the own form
    /// ([`SlayerTrack::start`]). A viewer's copy of the player keeps its state without child 13,
    /// so a start in another state names it (live 2026-11-12: others saw the abilities, whose
    /// starts carry 13, and no attack, whose starts did not).
    pub(super) const fn remote_action(&self) -> Option<SlayerState> {
        self.remote_action
    }

    /// The state and sequence of its first slot now, for the first card of a player who comes
    /// into view of it: the runner's layer 0, else the spawn's stand ([`SPAWN_MOVEMENT`]).
    pub(super) fn card_movement(&self) -> (u64, u64) {
        layer_play(&self.script.plays, BODY_LAYER).map_or(SPAWN_MOVEMENT, |body| {
            (wire_state(body.state), wire_sequence(body.sequence))
        })
    }

    /// Seconds from the record of the newest first-slot start, over every sequence of its state.
    fn since_start_s(&self) -> f32 {
        let records = self
            .newest_counter
            .wrapping_sub(self.script.started[BODY_LAYER]);
        f32::from(records) * self.newest_frame_s
    }

    /// Whether the players who see this one still get its floor bit set for its jump: the
    /// newest start is a jump ([`body_state::JUMP`]), under [`JUMP_FLOOR_S`] from its start.
    pub(super) fn jump_holds_floor(&self) -> bool {
        self.played_state == Some(body_state::JUMP) && self.since_start_s() < JUMP_FLOOR_S
    }

    /// Whether the players who see this one get its dodge bit (child 41 bit `0x02`) cleared: the
    /// newest start is a dodge ([`body_state::DODGE`]), under [`DODGE_FLAG_S`] from its start.
    pub(super) fn dodge_clears_flag(&self) -> bool {
        self.played_state == Some(body_state::DODGE) && self.since_start_s() < DODGE_FLAG_S
    }

    /// Whether its body plays an attack or an ability now: a block that goes up there keeps its
    /// weapon slot alias when it goes down ([`nw_messages::PlayerBlock`]).
    pub(super) fn in_attack_or_ability(&self) -> bool {
        matches!(
            self.card_movement().0,
            body_state::ATTACK | body_state::ABILITY
        )
    }

    /// How its body holds itself now, for the players who see this one, by the runner's tags
    /// ([`ScriptTags::posture`]). A gather crouches by its `SetCrouch` marker, which sets `Crouch`
    /// (`playeractions_gather.actionlist`; Observed, 2026-11-19 study: child 43's crouch bit `40`
    /// set 32 ms after the start of 2,664 of the 3,095 gathers by hand `13=09 15=3832`, 872 of
    /// 967 `3812` and 516 of 573 `3811`, none of the others).
    pub(super) const fn remote_posture(&self) -> AlcPosture {
        self.script.tags.posture()
    }

    /// The upper slots of this tick's own state, for the players who see this one: retail's
    /// remote states echoed them as the own ones (arena capture 2026-09-13, a remote aim
    /// `16=24 18=9837 19=2e 21=9606 48=28` in 3 to 4 states, then without them).
    pub(super) const fn remote_upper(&self) -> Option<RemoteUpper> {
        self.remote
    }

    /// Seconds into the sequence of each upper slot that plays, second slot first, for the
    /// players who see this one ([`UpperSeconds`]).
    pub(super) const fn remote_upper_seconds(&self) -> [Option<f32>; UPPER_SLOTS] {
        self.upper_seconds.seconds
    }

    /// The weapon accuracy of its movement, for the players who see this one: the movement bonus
    /// of its fragments ([`super::accuracy`]), else its move's ([`RUN_ACCURACY`]).
    pub(super) fn remote_movement_accuracy(&self) -> f32 {
        self.accuracy_sent.movement.unwrap_or(self.accuracy)
    }

    /// The weapon accuracy of its stance, for its own client and the players who see this one:
    /// the stance bonus its fragments left ([`super::accuracy`]), the first states' value
    /// before one came.
    pub(super) fn stance_accuracy(&self) -> f32 {
        self.accuracy_sent
            .stance
            .unwrap_or(nw_messages::SPAWN_STANCE_ACCURACY)
    }

    /// The first-slot state its newest start plays in and the seconds into that state's
    /// sequence: what its body does, for the tests.
    #[cfg(test)]
    pub(super) fn played(&self) -> (Option<u64>, f32) {
        (self.played_state, self.body_seconds())
    }

    /// Seconds into the first slot's sequence, for the players who see this one; `None` before
    /// the first own state. Retail sends other players' `slayerSeqTimeRel` in 1,750 of 1,751 of
    /// their states (general-other-01 and newchar-retail, the states after each first card).
    pub(super) fn remote_sequence(&self) -> Option<f32> {
        self.clock.map(|_| self.body_seconds())
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::SEQUENCE_TIME_REL_ZERO;

    use super::*;

    /// The 30 Hz frame time.
    const FRAME_S: f32 = 1.0 / 30.0;
    /// The 30 Hz frame time, ms.
    const FRAME_MS: u64 = 33;
    /// The own state time of the first test tick, ms.
    const NOW_MS: u64 = 10_000;
    /// The first test record.
    const FIRST: u16 = 100;
    /// Runner states and sequences of the test plays (made up, counted from 0).
    const STAND: u32 = 30;
    const STAND_SEQUENCE: u32 = 1080;
    const OTHER_RUN_SEQUENCE: u32 = 3050;
    const RUN: u32 = 25;
    const RUN_SEQUENCE: u32 = 3049;
    const DRAW: u32 = 43;
    const DRAW_SEQUENCE: u32 = 2842;
    const UPPER_REST: u32 = 44;
    const AIM: u32 = 45;
    const AIM_SEQUENCE: u32 = 448;
    /// A body state with no upper layer (the runner's swim).
    const SWIM: u32 = 5;
    const SWIM_SEQUENCE: u32 = 1201;

    fn play(layer: u8, state: u32, sequence: Option<u32>, started: u16) -> Layer {
        Layer {
            layer,
            state: Some(state),
            sequence,
            time_s: 0.0,
            run: started.into(),
            started,
        }
    }

    /// A player whose client took its first own state.
    fn spawned() -> SlayerTrack {
        let mut track = SlayerTrack::default();
        track.spawned();
        track
    }

    /// Record `counter` played `plays` at full speed, as the runner times them; the own state
    /// `counter` goes out.
    fn tick(track: &mut SlayerTrack, plays: &[Layer], counter: u16) -> SlayerDue {
        let timed: Vec<Layer> = plays
            .iter()
            .map(|now| {
                let before = layer_play(track.layers(), usize::from(now.layer))
                    .filter(|before| (before.run, before.sequence) == (now.run, now.sequence))
                    .map_or(0.0, |before| before.time_s);
                Layer {
                    time_s: now.sequence.map_or(0.0, |_| before + FRAME_S),
                    ..*now
                }
            })
            .collect();
        send(track, &timed, counter)
    }

    /// Record `counter` played `plays`, with their times; the own state `counter` goes out.
    fn send(track: &mut SlayerTrack, plays: &[Layer], counter: u16) -> SlayerDue {
        track.took(plays, ScriptTags::default(), (counter, FRAME_S));
        track.advance(counter, NOW_MS + u64::from(counter - FIRST) * FRAME_MS);
        track.take_due()
    }

    #[test]
    fn the_first_slot_starts_in_its_record_and_echoes_once() {
        let mut track = spawned();
        let run = [play(0, RUN, Some(RUN_SEQUENCE), 0)];
        let start = tick(&mut track, &run, FIRST).state.expect("the start");
        assert_eq!(
            start,
            SlayerState {
                state: Some(u64::from(RUN) + CLIENT_STATE_OFFSET),
                started: Some(FIRST),
                sequence: u64::from(RUN_SEQUENCE) + CLIENT_SEQUENCE_OFFSET,
                second: None,
            }
        );
        assert_eq!(tick(&mut track, &run, FIRST + 1).state, Some(start));
        assert_eq!(tick(&mut track, &run, FIRST + 2).state, None);
        assert_eq!(track.remote_action(), Some(start));
        assert_eq!(
            track.card_movement(),
            (
                u64::from(RUN) + CLIENT_STATE_OFFSET,
                u64::from(RUN_SEQUENCE) + CLIENT_SEQUENCE_OFFSET
            )
        );
    }

    /// Live 2026-12-11 (sim-2 to sim-3 at 21:36:40.54): the taking sim's first own state was a
    /// spawn state, which carried the runner's layer 0 (`MountNavWalk`, client 956) while the
    /// client galloped (`MountNavGallop`, client 953), and the client turned and was pulled back. The state of a sim change carries
    /// no slot; the next own state sends the run again with the record it started in on the sim
    /// before, its state named, and the sequence time with a new absolute part.
    #[test]
    fn a_migrated_player_s_run_goes_out_again_with_the_record_it_started_in() {
        /// Records the run played on the sim before the change.
        const RUN_BEFORE: u16 = 5;
        let run = [play(0, RUN, Some(RUN_SEQUENCE), 0)];
        let mut giver = spawned();
        let first = tick(&mut giver, &run, FIRST).state.expect("the run starts");
        for counter in FIRST + 1..FIRST + RUN_BEFORE {
            let _ = tick(&mut giver, &run, counter);
        }
        let newest = FIRST + RUN_BEFORE - 1;
        let mut taker = SlayerTrack::default();
        taker.go_on_from(giver.carried(), Some(newest));
        taker.migrated();
        let again = tick(&mut taker, &run, newest + 1);
        assert_eq!(first.state, Some(u64::from(RUN) + CLIENT_STATE_OFFSET));
        assert_eq!(
            again.state,
            Some(first),
            "the run with its start record and its state"
        );
        let time = again.time.expect("the sequence time");
        assert!(time.abs.is_some(), "a new absolute part: {time:?}");
        assert_eq!(
            tick(&mut taker, &run, newest + 2).state,
            again.state,
            "echoed once"
        );
        assert_eq!(tick(&mut taker, &run, newest + 3).state, None);
    }

    #[test]
    fn a_start_in_the_spawn_s_state_leaves_the_state_out() {
        let mut track = spawned();
        let stand = [play(0, STAND, Some(STAND_SEQUENCE), 0)];
        assert_eq!(u64::from(STAND) + CLIENT_STATE_OFFSET, SPAWN_MOVEMENT.0);
        let start = tick(&mut track, &stand, FIRST).state.expect("the start");
        assert_eq!(start.state, None, "the stand of the spawn's state");
        assert_eq!(start.started, Some(FIRST));
        let run = [play(0, RUN, Some(RUN_SEQUENCE), 1)];
        let moved = tick(&mut track, &run, FIRST + 1).state.expect("the run");
        assert_eq!(moved.state, Some(u64::from(RUN) + CLIENT_STATE_OFFSET));
    }

    #[test]
    fn a_fragment_that_starts_again_starts_again_and_a_new_sequence_goes_alone() {
        let mut track = spawned();
        let first = [play(0, RUN, Some(RUN_SEQUENCE), 0)];
        let _ = tick(&mut track, &first, FIRST);
        let _ = tick(&mut track, &first, FIRST + 1);
        let retagged = [play(0, RUN, Some(OTHER_RUN_SEQUENCE), 0)];
        let sequence = tick(&mut track, &retagged, FIRST + 2)
            .state
            .expect("the sequence");
        assert_eq!(
            sequence,
            SlayerState {
                state: None,
                started: None,
                sequence: u64::from(OTHER_RUN_SEQUENCE) + CLIENT_SEQUENCE_OFFSET,
                second: None,
            }
        );
        let again = [play(0, RUN, Some(RUN_SEQUENCE), 3)];
        let restart = tick(&mut track, &again, FIRST + 3).state.expect("again");
        assert_eq!(restart.started, Some(FIRST + 3));
        assert_eq!(restart.state, None, "the same state");
    }

    #[test]
    fn the_sequence_time_counts_the_start_record_s_frame() {
        let mut track = spawned();
        let run = [play(0, RUN, Some(RUN_SEQUENCE), 0)];
        let _ = tick(&mut track, &run, FIRST);
        let _ = tick(&mut track, &run, FIRST + 1);
        let _ = tick(&mut track, &run, FIRST + 2);
        let (state, seconds) = track.played();
        assert_eq!(state, Some(u64::from(RUN) + CLIENT_STATE_OFFSET));
        assert!((seconds - 3.0 * FRAME_S).abs() < f32::EPSILON, "{seconds}");
        assert_eq!(track.remote_sequence(), Some(seconds));
    }

    #[test]
    fn the_own_upper_times_count_from_their_start_record_as_the_first_slot_s() {
        let mut track = spawned();
        let stand = play(0, STAND, Some(STAND_SEQUENCE), 0);
        let draw = [stand, play(1, DRAW, Some(DRAW_SEQUENCE), 0)];
        let aimed = [
            stand,
            play(1, DRAW, Some(DRAW_SEQUENCE), 0),
            play(2, AIM, Some(AIM_SEQUENCE), 1),
        ];
        let _ = tick(&mut track, &draw, FIRST);
        assert_eq!(track.own_upper_seconds(), [Some(FRAME_S), None, None]);
        for counter in FIRST + 1..=FIRST + 3 {
            let _ = tick(&mut track, &aimed, counter);
        }
        let [draw_s, aim_s, fourth] = track.own_upper_seconds();
        let draw_s = draw_s.expect("the draw plays");
        let aim_s = aim_s.expect("the aim plays");
        assert!((draw_s - 4.0 * FRAME_S).abs() < f32::EPSILON, "{draw_s}");
        assert!((aim_s - 3.0 * FRAME_S).abs() < f32::EPSILON, "{aim_s}");
        assert_eq!(fourth, None);
    }

    #[test]
    fn an_upper_sequence_inside_a_state_starts_its_own_time() {
        let mut track = spawned();
        let stand = play(0, STAND, Some(STAND_SEQUENCE), 0);
        let draw = [stand, play(1, DRAW, Some(DRAW_SEQUENCE), 0)];
        for counter in FIRST..FIRST + 5 {
            let _ = tick(&mut track, &draw, counter);
        }
        let next = Layer {
            run: 1,
            ..play(1, DRAW, Some(AIM_SEQUENCE), 0)
        };
        let _ = tick(&mut track, &[stand, next], FIRST + 5);
        assert_eq!(track.own_upper_seconds()[0], Some(FRAME_S));
    }

    /// The void blade presses of the live play of 2026-12-24 as the runner played them: the
    /// record, the sequence, its time and its run. The pull (185), three lights (129, 504, 130)
    /// in one state, then a light that the second press of the key ends (126: the blade goes
    /// away) and the stand of the gauntlet.
    #[test]
    fn the_blade_s_lights_and_its_put_away_send_their_own_times() {
        const ATTACK: u32 = 7;
        const GAUNTLET_STAND_SEQUENCE: u32 = 1018;
        const CHAIN_START: u16 = 404;
        const LAST_LIGHT_START: u16 = 921;
        /// The first record's time in the wire's half bits: the part that the client keeps when a
        /// state leaves it out.
        const FIRST_TIME_BITS: u16 = 0x2844;
        const RECORDED: [(u16, u32, f32, u32); 20] = [
            (404, 185, 0.033_333_335, 16),
            (405, 185, 0.066_666_67, 16),
            (406, 129, 0.033_333_335, 17),
            (407, 129, 0.060_687_77, 17),
            (408, 129, 0.088_042_2, 17),
            (418, 129, 0.385_695_22, 17),
            (419, 129, 0.419_028_55, 17),
            (420, 504, 0.033_333_335, 19),
            (421, 504, 0.060_107_097, 19),
            (422, 504, 0.086_988_82, 19),
            (432, 504, 0.388_827_68, 19),
            (433, 504, 0.422_161, 19),
            (434, 130, 0.033_333_335, 21),
            (435, 130, 0.061_702_132, 21),
            (921, 129, 0.033_333_335, 55),
            (944, 129, 0.759_425_2, 55),
            (945, 129, 0.792_758_6, 55),
            (946, 129, 0.826_091_95, 55),
            (947, 126, 0.033_333_335, 56),
            (948, GAUNTLET_STAND_SEQUENCE, 0.033_333_335, 57),
        ];
        /// The most the added up times may lie from the recorded ones, s.
        const ROUNDING_S: f32 = 1e-5;
        let mut track = spawned();
        let mut run_before = None;
        let mut client_abs = FIRST_TIME_BITS;
        for (counter, sequence, time_s, run) in RECORDED {
            let (state, started) = match counter {
                _ if sequence == GAUNTLET_STAND_SEQUENCE => (STAND, counter),
                LAST_LIGHT_START.. => (ATTACK, LAST_LIGHT_START),
                _ => (ATTACK, CHAIN_START),
            };
            let layer = Layer {
                layer: 0,
                state: Some(state),
                sequence: Some(sequence),
                time_s,
                run,
                started,
            };
            let due = send(&mut track, &[layer], counter);
            let (_, sent_s) = track.played();
            assert!(
                (sent_s - time_s).abs() < ROUNDING_S,
                "record {counter}: sent {sent_s}, played {time_s}"
            );
            if let Some(abs) = due.time.and_then(|time| time.abs) {
                client_abs = abs;
            }
            if run_before.replace(run) != Some(run) {
                let state = due.state.expect("the new sequence goes out");
                assert_eq!(state.sequence, wire_sequence(Some(sequence)));
                assert_eq!(
                    (client_abs, due.time.expect("its time").rel),
                    (FIRST_TIME_BITS, SEQUENCE_TIME_REL_ZERO),
                    "record {counter}: the client starts the sequence at its first frame"
                );
            }
        }
    }

    #[test]
    fn an_upper_layer_starts_rests_and_clears_from_the_runner() {
        let mut track = spawned();
        let stand = play(0, STAND, Some(STAND_SEQUENCE), 0);
        let draw = [stand, play(1, DRAW, Some(DRAW_SEQUENCE), 0)];
        let started = tick(&mut track, &draw, FIRST).slots.expect("the draw");
        assert_eq!(
            started.second.state,
            Some(u64::from(DRAW) + CLIENT_STATE_OFFSET)
        );
        assert_eq!(started.second.started, Some(FIRST));
        assert_eq!(
            started.second.sequence,
            Some(u64::from(DRAW_SEQUENCE) + CLIENT_SEQUENCE_OFFSET)
        );
        assert_eq!(track.remote_upper().map(|upper| upper.slots), Some(started));
        assert!(track.remote_upper_seconds()[0].is_some());
        // The rest of the upper layer: retail's `16=2d 18=00`.
        let rest = [stand, play(1, UPPER_REST, None, 2)];
        let _ = tick(&mut track, &draw, FIRST + 1);
        let ended = tick(&mut track, &rest, FIRST + 2).slots.expect("the rest");
        assert_eq!(
            ended.second.state,
            Some(u64::from(UPPER_REST) + CLIENT_STATE_OFFSET)
        );
        assert_eq!(ended.second.started, Some(FIRST + 2));
        assert_eq!(ended.second.sequence, Some(CLEARED_SLOT));
        let rest_later = [stand, play(1, UPPER_REST, None, 3)];
        let _ = tick(&mut track, &rest_later, FIRST + 3);
        assert_eq!(
            tick(&mut track, &rest_later, FIRST + 4).slots,
            None,
            "the rest that goes on starts nothing"
        );
        assert_eq!(track.remote_upper_seconds()[0], None, "its time ended");
        let aim = [
            stand,
            play(1, UPPER_REST, None, 5),
            play(2, AIM, Some(AIM_SEQUENCE), 5),
        ];
        let aimed = tick(&mut track, &aim, FIRST + 5).slots.expect("the aim");
        assert_eq!(
            aimed.third.state,
            Some(u64::from(AIM) + CLIENT_STATE_OFFSET)
        );
        assert_eq!(aimed.second, SlotChange::default());
        let _ = tick(&mut track, &aim, FIRST + 6);
        let cleared = tick(&mut track, &rest_later, FIRST + 7)
            .slots
            .expect("the aim's end");
        assert_eq!(
            cleared.third,
            SlotChange {
                state: Some(CLEARED_SLOT),
                started: Some(FIRST + 7),
                sequence: Some(CLEARED_SLOT),
            }
        );
    }

    /// two records in one tick: the end of a flinch went out with the second one's number in 8 of
    /// the 79 full flinches of the play of 2026-12-26, retail's ends in 16 records of 1/30 s
    #[test]
    fn an_upper_layer_ends_in_its_own_record_and_not_in_the_newest() {
        const FLINCH_LAYER: u8 = 3;
        const FLINCH: u32 = 31;
        const FLINCH_SEQUENCE: u32 = 3316;
        let mut track = spawned();
        let stand = play(0, STAND, Some(STAND_SEQUENCE), 0);
        let flinch = [
            stand,
            play(FLINCH_LAYER, FLINCH, Some(FLINCH_SEQUENCE), FIRST),
        ];
        let _ = tick(&mut track, &flinch, FIRST);
        track.took(&[stand], ScriptTags::default(), (FIRST + 1, FRAME_S));
        let ended = tick(&mut track, &[stand], FIRST + 2)
            .slots
            .expect("the end");
        assert_eq!(
            ended.fourth,
            SlotChange {
                state: Some(CLEARED_SLOT),
                started: Some(FIRST + 1),
                sequence: Some(CLEARED_SLOT),
            }
        );
    }

    /// The hatchet's light attack of the retail run (`13=0a 15=0245` on the wire, record 3852):
    /// retail's second slot stayed at rest and took the attack's start record.
    #[test]
    fn an_attack_starts_the_upper_rest_again_and_a_run_does_not() {
        /// `Attack_Heavy_Charged_1H_Melee_Axe`, in the runner's numbers.
        const ATTACK: u32 = 9;
        const ATTACK_SEQUENCE: u32 = 580;
        assert_eq!(wire_state(Some(ATTACK)), body_state::ATTACK);
        let mut track = spawned();
        let rest_at = |started: u16| play(1, UPPER_REST, None, started);
        let stand = [play(0, STAND, Some(STAND_SEQUENCE), 0), rest_at(0)];
        let _ = tick(&mut track, &stand, FIRST);
        let _ = tick(&mut track, &stand, FIRST + 1);
        let attack = [play(0, ATTACK, Some(ATTACK_SEQUENCE), 2), rest_at(2)];
        let restarted = tick(&mut track, &attack, FIRST + 2)
            .slots
            .expect("the rest starts again");
        assert_eq!(
            restarted.second,
            SlotChange {
                state: Some(u64::from(UPPER_REST) + CLIENT_STATE_OFFSET),
                started: Some(FIRST + 2),
                sequence: Some(CLEARED_SLOT),
            }
        );
        let _ = tick(&mut track, &attack, FIRST + 3);
        assert_eq!(
            tick(&mut track, &attack, FIRST + 4).slots,
            None,
            "the attack that goes on starts nothing"
        );
        let run = [play(0, RUN, Some(RUN_SEQUENCE), 5), rest_at(5)];
        assert_eq!(
            tick(&mut track, &run, FIRST + 5).slots,
            None,
            "a run keeps the rest's start"
        );
    }

    #[test]
    fn the_rest_starts_again_after_a_cleared_upper_slot() {
        let mut track = spawned();
        let stand = play(0, STAND, Some(STAND_SEQUENCE), 0);
        let rest = [stand, play(1, UPPER_REST, None, 0)];
        let _ = tick(&mut track, &rest, FIRST);
        assert_eq!(
            tick(&mut track, &rest, FIRST + 1).slots,
            None,
            "the spawn's rest"
        );
        let swim = [play(0, SWIM, Some(SWIM_SEQUENCE), 2)];
        assert!(swims(&swim[0]) && !swims(&stand));
        let cleared = tick(&mut track, &swim, FIRST + 2)
            .slots
            .expect("the cleared slot");
        assert_eq!(
            cleared.second,
            SlotChange {
                state: Some(CLEARED_SLOT),
                started: Some(FIRST + 2),
                sequence: Some(CLEARED_SLOT),
            }
        );
        let _ = tick(&mut track, &swim, FIRST + 3);
        assert_eq!(
            tick(&mut track, &swim, FIRST + 4).slots,
            None,
            "the slot stays cleared"
        );
        let back = [stand, play(1, UPPER_REST, None, 5)];
        let rested = tick(&mut track, &back, FIRST + 5)
            .slots
            .expect("the rest again");
        assert_eq!(
            rested.second,
            SlotChange {
                state: Some(u64::from(UPPER_REST) + CLIENT_STATE_OFFSET),
                started: Some(FIRST + 5),
                sequence: Some(CLEARED_SLOT),
            }
        );
        let rest_later = [stand, play(1, UPPER_REST, None, 6)];
        let _ = tick(&mut track, &rest_later, FIRST + 6);
        assert_eq!(
            tick(&mut track, &rest_later, FIRST + 7).slots,
            None,
            "the rest that goes on starts nothing"
        );
    }

    /// The retail slayer script flags of a Power Shot load and a Powder Burn load.
    const POWER_SHOT_FLAGS: u64 = 0x400;
    const POWDER_BURN_FLAGS: u64 = 0x1000;

    #[test]
    fn a_flags_change_goes_in_two_own_states_and_a_swap_in_one_change() {
        let mut track = spawned();
        assert_eq!(track.next_flags(0), None, "no load after the spawn");
        assert_eq!(track.next_flags(POWER_SHOT_FLAGS), Some(POWER_SHOT_FLAGS));
        assert_eq!(
            track.next_flags(POWER_SHOT_FLAGS),
            Some(POWER_SHOT_FLAGS),
            "the echo"
        );
        assert_eq!(track.next_flags(POWER_SHOT_FLAGS), None);
        assert_eq!(
            track.next_flags(POWDER_BURN_FLAGS),
            Some(POWDER_BURN_FLAGS),
            "the other load replaces the bit at once"
        );
        let _ = track.next_flags(POWDER_BURN_FLAGS);
        assert_eq!(track.next_flags(0), Some(0), "the shot clears the bit");
        assert_eq!(track.next_flags(0), Some(0));
        assert_eq!(track.next_flags(0), None);
        track.spawned();
        assert_eq!(
            track.next_flags(POWER_SHOT_FLAGS),
            Some(POWER_SHOT_FLAGS),
            "a new spawn sends a held load again"
        );
    }

    #[test]
    fn the_flags_join_the_upper_change_and_keep_its_slots_and_time() {
        let started = UpperSlots {
            second: SlotChange {
                state: Some(u64::from(AIM) + CLIENT_STATE_OFFSET),
                started: Some(FIRST),
                sequence: Some(u64::from(AIM_SEQUENCE) + CLIENT_STATE_OFFSET),
            },
            ..UpperSlots::default()
        }
        .at_seconds(FRAME_S);
        assert_eq!(with_flags(Some(started), None), Some(started));
        assert_eq!(
            with_flags(Some(started), Some(POWER_SHOT_FLAGS)),
            Some(UpperSlots {
                marker: Some(POWER_SHOT_FLAGS),
                ..started
            })
        );
        assert_eq!(
            with_flags(None, Some(POWDER_BURN_FLAGS)),
            Some(UpperSlots {
                marker: Some(POWDER_BURN_FLAGS),
                ..UpperSlots::default()
            }),
            "a flags change alone sends no slot and no time"
        );
        assert_eq!(with_flags(None, None), None);
    }

    #[test]
    fn the_jump_holds_the_floor_bit_for_its_first_records() {
        /// More records than any floor bit window holds.
        const MAX_RECORDS: u16 = 30;
        let mut track = spawned();
        let jump_state = u32::try_from(body_state::JUMP - CLIENT_STATE_OFFSET).expect("state");
        let jump = [play(0, jump_state, Some(RUN_SEQUENCE), 0)];
        let _ = tick(&mut track, &jump, FIRST);
        assert!(track.jump_holds_floor());
        assert!(!track.dodge_clears_flag());
        let records = (1..=MAX_RECORDS)
            .find(|&record| {
                let _ = tick(&mut track, &jump, FIRST + record);
                !track.jump_holds_floor()
            })
            .expect("the floor bit clears");
        let held_s = f32::from(records) * FRAME_S;
        assert!(
            held_s >= JUMP_FLOOR_S && held_s - FRAME_S < JUMP_FLOOR_S,
            "{held_s}"
        );
    }
}
