// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layer of a sim world: its part of the director's table, and what a player keeps of the
//! layers.
//!
//! A sim world runs blocks of one layer, so its table is only that layer's part: the owners of
//! the blocks there. It never learns of a sim of another layer as a neighbour, so no ghost, hit,
//! border walk or mob crosses the layers. A sim that all layers share (the instance role, the
//! tutorial) has no layer: a player that leaves it goes back to its own layer
//! ([`CellTable::way_back`]).

use std::sync::Arc;

use nw_bus::{
    BlockLoad, BusId, CellTable, ConnectionRef, EntersFrom, HandoffOffer, LayerId, PlayerLayer,
    Point, SimSlot,
};
use nw_sim_core::{CellGrid, CellOwners, Position};
use uuid::Uuid;

use super::{Body, Departure, Player, SimWorld, TableError};

/// The part of the director's table for this sim's layer, as this sim sees it.
pub(super) struct Cells {
    /// The sim of every cell, as an index into `sims`.
    pub(super) owners: CellOwners<u16>,
    /// The live sims.
    pub(super) sims: Vec<SimSlot>,
    /// This sim in `sims`.
    pub(super) me: u16,
    /// The block of every cell.
    blocks: Vec<u16>,
    /// The layer.
    layer: LayerId,
    /// The sim of every block, as an index into `sims`.
    block_owners: Vec<Option<u16>>,
    /// The blocks of this sim, in order.
    own_blocks: Vec<u16>,
    /// Whether another sim's cell is near enough to each cell to see it.
    near_others: Vec<bool>,
}

impl Cells {
    /// This sim `me`'s view of `layer` in `table`, whose cells make `grid`; other sims see
    /// `radius_m` over a border. `None` when the table does not name this sim.
    fn of(
        table: &CellTable,
        layer: LayerId,
        me: &SimSlot,
        grid: CellGrid,
        radius_m: f32,
    ) -> Result<Option<Self>, TableError> {
        if table.blocks.len() != grid.cell_count() {
            return Err(TableError::WrongSize);
        }
        let index = table
            .sims
            .iter()
            .position(|slot| slot == me)
            .and_then(|index| u16::try_from(index).ok());
        let (Some(me), Some(part)) = (index, table.layer(layer)) else {
            return Ok(None);
        };
        let owners = CellOwners::of_blocks(grid, &table.blocks, &part.owners)
            .ok_or(TableError::WrongSize)?;
        let own_blocks = (0..)
            .zip(&part.owners)
            .filter(|(_, owner)| **owner == Some(me))
            .map(|(block, _)| block)
            .collect();
        Ok(Some(Self {
            near_others: owners.cells_near_others(me, radius_m),
            owners,
            sims: table.sims.clone(),
            me,
            blocks: table.blocks.clone(),
            layer,
            block_owners: part.owners.clone(),
            own_blocks,
        }))
    }

    /// The place of `position` in the list of cells; `None` outside the level.
    fn index_at(&self, position: Position) -> Option<usize> {
        let cell = self.owners.grid().cell_of(position.x, position.y)?;
        Some(self.owners.grid().index(cell))
    }

    /// The other sims of the layer with a cell within `radius_m` of `position`, which is at most
    /// the radius this view was made with.
    pub(super) fn sims_near(&self, position: Position, radius_m: f32) -> Vec<&SimSlot> {
        let far = self
            .index_at(position)
            .is_some_and(|index| !self.near_others[index]);
        if far {
            return Vec::new();
        }
        self.owners
            .others_within(self.me, position, radius_m)
            .into_iter()
            .filter_map(|owner| self.sims.get(usize::from(owner)))
            .collect()
    }

    /// The layer.
    pub(super) const fn layer(&self) -> LayerId {
        self.layer
    }

    /// The blocks of this sim, in order.
    pub(super) fn own_blocks(&self) -> &[u16] {
        &self.own_blocks
    }

    /// The other sim that owns `block`; `None` when this sim or none owns it.
    pub(super) fn other_owner(&self, block: u16) -> Option<&SimSlot> {
        let owner = (*self.block_owners.get(usize::from(block))?)?;
        self.sims
            .get(usize::from(owner))
            .filter(|_| owner != self.me)
    }

    /// Whether `other` has the same map cut.
    pub(super) fn same_blocks(&self, other: &Self) -> bool {
        self.blocks == other.blocks
    }

    /// Whether this sim owns `block`.
    pub(super) fn owns_block(&self, block: u16) -> bool {
        self.own_blocks.binary_search(&block).is_ok()
    }

    /// The block at `position`; `None` outside the level.
    pub(super) fn block_at(&self, position: Position) -> Option<u16> {
        self.blocks.get(self.index_at(position)?).copied()
    }
}

