// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the script asks of the items a player wears, past their classes, answered from the
//! server's items.
//!
//! The client's functions behind these answers read its item tables, its console variables and
//! its other components; the machine's table leaves them out ([`super::HOST_FUNCTIONS`]) or
//! never had them.
//!
//! **Observed** (build 25810808) unless an item says otherwise.

use super::MachineError;
use super::components::consumable_left_s;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::{PlayerHost, STACK_HOLD, slot_argument};
use super::steps::low_dword;
use super::value::{Address, Code, DWORD, QWORD, Value};

/// `FUN_142542600`: (out, hold); the hold's item as a `Weapon`
/// (`{6936C818-0292-A815-1863-8AD0E5421E4B}`, `FUN_14254d0a0`) and its holder, or no item. The
/// ctx's cooldown test `0x11c0` (`FUN_144897120`) asks it.
pub(super) const WEAPON_OF_HOLD: u64 = 0x1_4254_2600;
/// Where a hold has the holder of its count.
const HOLD_HOLDER: i64 = QWORD as i64;
/// The ctx's entry `0xbb0` (`FUN_14489ebd0`): (ctx, slot alias); whether the item in
/// the alias's slot (the paperdoll's entry `0x118`) is a `Weapon`, the same class test.
pub(super) const ALIAS_IS_WEAPON: u64 = 0x1_4489_ebd0;
/// The ctx's entry `0x1368` (`FUN_144898560`): (ctx, slot alias); whether the player meets
/// the needs of the weapon in the alias's slot (`Weapon` `m_isRequirementsMet`, which `FUN_1436815b0` sets from the
/// player's attributes); false for a slot that is none of [`WEAPON_SLOTS`]. No weapon of the build
/// needs any attribute (`WeaponItemDefinitions`), so each one's needs are met.
pub(super) const WEAPON_NEEDS_MET: u64 = 0x1_4489_8560;
/// The bits of the weapon slots (`FUN_145c6be70`).
const WEAPON_SLOTS: u32 = 0x3f20_0200;
/// `FUN_145c68500`: (item); whether the item may be in the hand: its item row's test, and not
/// broken where the broken test is on (the ctx's entry `0x1430`, the same read as
/// `ActionConditionIfItemInSlotEquippable`, `FUN_142c35dd0`).
pub(super) const ITEM_EQUIPPABLE: u64 = 0x1_45c6_8500;
/// The paperdoll's entries `0x200` to `0x218`: (paperdoll, slot); false for an empty slot. The
/// ctx's entry `0x1398` (`FUN_14488e8f0`) asks the first, and each other one it is told to.
/// `FUN_145c054d0`: the item may be used now, every test of its row held.
const USABLE: u64 = 0x1_4679_ed00;
/// `FUN_145c60620`: not in combat, or the item's consumable row has no `DisableUseInCombat`.
const USABLE_IN_COMBAT: u64 = 0x1_4684_f550;
/// `FUN_145c60790`: the third flag of the consumable row, `IsMountConsumable`, is clear, or the
/// player's mount allows it.
const USABLE_FOR_MOUNT: u64 = 0x1_4684_f6b0;
/// `FUN_145c606e0`: the row's `RequiredInactiveLootLimitId` is not active.
const USABLE_FOR_LOOT_LIMIT: u64 = 0x1_4684_f600;
/// The entry `0x150` of the paperdoll's client facet (table `0x14853b750`): its flag `+0x464`,
/// which the client sets while its own gear change keeps the server's state back
/// (`FUN_1468ab810`) and clears after (`FUN_1468aab20`). The ctx's entry `0x1438`
/// (`FUN_14489f1d0`) asks it. The server's gear has no change of the client's own, so it is
/// clear (Inferred).
pub(super) const KEEPS_OLD_STATE: (i64, u64) = (0x150, 0x1_4684_e680);

/// The ctx's entry `0x11d0` (`FUN_144896f40`): (ctx, slot, seconds by xmm2, how): how the
/// cooldown the consumable in the slot has left compares with the seconds
/// (`CooldownTimersComponent`, [`consumable_left_s`]); true for a slot with no
/// consumable (the item's entry `0x3a0`), false for a slot that is none of [`QUICK_SLOTS`].
pub(super) const CONSUMABLE_COOLDOWN: u64 = 0x1_4489_6f40;
const QUICK_SLOTS: std::ops::RangeInclusive<u32> = 0xe..=0x13;
const COOLDOWN_SECONDS: usize = 2;
const COOLDOWN_COMPARE: usize = 3;
/// The width of an equal cooldown, s (`0x147f41070`).
const COOLDOWN_EQUAL_S: f32 = f32::EPSILON;

