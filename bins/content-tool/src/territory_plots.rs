// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool territory-plots`: the territories of the open world with the level objects the
//! client names for them ([`nw_formats::territory_plots`]), for the light client bot, from the
//! merged world file, the territory area file, the merged bundle and the install.
//!
//! A plot is a capital whose slice (`POI_CapitalPlot`, `Area_CapitalPlot`, `Zone_CapitalPlot`)
//! has a `TerritoryComponent`. No level data names its territory. Observed: it is the smallest
//! territory shape that holds the plot, a zone for a component that is no point of interest
//! (`m_isPOITerritory`), in 1,074 of the 1,087 plots of the level that retail calls name. The calls
//! give the territory of the other 13 ([`PLOT_TERRITORIES`], [`PLOTS_WITHOUT_SHAPE`]). Inferred:
//! the rule holds for the plots that no retail call names.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::ContentBundle;
use nw_content::achievements::AchievementIndexes;
use nw_content::generated::TerritoryDefinition;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, TERRITORY_PLOTS};
use nw_content::service_table;
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetKey, paths_of};
use nw_formats::objectstream::{UUID_SIZE, lowercase_crc32};
use nw_formats::territory_plots::{
    Plot, PlotAchievement, PlotCircle, PlottedTerritory, TerritoryPlots,
};
use nw_world::capitals::{capital_asset, capital_id};
use nw_world::records::WorldFile;
use nw_world::territory_areas::{LevelTerritoryAreas, TerritoryArea};

use crate::collision::SliceEntities;
use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, asset_catalog};

/// `{26FAB258-3735-4A44-989E-4EC2FEDAC2B8}`: `TerritoryComponent` (client class table).
const TERRITORY_COMPONENT_TYPE: [u8; UUID_SIZE] = [
    0x26, 0xfa, 0xb2, 0x58, 0x37, 0x35, 0x4a, 0x44, 0x98, 0x9e, 0x4e, 0xc2, 0xfe, 0xda, 0xc2, 0xb8,
];
/// The field of [`TERRITORY_COMPONENT_TYPE`] that is off for a zone.
const IS_POI_FIELD: &str = "m_isPOITerritory";
/// The field of [`TERRITORY_COMPONENT_TYPE`] that is on for a plot the client always has.
const IS_OMNIPRESENT_FIELD: &str = "m_isOmnipresentStartup";
/// The part of a slice name that marks a plot, lowercase.
const PLOT_SLICE_MARK: &str = "_capitalplot";
/// How far outside a shape a plot may stand and still belong to it, m (Observed: the plot of
/// 10214 stands 0.1 m outside its shape).
const SHAPE_EDGE_M: f32 = 1.0;
/// Plots that the smallest shape does not give their territory (Observed: retail 2297 and 6416).
const PLOT_TERRITORIES: [(u64, u16); 10] = [
    (0x17e6_1e88_5536_4d3b, 9010),
    (0xd06d_2ddc_0f2a_7ee3, 9042),
    (0xaa5a_fbcf_e4fd_53db, 9152),
    (0x9e8b_0349_9d52_d2e3, 40_164),
    (0x9840_7ac7_f020_4c93, 9159),
    (0x3811_dc64_81b8_398b, 40_412),
    (0xfad7_eb8d_9b99_1933, 9078),
    (0x4594_a880_3202_3eab, 20_332),
    (0x61a2_8715_6cb7_885b, 9166),
    (0x0936_d906_c4db_9313, 9139),
];
/// The plots of territory 9019 (Observed: retail 6416 in South Windsward). The one shape with
/// that id lies 6 km away, in another zone: the shape the client uses is Unknown.
const PLOTS_WITHOUT_SHAPE: [u64; 3] = [
    0xac76_96f0_299b_d783,
    0xd1da_9473_4d11_f423,
    0xa609_4bf2_2bca_31cb,
];

/// What `territory-plots` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerritoryPlotsReport {
    /// The file.
    pub path: PathBuf,
    /// The territories with a plot.
    pub territories: usize,
    /// Their plots.
    pub plots: usize,
    /// The plots that belong to no territory.
    pub without_territory: usize,
}

