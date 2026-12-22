// SPDX-License-Identifier: AGPL-3.0-or-later
//! The hand changes of the script: which weapon slot is active, and which is sheathed. The
//! client's code tells the change to its own meshes, sounds and predictions too; the server has
//! none of them, so it changes the paperdoll's maps ([`super::player::hand_maps`]) by the
//! client's rules.
//!
//! **Observed** (build 25810808, code of the named functions) unless an item says otherwise.

use super::MachineError;
use super::components::is_set;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::{
    PAPERDOLL_ACTIVE, PAPERDOLL_ATTACHED, PAPERDOLL_INTERFACE, PAPERDOLL_SHEATHED_MAP, PlayerHost,
    slot_argument,
};
use super::steps::low_dword;
use super::value::{Address, BYTE, Code, DWORD, QWORD, Value};
use nw_content::player_script::PaperdollSlot;

/// The ctx's entry `0x880` (`FUN_1448a90c0`): (ctx, slot alias, sheathed, tells the server,
/// 5th: attaches); sheathes the item of the alias's slot, or takes it in the hand, with the
/// paperdoll interface's entry `0xa8` (`FUN_14692eed0`).
pub(super) const SHEATHE: u64 = 0x1_448a_90c0;
/// The 5th argument's place on the stack.
const ATTACHES_ON_STACK: usize = 0;
const ATTACHES_ARGUMENT: u8 = 5;
/// The ctx's entry `0x878` (`FUN_1448a4bb0`): (ctx, slot, active); makes the slot the active
/// one of its alias (the paperdoll's entries `0x160` and `0x150`, `0x146835bc0` and
/// `FUN_146923ce0`), or not active (its entry `0x230`, `0x14692d1b0`).
pub(super) const SET_ACTIVE: u64 = 0x1_448a_4bb0;

/// The paperdoll's entry `0x248` (`FUN_1467741e0`): (paperdoll, slot, attached); whether the slot's
/// item hangs on the body. The ctx's entry `0xf68` (`FUN_14488c590`) asks it for an alias.
const ATTACH: u64 = 0x1_4677_41e0;

/// The paperdoll's entries `0x1e8` (`FUN_146926860`) and `0x1f8` (`FUN_1467a4ad0`): (paperdoll,
/// slot); the slot is the one the player uses an item from, or is it no more. The ctx's entry
/// `0x8c0` (`0x1448a6be0`) calls them. The rest of both is for the client's screen
/// (`Hud.LocalPlayer.Equipment.SetConsumeSlot`, `CancelConsumeSlot`).
pub(super) const CONSUME_SLOT_SET: u64 = 0x1_4692_6860;
pub(super) const CONSUME_SLOT_CLEARED: u64 = 0x1_467a_4ad0;
/// Where the paperdoll keeps that slot, and the number of no slot.
pub(super) const CONSUME_SLOT: i64 = 0x2670;
pub(super) const NO_CONSUME_SLOT: u128 = 0x33;

/// Where the paperdoll keeps whether a tool is out, and the slots of the weapons it took out of
/// the hands ([`NO_WEAPON`] for a hand whose weapon was sheathed). The client keeps the slots
/// and a byte each for "sheathed".
pub(super) const TOOL_IS_OUT: i64 = PAPERDOLL_INTERFACE + 0x291a;
const WEAPONS_BEFORE_TOOL: [i64; 2] = [PAPERDOLL_INTERFACE + 0x290c, PAPERDOLL_INTERFACE + 0x2910];
const NO_WEAPON: u32 = 0x33;
const LAST_WEAPON_SLOT: u32 = 0x31;
/// The slot of the tool in the hands.
const TOOL_SLOT: u32 = 0x9;

/// The ctx's `PaperdollComponent`.
const CTX_PAPERDOLL: i64 = 0x60;
/// The paperdoll's entry `0x118`: the slot of a slot alias.
const SLOT_OF_ALIAS: i64 = 0x118;
/// The interface's entry `0x78`: the slot an alias holds now.
const ACTIVE_SLOT_OF_ALIAS: i64 = 0x78;

