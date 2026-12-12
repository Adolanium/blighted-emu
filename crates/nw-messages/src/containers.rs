// SPDX-License-Identifier: AGPL-3.0-or-later
//! The item holders of a player besides the paperdoll (paperdoll-inventory note, sections 7 and
//! 8): `MB::ContainerComponentReplicatedState` (type 1755; player components 61, the bag, and
//! 76, of unknown use) and `MB::ItemManagementComponentReplicatedState` (type 5437, component 2:
//! the owned items that the loadouts name by key).

use crate::items::{FULL_FORM, FullList, ItemRecord, VERSION_PRESENT};
use crate::list_delta::{
    ReplicatedList, changed_elements, child_change, child_changes, value_change,
};
use crate::slots::{
    SLOT_0, children_mask, read_children, read_slot_0, read_slot_byte, write_children,
};
use crate::wire::{MessageError, Reader, Writer};

/// Type index of `MB::ContainerComponentReplicatedState`.
pub const CONTAINER_TYPE_INDEX: u64 = 1755;
/// Type index of `MB::ItemManagementComponentReplicatedState`.
pub const ITEM_MANAGEMENT_TYPE_INDEX: u64 = 5437;
/// The player component of the bag.
pub const BAG_COMPONENT: u64 = 61;

/// Children of the container's slot 0.
const CONTAINER_CHILDREN: u8 = 5;
/// Most items of a full container list (a fixed array of 500).
const MAX_CONTAINER_ITEMS: usize = 500;
/// Slots of type 5437: the owned items are in slot 1.
const ITEM_MANAGEMENT_SLOTS: u8 = 2;
/// Slot byte bit of slot 1.
const OWNED_SLOT_BIT: u8 = 0b10;
/// Children of type 5437 slot 1.
const OWNED_CHILDREN: u8 = 1;
/// Entries per group of a delta form (one mask byte each).
const DELTA_GROUP: usize = 8;
const CONTAINER_FIELD: &str = "container";
const OWNED_FIELD: &str = "owned items";

/// The container state; `None` is a child that is not sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerState {
    /// Child 0: one item per container slot, empty slots included; a change sends the changed
    /// slots alone (retail newchar 2026-09-18: the bag slot of each equipped item).
    pub items: Option<ReplicatedList<ItemRecord>>,
    /// Child 1: `Item Class`, a set of 64-bit values.
    pub item_classes: Option<Vec<u64>>,
    /// Child 2: `Bonus Max Encumbrance`.
    pub bonus_max_encumbrance: Option<u32>,
    /// Child 3: `Can Transfer items`.
    pub can_transfer: Option<bool>,
    /// Child 4: `Container Was Emptied`.
    pub was_emptied: Option<bool>,
}

impl ContainerState {
    /// The children that changed from `before` (`None`: never sent) to `now` at `version`.
    pub(crate) fn change(before: Option<&Self>, now: &Self, version: u64) -> Self {
        Self {
            items: child_change(
                before.and_then(|before| before.items.as_ref()),
                now.items.as_ref(),
                version,
            ),
            item_classes: value_change(
                before.and_then(|before| before.item_classes.as_ref()),
                now.item_classes.as_ref(),
            ),
            bonus_max_encumbrance: value_change(
                before.and_then(|before| before.bonus_max_encumbrance.as_ref()),
                now.bonus_max_encumbrance.as_ref(),
            ),
            can_transfer: value_change(
                before.and_then(|before| before.can_transfer.as_ref()),
                now.can_transfer.as_ref(),
            ),
            was_emptied: value_change(
                before.and_then(|before| before.was_emptied.as_ref()),
                now.was_emptied.as_ref(),
            ),
        }
    }