/// The `TerritoryComponent` of a plot slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlotSlice {
    child: u64,
    component: u64,
    zone: bool,
    phased: bool,
}

impl PlotSlice {
    /// The component in the slice `entities`; `None` when it has none.
    fn of(entities: &SliceEntities) -> Option<Self> {
        let top = entities.top()?;
        let (entity, component) = entities
            .components()
            .find(|(_, component)| component.type_id == TERRITORY_COMPONENT_TYPE)?;
        let flag = |field| component.child(lowercase_crc32(field))?.as_bool().ok();
        let zone = !flag(IS_POI_FIELD)?;
        Some(Self {
            child: top ^ entity,
            component: entities.id_of(component)?,
            zone,
            phased: !zone && !flag(IS_OMNIPRESENT_FIELD)?,
        })
    }
}

/// A plot of the level that has no territory yet.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PlacedPlot {
    id: u64,
    place: [f32; 2],
    slice: PlotSlice,
}

/// What the table keeps of a `TerritoryDefinitions` row.
#[derive(Debug, Clone, Default, PartialEq)]
struct TerritoryRow {
    zone: bool,
    /// It has a `PhasingBoundsMargin`: a phasing area.
    phased: bool,
    discovery_radius: Option<f32>,
    charted: Option<PlotAchievement>,
    discovered: Option<PlotAchievement>,
}

impl TerritoryRow {
    fn of(row: &TerritoryDefinition, bits: &AchievementIndexes) -> Self {
        let achievement = |id: &Option<String>| {
            let id = id.as_deref()?.trim();
            Some(PlotAchievement {
                crc: lowercase_crc32(id),
                bit: bits.index(id)?,
            })
        };
        Self {
            zone: row.is_territory == Some(true),
            phased: row
                .phasing_bounds_margin
                .as_deref()
                .is_some_and(|margin| !margin.is_empty()),
            // The radii of the sheet are at most a few hundred metres.
            discovery_radius: row
                .discovery_radius
                .filter(|radius| *radius > 0)
                .map(|radius| radius as f32),
            charted: achievement(&row.charted_achievement),
            discovered: achievement(&row.discovered_achievement),
        }
    }
}

/// Writes the territory plots of `layout`, with the slices of `source`.
///
/// # Errors
///
/// Returns [`ToolError`] when a content file or the paks cannot be read or the table cannot be
/// written.
pub fn write_territory_plots(
    layout: &ContentLayout,
    source: &GameSource,
) -> Result<TerritoryPlotsReport, ToolError> {
    let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let shapes = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?;
    let tables = ContentBundle::load(layout)?.tables;
    let bits = AchievementIndexes::from_tables(&tables);
    let mut rows: BTreeMap<u16, TerritoryRow> = BTreeMap::new();
    for row in tables
        .territory_definition
        .iter()
        .flat_map(|table| &table.rows)
    {
        if let Ok(territory) = u16::try_from(row.territory_id) {
            rows.entry(territory)
                .or_insert_with(|| TerritoryRow::of(row, &bits));
        }
    }
    let plots = placed_plots(&world, source)?;
    let (table, without_territory) = territories_of(&plots, &shapes.areas, &rows);
    let path = layout.file(TERRITORY_PLOTS);
    service_table::write(&table, &path)?;
    Ok(TerritoryPlotsReport {
        path,
        territories: table.territories.len(),
        plots: table
            .territories
            .iter()
            .map(|territory| territory.plots.len())
            .sum(),
        without_territory,
    })
}

