// SPDX-License-Identifier: AGPL-3.0-or-later
//! The character's animations as the script asks for them. The Slayer system gives a script's
//! owner an object that finds an animation by the CRC of its name and tells its length and its
//! kind, plays the animations of the layers and moves the root (table `0x1484c76b0`). The
//! template makes the times of every sequence of it (`FUN_146082de0`): with no such object each
//! sequence lasts 1 s. The server answers the questions from
//! [`nw_content::player_script::PlayerScript::animations`] and draws nothing.
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use nw_content::player_script::{AnimationKind, ScriptAnimation};

use super::MachineError;
use super::components::{flag, float, make_table};
use super::layers::played;
use super::machine::{Arguments, Machine, Returned, Target};
use super::motion::ClipStep;
use super::player::PlayerHost;
use super::value::{Address, Code, DWORD, QWORD, Value};

/// (object, id out); the id of the character's animation set. The template keeps one set of
/// sequence times per id (its map at `+0x438`), and 0 is no id.
const SET_ID: (i64, u64) = (0x18, 0x1_4612_c550);
/// The id of the player's set: the server has one set for all players.
const PLAYER_SET: u128 = 1;
/// (object, name CRC); the animation's index, [`NO_ANIMATION`] for none.
const INDEX: (i64, u64) = (0x20, 0x1_4612_bae0);
const NO_ANIMATION: u128 = u32::MAX as u128;
/// (object, index); the animation's length, s.
const LENGTH: (i64, u64) = (0x30, 0x1_4612_bab0);
/// (object, index); the animation's flags: additive, cycle, blend space and directional pose.
const IS_ADDITIVE: (i64, u64) = (0x40, 0x1_4612_c7e0);
const IS_CYCLE: (i64, u64) = (0x48, 0x1_4612_8850);
const IS_BLEND_SPACE: (i64, u64) = (0x50, 0x1_4612_c840);
const IS_DIRECTIONAL_POSE: (i64, u64) = (0x58, 0x1_4612_c810);
/// (object, layer, seconds); the seconds the layer's animation goes on in a frame. The client
/// scales a blend space's by its parameters. The server's blend space has the average length
/// of its examples, so its time runs at 1 (Inferred).
const LAYER_SECONDS: (i64, u64) = (0x90, 0x1_4612_c410);
const LAYER_SECONDS_FRAME: usize = 2;
/// (object, layer, animation, seconds); the same for one animation of the layer.
const ANIMATION_SECONDS: (i64, u64) = (0x88, 0x1_4612_c360);
const ANIMATION_SECONDS_FRAME: usize = 3;
/// (object); the field [`CHARACTER_AT`], the character that plays the animations: the ctx's entries `0x1738` and `0x1740`
/// set and read a motion parameter of it. The server has none, so they do nothing.
const CHARACTER: (i64, u64) = (0x10, 0x1_406c_6ba0);
const CHARACTER_AT: i64 = 0x8;
/// (object, animation); whether a layer of the character plays the animation. The runtime
/// starts it when it does not: on the server each animation asked for plays (Inferred).
const PLAYS: (i64, u64) = (0x80, 0x1_4612_c870);
/// What only draws: the start and the stop of a layer's animation, the stop of all, the start
/// of a new script and the animation groups.
const PLAY: (i64, u64) = (0x60, 0x1_4612_d480);
const STOP: (i64, u64) = (0x68, 0x1_4613_0ad0);
const STOP_ALL: (i64, u64) = (0x70, 0x1_4613_0ab0);
const RESET: (i64, u64) = (0xa0, 0x1_4612_f420);
const GROUPS: (i64, u64) = (0xa8, 0x1_4613_0b80);

/// The argument after the object.
const ASKED: usize = 1;

/// Makes the object.
///
/// # Errors
///
/// Returns [`MachineError`] when it cannot be written.
pub(super) fn make(host: &mut PlayerHost) -> Result<Address, MachineError> {
    let animations = host.object();
    make_table(
        host,
        animations,
        &[
            SET_ID,
            INDEX,
            LENGTH,
            IS_ADDITIVE,
            IS_CYCLE,
            IS_BLEND_SPACE,
            IS_DIRECTIONAL_POSE,
            LAYER_SECONDS,
            ANIMATION_SECONDS,
            CHARACTER,
            PLAYS,
            PLAY,
            STOP,
            STOP_ALL,
            RESET,
            GROUPS,
        ],
    )?;
    host.fill(animations.at(CHARACTER_AT), QWORD, Value::Bits(0))?;
    Ok(animations)
}