    /// The bag's children that changed from `before` (`None`: never sent) to `now` at
    /// `version`, as [`Self::change`] gives them, except that an item in a new slot past the end
    /// of the list goes after an empty record of its index ([`ItemRecord::NEW_SLOT`]). Retail
    /// bag (component 61), 35 of 35 appends in 9 sessions: the changed old slots first, then the
    /// empty record of each new slot, then the item of each new slot, each part in index order;
    /// the first entry carries the version, the others 0 (`gathering_attempt_while_node_is_busy`
    /// 1781818123037 ms, `gathering_S-M-L_orichalcum_nodes` 1781486101924 ms). A fill of an empty
    /// slot inside the list sends no empty record (the starter bag's 5 slots).
    pub(crate) fn bag_change(before: Option<&Self>, now: &Self, version: u64) -> Self {
        let change = Self::change(before, now, version);
        let (Some(before), Some(now_items)) = (before.and_then(Self::full_items), now.full_items())
        else {
            return change;
        };
        if now_items.len() <= before.len() {
            return change;
        }
        let new_slots = (0_u32..).zip(now_items).skip(before.len());
        Self {
            items: child_changes(
                version,
                changed_elements(before, &now_items[..before.len()])
                    .map(|(index, item)| (index, *item))
                    .chain(
                        new_slots
                            .clone()
                            .map(|(index, _)| (index, ItemRecord::NEW_SLOT)),
                    )
                    .chain(new_slots.map(|(index, item)| (index, *item))),
            ),
            ..change
        }
    }

    /// The items of child 0 when it is a full list.
    fn full_items(&self) -> Option<&[ItemRecord]> {
        self.items
            .as_ref()
            .and_then(ReplicatedList::full)
            .map(|list| list.elements.as_slice())
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, sets another slot, or a list is a
    /// delta.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            CONTAINER_FIELD,
            CONTAINER_CHILDREN,
            |reader, child| {
                match child {
                    0 => {
                        let items =
                            ReplicatedList::read(reader, CONTAINER_FIELD, ItemRecord::read)?;
                        let count = match &items {
                            ReplicatedList::Full(list) => list.elements.len(),
                            ReplicatedList::Changes(changes) => changes.len(),
                        };
                        if count > MAX_CONTAINER_ITEMS {
                            return Err(MessageError::CountTooLarge {
                                count: count as u64,
                                limit: MAX_CONTAINER_ITEMS as u64,
                            });
                        }
                        state.items = Some(items);
                    }
                    1 => {
                        let count = reader.wide_prefixed()?;
                        // Each class takes 8 bytes.
                        if count > (reader.remaining() / size_of::<u64>()) as u64 {
                            return Err(MessageError::LengthMismatch {
                                field: CONTAINER_FIELD,
                            });
                        }
                        state.item_classes =
                            Some((0..count).map(|_| reader.u64()).collect::<Result<_, _>>()?);
                    }
                    2 => state.bonus_max_encumbrance = Some(reader.u32()?),
                    3 => state.can_transfer = Some(reader.boolean()?),
                    _ => state.was_emptied = Some(reader.boolean()?),
                }
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path. Without a child, slot 0 is not sent.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when an item does not fit its packed form.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let children = children_mask(&[
            self.items.is_some(),
            self.item_classes.is_some(),
            self.bonus_max_encumbrance.is_some(),
            self.can_transfer.is_some(),
            self.was_emptied.is_some(),
        ]);
        if children == 0 {
            writer.u8(0);
            return Ok(());
        }
        writer.u8(SLOT_0);
        write_children(writer, children, CONTAINER_CHILDREN, |writer, child| {
            match child {
                0 => {
                    if let Some(items) = &self.items {
                        items.write(writer, |writer, item| item.write(writer))?;
                    }
                }
                1 => {
                    if let Some(classes) = &self.item_classes {
                        // A `usize` count fits 64 bits.
                        writer.wide_prefixed(classes.len() as u64);
                        for class in classes {
                            writer.u64(*class);
                        }
                    }
                }
                2 => {
                    self.bonus_max_encumbrance.map(|bonus| writer.u32(bonus));
                }
                3 => {
                    self.can_transfer.map(|can| writer.boolean(can));
                }
                _ => {
                    self.was_emptied.map(|emptied| writer.boolean(emptied));
                }
            }
            Ok(())
        })
    }
}

/// One owned item: its key (named by the loadouts) and the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedItem {
    /// The key.
    pub key: u16,
    /// The item.
    pub item: ItemRecord,
}

