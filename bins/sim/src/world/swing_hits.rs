//! One hit per swing per `DamageKey` and target ([`crate::mob_ai::SwingHit`]).

use crate::mob_ai::SwingHit;

/// The damage keys of a mob's last swing that hit, with the target each hit.
#[derive(Debug, Clone, Default)]
pub(super) struct SwingHits {
    swing: u32,
    struck: Vec<(String, u64)>,
}

impl SwingHits {
    /// Whether `hit` may land on `target`: not when a window of the same swing and key hit it
    /// already. A landing hit is kept; a new swing forgets the old one's.
    pub(super) fn first(&mut self, hit: &SwingHit, target: u64) -> bool {
        if self.swing != hit.swing {
            self.swing = hit.swing;
            self.struck.clear();
        }
        let known = self
            .struck
            .iter()
            .any(|(key, struck)| *struck == target && *key == hit.key);
        if !known {
            self.struck.push((hit.key.clone(), target));
        }
        !known
    }

    /// Whether swing `swing` hit `target` already, under any damage key.
    pub(super) fn struck(&self, swing: u32, target: u64) -> bool {
        self.swing == swing && self.struck.iter().any(|(_, struck)| *struck == target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u64 = 1;
    const OTHER_TARGET: u64 = 2;

    fn hit(swing: u32, key: &str) -> SwingHit {
        SwingHit {
            swing,
            key: key.to_owned(),
        }
    }

    #[test]
    fn a_key_hits_each_target_once_per_swing() {
        let mut hits = SwingHits::default();
        assert!(hits.first(&hit(1, "atk1"), TARGET));
        assert!(!hits.first(&hit(1, "atk1"), TARGET), "same swing and key");
        assert!(hits.first(&hit(1, "atk1"), OTHER_TARGET), "another target");
        assert!(hits.first(&hit(1, "atk2"), TARGET), "another key");
        assert!(hits.first(&hit(2, "atk1"), TARGET), "the next swing");
    }

    #[test]
    fn a_swing_knows_whom_it_hit() {
        let mut hits = SwingHits::default();
        hits.first(&hit(1, "atk1"), TARGET);
        assert!(hits.struck(1, TARGET));
        assert!(!hits.struck(1, OTHER_TARGET), "another target");
        assert!(!hits.struck(2, TARGET), "another swing");
    }
}
