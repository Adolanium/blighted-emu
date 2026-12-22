// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which sim runs which block of the map, for each layer, with no I/O.
//!
//! A block stays with its sim as long as that sim lives, so nobody moves without a reason. A
//! block whose sim is gone goes to another sim of its layer. A new sim takes blocks from the sims
//! that have the most. The blocks are shared by weight, so a busy block ends up beside a quiet
//! one, and a sim gets blocks that lie together when the weights allow it: a border between two
//! blocks of one sim is no border at all.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_bus::{BusId, CellTable, LayerId, LayerTable, Point, SimSlot};
use nw_login::layers::LayerReport;
use nw_sim_core::Position;
use nw_sim_core::map_cut::MapCut;

/// Two sims whose weights differ by less than this share of all the weight (one in this many)
/// count as equal: the one that has more of the block's neighbours takes it.
const NEAR_EQUAL_PARTS: u64 = 20;

/// A live sim of the open map, as the sharing of the blocks sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSim {
    /// The sim.
    pub slot: SimSlot,
    /// Its layer.
    pub layer: LayerId,
    /// The blocks it says it runs.
    pub blocks: Vec<u16>,
    /// Whether it takes new players.
    pub takes_players: bool,
    /// Its players.
    pub players: u32,
}

/// The owner of each block of each layer.
#[derive(Debug, Clone)]
pub struct BlockOwners {
    cut: Arc<MapCut>,
    /// How many cell sides two blocks share, both ways.
    sides: BTreeMap<(u16, u16), usize>,
    layers: BTreeMap<LayerId, Vec<Option<BusId>>>,
}

impl BlockOwners {
    /// No block of `cut` has an owner yet.
    #[must_use]
    pub fn new(cut: Arc<MapCut>) -> Self {
        let sides = cut
            .borders()
            .into_iter()
            .flat_map(|((a, b), pairs)| [((a, b), pairs.len()), ((b, a), pairs.len())])
            .collect();
        Self {
            cut,
            sides,
            layers: BTreeMap::new(),
        }
    }

    /// The cut.
    #[must_use]
    pub const fn cut(&self) -> &Arc<MapCut> {
        &self.cut
    }

    /// Shares the blocks of each layer over its live sims `sims`. A layer that is new here, as
    /// after a restart of the director, starts from what its sims say they run.
    pub fn share(&mut self, sims: &[BlockSim]) {
        let live: BTreeSet<LayerId> = sims.iter().map(|sim| sim.layer).collect();
        self.layers.retain(|layer, _| live.contains(layer));
        for layer in live {
            let sims: Vec<&BlockSim> = sims.iter().filter(|sim| sim.layer == layer).collect();
            let mut owners = self
                .layers
                .remove(&layer)
                .unwrap_or_else(|| self.reported(&sims));
            for owner in &mut owners {
                if owner
                    .as_ref()
                    .is_some_and(|owner| !sims.iter().any(|sim| sim.slot.id == *owner))
                {
                    *owner = None;
                }
            }
            let mut names: Vec<BusId> = sims.iter().map(|sim| sim.slot.id.clone()).collect();
            names.sort();
            self.fill(&mut owners, &names);
            self.layers.insert(layer, owners);
        }
    }

    /// The owners that the sims `sims` report; of two sims with one block the first by id.
    fn reported(&self, sims: &[&BlockSim]) -> Vec<Option<BusId>> {
        let mut owners = vec![None; self.cut.blocks().len()];
        for sim in sims {
            for block in &sim.blocks {
                if let Some(owner) = owners.get_mut(usize::from(*block)) {
                    let id = &sim.slot.id;
                    if owner.as_ref().is_none_or(|known| id < known) {
                        *owner = Some(id.clone());
                    }
                }
            }
        }
        owners
    }