/// Whether `a` and `b` give the blocks to the same sims on `layer`, or on every layer for a sim
/// that all of them share: the players, the closed blocks and the countdown change each second,
/// and none of them moves a mob.
fn same_owners(a: &CellTable, b: &CellTable, layer: Option<LayerId>) -> bool {
    let owners = |table: &CellTable| -> Vec<(LayerId, Vec<Option<SimSlot>>)> {
        table
            .layers
            .iter()
            .filter(|of| layer.is_none_or(|layer| of.layer == layer))
            .map(|of| {
                let sims = of
                    .owners
                    .iter()
                    .map(|owner| table.sims.get(usize::from((*owner)?)).cloned())
                    .collect();
                (of.layer, sims)
            })
            .collect()
    };
    (a.cell_size_m, a.columns, a.rows) == (b.cell_size_m, b.columns, b.rows)
        && a.blocks == b.blocks
        && owners(a) == owners(b)
}

impl SimWorld {
    /// Takes a new table of the director. When it does not name this sim with its generation on
    /// its layer, the sim owns no block and every player leaves (M5 spec section 3.6); their
    /// departures are returned.
    ///
    /// # Errors
    ///
    /// Returns [`TableError::WrongSize`] for a table that does not fit the level; the last table
    /// stays.
    pub fn set_table(&mut self, table: &CellTable) -> Result<Vec<Departure>, TableError> {
        let last = self.applied_table.as_deref();
        if last == Some(table) {
            return Ok(Vec::new());
        }
        // Applying a table walks every spawn of the level (30 to 38 ms on the open world), so
        // only one that moves a block here is applied.
        let named = |table: &CellTable| table.sims.contains(&self.me);
        let kept = last.is_some_and(|last| {
            same_owners(last, table, self.settings.layer) && named(last) == named(table)
        });
        let departures = if kept {
            Vec::new()
        } else {
            self.apply_table(table)?
        };
        self.applied_table = Some(Arc::new(table.clone()));
        Ok(departures)
    }

    /// Applies the new table `table` ([`SimWorld::set_table`]).
    fn apply_table(&mut self, table: &CellTable) -> Result<Vec<Departure>, TableError> {
        if self.instance_sim {
            // An instance sim owns its instance's spawns (its whole level, or the frame of an
            // instance on a part of the open world); from the table it needs only the sims its
            // exits hand players to, looked up at each exit.
            self.spawn_instance_mobs(false);
            return Ok(Vec::new());
        }
        if self.is_tutorial() {
            // A tutorial sim owns its whole private level and is in no table; it looks up the
            // sims of its exits as an instance sim does.
            self.mob_changes.add(self.mobs.set_cells(|_| true));
            self.recheck_timed_spawns();
            return Ok(Vec::new());
        }
        let bounds = self.settings.bounds;
        let grid = CellGrid::new(bounds.max_x, bounds.max_y, table.cell_size_m)
            .ok()
            .filter(|grid| grid.columns() == table.columns && grid.rows() == table.rows)
            .ok_or(TableError::WrongSize)?;
        let layer = self.settings.layer.unwrap_or(LayerId::FIRST);
        let radius_m = self.settings.shared_radius_m();
        let next = Cells::of(table, layer, &self.me, grid, radius_m)?;
        if let Some(next) = &next {
            self.blocks_change(next, table.version);
        }
        self.cells = next;
        let cells = self.cells.as_ref();
        self.mob_changes.add(self.mobs.set_cells(|position| {
            cells.is_some_and(|cells| cells.owners.owner_at(position) == Some(cells.me))
        }));
        // A new neighbour knows nothing of the nodes near it, and one that is gone gathers none.
        let stays =
            |sim: &BusId| cells.is_some_and(|cells| cells.sims.iter().any(|slot| slot.id == *sim));
        self.nodes.forget_sims(stays);
        self.nodes.tell_again();
        let in_work = self.open_gathers.iter().filter_map(|gather| gather.mob());
        self.corpse_share
            .new_neighbours(stays, self.skinned.keys().copied().chain(in_work));
        if self.cells.is_none() {
            self.drop_foreign_gm();
            let everyone: Vec<ConnectionRef> = self.by_connection.keys().cloned().collect();
            return Ok(self.leave_all(&everyone));
        }
        self.recheck_timed_spawns();
        self.drop_foreign_gm();
        Ok(Vec::new())
    }

    /// The blocks of this sim with the players in each, for its heartbeat; empty before its first
    /// table. A player that stands just over a border counts in no block of this sim.
    pub fn block_loads(&mut self) -> Vec<BlockLoad> {
        let Some(cells) = &self.cells else {
            return Vec::new();
        };
        let held = self.held_blocks(cells);
        let mut loads: Vec<BlockLoad> = cells
            .own_blocks
            .iter()
            .map(|block| BlockLoad {
                block: *block,
                players: 0,
                held: held.contains(block),
            })
            .collect();
        let mut bodies = self
            .world
            .query_filtered::<&Body, bevy_ecs::query::With<Player>>();
        for body in bodies.iter(&self.world) {
            let own = cells
                .block_at(body.motion.position())
                .and_then(|block| cells.own_blocks.binary_search(&block).ok());
            if let Some(index) = own {
                loads[index].players += 1;
            }
        }
        loads
    }

