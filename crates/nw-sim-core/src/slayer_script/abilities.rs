// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a player's script asks of its abilities and their cooldowns: an ability starts or ends,
//! a cooldown starts, is ready again or is paid with a free use.
//!
//! The script's ctx entries `0xf88` (`FUN_1448a0bb0`, start), `0xf90` (`FUN_1448926c0`, end) and
//! `0xfd0` (`FUN_1448a5fe0`, cooldown) run on the machine and end in slots of the player's
//! `AbilityComponent` handler and `CooldownTimersComponent`. [`make`] gives those tables the
//! slots and [`answer`] answers them: each change becomes an event of the record
//! ([`super::steps::take_steps`]).
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use super::MachineError;
use super::components::{self, cooldown_length, start_cooldown};
use super::machine::{Arguments, Machine, Returned};
use super::player::{PlayerHost, PlayerObjects};
use super::steps::{StepAction, StepEvent, low_dword};
use super::value::{Code, DWORD, QWORD, Value};

/// The ctx's `AbilityComponent` handler (table `0x14853df18`, [`super::buses`]).
const CTX_ABILITIES: i64 = 0x80;
/// How many free uses of the ability are taken (the count at `+0x10` of its entry in the list
/// at `+0x370`; ctx `0x11c8` `FUN_144899550` compares it).
const FREE_USES_TAKEN: (i64, u64) = (0x40, 0x1_4682_5e70);
/// Whether the ability has a free use that pays its cooldown: an effect on it with
/// `+0x8d8` uses (one more than the used ones) that the player's weapon has.
const FREE_USE_LEFT: (i64, u64) = (0x50, 0x1_4684_1110);
/// Takes a free use of the ability.
const FREE_USE_TAKEN: (i64, u64) = (0x58, 0x1_4696_1ef0);
/// Counts the free uses of the ability from 0 again.
const FREE_USES_BACK: (i64, u64) = (0x60, 0x1_467a_6660);
/// The share the player's effects add to the ability's cooldown, a float. The server's own
/// ability ledger times its cooldowns, so the script gets none.
const COOLDOWN_SHARE: (i64, u64) = (0x70, 0x1_467f_4b70);
/// Whether an ability that holds its condition while its spell lives (`IceMagic_IcePylon` alone,
/// by `EnableHoldConditionIfTrackedSpellExistsOfType`) has one
/// ([`super::buses::PlayerAbilities::tracked_spell_lives`]). The client asks it behind
/// [`HOLD_CONDITIONS`].
const TRACKED_SPELL_LIVES: (i64, u64) = (0x2f0, 0x1_4684_d570);
const HOLD_CONDITIONS: &str = "javelin.enable-hold-conditions-for-abilities";
/// The ability starts, and ends.
const ABILITY_STARTS: (i64, u64) = (0x150, 0x1_468a_26d0);
const ABILITY_ENDS: (i64, u64) = (0x158, 0x1_467e_6fd0);

/// The ctx's `CooldownTimersComponent` (table `0x148540418`).
const CTX_COOLDOWNS: i64 = 0xa0;
/// (component, key's ability, ability, any weapon, out): whether the ability on that key has a
/// cooldown row, and its seconds.
const COOLDOWN_LENGTH: (i64, u64) = (0x110, 0x1_467f_4eb0);
/// (component, key's ability, ability, any weapon): the ability is ready.
const COOLDOWN_READY: (i64, u64) = (0x118, 0x1_4692_4e30);
/// (component, key's ability, ability, any weapon, start, length): the cooldown runs from the
/// start for the length, both µs at the addresses given; the length -1 has no end (a loaded
/// shot, whose cooldown starts as it is fired).
const COOLDOWN_STARTS: (i64, u64) = (0x120, 0x1_4692_4c20);

/// The `CameraLockComponent` (ALC component cache `+0xf00`, field `0x10`), which the start and
/// the end of an ability tell which camera the ability wants (`FUN_142ca04b0`,
/// `FUN_142ca0870`): the component's reference to its entity (the entity, the name, the name's
/// holds, the id) and its client facet. The server has no camera, so there is no facet and the
/// client's code tells nobody.
const ALC_CAMERA_LOCK: i64 = components::ALC_COMPONENTS + 0x10;
const CAMERA_LOCK_NONE: [i64; 4] = [0x40, 0x48, 0x50, 0x80];
const CAMERA_LOCK_ENTITY_ID: i64 = 0x58;
const NO_ENTITY: u128 = 0xffff_ffff;

