// SPDX-License-Identifier: AGPL-3.0-or-later
//! The seasonal spawn groups (`open-world/seasonal-spawns.json`, written by `content-tool
//! seasonal-spawns`, read by the open world sims): the area spawners of the open world level that
//! place plain objects (no encounters) while a season's schedule is open. Each group is one
//! capital of the level with its spawner's live count and respawn range, the slice it spawns and
//! the world place of each of its locations.
//!
//! Observed (build 25810808): the open world has 14 capitals whose slice file name starts with
//! `wintconv_activity_lostpresent_spawngroup_standard_zone`, the Winter Convergence "lost present"
//! zones. Each slice has one area spawner (`m_liveCount` 70 to 138, respawn range 180 to 180 s,
//! spawn on enable, maintain population) of one alias asset with one entry
//! (`winterconv_activity_lostpresent_standard_00.dynamicslice`), over 100 to 199 location
//! entities (2035 in all). The capital at 9238, 3169, 73 has a location at 137.34, -568.66, 6.63 in its frame:
//! a retail present stood at 9375.34, 2600.34.
//!
//! The file also holds the gimmick spawn groups ([`GimmickSpawnGroup`]): the area spawners that
//! keep vitals objects standing all year (explosive barrels).
//!
//! Observed (build 25810808): 5 capitals place a `gimmick_spawngroup_pirate_explosive_barrel_*`
//! or `gimmick_vault_spawngroup_explosive_barrel_*` slice. Each holds one area spawner of the
//! slice `gimmick_static_pirate_explosive_barrel_10_12mb06.dynamicslice` itself (no alias), with
//! spawn on enable and maintain population; the one of the pirate shore camp of Monarch's Bluffs
//! (capital at 6855, 2286) has 21 locations, `m_liveCount` 18 and a respawn range of 8 to 10 s.
//! Its location at -2.22, 28.38 is where a retail barrel stood (6852.78, 2314.38, own capture of
//! 2026-11-30, 3648112.30 s). The barrel slice has a spawner `Explosion` of
//! `gimmick_static_pirate_explosive_barrel_explosion.dynamicslice`, whose damage component names
//! the row `Gimmick_Explosive_Barrel` of `DamageTable_Structures`.
//!
//! The file also holds the free-for-all chest groups (`ffa_chests`): the area spawners of the
//! Cursed Mists that keep the cursed doubloon chests standing all year.
//!
//! Observed (game paks of build 25810808): 35 slices
//! `coatgen/*/worldevent_spawngroup_pvpdoubloonchest_*` each hold one area spawner that names its
//! slice itself (no alias): 27 spawn `slices/worldevents/cutlasskeys/master_lootcontainer_pvp`
//! (default variant `10WS_CurseDoubloonChest_Small`, gatherable `10ws_DoubloonChestPvP_Small`,
//! the "Cursed Stash") and 8 spawn `master_lootcontainer_pvp_large` (variant
//! `10WS_CurseDoubloonChest_Large`, gatherable `10ws_DoubloonChestPvP_Large`, the "Cursed
//! Hoard"). The spawner of `worldevent_spawngroup_pvpdoubloonchest_419218286` has `m_liveCount`
//! 5, a respawn range of 600 to 900 s and 10 locations (`sp01` to `sp10`). No spawner places the
//! `_Medium` variant. Retail sent a chest as its own entity with a card of that slice (asset
//! `ea4cab4b...` for the small one, `0aa858cc...` for the large one; `FFA_CursedStashAndEliteDoubloonCache`
//! 94.371 s, `FFA_LootCursedHoardsAndGetGoldenCoconut` 226.457 s).

use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, SEASONAL_SPAWNS, write_atomic};
use serde::{Deserialize, Serialize};

/// One place an area spawner spawns at.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpawnLocation {
    /// World metres.
    pub position: [f32; 3],
    /// Degrees counter-clockwise from the x axis.
    pub yaw_deg: f32,
}

/// One seasonal area spawner of the open world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeasonalSpawnGroup {
    /// The `ScheduleData` id that opens the group (`EventWinter`).
    pub schedule: String,
    /// The spawner entity's name.
    pub name: String,
    /// The pak path of the slice it spawns (the one entry of its alias asset).
    pub slice: String,
    /// `m_liveCount`: how many spawns it keeps alive.
    pub live_count: u32,
    /// `m_minRespawnRange` and `m_maxRespawnRange`, seconds.
    pub respawn_s: [f32; 2],
    /// The places it spawns at.
    pub locations: Vec<SpawnLocation>,
}

/// A delayed event of an explosion slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ExplosionEvent {
    /// Its component number (`m_replicationIndex`).
    pub component: u64,
    /// `m_timeDelaySeconds`.
    pub delay_s: f32,
}

/// The slice a gimmick object spawns when it breaks, and the area hit it lands there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GimmickExplosion {
    /// The pak path of the explosion slice.
    pub slice: String,
    /// Its asset GUID (sub id 2, its dynamic slice).
    pub asset: [u8; 16],
    /// `m_damageDataTable`: the unique id of the damage table of its hit.
    pub table: String,
    /// `m_damageDataEntry`: the row of its hit.
    pub row: String,
    /// The `m_radius` of its damage shape, metres.
    pub radius_m: f32,
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// The component of its position state, when it has one.
    pub position_component: Option<u64>,
    /// Its delayed events, in component order.
    pub delayed_events: Vec<ExplosionEvent>,
}