    /// What a player taken by `offer` keeps of the layers here: its own layer becomes this
    /// sim's. A new own layer is noted for the database ([`Self::take_layer_changes`]).
    pub(super) fn arriving_layer(&mut self, offer: &HandoffOffer) -> PlayerLayer {
        let layer = PlayerLayer {
            home: self.settings.layer.unwrap_or(offer.layer.home),
            ..offer.layer.clone()
        };
        if layer.home != offer.layer.home {
            self.layer_changes.push((offer.character, layer.clone()));
        }
        layer
    }

    /// The characters whose own layer changed since the last call.
    pub fn take_layer_changes(&mut self) -> Vec<(Uuid, PlayerLayer)> {
        std::mem::take(&mut self.layer_changes)
    }
}

/// The sim that takes a player of `layer` which comes back to the open world at `position`, by
/// the last table ([`CellTable::way_back`]).
pub(super) fn way_back(
    table: Option<&CellTable>,
    layer: &PlayerLayer,
    position: Position,
) -> Option<SimSlot> {
    let (_, slot) = table?.way_back(layer, Point::from(position))?;
    Some(slot.clone())
}

/// Where a player of a handoff that changes the level appears, and where it comes from.
pub(super) type Entry = (Position, EntersFrom);

#[cfg(test)]
mod tests {
    use nw_bus::{InstanceOpened, LayerTable, RaidInviteAnswer, WarInstance};
    use nw_content::war_forts::{SIDE_DEFENDER, WarForts};
    use nw_db::{TerritoryWar, WarSignup};

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::PHASING_BEFORE_HANDOFF_MS;
    use crate::world::tests::{
        BORDER_X, NOW, SERVER_TIME, admit_at, connection, join, settings, slot, table, tick,
        world_with_spawns_in,
    };
    use crate::world::turrets::tests::TABLE;
    use crate::world::war_fight::war_levels;
    use crate::world::wars::tests::{signup, war};

    const OTHER_X: f32 = BORDER_X - 50.0;

    fn layer(number: u16) -> LayerId {
        LayerId::try_from(number).expect("a layer")
    }

    /// The world of `sim-a` on layer `number`.
    fn on_layer(number: u16) -> SimWorld {
        let settings = crate::world::WorldSettings {
            layer: Some(layer(number)),
            ..settings(10, 10)
        };
        world_with_spawns_in(settings, Vec::new())
    }

    /// Two layers of the same blocks: `sim-a` and `sim-b` share layer 1, `sim-c` runs layer 2.
    fn two_layers() -> CellTable {
        let mut table = table(&["sim-a", "sim-b"]);
        table.sims.push(slot("sim-c"));
        table.layers.push(LayerTable {
            layer: layer(2),
            owners: vec![Some(2); table.layers[0].owners.len()],
            closed: Vec::new(),
            full: false,
            players: 0,
        });
        table
    }

    #[test]
    fn a_sim_has_only_the_neighbours_of_its_layer() {
        let mut first = on_layer(1);
        first.set_table(&two_layers()).expect("table");
        join(&mut first, 1, OTHER_X);
        let targets: Vec<String> = tick(&mut first, NOW)
            .ghosts
            .into_iter()
            .map(|(sim, _)| sim.to_string())
            .collect();
        assert_eq!(targets, ["sim-b"], "no ghost goes to layer 2");
        // On layer 2 this sim has no block, so its players leave.
        let mut second = on_layer(2);
        second.set_table(&table(&["sim-a"])).expect("table");
        assert!(second.cells.is_none(), "the table has no layer 2");
    }