/// The arguments of these calls.
const ABILITY: usize = 1;
const COOLDOWN_ABILITY: usize = 2;
const COOLDOWN_ANY_WEAPON: usize = 3;
const COOLDOWN_LENGTH_OUT: usize = 0;
const COOLDOWN_START_AT: usize = 0;
const COOLDOWN_LENGTH_AT: usize = 1;
/// The length of a cooldown with no end.
const NO_END: u64 = u64::MAX;

/// Gives the player's ability handler and its cooldown component the slots of this module, and
/// leaves its camera lock without a client facet. Then connects the parts of
/// [`super::facets`] to the player's ALC.
///
/// # Errors
///
/// Returns [`MachineError`] when a table cannot be read or filled.
pub(super) fn make(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
) -> Result<(), MachineError> {
    for (field, methods) in [
        (
            CTX_ABILITIES,
            &[
                FREE_USES_TAKEN,
                FREE_USE_LEFT,
                FREE_USE_TAKEN,
                FREE_USES_BACK,
                COOLDOWN_SHARE,
                TRACKED_SPELL_LIVES,
                ABILITY_STARTS,
                ABILITY_ENDS,
            ][..],
        ),
        (
            CTX_COOLDOWNS,
            &[COOLDOWN_LENGTH, COOLDOWN_READY, COOLDOWN_STARTS][..],
        ),
    ] {
        let component = machine.read(objects.ctx.at(field), QWORD)?.address()?;
        let table = machine.read(component, QWORD)?.address()?;
        for (slot, method) in methods {
            machine
                .host
                .fill(table.at(*slot), QWORD, Value::Code(Code::Function(*method)))?;
        }
    }
    let camera_lock = machine
        .read(objects.alc.at(ALC_CAMERA_LOCK), QWORD)?
        .address()?;
    for field in CAMERA_LOCK_NONE {
        machine
            .host
            .fill(camera_lock.at(field), QWORD, Value::Bits(0))?;
    }
    machine.host.fill(
        camera_lock.at(CAMERA_LOCK_ENTITY_ID),
        QWORD,
        Value::Bits(NO_ENTITY),
    )?;
    super::facets::connect(machine, objects)
}

/// The answer to a call of this module; `None` for any other function.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let answered = match function {
        _ if function == FREE_USES_TAKEN.1 => low_dword(arguments.integers[ABILITY]).map(|id| {
            let taken = components::free_uses_taken(&machine.host, id);
            Returned::integer(Value::Bits(u128::from(taken)))
        }),
        _ if function == FREE_USE_LEFT.1 => free_use_left(machine, arguments),
        _ if function == FREE_USE_TAKEN.1 => ask(machine, arguments, StepAction::TakeFreeUse),
        _ if function == FREE_USES_BACK.1 => ask(machine, arguments, StepAction::FreeUsesBack),
        _ if function == COOLDOWN_SHARE.1 => Ok(components::float(0.0)),
        _ if function == TRACKED_SPELL_LIVES.1 => {
            let lives = machine.host.buses.abilities.tracked_spell_lives;
            let holds = machine.host.switch(HOLD_CONDITIONS);
            holds.map(|holds| components::flag(holds && lives))
        }
        _ if function == ABILITY_STARTS.1 => ask(machine, arguments, StepAction::AbilityStarts),
        _ if function == ABILITY_ENDS.1 => ask(machine, arguments, StepAction::AbilityEnds),
        _ if function == COOLDOWN_LENGTH.1 => length(machine, arguments),
        _ if function == COOLDOWN_READY.1 => ready(machine, arguments),
        _ if function == COOLDOWN_STARTS.1 => starts(machine, arguments),
        _ => return None,
    };
    Some(answered)
}

/// Adds the event `action` makes of the ability asked for.
fn ask(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    action: fn(u32) -> StepAction,
) -> Result<Returned, MachineError> {
    let ability = low_dword(arguments.integers[ABILITY])?;
    push(machine, action(ability));
    Ok(Returned::integer(Value::Bits(0)))
}