/// The slot aliases of the main hand's options and of the off hand's, with the slots of each:
/// one slot of an alias is active, and one is out of its sheath.
const HAND_ALIASES: [(u32, [u32; 3]); 2] = [(0x34, [0x18, 0x19, 0x1a]), (0x37, [0x1b, 0x1c, 0x1d])];
/// The aliases of the other slots the script makes active (`0x146835bc0`): slot 9, slot `0x2d`
/// and any other.
const OTHER_ALIASES: [(u32, u32); 2] = [(0x9, 0x3a), (0x2d, 0x3b)];
const ANY_ALIAS: u32 = 0x3c;
/// The slots whose bit in the active map follows the active slot (`FUN_145c6be70` and slot
/// `0x2d`).
const ACTIVE_MAP_SLOTS: [u32; 9] = [0x9, 0x15, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x2d];

/// The answer to a call of a function above; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let done = match target {
        Target::Code(Code::Function(SHEATHE)) => sheathe_alias(machine, arguments),
        Target::Code(Code::Function(SET_ACTIVE)) => set_active(machine, arguments),
        Target::Code(Code::Function(ATTACH)) => attach_slot(machine, arguments),
        Target::Code(Code::Function(CONSUME_SLOT_SET)) => {
            consume_slot(arguments).and_then(|(at, slot)| machine.write(at, DWORD, slot))
        }
        Target::Code(Code::Function(CONSUME_SLOT_CLEARED)) => {
            clear_consume_slot(machine, arguments)
        }
        _ => return None,
    };
    Some(done.map(|()| Returned::integer(Value::Bits(0))))
}

/// Where the paperdoll of a call keeps its [`CONSUME_SLOT`], and the slot the call names.
fn consume_slot(arguments: &Arguments) -> Result<(Address, Value), MachineError> {
    let slot = slot_argument(arguments)?;
    let at = arguments.integers[0].address()?.at(CONSUME_SLOT);
    Ok((at, Value::Bits(u128::from(slot.cast_unsigned()))))
}

/// The slot the call names is the consume slot no more, if it was.
fn clear_consume_slot(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    let (at, slot) = consume_slot(arguments)?;
    if machine.read(at, DWORD)? == slot {
        machine.write(at, DWORD, Value::Bits(NO_CONSUME_SLOT))?;
    }
    Ok(())
}

/// The slot an entry of the object at `object` (the paperdoll or its interface) gives for
/// `asked`.
fn slot_of(
    machine: &mut Machine<'_, PlayerHost>,
    object: Address,
    entry: i64,
    asked: u32,
) -> Result<u32, MachineError> {
    let table = machine.read(object, QWORD)?.address()?;
    let asked = Value::Bits(u128::from(asked));
    let slot = machine.call(
        Target::Slot { table, slot: entry },
        &Arguments::integers(&[Value::Address(object), asked]),
    )?;
    Ok((slot.integer.bits()? & u128::from(u32::MAX)) as u32)
}

