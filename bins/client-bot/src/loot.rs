// SPDX-License-Identifier: AGPL-3.0-or-later
//! The loot of the own kills, as a player takes it (loot note 2026-09-18, retail kill at ledger
//! `newchar-retail-2026-09-18` 1792696951908): the own loot tracker (982) lists a bag of a kill,
//! the client asks for the bag's items (387, recipe `loot_ask`, 1.3 s after the kill), and the
//! player walks to the bag and takes it with the interact key: an interaction of kind 28 named
//! `@ui_loot` with the bag, ended by the client's 2473 (recipe `loot`, 3 s after the kill).
//!
//! A bag the server refused stays in the tracker: the bot tries it [`MAX_LOOT_TRIES`] times,
//! then leaves it, as a player leaves a bag that does not open.

use std::collections::{BTreeMap, BTreeSet};

use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::{Bit8, InteractionRequest, LOOT_KIND};
use nw_messages::facet::{CANCEL_INTERACTION_TYPE_INDEX, SET_REPLICATE_STORAGE_TYPE_INDEX};
use nw_messages::facet_of_raw_id;
use nw_messages::loot::TrackedLoot;

use crate::brain::distance;
use crate::rng::Rng;
use crate::sends::{Choices, Fill};
use crate::world::World;

/// The recipe of the storage ask.
pub const LOOT_ASK_RECIPE: &str = "loot_ask";
/// The recipe of the take.
pub const LOOT_RECIPE: &str = "loot";
/// The name a loot bag's interaction carries (retail 2026-09-18).
pub const LOOT_NAME: &[u8] = b"@ui_loot";
/// How many times the bot tries one bag.
pub const MAX_LOOT_TRIES: u32 = 2;
/// The bot goes after the bags this near it, m (Inferred: a player loots the bags of the fight
/// it just had and leaves bags far behind).
pub const LOOT_SEARCH_M: f32 = 25.0;
/// How near a bag the bot stands to take it, m (Inferred: within the client's interact reach).
pub const LOOT_REACH_M: f32 = 2.0;

/// The bags one bot asked for and tried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Looter {
    asked: BTreeSet<[u8; RAW_ID_LEN]>,
    tries: BTreeMap<[u8; RAW_ID_LEN], u32>,
    rng: Rng,
}

impl Looter {
    /// The looter whose interaction ids come from the seed `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            asked: BTreeSet::new(),
            tries: BTreeMap::new(),
            rng: Rng::new(seed),
        }
    }

    /// The next bag whose items the bot has not asked for, with the choices of its ask.
    pub fn ask(&mut self, world: &World) -> Option<Choices> {
        let bag = world
            .loot_bags()
            .find(|bag| !self.asked.contains(&bag.bag))?
            .bag;
        self.asked.insert(bag);
        Some(Choices {
            fills: vec![(SET_REPLICATE_STORAGE_TYPE_INDEX, Fill::Storage(bag))],
            ..Choices::default()
        })
    }

    /// The nearest bag within [`LOOT_SEARCH_M`] of `here` that the bot did not try
    /// [`MAX_LOOT_TRIES`] times; none while the own bag has no empty slot (the bot leaves the
    /// loot, as a player with a full bag does).
    pub fn nearest(&self, world: &World, here: [f32; 2]) -> Option<TrackedLoot> {
        if world.bag_full() {
            return None;
        }
        world
            .loot_bags()
            .filter(|bag| self.tries.get(&bag.bag).copied().unwrap_or_default() < MAX_LOOT_TRIES)
            .map(|bag| (*bag, distance(here, flat(bag))))
            .filter(|(_, away)| *away <= LOOT_SEARCH_M)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(bag, _)| bag)
    }

    /// The choices of a take of `bag`: the interaction names the bag, and its end names the
    /// same interaction. Counts one try.
    pub fn take(&mut self, bag: &TrackedLoot) -> Choices {
        *self.tries.entry(bag.bag).or_default() += 1;
        let target_entity = facet_of_raw_id(&bag.bag);
        let interaction = self.rng.next();
        let request = InteractionRequest {
            target: bag.bag,
            target_entity,
            interaction,
            kind: LOOT_KIND,
            gatherable: None,
        };
        Choices {
            interaction: Bit8::of_interaction(request, LOOT_NAME).ok(),
            fills: vec![(
                CANCEL_INTERACTION_TYPE_INDEX,
                Fill::InteractionEnd {
                    target: bag.bag,
                    target_entity,
                    interaction,
                },
            )],
            left_out: Vec::new(),
        }
    }
}

/// East and north of `bag`, m.
pub const fn flat(bag: &TrackedLoot) -> [f32; 2] {
    [bag.position[0], bag.position[1]]
}

#[cfg(test)]
mod tests {
    use nw_messages::ItemRecord;
    use nw_messages::loot::{LOOT_CREATURE, LOOT_ROLLED, LOOT_TAKEN};

    use super::*;

    fn bag(id: u8, east: f32, state: u32) -> TrackedLoot {
        TrackedLoot {
            bag: [id; RAW_ID_LEN],
            state,
            kind: LOOT_CREATURE,
            reset_ns: 0,
            looted_ns: 0,
            privileged: false,
            position: [east, 0.0, 0.0],
            interact_tag: 0,
            rarity: 0,
        }
    }

    #[test]
    fn a_bot_asks_once_for_each_bag_and_takes_the_nearest_rolled_one() {
        let near = bag(1, 3.0, LOOT_ROLLED);
        let far = bag(2, LOOT_SEARCH_M + 1.0, LOOT_ROLLED);
        let taken = bag(3, 1.0, LOOT_TAKEN);
        let world = World::with_loot(vec![far, near, taken], Vec::new());
        let mut looter = Looter::new(7);
        let first = looter.ask(&world).expect("a bag to ask for");
        assert_eq!(
            first.fill(SET_REPLICATE_STORAGE_TYPE_INDEX),
            Some(&Fill::Storage(far.bag))
        );
        assert!(looter.ask(&world).is_some(), "the second rolled bag");
        assert!(looter.ask(&world).is_none(), "a taken bag gets no ask");
        assert_eq!(looter.nearest(&world, [0.0, 0.0]), Some(near));
        let take = looter.take(&near);
        let Some(Fill::InteractionEnd {
            target,
            interaction,
            ..
        }) = take.fill(CANCEL_INTERACTION_TYPE_INDEX)
        else {
            panic!("the take ends its interaction");
        };
        assert_eq!(*target, near.bag);
        let request = InteractionRequest {
            target: near.bag,
            target_entity: facet_of_raw_id(&near.bag),
            interaction: *interaction,
            kind: LOOT_KIND,
            gatherable: None,
        };
        assert_eq!(
            take.interaction,
            Bit8::of_interaction(request, LOOT_NAME).ok()
        );
        looter.take(&near);
        assert_eq!(
            looter.nearest(&world, [0.0, 0.0]),
            None,
            "a bag tried twice is left; the far bag is out of reach"
        );
        let item = |quantity| ItemRecord {
            quantity,
            ..ItemRecord::default()
        };
        let with_room = World::with_loot(vec![near], vec![item(1), item(0)]);
        assert_eq!(Looter::new(7).nearest(&with_room, [0.0, 0.0]), Some(near));
        let full = World::with_loot(vec![near], vec![item(1), item(2)]);
        assert_eq!(
            Looter::new(7).nearest(&full, [0.0, 0.0]),
            None,
            "a full bag takes no loot"
        );
    }
}
