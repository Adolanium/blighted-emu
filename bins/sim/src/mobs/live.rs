// SPDX-License-Identifier: AGPL-3.0-or-later
//! The live mobs of a sim, with a grid of their places.
//!
//! Every access that may change a mob goes through [`LiveMobs`] and marks the mob. The grid takes
//! the marked mobs' places before it answers ([`LiveMobs::near`]), so a search for the mobs near a
//! point reads a few buckets and not every mob, and it never misses a mob that moved.

use nw_sim_core::{Position, SpatialGrid};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{Mind, Mob};

/// The width of a bucket of the place grid, in metres (our choice). [`LiveMobs::near`] gives
/// every mob within this distance of a point.
pub const NEAR_REACH_M: f32 = 16.0;

/// The live mobs by spawn index, and where the grid holds each one.
#[derive(Debug, Clone)]
pub(super) struct LiveMobs {
    mobs: FxHashMap<u32, Mob>,
    grid: SpatialGrid<u32>,
    /// The place each mob has in the grid.
    placed: FxHashMap<u32, Position>,
    /// Mobs that may have changed since the grid last took their places.
    touched: FxHashSet<u32>,
}

impl LiveMobs {
    pub(super) fn new() -> Self {
        Self {
            mobs: FxHashMap::default(),
            grid: SpatialGrid::new(NEAR_REACH_M).expect("the bucket width is above 0"),
            placed: FxHashMap::default(),
            touched: FxHashSet::default(),
        }
    }

    pub(super) fn get(&self, index: &u32) -> Option<&Mob> {
        self.mobs.get(index)
    }

    /// The mob `index` to change; it is marked for the grid.
    pub(super) fn get_mut(&mut self, index: &u32) -> Option<&mut Mob> {
        let mob = self.mobs.get_mut(index)?;
        self.touched.insert(*index);
        Some(mob)
    }

    pub(super) fn contains_key(&self, index: &u32) -> bool {
        self.mobs.contains_key(index)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.mobs.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.mobs.len()
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &u32> {
        self.mobs.keys()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&u32, &Mob)> {
        self.mobs.iter()
    }

    pub(super) fn insert(&mut self, index: u32, mob: Mob) -> Option<Mob> {
        self.touched.insert(index);
        self.mobs.insert(index, mob)
    }

    pub(super) fn remove(&mut self, index: &u32) -> Option<Mob> {
        let mob = self.mobs.remove(index)?;
        self.touched.insert(*index);
        Some(mob)
    }

    /// The awake mobs (`Mob::awake`) to change; each one given is marked for the grid. The
    /// others are not given.
    pub(super) fn awake_mut(&mut self) -> impl Iterator<Item = (&u32, &mut Mob)> {
        let touched = &mut self.touched;
        self.mobs
            .iter_mut()
            .filter(|(_, mob)| mob.awake)
            .inspect(move |(index, _)| {
                touched.insert(**index);
            })
    }

    /// The mind of every live mob to change; its place stays, so none is marked for the grid.
    pub(super) fn minds_mut(&mut self) -> impl Iterator<Item = &mut Mind> {
        self.mobs.values_mut().map(|mob| &mut mob.mind)
    }

    /// Every live mob within [`NEAR_REACH_M`] of `at` on the map, and some farther ones, by
    /// spawn index.
    pub(super) fn near(&mut self, at: Position) -> impl Iterator<Item = u32> + '_ {
        self.place_touched();
        self.grid.near(at).map(|(index, _)| index)
    }

    /// Puts the marked mobs at their places in the grid; a mob that left leaves it.
    fn place_touched(&mut self) {
        for index in self.touched.drain() {
            let now = self.mobs.get(&index).map(|mob| mob.position);
            let before = self.placed.get(&index).copied();
            if now == before {
                continue;
            }
            if let Some(before) = before {
                self.grid.remove(index, before);
            }
            match now {
                Some(now) => {
                    self.grid.insert(index, now);
                    self.placed.insert(index, now);
                }
                None => {
                    self.placed.remove(&index);
                }
            }
        }
    }
}