    /// Gives each block of `owners` without an owner to one of `sims`, then lets the sims that
    /// have none take from the others.
    fn fill(&self, owners: &mut [Option<BusId>], sims: &[BusId]) {
        let without: Vec<&BusId> = sims
            .iter()
            .filter(|sim| !owners.iter().flatten().any(|owner| owner == *sim))
            .collect();
        let mut free: Vec<u16> = (0..)
            .zip(owners.iter())
            .filter(|(_, owner)| owner.is_none())
            .map(|(block, _)| block)
            .collect();
        free.sort_by_key(|block| (std::cmp::Reverse(self.weight(*block)), *block));
        for block in free {
            if let Some(taker) = self.lightest(owners, sims.iter(), block) {
                owners[usize::from(block)] = Some(taker);
            }
        }
        while let Some((block, taker)) = self.better_for_new(owners, sims, &without) {
            owners[usize::from(block)] = Some(taker);
        }
    }

    /// The block that one of the new sims `new` must take from the heaviest sim of `sims`, while
    /// that makes the heavier one of the two lighter; the heaviest sim keeps at least one block.
    fn better_for_new(
        &self,
        owners: &[Option<BusId>],
        sims: &[BusId],
        new: &[&BusId],
    ) -> Option<(u16, BusId)> {
        let blocks_of = |sim: &BusId| -> Vec<u16> {
            (0..)
                .zip(owners)
                .filter(|(_, owner)| owner.as_ref() == Some(sim))
                .map(|(block, _)| block)
                .collect()
        };
        let donor = sims
            .iter()
            .filter(|sim| blocks_of(sim).len() > 1)
            .max_by_key(|sim| (self.weight_of(owners, sim), std::cmp::Reverse(*sim)))?;
        let top = self.weight_of(owners, donor);
        blocks_of(donor)
            .into_iter()
            .filter_map(|block| {
                let takers = new.iter().copied().filter(|sim| *sim != donor);
                let taker = self.lightest(owners, takers, block)?;
                let weight = self.weight(block);
                let after = (top - weight).max(self.weight_of(owners, &taker) + weight);
                (after < top).then_some((after, block, taker))
            })
            .min_by_key(|(after, block, _)| (*after, *block))
            .map(|(_, block, taker)| (block, taker))
    }

    /// The sim of `sims` that takes `block` best: one of the lightest, and of those the one with
    /// the longest border to it.
    fn lightest<'a>(
        &self,
        owners: &[Option<BusId>],
        sims: impl Iterator<Item = &'a BusId>,
        block: u16,
    ) -> Option<BusId> {
        let near_equal = self.total_weight() / NEAR_EQUAL_PARTS;
        let weighed: Vec<(u64, &BusId)> =
            sims.map(|sim| (self.weight_of(owners, sim), sim)).collect();
        let least = weighed.iter().map(|(weight, _)| *weight).min()?;
        weighed
            .into_iter()
            .filter(|(weight, _)| *weight <= least + near_equal)
            .min_by_key(|(weight, sim)| {
                (
                    std::cmp::Reverse(self.sides_to(owners, sim, block)),
                    *weight,
                    *sim,
                )
            })
            .map(|(_, sim)| sim.clone())
    }

    /// How many cell sides `block` shares with the blocks of `sim`.
    fn sides_to(&self, owners: &[Option<BusId>], sim: &BusId, block: u16) -> usize {
        self.sides
            .range((block, 0)..=(block, u16::MAX))
            .filter(|((_, other), _)| owners[usize::from(*other)].as_ref() == Some(sim))
            .map(|(_, sides)| sides)
            .sum()
    }

    fn weight(&self, block: u16) -> u64 {
        self.cut.blocks()[usize::from(block)].weight
    }

    fn total_weight(&self) -> u64 {
        self.cut.blocks().iter().map(|block| block.weight).sum()
    }

    fn weight_of(&self, owners: &[Option<BusId>], sim: &BusId) -> u64 {
        (0..)
            .zip(owners)
            .filter(|(_, owner)| owner.as_ref() == Some(sim))
            .map(|(block, _)| self.weight(block))
            .sum()
    }

    /// The owner of `block` of layer `layer`.
    #[must_use]
    pub fn owner(&self, layer: LayerId, block: u16) -> Option<&BusId> {
        self.layers.get(&layer)?.get(usize::from(block))?.as_ref()
    }

    /// The blocks of `sim` on layer `layer`.
    #[must_use]
    pub fn blocks_of(&self, layer: LayerId, sim: &BusId) -> Vec<u16> {
        self.layers
            .get(&layer)
            .into_iter()
            .flat_map(|owners| (0..).zip(owners))
            .filter(|(_, owner)| owner.as_ref() == Some(sim))
            .map(|(block, _)| block)
            .collect()
    }

    /// Gives `block` of layer `layer` to `to`. The caller checks that `to` is a live sim of the
    /// layer. Returns `false` when the layer has no such block or `to` runs it already.
    pub fn give(&mut self, layer: LayerId, block: u16, to: &BusId) -> bool {
        let Some(owner) = self
            .layers
            .get_mut(&layer)
            .and_then(|owners| owners.get_mut(usize::from(block)))
        else {
            return false;
        };
        if owner.as_ref() == Some(to) {
            return false;
        }
        *owner = Some(to.clone());
        true
    }
}

