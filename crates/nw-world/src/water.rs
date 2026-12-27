// SPDX-License-Identifier: AGPL-3.0-or-later
//! The water of a level (water study 2026-09-20): the surface of the sea, the lakes, the rivers
//! and the ponds, from the level's region water trees
//! (`sharedassets/coatlicue/<level>/regions/r_+XX_+YY/region.waterqt`: an ObjectStream with
//! `regionSize` and a list of quadtree nodes, each a `height`, a `floorHeight` and `flags`).
//!
//! The nodes are in breadth-first order: node 0 is the whole region, a node whose height is
//! [`INNER_NODE_HEIGHT`] has four children, the next four unused nodes, low x and low y first
//! (child `q` covers x half `q & 1` and y half `q >> 1`). Any other node is a leaf with one
//! surface and floor for its whole square. The flags' first byte gives the water kind for fishing
//! (sea `0x0a`, lake or river `0x07`, pond `0x04`). Retail: every sea leaf holds the level's ocean level (open world
//! 40.0, 350,020 leaves; tutorial 20.0, 8,899 leaves); the own state's water depth followed the
//! leaf heights of the lakes of an open-world capture and of the tutorial sea.
//!
//! The file is the shared header of `nw_content::container` with magic `NWWA`, then a postcard
//! body of one [`WaterMap`]. `content-tool water` writes version 2 with the literal floor of
//! each leaf. Version 1 can still be loaded, with no lower limit on the depth.

use std::path::Path;

use nw_content::container::{
    ContainerError, ContainerSpec, decode_value, encode_value, read_file, write_file,
};
use nw_content::layout::{ContentLayout, WATER};
use serde::{Deserialize, Serialize};

/// First 4 bytes of every water file.
pub const WATER_MAGIC: [u8; 4] = *b"NWWA";
/// Current water file format version.
pub const WATER_FORMAT_VERSION: u16 = 2;
/// Version of the record types. Raise it when a type in this module changes.
pub const WATER_SCHEMA_VERSION: u32 = 2;
/// Header fields of the water file.
pub const WATER_CONTAINER: ContainerSpec = ContainerSpec {
    magic: WATER_MAGIC,
    format_version: WATER_FORMAT_VERSION,
    schema_hash: WATER_SCHEMA_VERSION,
};

const WATER_V1: ContainerSpec = ContainerSpec {
    magic: WATER_MAGIC,
    format_version: 1,
    schema_hash: 1,
};

// Postcard encodes fields in declaration order. A default on the new field would
// instead consume the next field in each v1 node.
#[derive(Deserialize)]
struct MapV1 {
    level: String,
    region_size_m: f32,
    regions: Vec<RegionV1>,
}

#[derive(Deserialize)]
struct RegionV1 {
    x: u32,
    y: u32,
    nodes: Vec<(f32, u32)>,
    first_child: Vec<u32>,
}

impl From<MapV1> for WaterMap {
    fn from(old: MapV1) -> Self {
        Self {
            level: old.level,
            region_size_m: old.region_size_m,
            regions: old
                .regions
                .into_iter()
                .map(|region| WaterRegion {
                    x: region.x,
                    y: region.y,
                    nodes: region
                        .nodes
                        .into_iter()
                        .map(|(height, flags)| WaterNode {
                            height,
                            floor_height: f32::NEG_INFINITY,
                            flags,
                        })
                        .collect(),
                    first_child: region.first_child,
                })
                .collect(),
        }
    }
}

/// The shift of a leaf's stored flags (the file's four big-endian bytes) down to their first
/// byte, the water's kind: a sea leaf stores `0x0a00_0000` (`content-tool water`), and the kind
/// bits (fishable `1 << 1`, fresh `1 << 2`, salt `1 << 3`, `nw_content::fishing::WaterType`)
/// are of that byte. Observed: the lake west of retail `16_side_11_feedifrit`'s fishing place
/// (6473.6, 9155.9) stores `0x0700_0000`.
const KIND_SHIFT: u32 = 24;
/// The height of a node that has children (with floor height 65535 and flags 0).
pub const INNER_NODE_HEIGHT: f32 = 65_535.0;
/// Children of an inner node.
const CHILDREN: u32 = 4;
/// The bit of a child's x half in its index.
const X_HALF: u32 = 1;
/// The shift of a child's y half in its index.
const Y_HALF_SHIFT: u32 = 1;

