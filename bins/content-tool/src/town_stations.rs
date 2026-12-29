// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool town-stations`: the settlements' stations and trading posts
//! ([`nw_content::town_stations`]) and the spawned props of every level
//! ([`nw_content::town_props`]), from the game paks.
//!
//! - **Stations.** A settlement slice names each of its craft spawners with its craft and its
//!   look (`m_progressionSpawners`: `m_categoryOption`, `m_prefabSpawner`,
//!   `m_useAlternateSlice`). The settlement progression file ([`PROGRESSION_ENTRY`]) gives the
//!   slice of each craft at each level, in both looks. The slot's territory is the one whose
//!   polygon holds the spawner; where two do, the one with the smaller polygon (Inferred: the
//!   Dunwood settlement stands in the polygons of 16 and 17, and the area slices name it
//!   Dunwood's, 17).
//! - **Props.** Every spawner whose slice is a house plot, a light or an armory
//!   ([`PROP_FOLDERS`]), that the server sends ([`crate::slice_spawns`]). A
//!   spawner is followed from the capitals of its
//!   level through every slice between; a station's tier slices are followed one by one, and a
//!   prop under one of them stands only at that tier. An alias asset is not followed: it picks
//!   what a random encounter spawns.
//! - **Station buildings** are left to their stations ([`crate::station_buildings`]).
//! - **Plot doors.** Every house plot that a capital spawns, through every slice between and
//!   whoever spawns it (a plot that the client spawns itself has no prop row), gives where its
//!   house puts a player that enters it and one that leaves it ([`PlotDoors`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, TOWN_PROPS, TOWN_STATIONS};
use nw_content::service_table;
use nw_content::territory_projects::progression_category;
use nw_content::town_props::{PlotDoors, PropStation, TownPropRow, TownPropsFile};
use nw_content::town_stations::{SliceRow, SlotRow, TownStationsFile, TradingPostRow};
use nw_formats::asset_catalog::{AssetKey, DYNAMIC_SLICE_EXTENSION, SLICES_FOLDER};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::{
    BundleMember, MemberState, PositionInTheWorldReplicatedState, Rotation, Scale, WorldPosition,
};
use nw_world::camps::POSITION;
use nw_world::level_script::{Transform, asset, slice_script};
use nw_world::settlements::TRADING_POST_BUILDING;
use nw_world::slice_components::replicated_components;
use nw_world::stations::StationSlice;
use nw_world::territory_areas::{LevelTerritoryAreas, TerritoryArea};
use nw_world::travel_slices::{descendants, plot_door_entities};

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, capital_levels, position_of, script_placements, slice_root,
};
use crate::error::ToolError;
use crate::slice_spawns::SliceSpawns;
use crate::slice_states::rest_members;

/// The pak entry of the settlement progression.
pub const PROGRESSION_ENTRY: &str = "sharedassets/genericassets/settlementprogression.sprd";
/// The folder of the settlement slices.
const SETTLEMENT_FOLDER: &str = "slices/structures/settlements/v2_settlements/";
/// The folder of the house plots.
const PLOT_FOLDER: &str = "slices/housing/plots/";
/// The folders of the props.
const PROP_FOLDERS: [&str; 3] = [
    PLOT_FOLDER,
    "slices/pois/assembly/crafting/props/lighting/",
    "slices/structures/crafting/armory/",
];
/// The craft name of a trading post.
const TRADING_POST_CATEGORY: &str = "TradingPost";
/// The last upgrade that is a crafting station (Smelting).
const LAST_STATION_UPGRADE: u8 = 9;
/// The settlements' territory ids are below this; areas and points of interest are above.
const FIRST_AREA_ID: u16 = 100;
/// How far a scale may be from 1 and still be none (float noise of the transforms).
const SCALE_SLACK: f64 = 1e-3;