/// The plots of the capitals of `world`, with their slices read from `source`.
fn placed_plots(world: &WorldFile, source: &GameSource) -> Result<Vec<PlacedPlot>, ToolError> {
    let capitals: Vec<_> = world
        .capitals
        .iter()
        .filter(|capital| capital.slice_name.to_lowercase().contains(PLOT_SLICE_MARK))
        .filter_map(|capital| Some((capital, capital_asset(&capital.slice_asset_id)?)))
        .collect();
    let wanted: HashSet<AssetKey> = capitals.iter().map(|(_, asset)| *asset).collect();
    let catalog = asset_catalog(source)?.ok_or_else(|| WorldBuildError::MissingFile {
        level: OPEN_WORLD_LEVEL.to_owned(),
        file: ASSET_CATALOG_ENTRY,
    })?;
    let paths = paths_of(&catalog, &wanted).map_err(WorldBuildError::from)?;
    let mut slices = HashMap::new();
    for (path, bytes) in read_entries(source, &paths.values().cloned().collect())? {
        if let Some(slice) = PlotSlice::of(&SliceEntities::read(&path, &bytes)?) {
            slices.insert(path, slice);
        }
    }
    Ok(capitals
        .into_iter()
        .filter_map(|(capital, asset)| {
            let [east, north, _] = capital.position;
            Some(PlacedPlot {
                id: capital_id(&capital.id)?,
                place: [east, north],
                slice: *slices.get(paths.get(&asset)?)?,
            })
        })
        .collect())
}

/// The territories of `plots` by the shapes `shapes` and the definitions `rows`, and how many plots
/// belong to none.
fn territories_of(
    plots: &[PlacedPlot],
    shapes: &[TerritoryArea],
    rows: &BTreeMap<u16, TerritoryRow>,
) -> (TerritoryPlots, usize) {
    let phasing: Vec<&TerritoryArea> = shapes
        .iter()
        .filter(|shape| rows.get(&shape.territory).is_some_and(|row| row.phased))
        .collect();
    let mut found: BTreeMap<u16, PlottedTerritory> = BTreeMap::new();
    let mut without = 0;
    for plot in plots {
        let Some((shape, row)) = shape_of(plot, shapes, rows) else {
            without += 1;
            continue;
        };
        let [x, y] = plot.place;
        let placed = Plot {
            id: plot.id,
            child: plot.slice.child,
            component: plot.slice.component,
            place: plot.place,
            phased: plot.slice.phased,
            phasing_area: phasing
                .iter()
                .find(|area| area.holds(x, y))
                .map(|area| u32::from(area.territory)),
        };
        found
            .entry(shape.territory)
            .or_insert_with(|| territory_of(shape, row))
            .plots
            .push(placed);
    }
    let territories = found.into_values().collect();
    (TerritoryPlots { territories }, without)
}

/// The shape and the definition of the territory of `plot`.
fn shape_of<'a>(
    plot: &PlacedPlot,
    shapes: &'a [TerritoryArea],
    rows: &'a BTreeMap<u16, TerritoryRow>,
) -> Option<(&'a TerritoryArea, &'a TerritoryRow)> {
    if PLOTS_WITHOUT_SHAPE.contains(&plot.id) {
        return None;
    }
    let known = PLOT_TERRITORIES
        .iter()
        .find_map(|(id, territory)| (*id == plot.id).then_some(*territory));
    shapes
        .iter()
        .filter_map(|shape| Some((shape, rows.get(&shape.territory)?)))
        .filter(|(shape, row)| match known {
            Some(territory) => shape.territory == territory,
            None => (!plot.slice.zone || row.zone) && reaches(shape, plot.place),
        })
        .min_by(|(a, _), (b, _)| ground_size(a).total_cmp(&ground_size(b)))
}

/// The territory of `shape` and `row`, with no plot yet.
fn territory_of(shape: &TerritoryArea, row: &TerritoryRow) -> PlottedTerritory {
    let [east, north, _] = shape.centre;
    PlottedTerritory {
        territory: shape.territory,
        corners: shape.corners.clone(),
        circle: row.discovery_radius.map(|radius| PlotCircle {
            centre: [east, north],
            radius,
        }),
        charted: row.charted,
        discovered: row.discovered,
        plots: Vec::new(),
    }
}

/// Whether `shape` holds the ground point `at` or ends within [`SHAPE_EDGE_M`] of it.
fn reaches(shape: &TerritoryArea, at: [f32; 2]) -> bool {
    shape.holds(at[0], at[1])
        || edges(shape).any(|(from, to)| edge_distance(from, to, at) <= SHAPE_EDGE_M)
}