/// One node of a region's water tree.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WaterNode {
    /// The water surface of a leaf, m; [`INNER_NODE_HEIGHT`] for a node with children.
    pub height: f32,
    /// Inclusive lower bound in metres. A v1 map uses negative infinity for its absent floor.
    pub floor_height: f32,
    /// Fishing kind (the file's big-endian `flags`). Zero means no kind.
    pub flags: u32,
}

impl WaterNode {
    /// Whether the node has children.
    fn is_inner(self) -> bool {
        self.height.to_bits() == INNER_NODE_HEIGHT.to_bits()
    }
}

/// The water tree of one region.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaterRegion {
    /// The region's column (`XX` of `r_+XX_+YY`).
    pub x: u32,
    /// The region's row (`YY`).
    pub y: u32,
    /// The nodes in the file's order.
    pub nodes: Vec<WaterNode>,
    /// Per node, the index of its first child; 0 for a leaf.
    pub first_child: Vec<u32>,
}

impl WaterRegion {
    /// The tree of region (`x`, `y`) from its nodes in the file's order. `None` when the inner
    /// nodes do not name exactly the nodes there are.
    pub fn from_nodes(x: u32, y: u32, nodes: Vec<WaterNode>) -> Option<Self> {
        let count = u32::try_from(nodes.len()).ok()?;
        let mut next = 1;
        let first_child = nodes
            .iter()
            .map(|node| {
                if node.is_inner() {
                    let first = next;
                    next += CHILDREN;
                    first
                } else {
                    0
                }
            })
            .collect();
        (count > 0 && next == count).then_some(Self {
            x,
            y,
            nodes,
            first_child,
        })
    }

    /// The leaf at the local place (`x`, `y`) of a region of `size` metres.
    fn leaf_at(&self, x: f32, y: f32, size: f32) -> Option<WaterNode> {
        let (mut left, mut bottom, mut side) = (0.0, 0.0, size);
        let mut index = 0_usize;
        loop {
            let node = *self.nodes.get(index)?;
            // The saved index also preserves the original v1 tree topology.
            let first = *self.first_child.get(index)?;
            if first == 0 {
                return Some(node);
            }
            if usize::try_from(first).ok()? <= index {
                return None;
            }
            side /= 2.0;
            let east = x >= left + side;
            let north = y >= bottom + side;
            if east {
                left += side;
            }
            if north {
                bottom += side;
            }
            let quadrant = u32::from(east) * X_HALF + (u32::from(north) << Y_HALF_SHIFT);
            index = usize::try_from(first.checked_add(quadrant)?).ok()?;
        }
    }
}

/// The water of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaterMap {
    /// The level folder name.
    pub level: String,
    /// The side of one region, m (`regionSize`).
    pub region_size_m: f32,
    /// The regions with a water tree.
    pub regions: Vec<WaterRegion>,
}

impl WaterMap {
    /// The water surface at (`x`, `y`), m: the height of the leaf there when it holds water.
    /// `None` on dry land and outside every region with a water tree.
    pub fn surface_at(&self, x: f32, y: f32) -> Option<f32> {
        self.water_leaf(x, y).map(|leaf| leaf.height)
    }

    /// Surface used for character depth at a given elevation. Above the surface the
    /// caller clamps depth to zero. Below the floor there is no water from this leaf.
    /// Client 25810808 at 0x146a0f0b8 reads the two heights without the fishing flags.
    pub fn surface_at_height(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        if !z.is_finite() {
            return None;
        }
        let leaf = self.leaf_at(x, y)?;
        if leaf.floor_height == f32::NEG_INFINITY {
            return (leaf.flags != 0).then_some(leaf.height);
        }
        (leaf.height > leaf.floor_height && z >= leaf.floor_height).then_some(leaf.height)
    }

    /// The water flags at (`x`, `y`) where water is there (sea `0x0a`, lake or river `0x07`,
    /// pond `0x04`): the first byte of the leaf's stored flags ([`KIND_SHIFT`]); `None` on dry
    /// land and outside every region with a water tree.
    pub fn flags_at(&self, x: f32, y: f32) -> Option<u32> {
        self.water_leaf(x, y).map(|leaf| leaf.flags >> KIND_SHIFT)
    }

