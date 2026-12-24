// SPDX-License-Identifier: MIT OR Apache-2.0
//! The hit volumes of each creature slice, for the light client bot (which reads no server
//! crate): what a client names when a pellet of its spread shot hits (2719).
//! `content-tool hit-volumes` writes them from the install.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The hit volumes of the creature slices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitVolumes {
    /// The volumes of a slice, by its asset in hex.
    pub slices: BTreeMap<String, Vec<HitVolume>>,
}

/// One hit volume of a slice: a capsule (a sphere when its ends are one point) in the creature's
/// root space, x right, y forward, z up, mm.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitVolume {
    /// The XOR of the ids of the slice's top entity and of the entity that holds the volume.
    pub child: u64,
    /// The id of its component, as the slice stores it.
    pub component: u64,
    /// One end of its core segment.
    pub from_mm: [i32; 3],
    /// The other end.
    pub to_mm: [i32; 3],
    /// Its radius.
    pub radius_mm: u32,
}

impl HitVolume {
    /// The facet target of this volume on the creature of facet entity `entity`: how a spread
    /// shot names it (Observed: 211 of 216 groups of retail hits, 652 targets).
    pub const fn target(&self, entity: u64) -> u64 {
        (entity ^ self.child).wrapping_add(self.component)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_the_entity_with_the_child_and_the_component() {
        let volume = HitVolume {
            child: 0b0110,
            component: u64::MAX,
            ..HitVolume::default()
        };
        assert_eq!(volume.target(0b0011), 0b0101 - 1);
    }
}