/// `PaperdollComponent::FindFirstGatheringTool` (the paperdoll interface's entry `0x328`,
/// `FUN_1467e9870`): (interface, address of a gathering type's name CRC); the slot of the first
/// worn tool, by slot, that is not broken and gathers the type (`FUN_146988ff0`), or
/// [`NO_SLOT`]. The ctx's entry `0xe48` (`FUN_1448956b0`) asks it.
const FIRST_GATHERING_TOOL: u64 = 0x1_467e_9870;
/// The slot number of no slot.
const NO_SLOT: u32 = 0x33;

/// The paperdoll interface's entry `0x28` (`FUN_14682f9d0`): (interface, slot); the item stack
/// of the slot: its hold is at `+0x8`, its count at `+0x1c`. The ctx's entry `0xe50`
/// (`FUN_14489c650`) asks it for the gathering tool.
const SLOT_STACK: u64 = 0x1_4682_f9d0;

/// The weapon's entry `0x358` (`FUN_14368db50`): the `AmmoType` of its row, 64 bits. The ctx's
/// entry `0xbc0` (`FUN_14489de20`) asks whether the active weapon is thrown.
pub(super) const AMMO_TYPE: (i64, u64) = (0x358, 0x1_4368_db50);

/// The weapon's entries `0x98` (`FUN_1436920d0`) and `0xa0` (`FUN_143692c40`): the addresses of
/// the tag lists of its row (`MannequinTag` and `OffHandMannequinTag`). The first is the
/// program's list `0x149f30c38`, which nothing fills, for an item the player may not have in
/// the hand. The ctx's mana cost (`FUN_144894680`) reads the second for the off-hand aliases.
pub(super) const TAGS: (i64, u64) = (0x98, 0x1_4369_20d0);
pub(super) const OFF_HAND_TAGS: (i64, u64) = (0xa0, 0x1_4369_2c40);
/// A tag list is its first and end address; a tag is a string of [`TAG_BYTES`] bytes: the
/// address of its text, its length and its capacity (more than 15, so the text is outside). Each
/// also has the allocator's name, which a copy of the list takes over (`FUN_140299220`); the name
/// is for the client's memory reports, so the server gives none.
const LIST_END: i64 = 0x8;
const LIST_ALLOCATOR: i64 = 0x18;
const TAG_BYTES: i64 = 0x28;
const TAG_LENGTH: i64 = 0x10;
const TAG_CAPACITY: i64 = 0x18;
const TAG_ALLOCATOR: i64 = 0x20;
const NO_NAME: Value = Value::Bits(0);
const OUTSIDE_CAPACITY: usize = 0x1f;

/// Which use tests of the client an item passes now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ItemUse {
    /// Every test: the player may use it.
    pub now: bool,
    /// The combat test.
    pub combat: bool,
    /// The mount test.
    pub mount: bool,
    /// The loot limit test.
    pub loot_limit: bool,
}

/// What a weapon shoots (the client enum `AmmoType`, registered by `FUN_14363d1a0`; the slot of
/// the first two is in `FUN_145c33570`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum AmmoType {
    /// Nothing.
    #[default]
    None = 0,
    /// Cartridges (`Shot`).
    Shot = 1,
    /// Arrows (`Arrow`).
    Arrow = 2,
    /// Itself (`Thrown`).
    Thrown = 3,
}

impl AmmoType {
    /// The type of the client's name `name`, in any case; `None` for a name the enum does not
    /// have.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        [
            ("None", Self::None),
            ("Shot", Self::Shot),
            ("Arrow", Self::Arrow),
            ("Thrown", Self::Thrown),
        ]
        .into_iter()
        .find_map(|(own, ammo)| own.eq_ignore_ascii_case(name).then_some(ammo))
    }
}