/// The edges of `shape`.
fn edges(shape: &TerritoryArea) -> impl Iterator<Item = ([f32; 2], [f32; 2])> {
    let next = shape.corners.iter().cycle().skip(1);
    shape.corners.iter().copied().zip(next.copied())
}

/// The distance from `at` to the edge from `from` to `to`, m.
fn edge_distance(from: [f32; 2], to: [f32; 2], at: [f32; 2]) -> f32 {
    let (along_x, along_y) = (to[0] - from[0], to[1] - from[1]);
    let (x, y) = (at[0] - from[0], at[1] - from[1]);
    let length_squared = along_x * along_x + along_y * along_y;
    let part = if length_squared > 0.0 {
        ((x * along_x + y * along_y) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (x - part * along_x).hypot(y - part * along_y)
}

/// Twice the ground that `shape` covers, m².
fn ground_size(shape: &TerritoryArea) -> f32 {
    edges(shape)
        .map(|([x1, y1], [x2, y2])| x1 * y2 - x2 * y1)
        .sum::<f32>()
        .abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: u16 = 7;
    const FARM: u16 = 40_907;
    const BEYOND: [f32; 2] = [500.0, 500.0];

    fn square(territory: u16, half: f32) -> TerritoryArea {
        TerritoryArea {
            territory,
            name: String::new(),
            corners: vec![[-half, -half], [half, -half], [half, half], [-half, half]],
            centre: [1.0, 2.0, 3.0],
        }
    }

    fn plot(id: u64, zone: bool, place: [f32; 2]) -> PlacedPlot {
        PlacedPlot {
            id,
            place,
            slice: PlotSlice {
                child: 1,
                component: 2,
                zone,
                phased: !zone,
            },
        }
    }

    #[test]
    fn a_plot_belongs_to_the_smallest_shape_and_a_zone_plot_to_the_zone() {
        let charted = PlotAchievement { crc: 11, bit: 12 };
        let shapes = [square(ZONE, 100.0), square(FARM, 10.0)];
        let zone = TerritoryRow {
            zone: true,
            ..TerritoryRow::default()
        };
        let farm = TerritoryRow {
            discovery_radius: Some(30.0),
            charted: Some(charted),
            ..TerritoryRow::default()
        };
        let rows = BTreeMap::from([(ZONE, zone), (FARM, farm)]);
        let plots = [
            plot(1, false, [0.0, 0.0]),
            plot(2, false, [10.5, 0.0]),
            plot(3, true, [0.0, 0.0]),
            plot(4, false, BEYOND),
            plot(PLOTS_WITHOUT_SHAPE[0], false, [0.0, 0.0]),
        ];
        let (table, without) = territories_of(&plots, &shapes, &rows);
        assert_eq!(without, 2);
        let ids: Vec<(u16, Vec<u64>)> = table
            .territories
            .iter()
            .map(|found| {
                let plots = found.plots.iter().map(|plot| plot.id).collect();
                (found.territory, plots)
            })
            .collect();
        assert_eq!(ids, [(ZONE, vec![3]), (FARM, vec![1, 2])]);
        let farm = &table.territories[1];
        assert_eq!(farm.charted, Some(charted));
        assert_eq!(farm.discovered, None);
        assert_eq!(farm.circle.map(|circle| circle.centre), Some([1.0, 2.0]));
    }

    #[test]
    fn a_plot_that_retail_names_has_the_territory_of_the_calls() {
        let (id, territory) = PLOT_TERRITORIES[0];
        let shapes = [square(FARM, 10.0), square(territory, 100.0)];
        let rows = [FARM, territory].map(|territory| (territory, TerritoryRow::default()));
        let rows = BTreeMap::from(rows);
        let found = shape_of(&plot(id, false, [0.0, 0.0]), &shapes, &rows);
        assert_eq!(found.map(|(shape, _)| shape.territory), Some(territory));
    }
}