/// What `town-stations` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TownStationsReport {
    /// The station file.
    pub stations_path: PathBuf,
    /// The prop file.
    pub props_path: PathBuf,
    /// Station places, station slices and trading posts.
    pub slots: usize,
    /// The station slices.
    pub slices: usize,
    /// The trading posts.
    pub trading_posts: usize,
    /// The props of each level.
    pub props: BTreeMap<String, usize>,
    /// The house plots with their doors.
    pub plots: usize,
}

/// The slice of one craft at one level: its plain look and its other one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProgressionSlice {
    level: u32,
    plain: String,
    alternate: String,
}

/// A craft's spawner in a settlement slice.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProgressionSpawner {
    category: String,
    alt: bool,
}

/// What the maker needs of one dynamic slice.
#[derive(Debug, Clone, Default)]
struct SliceParts {
    asset: [u8; 16],
    place_component: Option<u8>,
    members: Vec<String>,
    station: Option<StationSlice>,
}

/// Writes the station and prop files of `layout` from the paks of `index` and the territory
/// areas of the open world.
///
/// # Errors
///
/// Returns [`ToolError`] when an entry or the territory area file cannot be read, a settlement
/// or a station slice lacks a part this module names, or a file cannot be written.
pub fn build_town_stations(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<TownStationsReport, ToolError> {
    let areas = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?;
    let progression = progression_slices(&entry_root(index, PROGRESSION_ENTRY)?)?;
    let mut settlements = HashMap::new();
    for (path, read) in index.read_each(
        &index.paths(|path| {
            path.starts_with(SETTLEMENT_FOLDER) && path.ends_with(DYNAMIC_SLICE_EXTENSION)
        }),
        |path, bytes| slice_root(path, bytes).map(|root| progression_spawners(&root)),
    ) {
        let spawners = read??;
        if !spawners.is_empty() {
            settlements.insert(path, spawners);
        }
    }
    let mut capitals = Vec::new();
    for level in capital_levels(index) {
        for (path, place) in script_placements(index, &level, |path| index.has(path))? {
            capitals.push((level.clone(), path, place));
        }
    }
    let spawns = SliceSpawns::read(
        index,
        capitals
            .iter()
            .map(|(_, path, _)| path.clone())
            .chain(
                progression
                    .values()
                    .flatten()
                    .flat_map(|slice| [slice.plain.clone(), slice.alternate.clone()]),
            )
            .collect::<BTreeSet<_>>(),
    )?;
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let mut maker = Maker {
        index,
        assets: &assets,
        parts: HashMap::new(),
        spawns: &spawns,
        areas: &areas,
        stations: TownStationsFile::default(),
        props: BTreeMap::new(),
        plot_slices: HashMap::new(),
        plots: BTreeMap::new(),
    };
    for (level, path, place) in &capitals {
        maker.plot_doors_of(level, path, place)?;
        match settlements.get(path).filter(|_| level == OPEN_WORLD_LEVEL) {
            Some(crafts) => maker.settlement(path, place, crafts, &progression)?,
            None => maker.props_of(level, path, place, false, None)?,
        }
    }
    maker.station_slices(&progression)?;
    maker.write(layout)
}

/// The level, asset, station and members of a prop.
type PropKey = (String, String, Option<(u16, u8, u8)>, Vec<String>);

/// The level of a house plot and the place of its slice in millimetres.
type PlotKey = (String, [i64; 3]);

/// Millimetres in a metre.
const MM_PER_M: f64 = 1_000.0;

/// The tables under construction.
struct Maker<'a> {
    index: &'a PakIndex,
    assets: &'a HashMap<String, AssetKey>,
    parts: HashMap<String, SliceParts>,
    spawns: &'a SliceSpawns,
    areas: &'a LevelTerritoryAreas,
    stations: TownStationsFile,
    /// By key, so that a prop two capitals name stands once.
    props: BTreeMap<PropKey, TownPropRow>,
    /// The enter and exit transforms of each house plot slice in its own frame, by pak path;
    /// `None` for one without both.
    plot_slices: HashMap<String, Option<[Transform; 2]>>,
    /// The doors of each house plot, by key, so that a plot two capitals name stands once.
    plots: BTreeMap<PlotKey, PlotDoors>,
}