/// The [`GimmickSpawnGroup::level`] of a spawner that leaves its object at the level of its
/// vitals row.
pub const ROW_LEVEL: u32 = 0;

/// One gimmick area spawner of the open world: it keeps its live count of a vitals object
/// standing at its locations all year.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GimmickSpawnGroup {
    /// The world place of its capital: the level file lists the group's vitals spawns there.
    pub capital: [f32; 3],
    /// The asset GUID of the slice it spawns (sub id 2).
    pub asset: [u8; 16],
    /// The level its spawner gives the object (`m_vitalsLevel`), or [`ROW_LEVEL`].
    #[serde(default)]
    pub level: u32,
    /// Its spawner: the slice, live count, respawn range and locations. It has no schedule.
    pub spawns: SeasonalSpawnGroup,
    /// What its object spawns when it breaks, when its slice has a spawner of a slice that
    /// hurts.
    pub explosion: Option<GimmickExplosion>,
}

/// The seasonal spawn groups of the open world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeasonalSpawns {
    /// The groups, in capital order.
    pub groups: Vec<SeasonalSpawnGroup>,
    /// The gimmick spawn groups, in capital order.
    #[serde(default)]
    pub gimmicks: Vec<GimmickSpawnGroup>,
    /// The free-for-all chest groups, in capital order. They have no schedule.
    #[serde(default)]
    pub ffa_chests: Vec<SeasonalSpawnGroup>,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum SeasonalSpawnsError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not seasonal spawn groups.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

impl SeasonalSpawns {
    /// The table of `groups`.
    pub fn of(groups: impl IntoIterator<Item = SeasonalSpawnGroup>) -> Self {
        Self {
            groups: groups.into_iter().collect(),
            gimmicks: Vec::new(),
            ffa_chests: Vec::new(),
        }
    }

    /// Reads the file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`SeasonalSpawnsError`] when the file is missing, cannot be read or is not
    /// seasonal spawn groups.
    pub fn load(layout: &ContentLayout) -> Result<Self, SeasonalSpawnsError> {
        let path = layout.file(SEASONAL_SPAWNS);
        let bytes = std::fs::read(&path).map_err(|source| SeasonalSpawnsError::Io {
            path: path.clone(),
            source,
        })?;
        serde_json::from_slice(&bytes).map_err(|source| SeasonalSpawnsError::Json { path, source })
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`SeasonalSpawnsError`] when a value cannot be written or the file cannot be.
    pub fn write(&self, path: &Path) -> Result<(), SeasonalSpawnsError> {
        let text =
            serde_json::to_string_pretty(self).map_err(|source| SeasonalSpawnsError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        write_atomic(path, text.as_bytes()).map_err(|source| SeasonalSpawnsError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cut of the first lost present zone group.
    fn lost_presents() -> SeasonalSpawnGroup {
        SeasonalSpawnGroup {
            schedule: "EventWinter".to_owned(),
            name: "AreaSpawner".to_owned(),
            slice: "slices/holiday/winterconvergence/activities/lostpresent/\
                    winterconv_activity_lostpresent_standard_00.dynamicslice"
                .to_owned(),
            live_count: 105,
            respawn_s: [180.0, 180.0],
            locations: vec![SpawnLocation {
                position: [9375.343, 2600.343, 79.63],
                yaw_deg: 90.0,
            }],
        }
    }

    #[test]
    fn the_file_round_trips_and_a_missing_file_is_an_error() {
        let mut table = SeasonalSpawns::of([lost_presents()]);
        table.gimmicks.push(GimmickSpawnGroup {
            capital: [6855.0, 2286.0, 44.0],
            asset: [15; 16],
            level: 10,
            spawns: SeasonalSpawnGroup {
                schedule: String::new(),
                live_count: 18,
                respawn_s: [8.0, 10.0],
                ..lost_presents()
            },
            explosion: Some(GimmickExplosion {
                row: "Gimmick_Explosive_Barrel".to_owned(),
                radius_m: 4.0,
                position_component: Some(1),
                delayed_events: vec![ExplosionEvent {
                    component: 2,
                    delay_s: 0.1,
                }],
                ..GimmickExplosion::default()
            }),
        });
        table.ffa_chests.push(SeasonalSpawnGroup {
            schedule: String::new(),
            slice: "slices/worldevents/cutlasskeys/master_lootcontainer_pvp.dynamicslice"
                .to_owned(),
            live_count: 5,
            respawn_s: [600.0, 900.0],
            ..lost_presents()
        });
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        table.write(&layout.file(SEASONAL_SPAWNS)).expect("write");
        assert_eq!(SeasonalSpawns::load(&layout).expect("load"), table);
        assert!(matches!(
            SeasonalSpawns::load(&ContentLayout::new(dir.path(), "none")),
            Err(SeasonalSpawnsError::Io { .. })
        ));
    }

    #[test]
    fn a_file_written_before_the_chest_groups_reads_with_none() {
        let table = SeasonalSpawns::of([lost_presents()]);
        let mut json = serde_json::to_value(&table).expect("json");
        json.as_object_mut().expect("object").remove("ffa_chests");
        let read: SeasonalSpawns = serde_json::from_value(json).expect("read");
        assert_eq!(read, table);
        assert!(read.ffa_chests.is_empty());
    }
}
