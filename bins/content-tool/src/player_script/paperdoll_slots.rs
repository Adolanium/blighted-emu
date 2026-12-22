// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slot data of the player's paperdoll ([`PlayerScript::paperdoll_slots`]), from the game
//! paks: the paperdoll component of the player slice names its slot database by an asset, and
//! the database's file holds the data of each slot.
//!
//! **Observed** (build 25810808): the paperdoll component's type id is `{BA93B9FF-...}`
//! (`FUN_141049100`, which the component's reflection `FUN_14661ce40` names
//! `PaperdollComponent`); the slot database's is `{DA5A104D-...}` (`FUN_146948d40`, the type of
//! `PaperdollSlotDatabase`, `FUN_14661d600`, whose asset handler names the extension
//! `paperdolldb`, `FUN_146769380`), and the component's constructor keeps the asset's data at
//! the paperdoll's `+0x25b0` (`FUN_1469272f0` checks this type); a slot's is `{550A9BEB-...}`
//! (`FUN_14694a040`, `SlotData`, `FUN_1468f6390`, which names its fields).
//!
//! [`PlayerScript::paperdoll_slots`]: nw_content::player_script::PlayerScript::paperdoll_slots

use nw_content::ability_instances::PLAYER_SLICE;
use nw_content::player_script::PaperdollSlot;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::asset;

use super::PlayerScriptError;
use crate::player_attacks::stream_root;
use crate::source::GameSource;

/// The type ids, as the streams store them.
const PAPERDOLL_COMPONENT: [u8; TYPE_ID_LEN] = [
    0xba, 0x93, 0xb9, 0xff, 0x7a, 0x7e, 0x40, 0x28, 0x88, 0x9e, 0x12, 0xd4, 0x18, 0xa1, 0x1c, 0x71,
];
const SLOT_DATABASE: [u8; TYPE_ID_LEN] = [
    0xda, 0x5a, 0x10, 0x4d, 0x82, 0xe3, 0x49, 0x0e, 0x8c, 0x13, 0x13, 0x5a, 0x56, 0x07, 0xbb, 0xbc,
];
const SLOT_DATA: [u8; TYPE_ID_LEN] = [
    0x55, 0x0a, 0x9b, 0xeb, 0x8f, 0xaf, 0x4c, 0x36, 0x81, 0xaf, 0xd2, 0x3a, 0x7f, 0x79, 0x6f, 0xd9,
];
const TYPE_ID_LEN: usize = 16;
/// The bytes of an asset's value that hold the asset's type: after the asset's id, before the
/// length of its hint and the hint ([`asset`]).
const ASSET_TYPE: std::ops::Range<usize> = 32..48;
/// The fields of a slot's data.
const SLOT_TYPE: &str = "Slot Type";
const CAN_BE_SHEATHED: &str = "Can Be Sheathed";
const CAN_BE_ACTIVE: &str = "Can Be Active";
const COUNTS_TOWARD_EQUIP_LOAD: &str = "Counts Toward Equip Load";
const COUNTS_TOWARD_EQUIP_LOAD_WHEN_UNSHEATHED: &str = "Counts Toward Equip Load When Unsheathed";

/// The slot data of the slot database the player slice's paperdoll component names, in file
/// order.
///
/// # Errors
///
/// Returns [`PlayerScriptError::PaperdollSlots`] when the slice, the component, its asset, the
/// database or a field of a slot is missing or bad.
pub(super) fn paperdoll_slots(
    source: &GameSource,
) -> Result<Vec<PaperdollSlot>, PlayerScriptError> {
    let slice = root_of(source, PLAYER_SLICE)?;
    let components: Vec<&Element> = slice
        .children
        .iter()
        .flat_map(descendants)
        .filter(|element| element.type_id == PAPERDOLL_COMPONENT)
        .collect();
    let [component] = components.as_slice() else {
        return Err(PlayerScriptError::PaperdollSlots(
            "the player slice has not one paperdoll component",
        ));
    };
    let databases: Vec<&Element> = component
        .children
        .iter()
        .filter(|field| field.value.get(ASSET_TYPE) == Some(SLOT_DATABASE.as_slice()))
        .collect();
    let [database] = databases.as_slice() else {
        return Err(PlayerScriptError::PaperdollSlots(
            "the paperdoll component has not one slot database",
        ));
    };
    let path = asset(Some(database))
        .ok()
        .flatten()
        .ok_or(PlayerScriptError::PaperdollSlots(
            "the slot database's asset has no path",
        ))?
        .path;
    let root = root_of(source, &path)?;
    if root.type_id != SLOT_DATABASE {
        return Err(PlayerScriptError::PaperdollSlots(
            "the slot database's file is of another type",
        ));
    }
    let slots: Vec<PaperdollSlot> = root
        .children
        .iter()
        .flat_map(|list| &list.children)
        .filter(|element| element.type_id == SLOT_DATA)
        .map(slot_of)
        .collect::<Result<_, _>>()?;
    if slots.is_empty() {
        return Err(PlayerScriptError::PaperdollSlots(
            "the slot database holds no slot",
        ));
    }
    Ok(slots)
}

/// The stream root of the pak entry `path`.
fn root_of(source: &GameSource, path: &str) -> Result<Element, PlayerScriptError> {
    let mut root = None;
    source.for_each_entry(
        |entry| entry == path,
        |_, bytes| {
            root = stream_root(&bytes);
            Ok::<(), PlayerScriptError>(())
        },
    )?;
    root.ok_or(PlayerScriptError::PaperdollSlots(
        "a file of the paperdoll's slot data does not read",
    ))
}

/// `element` and every element under it.
fn descendants(element: &Element) -> Box<dyn Iterator<Item = &Element> + '_> {
    Box::new(std::iter::once(element).chain(element.children.iter().flat_map(descendants)))
}

/// The data of slot `element`.
fn slot_of(element: &Element) -> Result<PaperdollSlot, PlayerScriptError> {
    let field = |name: &str| {
        element
            .child(lowercase_crc32(name))
            .ok_or(PlayerScriptError::PaperdollSlots(
                "a slot has not all its fields",
            ))
    };
    let flag = |name: &str| {
        field(name)?
            .as_bool()
            .map_err(|_| PlayerScriptError::PaperdollSlots("a slot's flag is no flag"))
    };
    Ok(PaperdollSlot {
        slot: field(SLOT_TYPE)?
            .as_u32()
            .map_err(|_| PlayerScriptError::PaperdollSlots("a slot's type is no number"))?,
        can_be_sheathed: flag(CAN_BE_SHEATHED)?,
        can_be_active: flag(CAN_BE_ACTIVE)?,
        counts_toward_equip_load: flag(COUNTS_TOWARD_EQUIP_LOAD)?,
        counts_toward_equip_load_when_unsheathed: flag(COUNTS_TOWARD_EQUIP_LOAD_WHEN_UNSHEATHED)?,
    })
}
