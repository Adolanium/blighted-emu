// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells of a player's script: the aim, the place and the cast, and what the script reads
//! of its `MagicComponent`.
//!
//! A spell with a place is aimed first ([`AIM`]), then the script asks for its place
//! ([`PLACE`]). Both start a raycast ([`SpellPlace::Pending`]): the server casts the ray and
//! answers it with [`set_spell_place`]; the script casts the spell when the ray passed.
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use super::MachineError;
use super::components::{SpellPlace, flag};
use super::extras::{named, tell, truth_of};
use super::machine::{Arguments, Machine, Returned};
use super::player::{PlayerHost, input_record, own_place, vector};
use super::steps::{StepAction, low_dword};
use super::value::Value;

/// The slots of the `MagicComponent`'s table `0x148541ec8` the script calls: the raycast state
/// (ctx `0x10e0` `FUN_14488b9f0`; the same call as `ActionConditionSpellSpawnLocationState`
/// `FUN_142c8aee0`), the spell shown at the aim (ctx `0xf38`), which only tells the client's own
/// screen (`FUN_1435557b0`), how its ray went (ctx `0xf40`, `FUN_146924a60`), which the script
/// reads again (ctx `0x10d8`, `FUN_14488b9c0`; the client code that sets it to 2, the number the
/// script waits for, is Unknown), and whether the
/// aim of a heal runs (ctx `0x6e0` `0x1448a08e0`: the bytes `+0x1d4..0x1e0`; that they are of
/// the client's own screen too is Inferred).
const SPELL_PLACE: (i64, u64) = (0x128, 0x1_4683_0290);
const SHOWN_SPELL: (i64, u64) = (0x118, 0x1_4691_1040);
const SET_SHOWN_RAY: (i64, u64) = (0x148, 0x1_4692_4a60);
const SHOWN_RAY: (i64, u64) = (0x140, 0x1_406d_ae30);
const HEAL_AIM: (i64, u64) = (0x138, 0x1_4692_d250);
pub(super) const METHODS: &[(i64, u64)] =
    &[SPELL_PLACE, SHOWN_SPELL, SET_SHOWN_RAY, SHOWN_RAY, HEAL_AIM];

/// The ctx's entry `0xf28` (`FUN_14488ecf0`): (ctx, spell, targeting slice, heals); the aim of
/// the spell starts: the raycast runs, and the client shows the circle on the ground.
pub(super) const AIM: u64 = 0x1_4488_ecf0;
/// The ctx's entry `0xf30` (`FUN_14488f0f0`): (ctx); the aim ends. The raycast state goes back
/// to [`SpellPlace::None`], but a passed ray stays while the inventory is closed.
pub(super) const AIM_ENDS: u64 = 0x1_4488_f0f0;
/// The ctx's entry `0xf48` (`FUN_14488ea20`): (ctx, spell, camera setting); the raycast for the
/// place of the cast runs. (The client fails it for a camera setting it does not have; the
/// script names only its own.)
pub(super) const PLACE: u64 = 0x1_4488_ea20;
/// The ctx's entry `0xf50` (`FUN_14488c690`): (ctx, spell, takes durability, ...); casts the
/// spell now and pays its whole mana cost, the same call of the `MagicComponent` (its slot
/// `0x108`) as the step `CastSpell`.
pub(super) const CAST: u64 = 0x1_4488_c690;

/// The ctx's entry `0x1450` (`FUN_1448968c0`): (ctx, spell); whether the target the camera is
/// locked on is within the spell's `CastDistance` (row `+0x34`). The distance runs from the
/// camera or, as here with none, from [`EYES_M`] over the feet (`FUN_142c8f870`).
pub(super) const LOCKED_IN_REACH: u64 = 0x1_4489_68c0;
/// The record's place and id of the locked target, no id for none (`FUN_1407f7f20`).
const RECORD_LOCKED_PLACE: i64 = 0x3c0;
const RECORD_LOCKED_ID: i64 = 0x3d0;
const LOCKED_ID_BYTES: u32 = 0x10;
/// The place of the eyes over the feet (`DAT_148133f30`).
const EYES_M: f32 = 1.8;

/// How the ray went, a raycast state, for [`SET_SHOWN_RAY`].
const RAY: usize = 1;
/// The spell argument, a name object, and the durability flag.
const SPELL: usize = 1;
const TAKES_DURABILITY: usize = 2;

/// Answers the raycast the script asked for.
pub fn set_spell_place(host: &mut PlayerHost, place: SpellPlace) {
    host.components.spell_place = place;
}

/// The answer to a call of this module; `None` for any other function.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    Some(match function {
        _ if function == SPELL_PLACE.1 => {
            let place = machine.host.components.spell_place as i32;
            Ok(Returned::integer(Value::Bits(u128::from(
                place.cast_unsigned(),
            ))))
        }
        _ if function == SET_SHOWN_RAY.1 => low_dword(arguments.integers[RAY]).map(|ray| {
            machine.host.components.shown_ray = ray;
            Returned::integer(Value::Bits(0))
        }),
        _ if function == SHOWN_RAY.1 => {
            let ray = machine.host.components.shown_ray;
            Ok(Returned::integer(Value::Bits(u128::from(ray))))
        }
        _ if [SHOWN_SPELL.1, HEAL_AIM.1].contains(&function) => {
            Ok(Returned::integer(Value::Bits(0)))
        }
        AIM => ask_for_ray(machine, arguments, StepAction::AimSpell),
        PLACE => ask_for_ray(machine, arguments, StepAction::PlaceSpell),
        AIM_ENDS => {
            let components = &mut machine.host.components;
            if components.spell_place != SpellPlace::Passed || components.state.windows.loadout {
                components.spell_place = SpellPlace::None;
            }
            Ok(tell(machine, StepAction::AimEnds))
        }
        CAST => cast(machine, arguments),
        LOCKED_IN_REACH => locked_in_reach(machine, arguments).map(flag),
        _ => return None,
    })
}

fn ask_for_ray(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    action: fn(u32) -> StepAction,
) -> Result<Returned, MachineError> {
    let spell = named(machine, arguments.integers[SPELL])?;
    machine.host.components.spell_place = SpellPlace::Pending;
    Ok(tell(machine, action(spell)))
}

fn locked_in_reach(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<bool, MachineError> {
    let spell = named(machine, arguments.integers[SPELL])?;
    let record = input_record(machine, arguments)?;
    let locked = machine.read(record.at(RECORD_LOCKED_ID), LOCKED_ID_BYTES)?;
    if locked.bits()? == 0 {
        return Ok(false);
    }
    let distances = &machine.host.components.tables.cast_distances_m;
    let Some(reach_m) = distances.get(&spell).copied() else {
        return Ok(false);
    };
    let [x, y, z] = own_place(machine, arguments)?;
    let target = vector(machine, record.at(RECORD_LOCKED_PLACE))?;
    let square: f32 = [x, y, z + EYES_M]
        .iter()
        .zip(target)
        .map(|(own, target)| (own - target).powi(2))
        .sum();
    Ok(square <= reach_m * reach_m)
}

fn cast(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let action = StepAction::Cast {
        spell: named(machine, arguments.integers[SPELL])?,
        takes_durability: truth_of(arguments.integers[TAKES_DURABILITY])?,
    };
    Ok(tell(machine, action))
}
