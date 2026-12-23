// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layers of a player's script instance, read with the client's own getters: what each
//! layer plays after an update, as the server's own state sends it (ALC children 13/15 and
//! 16/18: state and sequence per layer).
//!
//! **Observed** (build 25810808; research repository
//! `notes/findings/2026-12-20-player-slayer-script.md` section 3.1 and tools repository
//! `slayer-ctx/slots.tsv`): the instance keeps its layers in a vector at [`LAYERS_START`],
//! [`LAYER_BYTES`] each. The ctx answers for a layer through the instance (ctx slot `0x580`):
//! [`LAYER_STATE`] the number of its state (`FUN_143163c70`, machine code of `0x146087890`: the
//! layer's `+0x1f8`, the number at `+0`; -1 with none) and [`LAYER_TIME`] its sequence time
//! (`FUN_143163b00`, layer `+0x24`, seconds). No getter gives the sequence of any layer, so it
//! is read where the layer keeps it ([`LAYER_SEQUENCE`]).

use super::MachineError;
use super::machine::{Arguments, Host, Machine, Returned, Target};
use super::value::{Address, DWORD, QWORD, Value, WORD, signed};

/// The instance's layer vector: its first and its end pointer.
const LAYERS_START: i64 = 0x190;
const LAYERS_END: i64 = 0x198;
/// The bytes of one layer of the vector.
const LAYER_BYTES: i64 = 0x2a8;
/// The instance's update (`FUN_14608b2b0`: (instance, dt in seconds as a float, xmm1)): it runs
/// each layer's update `FUN_14608d970(layer, dt)` (the layer's state code and the steps of its
/// sequence), then the instance's own end steps.
const INSTANCE_UPDATE: u64 = 0x1_4608_b2b0;
/// The float argument that carries the update's dt.
const DT_ARGUMENT: usize = 1;
/// The ctx slot that gives the state number of layer (arg), -1 with none (`FUN_143163c70`).
const LAYER_STATE: i64 = 0x78;
/// The sequence a layer plays, 0 at rest, and its number (machine code of `0x146087210`).
const LAYER_SEQUENCE: i64 = 0x58;
const SEQUENCE_NUMBER: i64 = 0x0;
/// The ctx slot that gives the sequence time of layer (arg), seconds (`FUN_143163b00`).
pub(super) const LAYER_TIME: i64 = 0x188;
/// The speed of the layer, a factor.
const LAYER_SPEED: i64 = 0x14;
/// The number of the layer's run of a sequence: the start of any sequence (`FUN_14608c600`)
/// adds one, and nothing else writes it (`0x1460887f0` reads it for the ctx's slot `0x1a8`).
const LAYER_RUN: i64 = 0x2a0;
/// The number of the actor state (the ctx's slot `0xb0`) in which the layer's state started:
/// `FUN_146090040`, the instance's entry `0x148`, writes it at each start of a state
/// (`FUN_14608c230`), of the same state too. A sequence that starts inside a state leaves it, and
/// the client takes a layer of the server as started again by this number (`FUN_1460841f0`).
const LAYER_STARTED: i64 = 0x220;
/// The animations a layer plays: the first and the end pointer of a vector of its own, whose
/// parts hold the animation's item (its first field gives the record with the animation's index),
/// and the animation's time before the last update and after it, seconds (`FUN_14608d970`).
const PLAYED_START: i64 = 0x78;
const PLAYED_END: i64 = 0x80;
const PLAYED_BYTES: i64 = 0x60;
const PLAYED_BEFORE: i64 = 0x1c;
const PLAYED_NOW: i64 = 0x20;
/// The state number of a layer with no state.
const NO_STATE: i128 = -1;

/// What one layer plays.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Layer {
    /// The layer's place in the instance (0 is the full body).
    pub layer: u8,
    /// Its state number, counted from 0 (the wire number is one more); `None` with no state.
    pub state: Option<u32>,
    /// Its sequence number, counted from 0 (the wire number is one more); `None` at rest.
    pub sequence: Option<u32>,
    /// The sequence's time, seconds.
    pub time_s: f32,
    /// The number of its run of a sequence: another number is another start, of the same
    /// sequence too. A loop goes on in its run.
    pub run: u32,
    /// The number of the actor state in which its state started.
    pub started: u16,
}

impl Layer {
    /// Whether the layer starts anew against `before`: another state, a state that started
    /// again, or a sequence against the rest. The rest has no start of its own, and another
    /// sequence inside the state is no start.
    #[must_use]
    pub fn starts_after(&self, before: &Self) -> bool {
        self.state != before.state
            || self.sequence.is_some() != before.sequence.is_some()
            || (self.sequence.is_some() && self.started != before.started)
    }
}