/// One change of the owned items: the item of a key set, or the key removed (retail newchar
/// 2026-09-18 at 1792696532378: the chest taken off removed key 0 and the new chest set key 11
/// in one change).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedChange {
    /// The key.
    pub key: u16,
    /// The version; retail sends it on a change's first entry and 0 on the others.
    pub version: u64,
    /// The item; `None` removes the key.
    pub item: Option<ItemRecord>,
}

/// The owned items whole or as changes. The changes of this map name each entry by its key
/// (a big-endian `u16`) where a list's changes name an index, and an entry without its mask
/// bit removes the key (retail newchar 2026-09-18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedItems {
    /// Every owned item.
    Full(FullList<OwnedItem>),
    /// The keys set or removed.
    Changes(Vec<OwnedChange>),
}

impl OwnedItems {
    /// The changes from the owned items `before` (`None`: never sent) to `now` at `version`:
    /// the keys whose item is new or changed, and the keys gone; `None` when nothing changed.
    pub fn change(before: Option<&[OwnedItem]>, now: &[OwnedItem], version: u64) -> Option<Self> {
        let Some(before) = before else {
            return Some(Self::Full(FullList {
                version: Some(version),
                elements: now.to_vec(),
            }));
        };
        let item_of = |items: &[OwnedItem], key: u16| {
            items
                .iter()
                .find(|owned| owned.key == key)
                .map(|owned| owned.item)
        };
        let removed = before
            .iter()
            .filter(|old| item_of(now, old.key).is_none())
            .map(|old| (old.key, None));
        let set = now
            .iter()
            .filter(|new| item_of(before, new.key) != Some(new.item))
            .map(|new| (new.key, Some(new.item)));
        let changes: Vec<OwnedChange> = removed
            .chain(set)
            .enumerate()
            .map(|(position, (key, item))| OwnedChange {
                key,
                version: if position == 0 { version } else { 0 },
                item,
            })
            .collect();
        (!changes.is_empty()).then_some(Self::Changes(changes))
    }

    /// The whole map of a full form; `None` for changes.
    pub const fn full(&self) -> Option<&FullList<OwnedItem>> {
        match self {
            Self::Full(list) => Some(list),
            Self::Changes(_) => None,
        }
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        if Reader::new(reader.rest()).wide_prefixed()? == FULL_FORM {
            return Ok(Self::Full(FullList::read(reader, |reader| {
                Ok(OwnedItem {
                    key: reader.u16()?,
                    item: ItemRecord::read(reader)?,
                })
            })?));
        }
        let count = reader.wide_prefixed()?;
        // Each entry takes at least four bytes.
        if count > reader.remaining() as u64 {
            return Err(MessageError::LengthMismatch { field: OWNED_FIELD });
        }
        // At most the bytes left.
        let mut left = count as usize;
        let mut changes = Vec::with_capacity(left);
        while left > 0 {
            let mask = reader.u8()?;
            let group = left.min(DELTA_GROUP);
            for entry in 0..group {
                let key = reader.u16()?;
                let flag = reader.u8()?;
                if flag != VERSION_PRESENT {
                    return Err(MessageError::Unsized {
                        field: OWNED_FIELD,
                        byte: flag,
                    });
                }
                let version = reader.wide_prefixed()?;
                let item = (mask & 1 << entry != 0)
                    .then(|| ItemRecord::read(reader))
                    .transpose()?;
                changes.push(OwnedChange { key, version, item });
            }
            left -= group;
        }
        Ok(Self::Changes(changes))
    }

    fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        match self {
            Self::Full(list) => list.write(writer, |writer, owned| {
                writer.u16(owned.key);
                owned.item.write(writer)
            }),
            Self::Changes(changes) => {
                // A `usize` count fits 64 bits.
                writer.wide_prefixed(changes.len() as u64);
                for group in changes.chunks(DELTA_GROUP) {
                    let mask = (0_u8..)
                        .zip(group)
                        .filter(|(_, change)| change.item.is_some())
                        .fold(0_u8, |mask, (entry, _)| mask | 1 << entry);
                    writer.u8(mask);
                    for change in group {
                        writer
                            .u16(change.key)
                            .u8(VERSION_PRESENT)
                            .wide_prefixed(change.version);
                        if let Some(item) = &change.item {
                            item.write(writer)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// The item management state: slot 1 child 0, `ownedItems`, when sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemManagementState {
    /// The owned items.
    pub owned: Option<OwnedItems>,
}

impl ItemManagementState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, sets slot 0, or a change of the map
    /// carries no version.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let slots = read_slot_byte(reader, OWNED_FIELD, ITEM_MANAGEMENT_SLOTS)?;
        if slots & !OWNED_SLOT_BIT != 0 {
            return Err(MessageError::Unsized {
                field: OWNED_FIELD,
                byte: slots,
            });
        }
        let mut state = Self::default();
        if slots == OWNED_SLOT_BIT {
            read_children(reader, OWNED_FIELD, OWNED_CHILDREN, |reader, _| {
                state.owned = Some(OwnedItems::read(reader)?);
                Ok(())
            })?;
        }
        Ok(state)
    }

    /// Writes the state for the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when an item does not fit its packed form.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let Some(owned) = &self.owned else {
            writer.u8(0);
            return Ok(());
        };
        writer.u8(OWNED_SLOT_BIT);
        write_children(writer, 1, OWNED_CHILDREN, |writer, _| owned.write(writer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::tests::hex;
    use crate::items::{SYNC_GATHERED, SYNC_LOGIN, SYNC_NEW_SLOT};
    use crate::wire::RAW_ID_LEN;

    /// Retail newchar 2026-09-18 at 1792695867310, the owned items 37 ms after the equip of the
    /// greatsword: key 4 set.
    const RETAIL_KEY_SET: &str = concat!(
        "02010101000401904900013a169be38ac3bc0a084bb312000000000000000083544b8beb8d41509668eb37",
        "262c7422010000000000000000"
    );
    /// The same at 1792696532378: the chest taken off removes key 0, the new chest sets key 11.
    const RETAIL_REMOVE_AND_SET: &str = concat!(
        "02010202000001cdb002000b010000013a169b625edcb7051b4b00000000000000000068d37fe38e2945",
        "489c192307826aa2f1010000000000000000"
    );
    /// The bag at 1792695867310: slot 2 emptied by the same equip.
    const RETAIL_BAG_SLOT_EMPTIED: &str = concat!(
        "01010101020190490000132500d00000000000000000000000000000000000000000000000000000000000",
        "00000000000000000000"
    );
    const CHANGE_VERSION: u64 = 4688;
    const GREATSWORD_INDEX: u32 = 40_263;
    const OLD_CHEST_KEY: u16 = 0;
    const NEW_CHEST_KEY: u16 = 11;
    const GREATSWORD_KEY: u16 = 4;

    fn encode_owned(state: &ItemManagementState) -> Vec<u8> {
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        writer.finish()
    }

    #[test]
    fn the_owned_item_changes_read_and_write_the_retail_bodies() {
        let bytes = hex(RETAIL_KEY_SET);
        let state = ItemManagementState::read(&mut Reader::new(&bytes)).expect("read");
        let Some(OwnedItems::Changes(changes)) = &state.owned else {
            panic!("a change");
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(
            (changes[0].key, changes[0].version),
            (GREATSWORD_KEY, CHANGE_VERSION)
        );
        assert_eq!(
            changes[0].item.map(|item| item.item_index),
            Some(GREATSWORD_INDEX)
        );
        assert_eq!(encode_owned(&state), bytes);
        let bytes = hex(RETAIL_REMOVE_AND_SET);
        let state = ItemManagementState::read(&mut Reader::new(&bytes)).expect("read");
        let Some(OwnedItems::Changes(changes)) = &state.owned else {
            panic!("a change");
        };
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.key, change.item.is_some()))
                .collect::<Vec<_>>(),
            [(OLD_CHEST_KEY, false), (NEW_CHEST_KEY, true)]
        );
        assert_eq!(changes[1].version, 0, "only the first entry carries it");
        assert_eq!(encode_owned(&state), bytes);
    }

    #[test]
    fn an_owned_change_removes_first_then_sets_as_retail() {
        let bytes = hex(RETAIL_REMOVE_AND_SET);
        let Some(OwnedItems::Changes(changes)) =
            ItemManagementState::read(&mut Reader::new(&bytes))
                .expect("read")
                .owned
        else {
            panic!("a change");
        };
        let new_chest = changes[1].item.expect("set");
        let old_chest = ItemRecord {
            item_index: GREATSWORD_INDEX,
            ..new_chest
        };
        let before = [OwnedItem {
            key: OLD_CHEST_KEY,
            item: old_chest,
        }];
        let now = [OwnedItem {
            key: NEW_CHEST_KEY,
            item: new_chest,
        }];
        let version = changes[0].version;
        let change = OwnedItems::change(Some(&before), &now, version);
        assert_eq!(change, Some(OwnedItems::Changes(changes)));
        assert_eq!(OwnedItems::change(Some(&now), &now, version), None);
        assert!(matches!(
            OwnedItems::change(None, &now, version),
            Some(OwnedItems::Full(_))
        ));
    }

    /// Retail `gathering_attempt_while_node_is_busy` at 1781818123037, the bag 38 ms after a
    /// node gather's end (3746) at 1781818122999: the list held 60 items, the empty record of
    /// new slot 60 carries the version, then the gathered stack in slot 60 with version 0.
    const RETAIL_GATHER_INTO_NEW_SLOT: &str = concat!(
        "010102033c019d3800013a1688b0000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000003c0100000b820fec8ab75b00cabea600000000000000000000184c1e3926c04f5bbea4",
        "beb35e6edb0c000000000000000000"
    );
    /// The list version of that change.
    const GATHER_VERSION: u64 = 3613;
    /// The items of the bag list before that gather: slot 60 is past its end.
    const BAG_ITEMS_BEFORE_GATHER: u16 = 60;
    /// The gathered stack of that change: its quantity, item index, counter and instance id.
    const GATHERED_QUANTITY: u32 = 12;
    const GATHERED_ITEM_INDEX: u32 = 2971;
    const GATHERED_COUNTER: u32 = 1_365_962;
    const GATHERED_INSTANCE: [u8; RAW_ID_LEN] = [
        0x18, 0x4c, 0x1e, 0x39, 0x26, 0xc0, 0x4f, 0x5b, 0xbe, 0xa4, 0xbe, 0xb3, 0x5e, 0x6e, 0xdb,
        0x0c,
    ];
    /// The quantity and first item index of the made-up stacks that fill a test bag.
    const TEST_STACK_QUANTITY: u32 = 1;
    const FIRST_TEST_ITEM_INDEX: u32 = 100;

    /// A bag of `count` made-up stacks, one per slot.
    fn test_stacks(count: u16) -> Vec<ItemRecord> {
        (0..count)
            .map(|slot| ItemRecord {
                quantity: TEST_STACK_QUANTITY,
                sync_reason: SYNC_LOGIN,
                container_slot: Some(slot),
                item_index: FIRST_TEST_ITEM_INDEX + u32::from(slot),
                ..ItemRecord::EMPTY_SLOT
            })
            .collect()
    }

    /// The bag state that holds `items` in a full list.
    fn bag_of(items: Vec<ItemRecord>) -> ContainerState {
        ContainerState {
            items: Some(ReplicatedList::Full(FullList::first(items))),
            ..ContainerState::default()
        }
    }

    /// The index, sync reason and version of each item change of `state`.
    fn item_changes(state: &ContainerState) -> Vec<(u32, u8, u64)> {
        let Some(ReplicatedList::Changes(changes)) = &state.items else {
            panic!("item changes: {state:?}");
        };
        changes
            .iter()
            .map(|change| (change.index, change.value.sync_reason, change.version))
            .collect()
    }

    #[test]
    fn a_bag_append_sends_an_empty_reason_17_record_before_the_new_stack() {
        let gathered = ItemRecord {
            quantity: GATHERED_QUANTITY,
            sync_reason: SYNC_GATHERED,
            container_slot: Some(BAG_ITEMS_BEFORE_GATHER),
            item_index: GATHERED_ITEM_INDEX,
            counter: GATHERED_COUNTER,
            instance: GATHERED_INSTANCE,
            ..ItemRecord::EMPTY_SLOT
        };
        let before = bag_of(test_stacks(BAG_ITEMS_BEFORE_GATHER));
        let mut now_items = test_stacks(BAG_ITEMS_BEFORE_GATHER);
        now_items.push(gathered);
        let change = ContainerState::bag_change(Some(&before), &bag_of(now_items), GATHER_VERSION);
        let mut writer = Writer::new();
        change.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), hex(RETAIL_GATHER_INTO_NEW_SLOT));
    }