/// The blocks as the sims, the gateways and the joins see them at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Assignment {
    cut: Arc<MapCut>,
    table: CellTable,
}

impl Assignment {
    /// The table of `owners` with the live open-map sims `sims`. The sims that all layers share
    /// (`shared`) run no block; they follow in the table, so that gateways count their players
    /// as routed. More sims than a table can name (65,536) are left out.
    #[must_use]
    pub fn new(
        version: u64,
        owners: &BlockOwners,
        sims: &[BlockSim],
        shared: Vec<SimSlot>,
        switch_wait_ms: u64,
    ) -> Self {
        let cut = Arc::clone(&owners.cut);
        let named: Vec<(u16, &BlockSim)> = (0..=u16::MAX).zip(sims).collect();
        let layers = owners
            .layers
            .iter()
            .map(|(layer, owners)| {
                let of_layer = || named.iter().filter(|(_, sim)| sim.layer == *layer);
                let owner = |owner: &Option<BusId>| {
                    of_layer().find(|(_, sim)| Some(&sim.slot.id) == owner.as_ref())
                };
                let closed: Vec<u16> = (0..)
                    .zip(owners)
                    .filter(|(_, id)| owner(id).is_none_or(|(_, sim)| !sim.takes_players))
                    .map(|(block, _)| block)
                    .collect();
                LayerTable {
                    layer: *layer,
                    owners: owners
                        .iter()
                        .map(|id| owner(id).map(|(index, _)| *index))
                        .collect(),
                    full: is_full(&cut, &closed),
                    closed,
                    players: of_layer().fold(0, |sum, (_, sim)| sum.saturating_add(sim.players)),
                }
            })
            .collect();
        let grid = cut.grid();
        let table = CellTable {
            version,
            cell_size_m: grid.cell_size_m(),
            columns: grid.columns(),
            rows: grid.rows(),
            blocks: cut.cells().to_vec(),
            layers,
            sims: named
                .into_iter()
                .map(|(_, sim)| sim.slot.clone())
                .chain(shared)
                .collect(),
            switch_wait_ms,
            maintenance_left_ms: None,
        };
        Self { cut, table }
    }

