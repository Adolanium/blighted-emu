// SPDX-License-Identifier: MIT OR Apache-2.0
//! The territories of the open world as the client's territory detector sees them, for the light
//! client bot (which reads no server crate): their shapes, and the level objects ("plots") that
//! the client names when the player goes into or out of one (2297, 6416).
//! `content-tool territory-plots` writes them.

use serde::{Deserialize, Serialize};

/// The territories of the open world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TerritoryPlots {
    /// Each territory that has a plot.
    pub territories: Vec<PlottedTerritory>,
}

/// One zone, area or point of interest with its plots.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlottedTerritory {
    /// Its `TerritoryID`.
    pub territory: u16,
    /// The corners of its shape on the ground, east and north, m.
    pub corners: Vec<[f32; 2]>,
    /// The circle around it that discovers it, when it has one.
    pub circle: Option<PlotCircle>,
    /// What its shape unlocks (`ChartedAchievement`).
    pub charted: Option<PlotAchievement>,
    /// What its circle unlocks (`DiscoveredAchievement`).
    pub discovered: Option<PlotAchievement>,
    /// Its plots.
    pub plots: Vec<Plot>,
}

/// A circle on the ground, m.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PlotCircle {
    /// Its centre, east and north.
    pub centre: [f32; 2],
    /// Its radius (`DiscoveryRadius`).
    pub radius: f32,
}

/// An achievement that the player gets for a territory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotAchievement {
    /// The CRC-32 of its lowercase id.
    pub crc: u32,
    /// Its bit in the player's achievement bitset.
    pub bit: u32,
}

/// The level object that holds the `TerritoryComponent` of a territory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Plot {
    /// Its GDE id.
    pub id: u64,
    /// The XOR of the ids of the slice's top entity and of the entity that holds the component.
    pub child: u64,
    /// The id of the component, as the slice stores it.
    pub component: u64,
    /// Its place, east and north, m.
    pub place: [f32; 2],
    /// The client puts the phase of the plot's sector in its id. A zone and an omnipresent area
    /// have no phase (Observed: 991 of 991 plots of retail 2297 calls).
    pub phased: bool,
    /// The phasing area whose shape holds it (`PhasingBoundsMargin`).
    pub phasing_area: Option<u32>,
}

impl Plot {
    /// The facet target of the component: the `extra` field of 2297 and 6416.
    pub const fn target(&self) -> u64 {
        (self.id ^ self.child).wrapping_add(self.component)
    }
}

/// Whether the polygon `corners` holds the ground point `at`: a line from the point crosses its
/// edges an odd number of times.
pub fn polygon_holds(corners: &[[f32; 2]], [x, y]: [f32; 2]) -> bool {
    let Some(mut previous) = corners.last().copied() else {
        return false;
    };
    let mut inside = false;
    for corner in corners {
        let ([x1, y1], [x2, y2]) = (previous, *corner);
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
        previous = *corner;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first plot of a retail 2297: the watchtower 40148 of the start beach
    /// (`cf8ea04cc45ecb33`, `extra` `1f3ec1f5325679ad`).
    #[test]
    fn the_target_of_a_plot_is_the_extra_field_of_the_calls() {
        let watchtower = Plot {
            id: 0xcf8e_a04c_c45e_cb33,
            component: 0x4fb0_21a8_6df7_ae7a,
            ..Plot::default()
        };
        assert_eq!(watchtower.target(), 0x1f3e_c1f5_3256_79ad);
    }

    #[test]
    fn a_polygon_that_is_not_convex_holds_its_points_only() {
        let corner = [
            [0.0, 0.0],
            [4.0, 0.0],
            [4.0, 1.0],
            [1.0, 1.0],
            [1.0, 4.0],
            [0.0, 4.0],
        ];
        assert!(polygon_holds(&corner, [3.0, 0.5]));
        assert!(!polygon_holds(&corner, [3.0, 3.0]));
        assert!(!polygon_holds(&[], [0.0, 0.0]));
    }
}