    #[test]
    fn two_bag_appends_send_both_empty_records_then_both_stacks() {
        // Retail `gathering_S-M-L_orichalcum_nodes` 1781486101924: old slot 151 grew, new slots
        // 155 and 156 got a stack each.
        const ITEMS_BEFORE: u16 = 155;
        const GROWN_SLOT: u16 = 151;
        const NEW_STACKS: u16 = 2;
        let before = test_stacks(ITEMS_BEFORE);
        let mut now = test_stacks(ITEMS_BEFORE + NEW_STACKS);
        let grown = &mut now[usize::from(GROWN_SLOT)];
        grown.quantity += TEST_STACK_QUANTITY;
        grown.sync_reason = SYNC_GATHERED;
        for stack in now.iter_mut().skip(usize::from(ITEMS_BEFORE)) {
            stack.sync_reason = SYNC_GATHERED;
        }
        let change =
            ContainerState::bag_change(Some(&bag_of(before.clone())), &bag_of(now), GATHER_VERSION);
        let (first_new, second_new) = (u32::from(ITEMS_BEFORE), u32::from(ITEMS_BEFORE) + 1);
        assert_eq!(
            item_changes(&change),
            [
                (u32::from(GROWN_SLOT), SYNC_GATHERED, GATHER_VERSION),
                (first_new, SYNC_NEW_SLOT, 0),
                (second_new, SYNC_NEW_SLOT, 0),
                (first_new, SYNC_GATHERED, 0),
                (second_new, SYNC_GATHERED, 0),
            ]
        );
        let Some(ReplicatedList::Changes(changes)) = &change.items else {
            panic!("item changes");
        };
        assert_eq!(changes[1].value, ItemRecord::NEW_SLOT);
        assert_eq!(
            ContainerState::bag_change(Some(&bag_of(before.clone())), &bag_of(before), 1).items,
            None,
            "no change, no record"
        );
    }