fn push(machine: &mut Machine<'_, PlayerHost>, action: StepAction) {
    components::steps(&mut machine.host).push(StepEvent { step: None, action });
}

fn free_use_left(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let ability = low_dword(arguments.integers[ABILITY])?;
    Ok(components::flag(components::has_free_use(
        &machine.host,
        ability,
    )))
}

/// The key's ability, the ability and whether any weapon counts, of a cooldown call.
fn cooldown_call(arguments: &Arguments) -> Result<(u32, u32, bool), MachineError> {
    Ok((
        low_dword(arguments.integers[ABILITY])?,
        low_dword(arguments.integers[COOLDOWN_ABILITY])?,
        components::is_set(arguments.integers[COOLDOWN_ANY_WEAPON])?,
    ))
}

/// The argument `number` of a call that is on the stack.
pub(super) fn stacked(arguments: &Arguments, number: usize) -> Result<Value, MachineError> {
    arguments
        .stack
        .get(number)
        .copied()
        .ok_or(MachineError::Size(QWORD))
}

fn length(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let (key_ability, ability, any_weapon) = cooldown_call(arguments)?;
    let length_s = cooldown_length(&machine.host, key_ability, ability, any_weapon);
    if let Some(length_s) = length_s {
        let out = stacked(arguments, COOLDOWN_LENGTH_OUT)?.memory()?;
        machine.write(out, DWORD, Value::of_float(length_s))?;
    }
    Ok(components::flag(length_s.is_some()))
}

fn ready(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let (key_ability, ability, any_weapon) = cooldown_call(arguments)?;
    if start_cooldown(&mut machine.host, (key_ability, ability, any_weapon), None) {
        push(machine, StepAction::CooldownReady(ability));
    }
    Ok(Returned::integer(Value::Bits(0)))
}