/// Calls slot `slot` of the function table of `object` with `object` and `arguments`, as the
/// client's code calls a method.
///
/// # Errors
///
/// Returns [`MachineError`] when the object has no table or the slot's code fails.
pub fn call_method<H: Host>(
    machine: &mut Machine<'_, H>,
    object: Address,
    slot: i64,
    arguments: &[Value],
) -> Result<Returned, MachineError> {
    let table = machine.read(object, QWORD)?.address()?;
    let mut given = vec![Value::Address(object)];
    given.extend_from_slice(arguments);
    machine.call(Target::Slot { table, slot }, &Arguments::integers(&given))
}

/// Runs the update of the script instance `instance` for a record of `frame_s` seconds, as the
/// client runs it once per input record.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code or the host fails.
pub fn update<H: Host>(
    machine: &mut Machine<'_, H>,
    instance: Address,
    frame_s: f32,
) -> Result<(), MachineError> {
    let mut arguments = Arguments::integers(&[Value::Address(instance)]);
    arguments.floats[DT_ARGUMENT] = Value::of_float(frame_s);
    machine.run(INSTANCE_UPDATE, &arguments).map(drop)
}

/// Sets the speed of layer `layer` of the script instance `instance` (`0x14608bc90`): its update
/// moves its sequence on by the record's seconds times it (`FUN_14608d970`).
pub(super) fn set_layer_speed<H: Host>(
    machine: &mut Machine<'_, H>,
    instance: Address,
    layer: u32,
    speed: f32,
) -> Result<(), MachineError> {
    let start = machine.read(instance.at(LAYERS_START), QWORD)?.address()?;
    let at = i64::from(layer) * LAYER_BYTES + LAYER_SPEED;
    machine.write(start.at(at), DWORD, Value::of_float(speed))
}

/// The speed of the first layer of the script instance `instance`.
#[cfg(all(test, feature = "local-data"))]
pub(super) fn layer_speed(
    machine: &mut Machine<'_, super::player::PlayerHost>,
    instance: Address,
) -> f32 {
    let start = machine
        .read(instance.at(LAYERS_START), QWORD)
        .unwrap()
        .address()
        .unwrap();
    machine
        .read(start.at(LAYER_SPEED), DWORD)
        .unwrap()
        .float()
        .unwrap()
}

/// The layers of the script instance `instance` whose ctx is `ctx`, in layer order.
///
/// # Errors
///
/// Returns [`MachineError`] when a getter of the client fails or the instance has no layers.
pub fn layers<H: Host>(
    machine: &mut Machine<'_, H>,
    instance: Address,
    ctx: Address,
) -> Result<Vec<Layer>, MachineError> {
    let start = machine.read(instance.at(LAYERS_START), QWORD)?.address()?;
    let end = machine.read(instance.at(LAYERS_END), QWORD)?.address()?;
    let count = (end.offset - start.offset) / LAYER_BYTES;
    (0..count)
        .map(|layer| {
            let number = Value::Bits(layer as u128);
            let state = call_method(machine, ctx, LAYER_STATE, &[number])?.integer;
            let state_number = signed(state.bits()?, DWORD);
            let sequence = match machine
                .read(start.at(layer * LAYER_BYTES + LAYER_SEQUENCE), QWORD)?
            {
                Value::Address(sequence) => Some(number_at(machine, sequence.at(SEQUENCE_NUMBER))?),
                _ => None,
            };
            let time_s = call_method(machine, ctx, LAYER_TIME, &[number])?
                .float
                .float()?;
            Ok(Layer {
                layer: u8::try_from(layer).map_err(|_| MachineError::Offset(layer))?,
                state: (state_number != NO_STATE)
                    .then(|| u32::try_from(state_number))
                    .transpose()
                    .map_err(|_| MachineError::NotBits(state))?,
                sequence,
                time_s,
                run: number_at(machine, start.at(layer * LAYER_BYTES + LAYER_RUN))?,
                started: u16::try_from(
                    machine
                        .read(start.at(layer * LAYER_BYTES + LAYER_STARTED), WORD)?
                        .bits()?,
                )
                .map_err(|_| MachineError::Size(WORD))?,
            })
        })
        .collect()
}