    /// The leaf at (`x`, `y`) when it holds water.
    fn water_leaf(&self, x: f32, y: f32) -> Option<WaterNode> {
        self.leaf_at(x, y).filter(|leaf| leaf.flags != 0)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "region indices of a level are a few dozen, checked not negative"
    )]
    fn leaf_at(&self, x: f32, y: f32) -> Option<WaterNode> {
        let size = self.region_size_m;
        if !x.is_finite() || !y.is_finite() || size <= 0.0 {
            return None;
        }
        let (region_x, region_y) = ((x / size).floor(), (y / size).floor());
        if region_x < 0.0 || region_y < 0.0 {
            return None;
        }
        let (index_x, index_y) = (region_x as u32, region_y as u32);
        let region = self
            .regions
            .iter()
            .find(|region| region.x == index_x && region.y == index_y)?;
        region.leaf_at(x - region_x * size, y - region_y * size, size)
    }

    /// Encodes the water map with its header.
    pub fn to_bytes(&self, client_build: &str) -> Result<Vec<u8>, ContainerError> {
        encode_value(&WATER_CONTAINER, client_build, self)
    }

    /// Checks the header, then decodes the water map.
    pub fn from_bytes(bytes: &[u8], expected_build: &str) -> Result<Self, ContainerError> {
        match decode_value(&WATER_CONTAINER, bytes, expected_build) {
            Err(ContainerError::UnsupportedVersion { found: 1 }) => {
                decode_value::<MapV1>(&WATER_V1, bytes, expected_build).map(Self::from)
            }
            result => result,
        }
    }

    /// Writes the water file to `path`, creating parent folders.
    pub fn save(&self, path: &Path, client_build: &str) -> Result<(), ContainerError> {
        write_file(path, &self.to_bytes(client_build)?)
    }

    /// Reads and checks the water file of `level` of `layout`.
    pub fn load(layout: &ContentLayout, level: &str) -> Result<Self, ContainerError> {
        Self::from_bytes(
            &read_file(&layout.level_file(WATER, level))?,
            layout.client_build(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tutorial's region size, m, its sea and one of its ponds.
    const REGION_M: f32 = 1024.0;
    const SEA_M: f32 = 20.0;
    const POND_M: f32 = 22.331;
    /// The stored flags of a sea and a pond leaf, and their kind bytes.
    const SEA: u32 = 0x0a00_0000;
    const POND: u32 = 0x0400_0000;
    const SEA_KIND: u32 = 0x0a;
    const POND_KIND: u32 = 0x04;
    const DRY: u32 = 0;
    const BUILD: &str = "25810808";

    const fn inner() -> WaterNode {
        WaterNode {
            height: INNER_NODE_HEIGHT,
            floor_height: INNER_NODE_HEIGHT,
            flags: 0,
        }
    }

    const fn leaf(height: f32, flags: u32) -> WaterNode {
        WaterNode {
            height,
            floor_height: 0.0,
            flags,
        }
    }

    /// Region (0, 0): the south-west quarter split again (sea, pond, dry, sea), the other
    /// quarters dry, sea, sea.
    fn map() -> WaterMap {
        let nodes = vec![
            inner(),
            inner(),
            leaf(0.0, DRY),
            leaf(SEA_M, SEA),
            leaf(SEA_M, SEA),
            leaf(SEA_M, SEA),
            leaf(POND_M, POND),
            leaf(0.0, DRY),
            leaf(SEA_M, SEA),
        ];
        WaterMap {
            level: "ftue_v2".to_owned(),
            region_size_m: REGION_M,
            regions: vec![WaterRegion::from_nodes(0, 0, nodes).expect("a whole tree")],
        }
    }

    #[test]
    fn a_place_takes_the_surface_of_its_leaf() {
        let map = map();
        // The south-west quarter's quarters, 256 m each.
        assert_eq!(map.surface_at(100.0, 100.0), Some(SEA_M));
        assert_eq!(map.surface_at(300.0, 100.0), Some(POND_M));
        assert_eq!(map.surface_at(100.0, 300.0), None, "dry");
        assert_eq!(map.surface_at(300.0, 300.0), Some(SEA_M));
        // The other quarters, 512 m each: south-east dry, north-west and north-east sea.
        assert_eq!(map.surface_at(700.0, 100.0), None);
        assert_eq!(map.surface_at(100.0, 700.0), Some(SEA_M));
        assert_eq!(map.surface_at(700.0, 700.0), Some(SEA_M));
        assert_eq!(map.surface_at(1100.0, 100.0), None, "no region");
        assert_eq!(map.surface_at(-1.0, 100.0), None);
    }

    #[test]
    fn character_depth_uses_the_water_column_even_without_a_fishing_kind() {
        let mut map = map();
        assert_eq!(map.surface_at_height(100.0, 100.0, -0.01), None);
        assert_eq!(map.surface_at_height(100.0, 100.0, 0.0), Some(SEA_M));
        assert_eq!(
            map.surface_at_height(100.0, 100.0, SEA_M + 1.0),
            Some(SEA_M)
        );
        assert_eq!(map.surface_at_height(100.0, 300.0, 0.0), None);
        assert_eq!(map.surface_at_height(100.0, 100.0, f32::NAN), None);
        map.regions[0].nodes[6] = WaterNode {
            height: POND_M,
            floor_height: 20.5,
            flags: 0,
        };
        assert_eq!(map.surface_at_height(300.0, 100.0, 20.49), None);
        assert_eq!(map.surface_at_height(300.0, 100.0, 20.5), Some(POND_M));
        assert_eq!(map.flags_at(300.0, 100.0), None);
    }

    #[test]
    fn v1_keeps_dry_leaves_and_unbounded_depth_after_migration() {
        let nodes = vec![
            (INNER_NODE_HEIGHT, DRY),
            (SEA_M, SEA),
            (0.0, DRY),
            (POND_M, POND),
            (SEA_M, SEA),
        ];
        let regions = vec![(0u32, 0u32, nodes, vec![1u32, 0, 0, 0, 0])];
        let bytes =
            encode_value(&WATER_V1, BUILD, &("ftue_v2", REGION_M, regions)).expect("encode v1");
        let old = WaterMap::from_bytes(&bytes, BUILD).expect("decode v1");
        assert!(WaterMap::from_bytes(&bytes, "1").is_err());
        assert_eq!(old.surface_at_height(100.0, 100.0, -1.0), Some(SEA_M));
        assert_eq!(old.surface_at_height(700.0, 100.0, -1.0), None);
        assert_eq!(old.flags_at(100.0, 700.0), Some(POND_KIND));
        let mut damaged = bytes;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(WaterMap::from_bytes(&damaged, BUILD).is_err());
        let upgraded = old.to_bytes(BUILD).expect("encode v2");
        assert_eq!(
            WaterMap::from_bytes(&upgraded, BUILD).expect("decode v2"),
            old
        );
    }

    #[test]
    fn a_place_takes_the_flags_of_its_leaf() {
        let map = map();
        assert_eq!(map.flags_at(100.0, 100.0), Some(SEA_KIND));
        assert_eq!(map.flags_at(300.0, 100.0), Some(POND_KIND));
        assert_eq!(map.flags_at(100.0, 300.0), None, "dry");
        assert_eq!(map.flags_at(1100.0, 100.0), None, "no region");
    }

    #[test]
    fn a_tree_whose_inner_nodes_miss_children_is_refused() {
        assert_eq!(WaterRegion::from_nodes(0, 0, vec![inner()]), None);
        assert_eq!(WaterRegion::from_nodes(0, 0, Vec::new()), None);
        assert!(WaterRegion::from_nodes(0, 0, vec![leaf(SEA_M, SEA)]).is_some());
    }

    #[test]
    fn the_water_file_round_trips_and_checks_its_build() {
        let map = map();
        let bytes = map.to_bytes(BUILD).expect("encode");
        assert_eq!(bytes[..WATER_MAGIC.len()], WATER_MAGIC);
        assert_eq!(WaterMap::from_bytes(&bytes, BUILD).expect("decode"), map);
        assert!(WaterMap::from_bytes(&bytes, "1").is_err());
    }
}