/// What the script asks of a worn item, past its classes. The default is an empty slot's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemFacts {
    /// It is a weapon (the client's class `Weapon`).
    pub weapon: bool,
    /// The player may have it in the hand.
    pub equippable: bool,
    /// The use tests it passes.
    pub usable: ItemUse,
    /// The tags of its row's `MannequinTag`.
    pub tags: Vec<String>,
    /// The tags of its row's `OffHandMannequinTag`.
    pub off_hand_tags: Vec<String>,
    /// The name CRCs of the gathering types of a tool that is not broken.
    pub gathers: Vec<u32>,
    /// What it shoots.
    pub ammo: AmmoType,
    /// The lowercase CRC-32 of its `ConsumableID`, for a consumable.
    pub consumable: Option<u32>,
}

/// The answer to a call of a function above; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(function)) = target else {
        return None;
    };
    let test: fn(ItemUse) -> bool = match function {
        _ if function == KEEPS_OLD_STATE.1 => return Some(Ok(truth(false))),
        WEAPON_OF_HOLD => return Some(weapon_of_hold(machine, arguments)),
        ALIAS_IS_WEAPON => return Some(alias_is_weapon(machine, arguments)),
        WEAPON_NEEDS_MET => return Some(weapon_needs_met(machine, arguments)),
        ITEM_EQUIPPABLE => {
            let equippable = arguments.integers[0]
                .address()
                .and_then(|item| machine.host.facts_of(item))
                .map(|facts| truth(facts.equippable));
            return Some(equippable);
        }
        _ if function == TAGS.1 || function == OFF_HAND_TAGS.1 => {
            return Some(tag_list(machine, arguments, function == OFF_HAND_TAGS.1));
        }
        CONSUMABLE_COOLDOWN => return Some(consumable_cooldown(machine, arguments)),
        FIRST_GATHERING_TOOL => return Some(first_gathering_tool(machine, arguments)),
        SLOT_STACK => {
            let hold = slot_argument(arguments).map(|slot| machine.host.hold_of(slot));
            return Some(hold.map(|hold| Returned::integer(Value::Address(hold.at(-STACK_HOLD)))));
        }
        _ if function == AMMO_TYPE.1 => {
            let ammo = arguments.integers[0]
                .address()
                .and_then(|item| machine.host.facts_of(item))
                .map(|facts| Returned::integer(Value::Bits(facts.ammo as u128)));
            return Some(ammo);
        }
        USABLE => |usable| usable.now,
        USABLE_IN_COMBAT => |usable| usable.combat,
        USABLE_FOR_MOUNT => |usable| usable.mount,
        USABLE_FOR_LOOT_LIMIT => |usable| usable.loot_limit,
        _ => return None,
    };
    Some(slot_argument(arguments).map(|slot| {
        let facts = u32::try_from(slot)
            .ok()
            .and_then(|slot| machine.host.item_facts.get(&slot));
        truth(facts.is_some_and(|facts| test(facts.usable)))
    }))
}

/// Runs [`CONSUMABLE_COOLDOWN`].
fn consumable_cooldown(
    machine: &Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let slot = low_dword(arguments.integers[1])?;
    if !QUICK_SLOTS.contains(&slot) {
        return Ok(truth(false));
    }
    let host = &machine.host;
    let Some(consumable) = host.item_facts.get(&slot).and_then(|item| item.consumable) else {
        return Ok(truth(true));
    };
    let past_s =
        consumable_left_s(host, consumable) - arguments.floats[COOLDOWN_SECONDS].float()?;
    Ok(truth(
        match low_dword(arguments.integers[COOLDOWN_COMPARE])? {
            0 => past_s.abs() <= COOLDOWN_EQUAL_S,
            1 => past_s < -COOLDOWN_EQUAL_S,
            2 => past_s < COOLDOWN_EQUAL_S,
            3 => past_s > COOLDOWN_EQUAL_S,
            4 => past_s > -COOLDOWN_EQUAL_S,
            _ => true,
        },
    ))
}

/// Runs [`WEAPON_OF_HOLD`].
fn weapon_of_hold(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [out, hold, ..] = arguments.integers;
    let (out, hold) = (out.memory()?, hold.address()?);
    let item = machine.read(hold, QWORD)?;
    let holder = machine.read(hold.at(HOLD_HOLDER), QWORD)?;
    let (item, holder) = if is_weapon(&machine.host, item)? {
        (item, holder)
    } else {
        (Value::Bits(0), Value::Bits(0))
    };
    machine.write(out, QWORD, item)?;
    machine.write(out.at(HOLD_HOLDER), QWORD, holder)?;
    Ok(Returned::integer(Value::Address(out)))
}