/// The paperdoll of the ctx a function is called for, and its second argument.
fn asked(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(Address, u32), MachineError> {
    let ctx = arguments.integers[0].address()?;
    let paperdoll = machine.read(ctx.at(CTX_PAPERDOLL), QWORD)?.address()?;
    Ok((paperdoll, slot_argument(arguments)?.cast_unsigned()))
}

/// The slot's data in the player's slot database.
fn slot_data(machine: &Machine<'_, PlayerHost>, slot: u32) -> Option<PaperdollSlot> {
    let slots = &machine.script().paperdoll_slots;
    slots.iter().find(|data| data.slot == slot).copied()
}

/// Whether bit `slot` of the slot map at `map` is set.
fn bit(
    machine: &mut Machine<'_, PlayerHost>,
    map: Address,
    slot: u32,
) -> Result<bool, MachineError> {
    Ok(machine.read(map, QWORD)?.bits()? >> slot & 1 == 1)
}

/// Sets bit `slot` of the slot map at `map` to `on`.
fn set_bit(
    machine: &mut Machine<'_, PlayerHost>,
    map: Address,
    slot: u32,
    on: bool,
) -> Result<(), MachineError> {
    let bits = machine.read(map, QWORD)?.bits()? & !(1 << slot) | u128::from(on) << slot;
    machine.write(map, QWORD, Value::Bits(bits))
}

/// Runs [`SHEATHE`].
fn sheathe_alias(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    const SHEATHED: usize = 2;
    let (paperdoll, alias) = asked(machine, arguments)?;
    let on = is_set(arguments.integers[SHEATHED])?;
    let attaches = is_set(
        *arguments
            .stack
            .get(ATTACHES_ON_STACK)
            .ok_or(MachineError::NoArgument(ATTACHES_ARGUMENT))?,
    )?;
    let slot = slot_of(machine, paperdoll, SLOT_OF_ALIAS, alias)?;
    sheathe(machine, paperdoll, slot, on, attaches)?;
    if on {
        return Ok(());
    }
    // The other options of the hand go in their sheaths (`FUN_14692edd0`).
    let others = HAND_ALIASES
        .into_iter()
        .filter(|(_, slots)| slots.contains(&slot))
        .flat_map(|(_, slots)| slots)
        .filter(|other| *other != slot);
    for other in others {
        sheathe(machine, paperdoll, other, true, true)?;
    }
    Ok(())
}

/// Whether slot `slot` has an item that may be in the hand.
fn equippable(machine: &Machine<'_, PlayerHost>, slot: u32) -> bool {
    let facts = machine.host.item_facts.get(&slot);
    facts.is_some_and(|item| item.equippable)
}

/// Runs [`ATTACH`].
fn attach_slot(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    const ATTACHED: usize = 2;
    let paperdoll = arguments.integers[0].address()?;
    let slot = slot_argument(arguments)?.cast_unsigned();
    let on = is_set(arguments.integers[ATTACHED])?;
    attach(machine, paperdoll, slot, on)
}

/// Sets whether the item of slot `slot` hangs on the body, when it may be in the hand.
fn attach(
    machine: &mut Machine<'_, PlayerHost>,
    paperdoll: Address,
    slot: u32,
    on: bool,
) -> Result<(), MachineError> {
    if equippable(machine, slot) {
        set_bit(machine, paperdoll.at(PAPERDOLL_ATTACHED), slot, on)?;
    }
    Ok(())
}

/// Sheathes slot `slot` or takes its item in the hand (`FUN_14692eed0`), when the slot can be
/// sheathed; an item that may not be in the hand stays in its sheath.
fn sheathe(
    machine: &mut Machine<'_, PlayerHost>,
    paperdoll: Address,
    slot: u32,
    on: bool,
    attaches: bool,
) -> Result<(), MachineError> {
    if !slot_data(machine, slot).is_some_and(|data| data.can_be_sheathed)
        || (!on && !equippable(machine, slot))
    {
        return Ok(());
    }
    let sheathed = paperdoll.at(PAPERDOLL_SHEATHED_MAP);
    let attached = paperdoll.at(PAPERDOLL_ATTACHED);
    let changes = bit(machine, sheathed, slot)? != on || bit(machine, attached, slot)? == on;
    if attaches && changes {
        attach(machine, paperdoll, slot, !on)?;
    }
    set_bit(machine, sheathed, slot, on)
}

/// Runs [`SET_ACTIVE`].
fn set_active(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    const ACTIVE: usize = 2;
    let (paperdoll, slot) = asked(machine, arguments)?;
    if !is_set(arguments.integers[ACTIVE])? {
        return set_active_bit(machine, paperdoll, slot, false);
    }
    let alias = HAND_ALIASES
        .into_iter()
        .find_map(|(alias, slots)| slots.contains(&slot).then_some(alias))
        .or_else(|| {
            let other = OTHER_ALIASES.into_iter().find(|(other, _)| *other == slot);
            other.map(|(_, alias)| alias)
        })
        .unwrap_or(ANY_ALIAS);
    let interface = paperdoll.at(PAPERDOLL_INTERFACE);
    let before = slot_of(machine, interface, ACTIVE_SLOT_OF_ALIAS, alias)?;
    if before == slot {
        return Ok(());
    }
    for (slot, on) in [(before, false), (slot, true)] {
        if ACTIVE_MAP_SLOTS.contains(&slot) {
            set_active_bit(machine, paperdoll, slot, on)?;
        }
    }
    Ok(())
}

/// The weapons in the hands go in their sheaths, for the tool in [`TOOL_SLOT`] (the paperdoll
/// interface's entry `0x318`, `FUN_1467e5bd0`). The tool's own move to its slot is the
/// server's.
pub(super) fn tool_out(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    let paperdoll = paperdoll_of(machine, arguments)?;
    if is_set(machine.read(paperdoll.at(TOOL_IS_OUT), BYTE)?)? {
        return Ok(());
    }
    let interface = paperdoll.at(PAPERDOLL_INTERFACE);
    for ((alias, _), kept) in HAND_ALIASES.into_iter().zip(WEAPONS_BEFORE_TOOL) {
        let slot = slot_of(machine, interface, ACTIVE_SLOT_OF_ALIAS, alias)?;
        let sheathed =
            slot > LAST_WEAPON_SLOT || bit(machine, paperdoll.at(PAPERDOLL_SHEATHED_MAP), slot)?;
        let kept_slot = if sheathed { NO_WEAPON } else { slot };
        machine.write(
            paperdoll.at(kept),
            DWORD,
            Value::Bits(u128::from(kept_slot)),
        )?;
        if !sheathed {
            sheathe(machine, paperdoll, slot, true, false)?;
        }
    }
    sheathe(machine, paperdoll, TOOL_SLOT, false, false)?;
    machine.write(paperdoll.at(TOOL_IS_OUT), BYTE, Value::Bits(1))
}

/// The tool goes away, and the weapons that were in the hands before it come back (the
/// paperdoll interface's entry `0x320`, `FUN_14694e0e0`). With no tool out nothing changes.
pub(super) fn tool_away(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<(), MachineError> {
    let paperdoll = paperdoll_of(machine, arguments)?;
    if !is_set(machine.read(paperdoll.at(TOOL_IS_OUT), BYTE)?)? {
        return Ok(());
    }
    machine.write(paperdoll.at(TOOL_IS_OUT), BYTE, Value::Bits(0))?;
    sheathe(machine, paperdoll, TOOL_SLOT, true, false)?;
    for kept in WEAPONS_BEFORE_TOOL {
        let slot = low_dword(machine.read(paperdoll.at(kept), DWORD)?)?;
        if slot != NO_WEAPON {
            sheathe(machine, paperdoll, slot, false, false)?;
        }
    }
    Ok(())
}

/// The paperdoll of the ctx a call names.
fn paperdoll_of(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Address, MachineError> {
    let ctx = arguments.integers[0].address()?;
    machine.read(ctx.at(CTX_PAPERDOLL), QWORD)?.address()
}

/// Sets whether `slot` is active, when it can be (`0x14692d1b0`).
fn set_active_bit(
    machine: &mut Machine<'_, PlayerHost>,
    paperdoll: Address,
    slot: u32,
    on: bool,
) -> Result<(), MachineError> {
    if slot_data(machine, slot).is_some_and(|data| data.can_be_active) {
        set_bit(machine, paperdoll.at(PAPERDOLL_ACTIVE), slot, on)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "local-data"))]
pub(super) mod local_data_tests {
    use super::super::components::local_data_tests::call;
    use super::super::layers::local_data_tests::player;
    use super::super::player::local_data_tests::{MAIN_HAND_1, gear};
    use super::super::{HandMaps, PlayerObjects, hand_maps, set_gear};
    use super::*;
    use nw_messages::SlotBits;

    const CTX_SHEATHE: i64 = 0x880;
    const CTX_SET_ACTIVE: i64 = 0x878;
    const MAIN_HAND: u32 = 0x34;
    const MAIN_HAND_2: u32 = 0x19;
    const NO_SUCH_ITEM: u32 = 0x1a;

    /// The maps after the ctx entry `entry` with the slot or the alias `asked` and `on`.
    fn change(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        entry: i64,
        asked: u32,
        on: bool,
    ) -> HandMaps {
        const ON: Value = Value::Bits(1);
        let asked = (1, Value::Bits(u128::from(asked)));
        let on = (2, Value::Bits(u128::from(on)));
        call(
            machine,
            objects.ctx,
            entry,
            &[asked, on, (3, ON), (4, ON)],
            &[],
        );
        hand_maps(machine, objects).unwrap()
    }

    pub(in crate::slayer_script) fn has(map: SlotBits, slot: u32) -> bool {
        map.0[(slot / u8::BITS) as usize] >> (slot % u8::BITS) & 1 == 1
    }

    /// An instrument sends the weapon to its sheath, and the weapon comes back after it.
    #[test]
    fn an_instrument_takes_the_weapon_out_of_the_hand_for_a_time() {
        const CTX_MUSIC: i64 = 0x16d8;
        const OUT: u128 = 2;
        const AWAY: u128 = 4;
        let (mut machine, objects) = player();
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_1)).unwrap();
        change(&mut machine, &objects, CTX_SHEATHE, MAIN_HAND, false);
        let mut sheathed_after = |step| {
            let step = (1, Value::Bits(step));
            call(&mut machine, objects.ctx, CTX_MUSIC, &[step], &[]);
            has(
                hand_maps(&mut machine, &objects).unwrap().sheathed,
                MAIN_HAND_1,
            )
        };
        assert!(!sheathed_after(AWAY));
        assert!(sheathed_after(OUT));
        assert!(sheathed_after(OUT));
        assert!(!sheathed_after(AWAY));
    }

    /// The script sheathes the weapon in the hand and draws it again; only the drawn option of
    /// the hand is out of its sheath.
    #[test]
    fn the_script_sheathes_and_draws_the_weapon() {
        let (mut machine, objects) = player();
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_1)).unwrap();
        let put_away = change(&mut machine, &objects, CTX_SHEATHE, MAIN_HAND, true);
        assert!(has(put_away.sheathed, MAIN_HAND_1));
        assert!(has(put_away.active, MAIN_HAND_1));
        let drawn = change(&mut machine, &objects, CTX_SHEATHE, MAIN_HAND, false);
        assert!(!has(drawn.sheathed, MAIN_HAND_1));
        assert!(has(drawn.sheathed, MAIN_HAND_2));
    }

    /// The script makes the other weapon the hand's active one, and an empty slot stays in its
    /// sheath.
    #[test]
    fn the_script_changes_the_active_weapon() {
        let (mut machine, objects) = player();
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_1)).unwrap();
        let changed = change(&mut machine, &objects, CTX_SET_ACTIVE, MAIN_HAND_2, true);
        assert!(!has(changed.active, MAIN_HAND_1));
        assert!(has(changed.active, MAIN_HAND_2));
        change(&mut machine, &objects, CTX_SET_ACTIVE, NO_SUCH_ITEM, true);
        let after = change(&mut machine, &objects, CTX_SHEATHE, MAIN_HAND, false);
        assert!(has(after.sheathed, NO_SUCH_ITEM));
    }
}