/// An animation that a layer plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Played {
    /// Its index in the script's animations.
    pub(super) animation: u32,
    /// Its time before the last update and after it, seconds.
    pub(super) before_s: f32,
    pub(super) now_s: f32,
}

/// The animations that layer `layer` of the script instance `instance` plays, in the order of
/// its sequence.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be read.
pub(super) fn played<H: Host>(
    machine: &mut Machine<'_, H>,
    instance: Address,
    layer: u32,
) -> Result<Vec<Played>, MachineError> {
    let layer = machine
        .read(instance.at(LAYERS_START), QWORD)?
        .address()?
        .at(i64::from(layer) * LAYER_BYTES);
    let Value::Address(start) = machine.read(layer.at(PLAYED_START), QWORD)? else {
        return Ok(Vec::new());
    };
    let end = machine.read(layer.at(PLAYED_END), QWORD)?.address()?;
    (0..(end.offset - start.offset) / PLAYED_BYTES)
        .map(|number| {
            let part = start.at(number * PLAYED_BYTES);
            let item = machine.read(part, QWORD)?.address()?;
            let record = machine.read(item, QWORD)?.address()?;
            Ok(Played {
                animation: number_at(machine, record)?,
                before_s: machine.read(part.at(PLAYED_BEFORE), DWORD)?.float()?,
                now_s: machine.read(part.at(PLAYED_NOW), DWORD)?.float()?,
            })
        })
        .collect()
}

/// The number at `at`.
fn number_at<H: Host>(machine: &mut Machine<'_, H>, at: Address) -> Result<u32, MachineError> {
    u32::try_from(machine.read(at, DWORD)?.bits()?).map_err(|_| MachineError::Size(DWORD))
}

#[cfg(all(test, feature = "local-data"))]
pub(super) mod local_data_tests {
    use std::sync::OnceLock;

    use nw_content::gameplay_config::KeyStack;
    use nw_content::layout::repo_layout;
    use nw_content::player_abilities::PlayerAbilities;
    use nw_content::player_script::PlayerScript;

    use super::*;
    use crate::slayer_script::{
        PlayerGear, PlayerHost, PlayerObjects, build_template, make_player,
    };

    /// A player's entity id.
    const PLAYER_ENTITY: u64 = 0x5489_ec38_c63e_125b;
    /// A body at rest on flat ground.
    pub(in crate::slayer_script) use crate::slayer_script::runner::calls::STANDING as BODY;

    /// The layers of the player script's template (Observed: the instance's set-up
    /// `FUN_146089100` makes one per layer of the template, and the template the client's code
    /// builds holds 4).
    const PLAYER_LAYERS: usize = 4;

    /// The player script, loaded once for every test.
    /// The table, read once for every test.
    pub(in crate::slayer_script) fn script() -> &'static PlayerScript {
        static SCRIPT: OnceLock<PlayerScript> = OnceLock::new();
        SCRIPT.get_or_init(|| PlayerScript::load(&repo_layout()).unwrap())
    }

    /// A machine whose template the client's code built, once for every test: each test
    /// clones it, as the sim does per player.
    static TEMPLATE: OnceLock<Machine<'static, PlayerHost>> = OnceLock::new();

    pub(in crate::slayer_script) fn template() -> &'static Machine<'static, PlayerHost> {
        TEMPLATE.get_or_init(|| {
            let inputs = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
            let host = PlayerHost::new(PLAYER_ENTITY, &inputs, KeyStack::default());
            let mut machine = Machine::new(script(), host).unwrap();
            build_template(&mut machine).unwrap();
            machine.share();
            machine
        })
    }

    /// A player with no gear and no remote config, at rest, made on a clone of the template.
    pub(in crate::slayer_script) fn player() -> (Machine<'static, PlayerHost>, PlayerObjects) {
        let mut machine = template().clone();
        let objects = make_player(&mut machine, &BODY, &PlayerGear::default()).unwrap();
        (machine, objects)
    }

    /// Before its first update no layer of a new instance has a state or a sequence: the
    /// instance's set-up only makes the layers.
    #[test]
    fn a_new_instance_has_its_template_s_layers_at_rest() {
        let (mut machine, objects) = player();
        let read = layers(&mut machine, objects.instance, objects.ctx).unwrap();
        assert_eq!(read.len(), PLAYER_LAYERS);
        for (number, layer) in (0..).zip(&read) {
            assert_eq!(
                *layer,
                Layer {
                    layer: number,
                    state: None,
                    sequence: None,
                    time_s: 0.0,
                    run: 0,
                    started: 0,
                }
            );
        }
    }
}
