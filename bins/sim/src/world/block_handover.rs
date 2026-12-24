// SPDX-License-Identifier: AGPL-3.0-or-later
//! A block that moves to another sim of its layer while the world runs ([`BlockHandover`]).
//!
//! The new table names the new owner. The old one sends what the block holds: the mobs that
//! players met, the empty gather nodes with their running timelines, and the loot that waits. Its
//! players follow by the border walk ([`SimWorld::start_handoffs`]), a few each tick, so none of
//! them logs out.
//!
//! A world event that players fight in stays with its sim, and so do a fort that players take
//! and a free-for-all drop. The director does not move the block under them
//! ([`BlockLoad::held`]). An event that runs without
//! players starts again on the new owner. A mob forgets whom it fought and its status effects.
//!
//! [`BlockLoad::held`]: nw_bus::BlockLoad::held

use std::collections::BTreeSet;

use nw_bus::{BlockHandover, BusId};
use nw_sim_core::Position;

use super::SimWorld;
use super::layer::Cells;
use crate::mobs::mob_entity;

/// The blocks on their way from or to this sim.
#[derive(Debug, Default)]
pub(super) struct Handovers {
    /// What the blocks that left hold, for their new owners.
    out: Vec<(BusId, BlockHandover)>,
    /// What came before the table that moves its block.
    early: Vec<BlockHandover>,
    /// A block came since the last [`SimWorld::take_gained_blocks`].
    gained: bool,
}

impl SimWorld {
    /// The table of version `version` gives this sim the blocks of `next`: what the blocks that
    /// leave hold goes to their new owners.
    pub(super) fn blocks_change(&mut self, next: &Cells, version: u64) {
        let Some(last) = self.cells.take_if(|last| last.same_blocks(next)) else {
            // The first table, or another cut of the map: every mob starts anew.
            return;
        };
        let left: Vec<(u16, BusId)> = last
            .own_blocks()
            .iter()
            .filter_map(|block| Some((*block, next.other_owner(*block)?.id.clone())))
            .collect();
        for (block, to) in left {
            let handover = self.handover_of(&last, block, version);
            tracing::info!(
                block,
                %to,
                mobs = handover.mobs.len(),
                nodes = handover.nodes.len(),
                bags = handover.bags.len(),
                "a block leaves"
            );
            self.handovers.out.push((to, handover));
        }
        self.handovers.gained |= next
            .own_blocks()
            .iter()
            .any(|block| !last.owns_block(*block));
    }

    /// What `block` of `cells` holds; its loot is no longer here.
    fn handover_of(&mut self, cells: &Cells, block: u16, version: u64) -> BlockHandover {
        let inside = |position: Position| cells.block_at(position) == Some(block);
        let now_ms = self.last_now_ms;
        let mut mobs = self.mobs.handed_over(inside, now_ms);
        for mob in &mut mobs {
            if let Some(dead) = &mut mob.dead {
                let skinned = self.skinned.get(&mob_entity(mob.spawn));
                dead.skinned_for_ms = skinned.map(|since| now_ms.saturating_sub(*since));
            }
        }
        let nodes = self.nodes_of_block(inside);
        BlockHandover {
            from: self.me.id.clone(),
            layer: cells.layer(),
            block,
            version,
            mobs,
            nodes,
            bags: self.bags.hand_over(inside, now_ms),
        }
    }

    /// What the blocks that left since the last call hold, each with its new owner.
    pub(crate) fn take_block_handovers(&mut self) -> Vec<(BusId, BlockHandover)> {
        std::mem::take(&mut self.handovers.out)
    }

    /// Whether a block came to this sim since the last call: its empty gather nodes are in the
    /// world database when its old owner died.
    pub(crate) fn take_gained_blocks(&mut self) -> bool {
        std::mem::take(&mut self.handovers.gained)
    }

    /// Takes over what a block holds, at sim ms `now_ms` and Unix ms `now_unix_ms`. One that
    /// comes before its table waits for it.
    pub(crate) fn block_arrived(&mut self, handover: BlockHandover, now_ms: u64, now_unix_ms: u64) {
        let Some(cells) = self.cells.as_ref().filter(|_| {
            self.applied_table
                .as_ref()
                .is_some_and(|table| table.version >= handover.version)
        }) else {
            self.handovers.early.push(handover);
            return;
        };
        if handover.layer != cells.layer() || !cells.owns_block(handover.block) {
            tracing::warn!(from = %handover.from, block = handover.block, "not a block of this sim");
            return;
        }
        tracing::info!(from = %handover.from, block = handover.block, mobs = handover.mobs.len(), "a block came");
        self.mobs.take_over(&handover.mobs, now_ms);
        for mob in &handover.mobs {
            if let Some(ago_ms) = mob.dead.and_then(|dead| dead.skinned_for_ms) {
                self.skinned
                    .insert(mob_entity(mob.spawn), now_ms.saturating_sub(ago_ms));
            }
        }
        self.hold_shared_nodes(&handover.from, &handover.nodes, now_ms, now_unix_ms);
        for bag in handover.bags {
            self.bags.take_over(bag, now_ms);
        }
    }

    /// The handovers that waited for the table which came now.
    pub(crate) fn take_early_blocks(&mut self) -> Vec<BlockHandover> {
        std::mem::take(&mut self.handovers.early)
    }

