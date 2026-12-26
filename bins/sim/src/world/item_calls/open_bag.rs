// SPDX-License-Identifier: AGPL-3.0-or-later
//! Items that go into and out of the player's own open bag of dropped items, as with a storage
//! chest. Observed (retail capture `Drop_Item_Lootbag`): a piece of gear went between the bag and
//! paperdoll slot 7 (34.74 s, 40.06 s), and a stack of 100 went in (2801, 48.24 s) and came out
//! as a stack with a new instance id (53.96 s).

use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_messages::wire::RAW_ID_LEN;

use super::{Gear, ItemReason, ItemRefusal, MovedStack, Player, SimWorld, valued_kit_items};

impl SimWorld {
    /// the bag of its dropped items that player `number` (`entity`) has open, while it lies
    pub(super) fn open_own_bag(&self, entity: Entity, number: u64) -> Option<[u8; RAW_ID_LEN]> {
        self.world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref()?.open_bag())
            .filter(|bag| self.bags.takeable(bag, number).is_some())
    }

    /// Player `number` (`entity`) puts `quantity` (0: all) of its bag stack `instance` into its
    /// open bag `bag` of dropped items.
    pub(super) fn give_to_open_bag(
        &mut self,
        (entity, number): (Entity, u64),
        bag: [u8; RAW_ID_LEN],
        (instance, quantity): ([u8; RAW_ID_LEN], u32),
    ) {
        self.fill_open_bag((entity, number), bag, "deposit into the open bag", |gear| {
            let bag_slot = gear
                .bag_stacks()
                .into_iter()
                .find(|(_, _, held, _)| *held == instance)
                .map(|(bag_slot, ..)| bag_slot)
                .ok_or(ItemRefusal::NoSuchItem)?;
            gear.take_moved(bag_slot, (instance, quantity), ItemReason::Drop)
        });
    }

    /// Player `number` (`entity`) takes the item `instance` that it wears in paperdoll slot
    /// `slot_id` off into its open bag `bag` of dropped items.
    pub(super) fn unequip_to_open_bag(
        &mut self,
        (entity, number): (Entity, u64),
        bag: [u8; RAW_ID_LEN],
        (slot_id, instance): (u32, [u8; RAW_ID_LEN]),
    ) {
        let time_ns = crate::world::unix_ns(self.server_ms);
        self.fill_open_bag((entity, number), bag, "unequip into the open bag", |gear| {
            if gear.worn_instance(slot_id) != Some(instance) {
                return Err(ItemRefusal::NoSuchItem);
            }
            gear.drop_worn((slot_id, 0), time_ns, ItemReason::Drop)
        });
    }

    /// Player `number` (`entity`) wears `quantity` of the stack `instance` of its open bag `bag`
    /// of dropped items in paperdoll slot `slot_id`; the item worn there goes into that bag.
    pub(super) fn equip_from_open_bag(
        &mut self,
        (entity, number): (Entity, u64),
        bag: [u8; RAW_ID_LEN],
        (slot_id, instance, quantity): (u32, [u8; RAW_ID_LEN], u32),
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        let Some(left) = self.bags.takeable(&bag, number) else {
            return;
        };
        let worn = self.with_gear(entity, |gear, _| {
            let index = gear
                .dropped_index(instance)
                .ok_or(ItemRefusal::NoSuchItem)?;
            let (item_id, held) = left.items.get(index).ok_or(ItemRefusal::NoSuchItem)?;
            let item = content.kits.item(item_id).ok_or(ItemRefusal::NoSuchItem)?;
            let quantity = quantity.clamp(1, *held);
            let values = left.values.get(index).and_then(Option::as_ref);
            gear.equip_dropped(&content.kits, slot_id, (item, quantity, values))
                .map(|off| (index, quantity, off))
        });
        match worn {
            Some(Ok((index, quantity, off))) => {
                // the item taken off goes in first, so that the bag never stands empty
                if let Some(off) = off {
                    self.bags.put_in(&bag, number, off);
                }
                self.bags.take_part(&bag, number, index, quantity, now_ms);
                self.show_open_bag(entity, number, bag);
            }
            Some(Err(refusal)) => tracing::debug!(?refusal, "equip from the open bag refused"),
            None => {}
        }
    }

    /// The stack that `give` takes from the gear of player `number` (`entity`) goes into its open
    /// bag `bag`, which shows it; a refusal is logged as `what`.
    fn fill_open_bag(
        &mut self,
        (entity, number): (Entity, u64),
        bag: [u8; RAW_ID_LEN],
        what: &str,
        give: impl FnOnce(&mut Gear) -> Result<MovedStack, ItemRefusal>,
    ) {
        let room = self.bags.has_room(&bag, number);
        let given = self.with_gear(entity, |gear, _| {
            if room {
                give(gear)
            } else {
                Err(ItemRefusal::Full)
            }
        });
        match given {
            Some(Ok(stack)) => {
                self.bags.put_in(&bag, number, stack);
                self.show_open_bag(entity, number, bag);
            }
            Some(Err(refusal)) => tracing::debug!(?refusal, what, "item move refused"),
            None => {}
        }
    }

    /// The second container of player `number` (`entity`) shows what bag `bag` of its dropped
    /// items holds now; nothing any more when the bag is empty.
    pub(super) fn show_open_bag(&mut self, entity: Entity, number: u64, bag: [u8; RAW_ID_LEN]) {
        let content = Arc::clone(&self.content);
        let left = self.bags.takeable(&bag, number);
        let emptied = !self.bags.lying(&bag);
        self.with_gear(entity, |gear, _| match left {
            Some(left) => {
                let shown = valued_kit_items(&content.kits, &left.items, &left.values);
                gear.open_dropped(&content.kits, bag, &shown);
            }
            None => {
                gear.close_container();
            }
        });
        if emptied {
            self.bag_looted(entity, bag);
        }
    }
}