/// The answer to a call of a method of the object; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(method)) = target else {
        return None;
    };
    let animations = &machine.script().animations;
    let of =
        |answer: fn(&ScriptAnimation) -> Returned| animation(animations, arguments).map(answer);
    Some(match method {
        _ if method == SET_ID.1 => set_id(machine, arguments),
        _ if method == INDEX.1 => index(animations, arguments),
        _ if method == LENGTH.1 => of(|animation| float(animation.length_s)),
        _ if method == IS_ADDITIVE.1 => of(|animation| flag(animation.additive)),
        _ if method == IS_CYCLE.1 => of(|animation| flag(animation.cycle)),
        _ if method == IS_BLEND_SPACE.1 => {
            of(|animation| flag(animation.kind == AnimationKind::BlendSpace))
        }
        _ if method == IS_DIRECTIONAL_POSE.1 => {
            of(|animation| flag(animation.kind == AnimationKind::DirectionalPose))
        }
        _ if method == LAYER_SECONDS.1 => arguments.floats[LAYER_SECONDS_FRAME].float().map(float),
        _ if method == ANIMATION_SECONDS.1 => {
            arguments.floats[ANIMATION_SECONDS_FRAME].float().map(float)
        }
        _ if method == PLAYS.1 => Ok(flag(true)),
        _ if method == CHARACTER.1 => character(machine, arguments),
        _ if [PLAY.1, STOP.1, STOP_ALL.1, RESET.1, GROUPS.1].contains(&method) => {
            Ok(Returned::integer(Value::Bits(0)))
        }
        _ => return None,
    })
}

/// What the clip that layer `layer` of the script instance `instance` plays did with the body in
/// the last update: the root of the first animation of the layer that has one (Inferred: the
/// client takes the root of the pose, which an additive clip does not move).
///
/// # Errors
///
/// Returns [`MachineError`] when the layer cannot be read.
pub(super) fn clip_step(
    machine: &mut Machine<'_, PlayerHost>,
    instance: Address,
    layer: u32,
) -> Result<ClipStep, MachineError> {
    let played = played(machine, instance, layer)?;
    let animations = &machine.script().animations;
    let step = played.into_iter().find_map(|played| {
        let index = usize::try_from(played.animation).ok()?;
        let root = animations.get(index)?.root.as_ref()?;
        Some(root.step(played.before_s, played.now_s))
    });
    Ok(
        step.map_or_else(ClipStep::default, |(local_m, turn_rad)| ClipStep {
            local_m,
            turn_rad,
        }),
    )
}

/// The low 32 bits of the argument after the object.
fn asked(arguments: &Arguments) -> Result<u32, MachineError> {
    Ok((arguments.integers[ASKED].bits()? & u128::from(u32::MAX)) as u32)
}

/// Runs [`CHARACTER`].
fn character(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let object = arguments.integers[0].memory()?;
    let character = machine.read(object.at(CHARACTER_AT), QWORD)?;
    Ok(Returned::integer(character))
}

/// Runs [`SET_ID`].
fn set_id(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let out = arguments.integers[ASKED];
    machine.write(out.memory()?, DWORD, Value::Bits(PLAYER_SET))?;
    Ok(Returned::integer(out))
}

/// Runs [`INDEX`]: the animation's place in `animations`, which are in the order of their names.
fn index(animations: &[ScriptAnimation], arguments: &Arguments) -> Result<Returned, MachineError> {
    let name = asked(arguments)?;
    let index = animations.binary_search_by_key(&name, |animation| animation.name);
    Ok(Returned::integer(Value::Bits(
        index.map_or(NO_ANIMATION, |index| index as u128),
    )))
}

/// The animation whose index is asked for.
fn animation<'a>(
    animations: &'a [ScriptAnimation],
    arguments: &Arguments,
) -> Result<&'a ScriptAnimation, MachineError> {
    let index = asked(arguments)?;
    usize::try_from(index)
        .ok()
        .and_then(|index| animations.get(index))
        .ok_or(MachineError::NoAnimation(index))
}