    /// The blocks of this sim that cannot move now ([`nw_bus::BlockLoad::held`]).
    pub(super) fn held_blocks(&self, cells: &Cells) -> BTreeSet<u16> {
        let events = self.world_events.iter().flat_map(|run| run.fought_at());
        let events = events.map(|[x, y, z]| Position { x, y, z });
        let staff_events = self.event_places().map(Position::from);
        events
            .chain(staff_events)
            .chain(self.bags.cursed_places())
            .chain(self.capture_places())
            .filter_map(|place| cells.block_at(place))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_bus::{CellTable, SharedNodeState};

    use super::*;
    use crate::server::SERVER_EPOCH_UNIX_MS;
    use crate::world::MAX_BORDER_WALKS_PER_TICK;
    use crate::world::gathering::DepletedNode;
    use crate::world::loot_bag::bag_namespace;
    use crate::world::tests::{
        CELL_M, NOW, SERVER_TIME, connection, join, settings, slot, table, test_spawn, tick,
        world_with_spawns_in,
    };

    const MOVED_BLOCK: u16 = 0;
    const IN_BLOCK_X: f32 = CELL_M / 2.0;
    const NODE: [u8; 16] = [0x5b; 16];
    const NODE_POINT: usize = 7;
    /// The Unix time of a [`tick`].
    const UNIX_NOW_MS: u64 = SERVER_EPOCH_UNIX_MS + SERVER_TIME;
    const GROWS_IN_MS: u64 = 60_000;
    const KILLER: u64 = 7;
    const VISIBLE: usize = 1000;

    /// The world of sim `name` with one mob in the block that moves.
    fn sim(name: &str) -> SimWorld {
        let settings = settings(VISIBLE, 64);
        let mut world = world_with_spawns_in(settings, vec![test_spawn(IN_BLOCK_X)]);
        world.me = slot(name);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world
    }

    /// The table that gives the block of `sim-a` to `sim-b`.
    fn moved() -> CellTable {
        let mut table = table(&["sim-a", "sim-b"]);
        table.version += 1;
        table.layers[0].owners[usize::from(MOVED_BLOCK)] = Some(1);
        table
    }

    fn in_block() -> Position {
        Position {
            x: IN_BLOCK_X,
            y: 10.0,
            z: 50.0,
        }
    }

    /// The new owner has the dead mob, the empty node and the loot, and the players of the block
    /// go to it; what comes before the table waits for it.
    #[test]
    fn a_moved_block_keeps_its_dead_mob_its_empty_node_and_its_loot() {
        let mob = mob_entity(0);
        let mut old = sim("sim-a");
        join(&mut old, 1, IN_BLOCK_X + 20.0);
        tick(&mut old, NOW);
        let body = old.mobs.get_mut(mob).expect("the mob");
        body.health.take(body.health.max());
        old.mobs.died(mob, NOW);
        old.skinned.insert(mob, NOW);
        let node = DepletedNode {
            gde_ref: NODE,
            point: NODE_POINT,
            position: in_block(),
            respawn_at_unix_ms: UNIX_NOW_MS + GROWS_IN_MS,
        };
        old.restore_depleted_nodes(&[node], NOW, UNIX_NOW_MS);
        let loot = vec![("PorkT1".to_owned(), 2)];
        let bag = old.bags.drop_bag(
            bag_namespace(1),
            in_block(),
            KILLER,
            loot.clone(),
            Vec::new(),
            NOW,
        );

        old.set_table(&moved()).expect("table");
        let (to, handover) = old.take_block_handovers().pop().expect("a handover");
        assert_eq!((&to, handover.block), (&slot("sim-b").id, MOVED_BLOCK));
        assert!(old.bags.takeable(&bag, KILLER).is_none(), "the loot left");
        assert_eq!(old.mobs.health(mob), None, "the mob left");
        assert_eq!(tick(&mut old, NOW + 33).handoffs.len(), 1, "the player");

        let mut new = sim("sim-b");
        new.block_arrived(handover, NOW, UNIX_NOW_MS);
        assert_eq!(new.mobs.health(mob), None, "its table is not here yet");
        new.set_table(&moved()).expect("table");
        assert!(new.take_gained_blocks());
        for early in new.take_early_blocks() {
            new.block_arrived(early, NOW, UNIX_NOW_MS);
        }
        assert_eq!(new.mobs.health(mob), Some(0));
        assert!(new.skinned.contains_key(&mob));
        let nodes = new.nodes_of_block(|_| true);
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            (nodes[0].gde_ref, nodes[0].point),
            (NODE, u32::try_from(NODE_POINT).expect("a point"))
        );
        assert!(matches!(nodes[0].state, SharedNodeState::Empty { .. }));
        let taken = new.bags.takeable(&bag, KILLER).expect("the loot came");
        assert_eq!(taken.items, loot);
    }

    #[test]
    fn a_block_with_a_running_event_is_held() {
        const EVENT: &str = "Invasion";
        let mut world = sim("sim-a");
        let held = |world: &mut SimWorld| {
            let loads = world.block_loads().into_iter();
            loads
                .filter(|load| load.held)
                .map(|load| load.block)
                .collect::<Vec<_>>()
        };
        assert!(held(&mut world).is_empty());
        let events = BTreeMap::from([(EVENT.to_owned(), nw_world::script::GameEvent::default())]);
        world.events = crate::world::events::Events::new(events);
        world
            .start_event(EVENT, in_block().into(), NOW)
            .expect("start");
        assert_eq!(held(&mut world), [MOVED_BLOCK]);
    }

    #[test]
    fn the_players_of_a_moved_block_go_in_groups() {
        let mut old = sim("sim-a");
        let players = MAX_BORDER_WALKS_PER_TICK as u64 + 1;
        for number in 1..=players {
            join(&mut old, number, IN_BLOCK_X);
        }
        old.set_table(&moved()).expect("table");
        let first = tick(&mut old, NOW).handoffs.len();
        assert_eq!(first, MAX_BORDER_WALKS_PER_TICK);
        assert_eq!(tick(&mut old, NOW + 33).handoffs.len(), 1);
        assert!(old.has(&connection(players)));
    }
}