    #[test]
    fn a_bag_fill_of_an_empty_slot_sends_no_empty_record() {
        // Retail starter bag of 5 slots: slots 0 to 4 filled with no empty record.
        const SLOTS: u16 = 5;
        const FILLED_SLOT: u16 = 2;
        let mut before = test_stacks(SLOTS);
        before[usize::from(FILLED_SLOT)] = ItemRecord::EMPTY_SLOT;
        let mut now = test_stacks(SLOTS);
        now[usize::from(FILLED_SLOT)].sync_reason = SYNC_GATHERED;
        let change =
            ContainerState::bag_change(Some(&bag_of(before)), &bag_of(now), GATHER_VERSION);
        assert_eq!(
            item_changes(&change),
            [(u32::from(FILLED_SLOT), SYNC_GATHERED, GATHER_VERSION)]
        );
    }

    #[test]
    fn a_bag_change_reads_and_writes_the_retail_body() {
        let bytes = hex(RETAIL_BAG_SLOT_EMPTIED);
        let state = ContainerState::read(&mut Reader::new(&bytes)).expect("read");
        let Some(ReplicatedList::Changes(changes)) = &state.items else {
            panic!("a change");
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(
            (changes[0].index, changes[0].version, changes[0].value),
            (2, CHANGE_VERSION, ItemRecord::EMPTY_SLOT)
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), bytes);
    }
}
