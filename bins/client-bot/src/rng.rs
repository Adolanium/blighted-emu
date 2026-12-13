// SPDX-License-Identifier: AGPL-3.0-or-later
//! A small seeded random source (SplitMix64): the same seed gives the same build and the same
//! fight.

/// SplitMix64 constants.
const GOLDEN_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
const MIX_1: u64 = 0xbf58_476d_1ce4_e5b9;
const MIX_2: u64 = 0x94d0_49bb_1331_11eb;
const SHIFT_1: u32 = 30;
const SHIFT_2: u32 = 27;
const SHIFT_3: u32 = 31;

/// A seeded random source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// The source of the seed `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// The next number.
    pub const fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN_GAMMA);
        let mut value = self.state;
        value = (value ^ (value >> SHIFT_1)).wrapping_mul(MIX_1);
        value = (value ^ (value >> SHIFT_2)).wrapping_mul(MIX_2);
        value ^ (value >> SHIFT_3)
    }

    /// A number below `bound` (0 when `bound` is 0).
    pub fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next() % bound).unwrap_or_default()
    }

    /// An item of `items`; `None` when there is none.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            items.get(self.below(items.len()))
        }
    }

    /// An item of `weighted`, each as often as its weight; `None` when every weight is 0.
    pub fn weighted<T: Copy>(&mut self, weighted: &[(T, u64)]) -> Option<T> {
        let total: u64 = weighted.iter().map(|(_, weight)| weight).sum();
        if total == 0 {
            return None;
        }
        let mut roll = self.next() % total;
        weighted.iter().find_map(|(item, weight)| {
            let hit = roll < *weight;
            roll = roll.saturating_sub(*weight);
            hit.then_some(*item)
        })
    }

    /// Fisher-Yates.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            items.swap(last, self.below(last + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weighted_pick_skips_a_zero_weight_and_none_has_no_pick() {
        const ROLLS: usize = 200;
        let mut rng = Rng::new(5);
        for _ in 0..ROLLS {
            assert_ne!(rng.weighted(&[('a', 1), ('b', 0), ('c', 3)]), Some('b'));
        }
        assert_eq!(rng.weighted::<char>(&[('a', 0)]), None);
        assert_eq!(rng.weighted::<char>(&[]), None);
    }
}
