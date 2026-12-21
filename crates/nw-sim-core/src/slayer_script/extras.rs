// SPDX-License-Identifier: AGPL-3.0-or-later
//! What is left of the player's script: its stealth and its bar on emotes, which it sets
//! itself, the stacks of a status effect, the housing plot, and the parts of the ctx that only
//! draw, for which the server has nothing to do.
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use super::MachineError;
use super::components::{self, CACHE_MOUNT, MOUNT_INTERFACE, flag};
use super::facets::{CACHE_HOUSING, EMOTE_PLAYS, EMOTES_BLOCKED, FACET, OWN_LOOK, STEALTH_LOOK};
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::PlayerHost;
use super::steps::{StepAction, StepEvent};
use super::value::{Address, BYTE, Code, DWORD, QWORD, Value};

/// `FUN_14304e590`: (`EmoteControllerComponent`, on): bars the emotes and ends the one that
/// plays, or allows them again. A ctx entry (`0x14488c600`) jumps to it.
pub(super) const EMOTE_BARRED: u64 = 0x1_4304_e590;
/// `FUN_1440402e0`: (`StealthInvisibilityComponent`, on): the ctx's entry `0x1810` turns the
/// stealth on and off.
pub(super) const SET_STEALTH: u64 = 0x1_4404_02e0;

/// The interface of the `PlayerHousingComponent` at `+0x98` (its constructor `FUN_14356a2f0`
/// stores the table `0x1481f6000`), and its slot `0x8` (`0x143589fd0`, ctx `0x13d0`): a byte
/// the server's state of the component sets (`FUN_143588eb0`): the player is in a housing plot
/// (Inferred).
const HOUSING_INTERFACE: i64 = 0x98;
const HOUSING_IN_PLOT: (i64, u64) = (0x8, 0x1_4358_9fd0);

/// The cache field of the `StatusEffectsComponent`, and its interface at `+0x98` (its
/// constructor `FUN_144013840` stores the table `0x1482f8078`).
const CACHE_STATUS_EFFECTS: i64 = 0xc8;
const STATUS_EFFECTS_INTERFACE: i64 = 0x98;
/// Slot `0x120` of the interface: (interface, id CRC by address): the stacks of the status
/// effect (ctx `0x1358`; `FUN_14401d530` keeps the count under the row's `StackMax`).
const STATUS_EFFECT_STACKS: (i64, u64) = (0x120, 0x1_4402_8af0);
/// How many predicted effects wait for the server's word (`FUN_144036cd0`, ctx `0xb90`, drops
/// those it has). The server predicts none.
const PREDICTED_EFFECTS: i64 = 0x158;

/// The ctx's handler of the mount's bus (`FUN_142acfe30`), which is the interface of the
/// `MountComponent`: its entry `0x1668` asks it whether the mount dashes.
const CTX_MOUNT: i64 = 0x138;

/// The ctx's handlers that move the client's own view and its drawn meshes: the camera (bus
/// `FUN_14284fa20`, `JavCameraControllerRequestInterface`; entry `0x1460` asks whether it is in
/// a state), the camera limits (entry `0x898`), the lean of the body (entry `0x1750`) and the
/// mesh of the entity (entry `0x5f8`; bus `FUN_140cae050`). The entries do nothing, or say no,
/// without a handler, and the server draws nothing, so it has none (Inferred for the limits,
/// which ask only for the local player, and the lean, which goes with the pose blend).
const CTX_DRAWN: [i64; 4] = [0xc8, 0x118, 0x188, 0x198];
/// The ctx's entries that only draw or shake: the controller's rumble (`0xb48`), the word to
/// the `IGameCameraManager` (`0x6f0`), and the start and the stop of an animation of the held
/// item's own mesh (`0x8f8`, `0x900`). The server does nothing for them.
pub(super) const RUMBLE: u64 = 0x1_4488_c440;
pub(super) const CAMERA_STATE: u64 = 0x1_4488_ba70;
pub(super) const ITEM_ANIMATION_STARTS: u64 = 0x1_448a_44d0;
pub(super) const ITEM_ANIMATION_STOPS: u64 = 0x1_448a_be20;
/// The ctx's entry `0x1638` (`FUN_14489c970`): the held item's mesh plays the animation. The
/// script asks it only before it starts the animation, and the server plays none.
pub(super) const ITEM_ANIMATION_PLAYS: u64 = 0x1_4489_c970;