/// Whether `item` (an address, or 0 for none) is a `Weapon`.
fn is_weapon(host: &PlayerHost, item: Value) -> Result<bool, MachineError> {
    match item {
        Value::Address(at) => Ok(host.facts_of(at)?.weapon),
        _ => Ok(false),
    }
}

/// The slot of the slot alias that a ctx entry with `arguments` got: (ctx, alias). The entry
/// hands it to the paperdoll as it came.
fn asked_slot(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<i32, MachineError> {
    let (paperdoll, alias) = super::hands::asked(machine, arguments)?;
    let slot = super::hands::slot_of(machine, paperdoll, super::hands::SLOT_OF_ALIAS, alias)?;
    Ok(slot.cast_signed())
}

/// Whether the item in `slot` is a `Weapon`.
fn slot_has_weapon(machine: &mut Machine<'_, PlayerHost>, slot: i32) -> Result<bool, MachineError> {
    let item = machine.read(machine.host.hold_of(slot), QWORD)?;
    is_weapon(&machine.host, item)
}

/// Runs [`ALIAS_IS_WEAPON`].
fn alias_is_weapon(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let slot = asked_slot(machine, arguments)?;
    slot_has_weapon(machine, slot).map(truth)
}

/// Runs [`WEAPON_NEEDS_MET`].
fn weapon_needs_met(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let slot = asked_slot(machine, arguments)?;
    let in_weapon_slot = 1u32
        .checked_shl(slot.cast_unsigned())
        .is_some_and(|bit| WEAPON_SLOTS & bit != 0);
    Ok(truth(in_weapon_slot && slot_has_weapon(machine, slot)?))
}

/// Runs [`TAGS`] or [`OFF_HAND_TAGS`]. The host keeps each list it made for the next call.
fn tag_list(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    off_hand: bool,
) -> Result<Returned, MachineError> {
    let host = &mut machine.host;
    let facts = host.facts_of(arguments.integers[0].address()?)?;
    let tags = if off_hand {
        facts.off_hand_tags.clone()
    } else if facts.equippable {
        facts.tags.clone()
    } else {
        Vec::new()
    };
    if let Some(list) = host.tag_lists.get(&tags) {
        return Ok(Returned::integer(Value::Address(*list)));
    }
    let list = host.object();
    let mut at = host.object();
    host.fill(list, QWORD, Value::Address(at))?;
    for tag in &tags {
        fill_string(host, at, tag)?;
        host.fill(at.at(TAG_ALLOCATOR), QWORD, NO_NAME)?;
        at = at.at(TAG_BYTES);
    }
    host.fill(list.at(LIST_END), QWORD, Value::Address(at))?;
    host.fill(list.at(LIST_ALLOCATOR), QWORD, NO_NAME)?;
    host.tag_lists.insert(tags, list);
    Ok(Returned::integer(Value::Address(list)))
}

/// Fills the client string at `at` with `text`.
pub(super) fn fill_string(
    host: &mut PlayerHost,
    at: Address,
    text: &str,
) -> Result<(), MachineError> {
    let characters = host.text(text)?;
    host.fill(at, QWORD, characters)?;
    for (field, number) in [
        (TAG_LENGTH, text.len()),
        (TAG_CAPACITY, text.len().max(OUTSIDE_CAPACITY)),
    ] {
        host.fill(at.at(field), QWORD, Value::Bits(number as u128))?;
    }
    Ok(())
}

/// Runs [`FIRST_GATHERING_TOOL`].
fn first_gathering_tool(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let asked = machine
        .read(arguments.integers[1].memory()?, DWORD)?
        .bits()?;
    let slot = machine
        .host
        .item_facts
        .iter()
        .find(|(_, facts)| {
            let mut gathers = facts.gathers.iter();
            gathers.any(|gathers| u128::from(*gathers) == asked)
        })
        .map_or(NO_SLOT, |(slot, _)| *slot);
    Ok(Returned::integer(Value::Bits(u128::from(slot))))
}

/// A true or false answer.
fn truth(holds: bool) -> Returned {
    Returned::integer(Value::Bits(u128::from(holds)))
}