fn starts(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let (key_ability, ability, any_weapon) = cooldown_call(arguments)?;
    let mut time_at = |number| {
        let at = stacked(arguments, number)?.memory()?;
        let value = machine.read(at, QWORD)?;
        u64::try_from(value.bits()?).map_err(|_| MachineError::NotBits(value))
    };
    let start_us = time_at(COOLDOWN_START_AT)?;
    let length_us = time_at(COOLDOWN_LENGTH_AT)?;
    let endless = length_us == NO_END;
    let end_us = if endless {
        NO_END
    } else {
        start_us.saturating_add(length_us)
    };
    let started = start_cooldown(
        &mut machine.host,
        (key_ability, ability, any_weapon),
        Some(end_us),
    );
    if started {
        push(machine, StepAction::Cooldown { ability, endless });
    }
    Ok(components::flag(started))
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use super::super::components::local_data_tests::{call, draw_sword, name_of};
    use super::super::components::{ComponentTables, MappedAbility, PlayerCooldowns};
    use super::super::layers::local_data_tests::player;
    use super::super::steps::take_steps;
    use super::super::value::Address;
    use super::*;
    use std::sync::Arc;

    const CTX_ABILITY_STARTS: i64 = 0xf88;
    const CTX_ABILITY_ENDS: i64 = 0xf90;
    const CTX_COOLDOWN_STARTS: i64 = 0xfd0;
    const ACTIVE_MAIN_HAND: u128 = 0x32;
    const ABILITY_ID: u32 = 0x1234;
    const LENGTH_S: f32 = 20.0;

    /// The arguments of the ctx's cooldown entry, from its first after the slot.
    #[derive(Clone, Copy, Default)]
    struct Asked {
        pays_with_free_use: bool,
        endless: bool,
        ready: bool,
    }

    fn ready_player(free_uses: Vec<u32>) -> (Machine<'static, PlayerHost>, PlayerObjects) {
        let (mut machine, objects) = player();
        make(&mut machine, &objects).unwrap();
        draw_sword(&mut machine, &objects);
        let tables = ComponentTables {
            cooldowns_s: [(ABILITY_ID, LENGTH_S)].into(),
            ..ComponentTables::default()
        };
        components::set_tables(&mut machine.host, Arc::new(tables));
        let cooldowns = PlayerCooldowns {
            mapped: vec![MappedAbility {
                ability: ABILITY_ID,
                key: 0,
                in_hand: true,
            }],
            free_uses,
            ..PlayerCooldowns::default()
        };
        components::set_cooldowns(&mut machine.host, cooldowns);
        (machine, objects)
    }

    fn cooldown(
        machine: &mut Machine<'static, PlayerHost>,
        ctx: Address,
        asked: Asked,
    ) -> Vec<StepAction> {
        const ANY_WEAPON: (usize, Value) = (4, Value::Bits(1));
        let name = name_of(machine, ABILITY_ID);
        let bit = |on: bool| Value::Bits(u128::from(on));
        let arguments = [
            (1, name),
            (2, Value::Bits(ACTIVE_MAIN_HAND)),
            (3, bit(asked.pays_with_free_use)),
            ANY_WEAPON,
            (5, bit(asked.endless)),
            (6, bit(asked.ready)),
        ];
        call(machine, ctx, CTX_COOLDOWN_STARTS, &arguments, &[]);
        actions(machine)
    }

    fn actions(machine: &mut Machine<'static, PlayerHost>) -> Vec<StepAction> {
        take_steps(&mut machine.host)
            .into_iter()
            .map(|event| event.action)
            .collect()
    }

    /// The script starts and ends an ability by its id.
    #[test]
    fn the_script_starts_and_ends_an_ability() {
        let (mut machine, objects) = ready_player(Vec::new());
        let name = name_of(&mut machine, ABILITY_ID);
        for slot in [CTX_ABILITY_STARTS, CTX_ABILITY_ENDS] {
            call(&mut machine, objects.ctx, slot, &[(1, name)], &[]);
        }
        assert_eq!(
            actions(&mut machine),
            [
                StepAction::AbilityStarts(ABILITY_ID),
                StepAction::AbilityEnds(ABILITY_ID)
            ]
        );
    }

    /// A cooldown starts with its row's length, or with no end for a loaded shot, and a reset
    /// makes the ability ready.
    #[test]
    fn the_script_starts_and_resets_a_cooldown() {
        let (mut machine, objects) = ready_player(Vec::new());
        let started = |endless| {
            [
                StepAction::FreeUsesBack(ABILITY_ID),
                StepAction::Cooldown {
                    ability: ABILITY_ID,
                    endless,
                },
            ]
        };
        let ctx = objects.ctx;
        assert_eq!(
            cooldown(&mut machine, ctx, Asked::default()),
            started(false)
        );
        let endless = Asked {
            endless: true,
            ..Asked::default()
        };
        assert_eq!(cooldown(&mut machine, ctx, endless), started(true)[1..]);
        let ready = Asked {
            ready: true,
            ..Asked::default()
        };
        assert_eq!(
            cooldown(&mut machine, ctx, ready),
            [StepAction::CooldownReady(ABILITY_ID)]
        );
    }

    /// An ability holds its condition while the spell it tracks lives (the ctx's entry `0x1108`
    /// `FUN_144898790`).
    #[test]
    fn an_ability_holds_its_condition_while_its_spell_lives() {
        const CTX_HOLDS_CONDITION: i64 = 0x1108;
        let (mut machine, objects) = ready_player(Vec::new());
        let name = name_of(&mut machine, ABILITY_ID);
        for lives in [false, true] {
            machine.host.buses.abilities.tracked_spell_lives = lives;
            let ctx = objects.ctx;
            let holds = call(&mut machine, ctx, CTX_HOLDS_CONDITION, &[(1, name)], &[]);
            assert_eq!(holds.integer, components::flag(lives).integer);
        }
    }

    /// A free use pays the cooldown when the call lets it, and no cooldown starts.
    #[test]
    fn a_free_use_pays_a_cooldown() {
        let (mut machine, objects) = ready_player(vec![ABILITY_ID]);
        let free = Asked {
            pays_with_free_use: true,
            ..Asked::default()
        };
        assert_eq!(
            cooldown(&mut machine, objects.ctx, free),
            [StepAction::TakeFreeUse(ABILITY_ID)]
        );
    }
}