/// The argument after the object a function is called on.
const ASKED: usize = 1;

/// Fills the ctx at `ctx` and the components `component` finds by their cache field.
///
/// # Errors
///
/// Returns [`MachineError`] when an object cannot be written.
pub(super) fn make(
    host: &mut PlayerHost,
    ctx: Address,
    component: impl Fn(i64) -> Result<Address, MachineError>,
) -> Result<(), MachineError> {
    for field in CTX_DRAWN {
        host.fill(ctx.at(field), QWORD, Value::Bits(0))?;
    }
    let mount = component(CACHE_MOUNT)?.at(MOUNT_INTERFACE);
    host.fill(ctx.at(CTX_MOUNT), QWORD, Value::Address(mount))?;
    let status_effects = component(CACHE_STATUS_EFFECTS)?;
    components::make_table(
        host,
        status_effects.at(STATUS_EFFECTS_INTERFACE),
        &[STATUS_EFFECT_STACKS],
    )?;
    let predicted = status_effects.at(PREDICTED_EFFECTS);
    host.fill(predicted, QWORD, Value::Bits(0))?;
    components::make_table(
        host,
        component(CACHE_HOUSING)?.at(HOUSING_INTERFACE),
        &[HOUSING_IN_PLOT],
    )
}

/// The answer to a call of this module; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(function)) = target else {
        return None;
    };
    Some(match function {
        RUMBLE
        | CAMERA_STATE
        | ITEM_ANIMATION_STARTS
        | ITEM_ANIMATION_STOPS
        | ITEM_ANIMATION_PLAYS => Ok(Returned::integer(Value::Bits(0))),
        EMOTE_BARRED => bar_emotes(machine, arguments),
        SET_STEALTH => set_stealth(machine, arguments),
        _ if function == HOUSING_IN_PLOT.1 => Ok(flag(machine.host.buses.in_housing_plot)),
        _ if function == STATUS_EFFECT_STACKS.1 => status_effect_stacks(machine, arguments),
        _ => return None,
    })
}

/// Whether the argument after the object is on.
fn asked_on(arguments: &Arguments) -> Result<bool, MachineError> {
    Ok(arguments.integers[ASKED].bits()? & u128::from(u8::MAX) != 0)
}

/// Runs [`STATUS_EFFECT_STACKS`].
fn status_effect_stacks(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let id = arguments.integers[ASKED].memory()?;
    let id = machine.read(id, DWORD)?.bits()?;
    let held = &machine.host.held_status_effects;
    let stacks = held
        .iter()
        .filter(|effect| u128::from(effect.id) == id)
        .map(|effect| u128::from(effect.stacks))
        .sum();
    Ok(Returned::integer(Value::Bits(stacks)))
}

/// Runs [`EMOTE_BARRED`]: tells the server of the emote it ends.
fn bar_emotes(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let emotes = arguments.integers[0].memory()?;
    let on = asked_on(arguments)?;
    let barred = Value::Bits(u128::from(on));
    machine.write(emotes.at(EMOTES_BLOCKED), BYTE, barred)?;
    let plays = emotes.at(EMOTE_PLAYS);
    if on && machine.read(plays, DWORD)?.bits()? != 0 {
        machine.write(plays, DWORD, Value::Bits(0))?;
        tell(machine, StepAction::Emote(None));
    }
    Ok(Returned::integer(Value::Bits(0)))
}

/// Runs [`SET_STEALTH`]: tells the server of a change.
fn set_stealth(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let on = asked_on(arguments)?;
    let state = &mut machine.host.components.state;
    if state.stealthed != on {
        state.stealthed = on;
        let facet = arguments.integers[0].memory()?.at(FACET);
        let facet = machine.read(facet, QWORD)?.address()?;
        let look = Value::Bits(if on { OWN_LOOK } else { 0 });
        machine.write(facet.at(STEALTH_LOOK), BYTE, look)?;
        tell(machine, StepAction::Stealth(on));
    }
    Ok(Returned::integer(Value::Bits(0)))
}

/// Tells the server of `action`.
fn tell(machine: &mut Machine<'_, PlayerHost>, action: StepAction) {
    components::steps(&mut machine.host).push(StepEvent { step: None, action });
}
