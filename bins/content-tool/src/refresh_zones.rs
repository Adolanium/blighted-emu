// SPDX-License-Identifier: AGPL-3.0-or-later
//! a step of the world build: the refresh zones ([`nw_world::refresh_zones`]) of the levels, from
//! the zone slices of the paks and their configs

use std::collections::HashMap;

use nw_formats::objectstream::Element;
use nw_world::level_script::{DYNAMIC_SLICE_SUFFIX, LevelScriptError, Transform};
use nw_world::refresh_zones::{
    CONFIGS_ENTRY, RefreshTimes, RefreshZone, SliceZone, ZONE_SLICE_NAMES, refresh_configs,
    zone_of_slice,
};

use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, stream_of};

/// what a zone slice names that [`CONFIGS_ENTRY`] does not hold
const UNKNOWN_CONFIG: LevelScriptError =
    LevelScriptError::Missing("refresh zone", "config of its name");

/// each slice of the paks that is a refresh zone, with its config's times
#[derive(Debug, Default)]
pub(crate) struct ZoneSlices {
    by_path: HashMap<String, (SliceZone, RefreshTimes)>,
}

impl ZoneSlices {
    /// # Errors
    ///
    /// a slice or the configs do not read, or a zone names a config that is not there
    pub(crate) fn read(source: &GameSource) -> Result<Self, ToolError> {
        let mut configs = HashMap::new();
        let mut zones = Vec::new();
        source.for_each_entry(
            |path| path == CONFIGS_ENTRY || is_zone_slice(path),
            |path, bytes| {
                let root = stream_of(path, &bytes)?;
                if path == CONFIGS_ENTRY {
                    configs =
                        refresh_configs(&root).map_err(|source| placed_slice(path, source))?;
                } else if let Some(zone) = zone_of(path, &root)? {
                    zones.push((path.to_owned(), zone));
                }
                Ok::<(), ToolError>(())
            },
        )?;
        Ok(Self::of(zones, &configs)?)
    }

    fn of(
        zones: Vec<(String, SliceZone)>,
        configs: &HashMap<String, RefreshTimes>,
    ) -> Result<Self, WorldBuildError> {
        let by_path = zones
            .into_iter()
            .map(|(path, zone)| match configs.get(&zone.config) {
                Some(times) => Ok((path, (zone, *times))),
                None => Err(placed_slice(&path, UNKNOWN_CONFIG)),
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { by_path })
    }

    /// the zones among `placed`, each a slice's pak path and its place
    pub(crate) fn placed<'a>(
        &self,
        placed: impl Iterator<Item = (&'a str, Transform)>,
    ) -> Vec<RefreshZone> {
        placed
            .filter_map(|(path, place)| {
                let (zone, times) = self.by_path.get(path)?;
                Some(zone.placed_at(&place, *times))
            })
            .collect()
    }
}

fn is_zone_slice(path: &str) -> bool {
    path.ends_with(DYNAMIC_SLICE_SUFFIX) && ZONE_SLICE_NAMES.iter().any(|name| path.contains(name))
}

fn zone_of(path: &str, root: &Element) -> Result<Option<SliceZone>, WorldBuildError> {
    zone_of_slice(root).map_err(|source| placed_slice(path, source))
}

fn placed_slice(path: &str, source: LevelScriptError) -> WorldBuildError {
    WorldBuildError::PlacedSlice {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "ConfigF_SpawnScaling";
    const TIMES: RefreshTimes = RefreshTimes {
        respawn_s: 300.0,
        limited_s: 90.0,
        empty_s: 120.0,
    };
    const PATH: &str = "coatgen/40cce59c/spawnscalingbound_configc_2551685052.dynamicslice";

    fn zone() -> (String, SliceZone) {
        let zone = SliceZone {
            config: CONFIG.to_owned(),
            ..SliceZone::default()
        };
        (PATH.to_owned(), zone)
    }

    #[test]
    fn a_placed_zone_slice_is_a_zone_with_the_times_of_its_config() {
        let configs = HashMap::from([(CONFIG.to_owned(), TIMES)]);
        let slices = ZoneSlices::of(vec![zone()], &configs).expect("its config is there");
        let placed =
            ["coatgen/1/other.dynamicslice", PATH].map(|path| (path, Transform::default()));
        let zones = slices.placed(placed.into_iter());
        assert_eq!(
            zones,
            [RefreshZone {
                config: CONFIG.to_owned(),
                times: TIMES,
                ..RefreshZone::default()
            }]
        );
    }

    #[test]
    fn a_zone_of_an_unknown_config_is_an_error() {
        assert!(ZoneSlices::of(vec![zone()], &HashMap::new()).is_err());
    }

    #[test]
    fn a_zone_slice_is_known_by_its_name() {
        assert!(is_zone_slice(PATH));
        assert!(is_zone_slice(
            "slices/pois/characterspawners/refreshbounds/refreshbound_a.dynamicslice"
        ));
        assert!(!is_zone_slice("slices/pois/refreshbound_a.slice.meta"));
        assert!(!is_zone_slice("coatgen/1/other.dynamicslice"));
    }
}