    /// The live layers, by number.
    pub fn layers(&self) -> impl Iterator<Item = LayerId> + '_ {
        self.table.layers.iter().map(|table| table.layer)
    }

    /// The sim that runs `position` on layer `layer`.
    #[must_use]
    pub fn sim_at(&self, layer: LayerId, position: Position) -> Option<&SimSlot> {
        self.table.sim_at(layer, Point::from(position))
    }

    /// Whether layer `layer` takes a new player at `position`.
    #[must_use]
    pub fn is_open_at(&self, layer: LayerId, position: Position) -> bool {
        self.table.is_open_at(layer, Point::from(position))
    }

    /// The layer that `sim` runs blocks of; `None` for a sim that all layers share.
    #[must_use]
    pub fn layer_of(&self, sim: &BusId) -> Option<LayerId> {
        let index = self.table.sims.iter().position(|slot| slot.id == *sim)?;
        self.table
            .layers
            .iter()
            .find(|layer| {
                layer
                    .owners
                    .iter()
                    .flatten()
                    .any(|owner| usize::from(*owner) == index)
            })
            .map(|layer| layer.layer)
    }

    /// Takes `sim` out of the table, for a player it had no place for. Whether it ran a block.
    pub fn leave_out(&mut self, sim: &BusId) -> bool {
        let Some(index) = self.table.sims.iter().position(|slot| slot.id == *sim) else {
            return false;
        };
        let mut ran = false;
        for owner in self
            .table
            .layers
            .iter_mut()
            .flat_map(|layer| &mut layer.owners)
            .filter(|owner| owner.is_some_and(|owner| usize::from(owner) == index))
        {
            *owner = None;
            ran = true;
        }
        ran
    }

    /// The layers that are full.
    #[must_use]
    pub fn full_layers(&self) -> Vec<LayerId> {
        self.table
            .layers
            .iter()
            .filter(|table| table.full)
            .map(|table| table.layer)
            .collect()
    }

    /// The live layers for the login, which shows them to the launchers.
    #[must_use]
    pub fn reports(&self) -> Vec<LayerReport> {
        self.table
            .layers
            .iter()
            .map(|table| LayerReport {
                layer: table.layer,
                players: table.players,
                full: table.full,
            })
            .collect()
    }

    /// Whether `position` is on the map.
    #[must_use]
    pub fn covers(&self, position: Position) -> bool {
        self.cut.grid().cell_of(position.x, position.y).is_some()
    }

    /// The table that sims and gateways get.
    #[must_use]
    pub const fn table(&self) -> &CellTable {
        &self.table
    }

    /// Each sim with a block, its layer and its blocks, for the log.
    #[must_use]
    pub fn runs(&self) -> Vec<(LayerId, BusId, Vec<u16>)> {
        let mut runs = Vec::new();
        for table in &self.table.layers {
            let mut of_sims: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
            for (block, owner) in (0..).zip(&table.owners) {
                if let Some(owner) = owner {
                    of_sims.entry(*owner).or_default().push(block);
                }
            }
            for (sim, blocks) in of_sims {
                runs.push((
                    table.layer,
                    self.table.sims[usize::from(sim)].id.clone(),
                    blocks,
                ));
            }
        }
        runs
    }
}