    #[test]
    fn the_players_are_counted_by_block() {
        let mut world = on_layer(1);
        assert_eq!(world.block_loads(), [], "no table yet");
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, OTHER_X);
        join(&mut world, 2, OTHER_X);
        let loads = world.block_loads();
        let total: u32 = loads.iter().map(|load| load.players).sum();
        assert_eq!(total, 2);
        assert_eq!(loads.iter().filter(|load| load.players > 0).count(), 1);
    }

    #[test]
    fn a_table_with_the_same_owners_moves_nothing() {
        let mut world = on_layer(1);
        let mut table = two_layers();
        world.set_table(&table).expect("table");
        let before = world.cells.as_ref().expect("cells").owners.clone();
        // A sim of the other layer died: the index of each sim can change, this layer does not.
        table.sims.pop();
        table.layers.pop();
        table.version += 1;
        table.layers[0].players = 7;
        world.set_table(&table).expect("table");
        assert_eq!(world.cells.as_ref().expect("cells").owners, before);
        assert_eq!(world.applied_table.as_deref(), Some(&table));
    }

    #[test]
    fn a_taken_player_gets_the_layer_of_the_sim() {
        let mut giver = on_layer(1);
        giver.set_table(&two_layers()).expect("table");
        join(&mut giver, 1, BORDER_X + 50.0);
        let mut handoffs = tick(&mut giver, NOW).handoffs;
        let offer = handoffs.pop().expect("over the border").offer;
        assert_eq!(offer.layer.home, layer(1));
        let mut taker = on_layer(2);
        taker.take(&offer, NOW, NOW).expect("taken");
        assert!(taker.has(&connection(1)));
        let changes = taker.take_layer_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].1.home, layer(2));
        assert!(taker.take_layer_changes().is_empty());
    }

    /// A war takes its roster from every layer: the players of two layers stand in one war
    /// instance, and at its end each goes back to its own layer.
    #[test]
    fn a_war_takes_players_of_two_layers_and_gives_each_back() {
        const INSTANCE: Uuid = Uuid::from_u128(0x1a);
        const PHASE: u64 = 9;
        /// The territory of the fort in the table.
        const FORT_TERRITORY: u16 = 11;
        const PLAYERS: [(u16, u64); 2] = [(1, 1), (2, 2)];
        /// Past the retry wait of a taken handoff in the test settings.
        const LATER_MS: u64 = 60_000;
        let forts = WarForts::parse(TABLE).expect("forts");
        let content = Arc::new(PlayerContent {
            war_forts: forts.clone(),
            ..PlayerContent::default()
        });
        let mut open = PLAYERS.map(|(number, player)| {
            let mut world = on_layer(number);
            if number > 1 {
                world.me = slot("sim-c");
            }
            world.content = Arc::clone(&content);
            world.set_table(&two_layers()).expect("table");
            let mut admit = admit_at(player, OTHER_X, true);
            admit.layer.home = layer(number);
            world.admit(&admit, NOW, SERVER_TIME).expect("admit");
            (world, admit.character)
        });
        let roster = open.each_ref().map(|(_, character)| *character);
        let the_war = TerritoryWar {
            territory: FORT_TERRITORY,
            ..war(roster
                .into_iter()
                .zip(0..)
                .map(|(character, seat)| WarSignup {
                    side: SIDE_DEFENDER,
                    ..signup(character, None, Some((0, seat)))
                })
                .collect())
        };

        let mut inside = world_with_spawns_in(
            crate::world::WorldSettings {
                layer: None,
                instance_role: true,
                ..settings(10, 10)
            },
            Vec::new(),
        );
        inside.me = slot("inst-1");
        inside.content = content;
        inside.war_levels = war_levels(&forts);
        inside.wars.read(Ok(vec![the_war.clone()]));
        let place = WarInstance {
            war: the_war.war,
            territory: the_war.territory,
        };
        let opened = inside.open_war_instance(INSTANCE, PHASE, (roster.to_vec(), None), place, NOW);
        assert_eq!(opened, InstanceOpened::Opened);

        for (world, character) in &mut open {
            world.wars.read(Ok(vec![the_war.clone()]));
            let target = (INSTANCE, slot("inst-1"), PHASE);
            world.invite_war_roster(the_war.war, target, None);
            world.raid_invites_answered(&[RaidInviteAnswer {
                character: *character,
                activity: the_war.war,
                accepted: true,
            }]);
            tick(world, NOW + 1);
            let mut moves = tick(world, NOW + 1 + PHASING_BEFORE_HANDOFF_MS).handoffs;
            let start = moves.pop().expect("the move into the war");
            assert_eq!(start.target, slot("inst-1"));
            inside.take(&start.offer, NOW, SERVER_TIME).expect("taken");
        }
        for (_, player) in PLAYERS {
            assert!(inside.has(&connection(player)), "both fight in one war");
        }

        inside.set_table(&two_layers()).expect("table");
        inside.close_instance(INSTANCE);
        tick(&mut inside, NOW + LATER_MS);
        let mut homes: Vec<(u64, SimSlot, LayerId)> =
            tick(&mut inside, NOW + LATER_MS + PHASING_BEFORE_HANDOFF_MS)
                .handoffs
                .into_iter()
                .map(|start| {
                    let offer = start.offer;
                    (offer.connection.connection, start.target, offer.layer.home)
                })
                .collect();
        homes.sort_unstable_by_key(|(player, ..)| *player);
        assert_eq!(
            homes,
            [(1, slot("sim-a"), layer(1)), (2, slot("sim-c"), layer(2))]
        );
    }
}