impl Maker<'_> {
    /// The parts of the slice at `path`; `None` when the asset catalog does not know it.
    fn parts(&mut self, path: &str) -> Result<Option<SliceParts>, ToolError> {
        if let Some(known) = self.parts.get(path) {
            return Ok(Some(known.clone()));
        }
        let Some((asset, _)) = self.assets.get(path) else {
            return Ok(None);
        };
        let root = entry_root(self.index, path)?;
        let components = replicated_components(&root);
        let parts = SliceParts {
            asset: *asset,
            place_component: components
                .iter()
                .find(|component| component.class == POSITION)
                .map(|component| component.index),
            members: rest_members(&components)?,
            station: StationSlice::of(&root),
        };
        self.parts.insert(path.to_owned(), parts.clone());
        Ok(Some(parts))
    }

    /// The enter and exit transforms of the house plot slice at `path` in its own frame, as it
    /// stands spawned ([`nw_world::level_script::SliceScript::spawned_placement_of`]); `None`
    /// for one without a plot component or without both entities.
    fn plot_slice(&mut self, path: &str) -> Result<Option<[Transform; 2]>, ToolError> {
        if let Some(known) = self.plot_slices.get(path) {
            return Ok(*known);
        }
        let root = entry_root(self.index, path)?;
        let script = slice_script(&root).map_err(|source| DungeonScriptsBuildError::Script {
            path: path.to_owned(),
            source,
        })?;
        let doors = plot_door_entities(&root)
            .filter(|ids| ids.iter().all(|id| script.entity(*id).is_some()))
            .map(|ids| ids.map(|id| script.spawned_placement_of(id)));
        self.plot_slices.insert(path.to_owned(), doors);
        Ok(doors)
    }

    /// Adds the doors of every house plot that the slice `path` at `place` of `level` spawns,
    /// directly or through others, whoever spawns it.
    fn plot_doors_of(
        &mut self,
        level: &str,
        path: &str,
        place: &Transform,
    ) -> Result<(), ToolError> {
        let mut found = Vec::new();
        self.spawns
            .walk_where(path, place, |_| true, &mut |spawner, at| {
                if spawner.slice.starts_with(PLOT_FOLDER) {
                    found.push((spawner.slice.clone(), *at));
                }
            });
        for (slice, at) in found {
            let Some([enter, exit]) = self.plot_slice(&slice)? else {
                continue;
            };
            #[allow(clippy::cast_possible_truncation, reason = "world coordinates")]
            let metres = |place: &Transform| place.translation.map(|value| value as f32);
            #[allow(clippy::cast_possible_truncation, reason = "world coordinates in mm")]
            let key = (
                level.to_owned(),
                at.translation
                    .map(|value| (value * MM_PER_M).round() as i64),
            );
            self.plots.entry(key).or_insert_with(|| PlotDoors {
                level: level.to_owned(),
                at: metres(&at),
                enter: metres(&at.then(&enter)),
                exit: metres(&at.then(&exit)),
            });
        }
        Ok(())
    }

    /// Adds the props that the slice `path` at `place` of `level` spawns, under the station tier
    /// `station`; `sent` when the server sent the slice itself.
    fn props_of(
        &mut self,
        level: &str,
        path: &str,
        place: &Transform,
        sent: bool,
        station: Option<PropStation>,
    ) -> Result<(), ToolError> {
        let mut found = Vec::new();
        self.spawns.walk(path, place, sent, &mut |spawner, at| {
            if is_prop(&spawner.slice) {
                found.push((spawner.slice.clone(), *at));
            }
        });
        for (slice, at) in found {
            self.prop(level, &slice, &at, station)?;
        }
        Ok(())
    }

    /// Adds the prop of slice `slice` at `place`.
    fn prop(
        &mut self,
        level: &str,
        slice: &str,
        place: &Transform,
        station: Option<PropStation>,
    ) -> Result<(), ToolError> {
        let Some(parts) = self.parts(slice)? else {
            return Ok(());
        };
        let Some(member) = parts
            .place_component
            .and_then(|component| place_member(component, place))
        else {
            return Ok(());
        };
        let mut members = vec![member];
        members.extend(parts.members);
        let asset = hex::encode(parts.asset);
        let key = (
            level.to_owned(),
            asset.clone(),
            station.map(|station| (station.territory, station.upgrade, station.tier)),
            members.clone(),
        );
        self.props.entry(key).or_insert_with(|| TownPropRow {
            level: Some(level.to_owned()),
            asset,
            slice: Some(slice.to_owned()),
            station,
            members,
            ..TownPropRow::default()
        });
        Ok(())
    }

    /// Adds the stations, the trading post and the props of the settlement slice `path` at
    /// `place`, whose craft spawners are `crafts`.
    fn settlement(
        &mut self,
        path: &str,
        place: &Transform,
        crafts: &HashMap<u64, ProgressionSpawner>,
        progression: &BTreeMap<String, Vec<ProgressionSlice>>,
    ) -> Result<(), ToolError> {
        for spawner in self.spawns.of(path) {
            for at in spawner.places.iter().map(|at| place.then(at)) {
                let craft = crafts.get(&spawner.entity);
                let levels = craft
                    .and_then(|craft| Some((craft, progression.get(&craft.category)?.as_slice())));
                match levels {
                    Some((craft, levels)) if craft.category == TRADING_POST_CATEGORY => {
                        self.trading_post(levels, &at)?;
                    }
                    Some((craft, levels)) if station_upgrade(&craft.category).is_some() => {
                        self.station(craft, levels, &at)?;
                    }
                    _ => {
                        if is_prop(&spawner.slice) && spawner.is_sent() {
                            self.prop(OPEN_WORLD_LEVEL, &spawner.slice, &at, None)?;
                        }
                        self.props_of(
                            OPEN_WORLD_LEVEL,
                            &spawner.slice,
                            &at,
                            spawner.is_sent(),
                            None,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The territory of the settlement at `place`.
    fn territory(&self, place: &Transform) -> Result<u16, ToolError> {
        let [x, y, _] = position_of(place);
        settlement_territory(&self.areas.areas, x, y).ok_or(ToolError::SettlementTerritory { x, y })
    }

    /// The place state of the slice `slice` at `place`.
    fn slice_place(&mut self, slice: &str, place: &Transform) -> Result<String, ToolError> {
        self.parts(slice)?
            .and_then(|parts| parts.place_component)
            .and_then(|component| place_member(component, place))
            .ok_or_else(|| ToolError::SettlementSlice {
                path: slice.to_owned(),
                part: "a place",
            })
    }

    /// Adds the slot of `craft` at `place` and the props of each of its tiers.
    fn station(
        &mut self,
        craft: &ProgressionSpawner,
        levels: &[ProgressionSlice],
        place: &Transform,
    ) -> Result<(), ToolError> {
        let (Some(upgrade), Some(first)) = (station_upgrade(&craft.category), levels.first())
        else {
            return Ok(());
        };
        let territory = self.territory(place)?;
        let member = self.slice_place(&first.plain, place)?;
        self.stations.slots.push(SlotRow {
            territory,
            upgrade,
            place: member,
            alt: craft.alt,
        });
        for level in levels {
            let slice = if craft.alt {
                &level.alternate
            } else {
                &level.plain
            };
            let tier = self.station_tier(slice)?;
            self.props_of(
                OPEN_WORLD_LEVEL,
                slice,
                place,
                true,
                Some(PropStation {
                    territory,
                    upgrade,
                    tier,
                }),
            )?;
        }
        Ok(())
    }

    /// The tier that the station type of the station slice `slice` names (`Alchemy2`).
    fn station_tier(&mut self, slice: &str) -> Result<u8, ToolError> {
        self.parts(slice)?
            .and_then(|parts| parts.station)
            .and_then(|station| {
                station
                    .station_type
                    .trim_start_matches(|letter: char| !letter.is_ascii_digit())
                    .parse()
                    .ok()
            })
            .ok_or_else(|| ToolError::SettlementSlice {
                path: slice.to_owned(),
                part: "a station tier",
            })
    }

    /// Adds the trading post at `place`: the slice of its top level, with the building and the
    /// props that slice spawns.
    fn trading_post(
        &mut self,
        levels: &[ProgressionSlice],
        place: &Transform,
    ) -> Result<(), ToolError> {
        let Some(top) = levels.iter().max_by_key(|level| level.level) else {
            return Ok(());
        };
        let mut building = None;
        self.spawns
            .walk(&top.plain, place, true, &mut |spawner, at| {
                if self
                    .assets
                    .get(&spawner.slice)
                    .is_some_and(|(asset, _)| *asset == TRADING_POST_BUILDING.id)
                {
                    building.get_or_insert_with(|| (spawner.slice.clone(), *at));
                }
            });
        let (building, building_place) = building.ok_or_else(|| ToolError::SettlementSlice {
            path: top.plain.clone(),
            part: "a trading post building",
        })?;
        let row = TradingPostRow {
            territory: self.territory(place)?,
            place: self.slice_place(&top.plain, place)?,
            building: self.slice_place(&building, &building_place)?,
        };
        self.stations.trading_posts.push(row);
        self.props_of(OPEN_WORLD_LEVEL, &top.plain, place, true, None)
    }

    /// Adds the row of every station slice of `progression`.
    fn station_slices(
        &mut self,
        progression: &BTreeMap<String, Vec<ProgressionSlice>>,
    ) -> Result<(), ToolError> {
        for (category, levels) in progression {
            let Some(upgrade) = station_upgrade(category) else {
                continue;
            };
            for level in levels {
                for (slice, alt) in [(&level.plain, false), (&level.alternate, true)] {
                    if alt && level.alternate == level.plain {
                        continue;
                    }
                    let (Some(parts), Some(station)) = (
                        self.parts(slice)?,
                        self.parts(slice)?.and_then(|parts| parts.station),
                    ) else {
                        return Err(ToolError::SettlementSlice {
                            path: slice.clone(),
                            part: "a crafting station",
                        });
                    };
                    self.stations.slices.push(SliceRow {
                        upgrade,
                        station_type: station.station_type,
                        name: station.name,
                        alt,
                        slice: slice.clone(),
                        asset: hex::encode(parts.asset),
                        members: parts.members,
                    });
                }
            }
        }
        Ok(())
    }

    /// Writes both files.
    fn write(mut self, layout: &ContentLayout) -> Result<TownStationsReport, ToolError> {
        self.stations
            .slots
            .sort_by_key(|slot| (slot.territory, slot.upgrade));
        self.stations.slices.sort_by(|a, b| {
            (a.upgrade, &a.station_type, a.alt).cmp(&(b.upgrade, &b.station_type, b.alt))
        });
        self.stations
            .trading_posts
            .sort_by_key(|post| post.territory);
        let mut report = TownStationsReport {
            stations_path: layout.file(TOWN_STATIONS),
            props_path: layout.file(TOWN_PROPS),
            slots: self.stations.slots.len(),
            slices: self.stations.slices.len(),
            trading_posts: self.stations.trading_posts.len(),
            plots: self.plots.len(),
            ..TownStationsReport::default()
        };
        for (level, ..) in self.props.keys() {
            *report.props.entry(level.clone()).or_default() += 1;
        }
        service_table::write(&self.stations, &report.stations_path)?;
        service_table::write(
            &TownPropsFile {
                props: self.props.into_values().collect(),
                plots: self.plots.into_values().collect(),
                ..TownPropsFile::default()
            },
            &report.props_path,
        )?;
        Ok(report)
    }
}

/// Whether the slice at `path` is a prop ([`PROP_FOLDERS`]).
fn is_prop(path: &str) -> bool {
    PROP_FOLDERS.iter().any(|folder| path.starts_with(folder))
}

/// The upgrade of the craft `category` when it is a crafting station.
fn station_upgrade(category: &str) -> Option<u8> {
    progression_category(category).filter(|upgrade| *upgrade <= LAST_STATION_UPGRADE)
}

/// The settlement territory of `areas` at the ground point (`x`, `y`) (module doc).
pub(crate) fn settlement_territory(areas: &[TerritoryArea], x: f32, y: f32) -> Option<u16> {
    areas
        .iter()
        .filter(|area| area.territory < FIRST_AREA_ID && area.holds(x, y))
        .min_by(|a, b| ground_size(a).total_cmp(&ground_size(b)))
        .map(|area| area.territory)
}

/// The size of the polygon of `area` on the ground, square metres.
fn ground_size(area: &TerritoryArea) -> f32 {
    let next = area.corners.iter().cycle().skip(1);
    (area
        .corners
        .iter()
        .zip(next)
        .map(|([x1, y1], [x2, y2])| x1 * y2 - x2 * y1)
        .sum::<f32>()
        / 2.0)
        .abs()
}

/// The place state of a slice at `place`; `None` when the place has no turn or is not finite.
#[allow(
    clippy::cast_possible_truncation,
    reason = "world metres and unit factors"
)]
pub(crate) fn place_state(place: &Transform) -> Option<PositionInTheWorldReplicatedState> {
    let [x, y, z] = position_of(place);
    let scale = place.scale();
    Some(PositionInTheWorldReplicatedState {
        position: Some(WorldPosition::of_spawn(x, y, z)?),
        rotation: Some(Rotation::of_quaternion(
            place.quaternion()?.map(|part| part as f32),
        )),
        scale: scale
            .iter()
            .any(|factor| (factor - 1.0).abs() > SCALE_SLACK)
            .then(|| Scale::per_axis(scale.map(|factor| factor as f32))),
    })
}

/// [`place_state`] of component `component`, as the hex of its bundle member.
pub(crate) fn place_member(component: u8, place: &Transform) -> Option<String> {
    BundleMember {
        component: u64::from(component),
        state: MemberState::Position(place_state(place)?),
    }
    .encode()
    .ok()
    .map(hex::encode)
}

/// The root element of the pak entry `path`.
pub(crate) fn entry_root(index: &PakIndex, path: &str) -> Result<Element, ToolError> {
    index
        .read_each(&[path.to_owned()], slice_root)
        .pop()
        .ok_or_else(|| ToolError::MissingEntry(path.to_owned()))?
        .1?
        .map_err(ToolError::from)
}

/// The slices of each craft of the settlement progression file `root`, by craft name.
fn progression_slices(
    root: &Element,
) -> Result<BTreeMap<String, Vec<ProgressionSlice>>, ToolError> {
    let category = lowercase_crc32("Settlement Progression Category");
    let entries = lowercase_crc32("Settlement Progression Entries");
    let level = lowercase_crc32("Settlement Progression Category Level");
    let slice = lowercase_crc32("slice");
    let alternate = lowercase_crc32("Alternate Slice");
    let mut found = BTreeMap::new();
    for element in descendants(root) {
        let (Some(name), Some(entries)) = (element.child(category), element.child(entries)) else {
            continue;
        };
        let mut slices = Vec::new();
        for entry in &entries.children {
            let path = |name| {
                asset(entry.child(name))
                    .map(|found| found.map(|asset| asset.path))
                    .map_err(|source| DungeonScriptsBuildError::Script {
                        path: PROGRESSION_ENTRY.to_owned(),
                        source,
                    })
            };
            let (Some(level), Some(plain)) = (
                entry.child(level).and_then(|level| level.as_u32().ok()),
                path(slice)?,
            ) else {
                continue;
            };
            slices.push(ProgressionSlice {
                level,
                alternate: path(alternate)?.unwrap_or_else(|| plain.clone()),
                plain,
            });
        }
        found.insert(name.as_string().unwrap_or_default().to_owned(), slices);
    }
    Ok(found)
}

/// The craft spawners of the settlement slice `root`, by spawner entity.
fn progression_spawners(root: &Element) -> HashMap<u64, ProgressionSpawner> {
    let spawners = lowercase_crc32("m_progressionSpawners");
    let category = lowercase_crc32("m_categoryOption");
    let spawner = lowercase_crc32("m_prefabSpawner");
    let id = lowercase_crc32("id");
    let alternate = lowercase_crc32("m_useAlternateSlice");
    descendants(root)
        .into_iter()
        .filter(|element| element.name_crc == Some(spawners))
        .flat_map(|list| &list.children)
        .filter_map(|entry| {
            let entity = descendants(entry.child(spawner)?)
                .into_iter()
                .find(|element| element.name_crc == Some(id))?
                .as_u64()
                .ok()?;
            Some((
                entity,
                ProgressionSpawner {
                    category: entry.child(category)?.as_string().ok()?.to_owned(),
                    alt: entry
                        .child(alternate)
                        .and_then(|alt| alt.as_bool().ok())
                        .unwrap_or_default(),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, value: &[u8], children: Vec<Element>) -> Element {
        Element {
            name_crc: Some(lowercase_crc32(name)),
            version: None,
            type_id: [0; 16],
            value: value.to_vec(),
            children,
        }
    }

    fn square(territory: u16, side: f32) -> TerritoryArea {
        TerritoryArea {
            territory,
            name: String::new(),
            corners: vec![[0.0, 0.0], [side, 0.0], [side, side], [0.0, side]],
            centre: [0.0; 3],
        }
    }

    #[test]
    fn a_settlement_stands_in_the_smallest_territory_that_holds_it() {
        let areas = [square(16, 50.0), square(17, 20.0), square(9191, 5.0)];
        assert_eq!(settlement_territory(&areas, 1.0, 1.0), Some(17));
        assert_eq!(settlement_territory(&areas, 30.0, 1.0), Some(16));
        assert_eq!(settlement_territory(&areas, 60.0, 1.0), None);
    }

    #[test]
    fn a_settlement_names_the_craft_and_look_of_a_spawner() {
        let entry = element(
            "element",
            &[],
            vec![
                element("m_categoryOption", b"Tanning", Vec::new()),
                element(
                    "m_prefabSpawner",
                    &[],
                    vec![element(
                        "entityID",
                        &[],
                        vec![element("id", &7_u64.to_be_bytes(), Vec::new())],
                    )],
                ),
                element("m_useAlternateSlice", &[1], Vec::new()),
            ],
        );
        let root = element(
            "",
            &[],
            vec![element("m_progressionSpawners", &[], vec![entry])],
        );
        assert_eq!(
            progression_spawners(&root),
            HashMap::from([(
                7,
                ProgressionSpawner {
                    category: "Tanning".to_owned(),
                    alt: true
                }
            )])
        );
    }

    #[test]
    fn only_the_ten_crafts_are_stations() {
        assert_eq!(station_upgrade("Blacksmithing"), Some(0));
        assert_eq!(station_upgrade("Smelting"), Some(9));
        assert_eq!(station_upgrade("FortGates"), None);
        assert_eq!(station_upgrade(TRADING_POST_CATEGORY), None);
    }

    #[test]
    fn a_place_member_has_a_scale_only_when_it_is_scaled() {
        let place = |scale| Transform::placed([10.0, 20.0, 30.0], [0.0, 0.0, 0.6, 0.8], scale);
        let state = |scale| {
            let hex = place_member(2, &place(scale)).expect("a member");
            let bytes = hex::decode(hex).expect("hex");
            let (member, _) = BundleMember::read_from(&bytes).expect("reads");
            assert_eq!(member.component, 2);
            match member.state {
                MemberState::Position(state) => state,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(state(1.0).scale, None);
        assert!(state(2.0).scale.is_some());
        assert!(state(1.0).rotation.is_some());
    }
}