/// Whether a layer with the closed blocks `closed` is full: all its busy blocks are closed, or
/// all its blocks when the cut has no busy one.
fn is_full(cut: &MapCut, closed: &[u16]) -> bool {
    let any_busy = cut.blocks().iter().any(|block| block.busy);
    (0..)
        .zip(cut.blocks())
        .filter(|(_, block)| block.busy || !any_busy)
        .all(|(number, _)| closed.binary_search(&number).is_ok())
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_content::map_cut::MapBlock;
    use nw_sim_core::CellGrid;

    use super::*;

    /// The side of a cell of [`strip`].
    pub(crate) const CELL_M: f32 = 100.0;
    const GENERATION: u64 = 100;
    const VERSION: u64 = 4;
    const WAIT_MS: u64 = 1_000;

    /// A map of one row of blocks, each one cell: (weight, busy) from the west.
    pub(crate) fn strip(blocks: &[(u64, bool)]) -> Arc<MapCut> {
        let width = blocks.len() as f32 * CELL_M;
        let grid = CellGrid::new(width, CELL_M, CELL_M).expect("grid");
        let cells = (0..).take(blocks.len()).collect();
        let blocks = blocks
            .iter()
            .map(|(weight, busy)| MapBlock {
                weight: *weight,
                busy: *busy,
                settlement: None,
            })
            .collect();
        Arc::new(MapCut::new(grid, cells, blocks).expect("cut"))
    }

    /// The middle of block `block` of a [`strip`].
    pub(crate) fn in_block(block: u16) -> Position {
        Position {
            x: (f32::from(block) + 0.5) * CELL_M,
            y: CELL_M / 2.0,
            z: 0.0,
        }
    }

    pub(crate) fn layer(number: u16) -> LayerId {
        LayerId::try_from(number).expect("a layer")
    }

    fn id(name: &str) -> BusId {
        BusId::try_from(name.to_owned()).expect("id")
    }

    pub(crate) fn sim(name: &str, number: u16, blocks: &[u16]) -> BlockSim {
        BlockSim {
            slot: SimSlot {
                id: id(name),
                generation: GENERATION,
            },
            layer: layer(number),
            blocks: blocks.to_vec(),
            takes_players: true,
            players: 0,
        }
    }

    #[test]
    fn one_sim_gets_the_whole_map_and_two_sims_share_it_by_weight() {
        let mut owners =
            BlockOwners::new(strip(&[(60, true), (10, false), (20, false), (50, true)]));
        owners.share(&[sim("a", 1, &[])]);
        assert_eq!(owners.blocks_of(layer(1), &id("a")), [0, 1, 2, 3]);
        owners.share(&[sim("a", 1, &[]), sim("b", 1, &[])]);
        let a = owners.blocks_of(layer(1), &id("a"));
        let b = owners.blocks_of(layer(1), &id("b"));
        assert_eq!(a.len() + b.len(), 4);
        // Each sim has one busy block beside a quiet one.
        assert_ne!(a.contains(&0), a.contains(&3), "{a:?} {b:?}");
        assert!(a.len() == 2 && b.len() == 2, "{a:?} {b:?}");
    }

    #[test]
    fn a_dead_sim_gives_its_blocks_to_the_others_and_nothing_else_moves() {
        let mut owners = BlockOwners::new(strip(&[(10, false); 6]));
        let sims = [sim("a", 1, &[]), sim("b", 1, &[]), sim("c", 1, &[])];
        owners.share(&sims);
        let before = owners.blocks_of(layer(1), &id("a"));
        owners.share(&sims[..2]);
        let after = owners.blocks_of(layer(1), &id("a"));
        assert!(before.iter().all(|block| after.contains(block)));
        assert_eq!(after.len(), 3);
        assert_eq!(owners.blocks_of(layer(1), &id("b")).len(), 3);
    }

    #[test]
    fn a_restarted_director_takes_the_blocks_that_the_sims_run() {
        let mut owners = BlockOwners::new(strip(&[(10, false); 4]));
        owners.share(&[sim("a", 1, &[0, 3]), sim("b", 1, &[1, 2])]);
        assert_eq!(owners.blocks_of(layer(1), &id("a")), [0, 3]);
        assert_eq!(owners.blocks_of(layer(1), &id("b")), [1, 2]);
    }

    #[test]
    fn each_layer_has_the_whole_map_and_its_own_sims() {
        let cut = strip(&[(10, true), (10, false)]);
        let mut owners = BlockOwners::new(cut);
        let mut sims = [sim("a", 1, &[]), sim("b", 2, &[])];
        sims[1].takes_players = false;
        sims[1].players = 7;
        owners.share(&sims);
        let shared = SimSlot {
            id: id("t"),
            generation: GENERATION,
        };
        let assignment = Assignment::new(VERSION, &owners, &sims, vec![shared.clone()], WAIT_MS);
        for block in [0, 1] {
            let at = in_block(block);
            assert_eq!(assignment.sim_at(layer(1), at), Some(&sims[0].slot));
            assert_eq!(assignment.sim_at(layer(2), at), Some(&sims[1].slot));
            assert!(assignment.is_open_at(layer(1), at));
            assert!(!assignment.is_open_at(layer(2), at), "its sim is closed");
        }
        assert_eq!(assignment.sim_at(layer(3), in_block(0)), None);
        let table = assignment.table();
        assert_eq!(table.version, VERSION);
        assert_eq!(table.sims.last(), Some(&shared));
        assert_eq!(
            table
                .layers
                .iter()
                .map(|layer| (layer.full, layer.players))
                .collect::<Vec<_>>(),
            [(false, 0), (true, 7)]
        );
        assert_eq!(
            assignment.runs(),
            [
                (layer(1), id("a"), vec![0, 1]),
                (layer(2), id("b"), vec![0, 1])
            ]
        );
    }

    #[test]
    fn a_layer_is_full_when_its_busy_blocks_are_closed() {
        let cut = strip(&[(10, true), (10, false), (10, true)]);
        assert!(!is_full(&cut, &[0]));
        assert!(!is_full(&cut, &[0, 1]));
        assert!(is_full(&cut, &[0, 2]), "the quiet block may be open");
        let quiet = strip(&[(10, false), (10, false)]);
        assert!(!is_full(&quiet, &[0]));
        assert!(is_full(&quiet, &[0, 1]));
    }
}
