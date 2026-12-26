// SPDX-License-Identifier: AGPL-3.0-or-later
//! when a dead mob of the world comes back
//!
//! the game's own refresh zones say it ([`nw_world::refresh_zones`]). measured on 421 clean open
//! world returns of the retail captures, within 2 s of retail:
//!
//! - a point spawner in a zone: the respawn time of the zone's config (300 s, or 90 s for a
//!   spawner with limited backfill), or sooner, once no player was in the zone for 120 s (its
//!   dead mobs in one moment); in more than one zone the earliest
//! - a point spawner in a zone of [`UNPROVEN_CONFIGS`]: a named mob after 90 s, an elite after its
//!   own cooldown, when its spawner has a most cooldown; every other mob like one with no spawner
//!   (2 of 31)
//! - a point spawner no zone counts: its own cooldown (28 of 34)
//! - an area spawner: its own range (36 of 47)
//! - no spawner found on the place, or one that does not spawn after a death
//!   ([`nw_world::spawner_mobs::respawn_of`]): once no player was near it, or near a dead mob
//!   linked to it, for 120 s, at the latest 300 s after its death (0 of 9)

use std::collections::HashMap;

use nw_sim_core::{Position, SpatialGrid};
use nw_world::collision_index::BoxGrid;
use nw_world::level_script::SpawnerKind;
use nw_world::records::SpawnerRespawn;
use nw_world::refresh_zones::{RefreshZone, ZoneUse};

use super::ms_of_s;

const MS_PER_S: u64 = 1_000;
/// the refresh configs whose mobs keep the measured rule: play does not show the file's time
/// (1 of 31 returns), cause unknown
const UNPROVEN_CONFIGS: [&str; 3] = ["ConfigA", "ConfigB", "Config_SpawnScaling_05WC_Reekwater"];
const NAMED_COMEBACK_MS: u64 = 90 * MS_PER_S;
/// starts of the creature types that come back like a named mob
const NAMED_TYPES: [&str; 3] = ["Named_", "Solo+", "SoloBoss"];
const ELITE_TYPES: &str = "Elite";
/// a player this near a dead mob's place keeps it away
pub(super) const NEAR_M: f32 = 15.0;
/// dead mobs this near each other come back together: their [`NEAR_M`] circles touch
const LINK_M: f32 = 2.0 * NEAR_M;
/// the longest wait over the quiet time, retail's 300 s over 120 s
const LONGEST_WAIT: [u64; 2] = [5, 2];

/// what a dead mob waits for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Comeback {
    /// this long after its death
    After(u64),
    /// this long after its death, or one of its zones is empty for long enough
    Zone(u64),
    /// this long with no player near its group
    Quiet(u64),
}

impl Comeback {
    /// the rule of a mob of `creature_type` whose spawner has the times `spawner` and belongs to
    /// zones of `zones`; `quiet_ms` is the quiet time of a mob with no such rule
    pub fn of(
        creature_type: Option<&str>,
        spawner: Option<&SpawnerRespawn>,
        zones: &[RefreshZone],
        quiet_ms: u64,
    ) -> Self {
        let Some(spawner) = spawner else {
            return Self::Quiet(quiet_ms);
        };
        let [least_s, most_s] = spawner.range_s;
        if spawner.kind == SpawnerKind::Area {
            return Self::After(ms_of_s(f32::midpoint(least_s, most_s)));
        }
        if zones_of(spawner, zones)
            .any(|(_, zone)| UNPROVEN_CONFIGS.contains(&zone.config.as_str()))
        {
            return Self::measured(creature_type.unwrap_or_default(), most_s, quiet_ms);
        }
        // many a point spawner has its cooldown in the first place and 0 in the second
        let own_s = least_s.max(most_s);
        zones_of(spawner, zones)
            .map(|(_, zone)| match spawner.zone_use {
                ZoneUse::Refresh => zone.times.respawn_s,
                ZoneUse::Limited => zone.times.limited_s,
                ZoneUse::None | ZoneUse::OwnTime => own_s,
            })
            .min_by(f32::total_cmp)
            .map_or(Self::After(ms_of_s(own_s)), |time_s| {
                Self::Zone(ms_of_s(time_s))
            })
    }

    /// the rule of a mob of a point spawner with the most cooldown `most_s`, measured by kind
    fn measured(creature_type: &str, most_s: f32, quiet_ms: u64) -> Self {
        let named = || {
            NAMED_TYPES
                .iter()
                .any(|named| creature_type.starts_with(named))
        };
        if most_s > 0.0 && named() {
            Self::After(NAMED_COMEBACK_MS)
        } else if most_s > 0.0 && creature_type.starts_with(ELITE_TYPES) {
            Self::After(ms_of_s(most_s))
        } else {
            Self::Quiet(quiet_ms)
        }
    }
}

/// the zones of `zones` that `spawner` belongs to, each with its index
fn zones_of<'a>(
    spawner: &'a SpawnerRespawn,
    zones: &'a [RefreshZone],
) -> impl Iterator<Item = (u32, &'a RefreshZone)> {
    spawner
        .zones
        .iter()
        .filter_map(|index| Some((*index, zones.get(*index as usize)?)))
}

/// when each zone last had a player in it
#[derive(Debug, Default)]
pub(super) struct ZoneVisits {
    /// where the player detectors of the zones stand
    grid: BoxGrid,
    /// by the zone's index
    visited_ms: HashMap<u32, u64>,
}

impl ZoneVisits {
    /// no visit yet to any of `zones`
    pub fn of(zones: &[RefreshZone]) -> Self {
        let bounds: Vec<_> = zones.iter().map(|zone| zone.players.bounds()).collect();
        Self {
            grid: BoxGrid::of(&bounds, |bounds| bounds),
            visited_ms: HashMap::new(),
        }
    }

    /// looks at `now_ms` which zones of `zones` the `players` stand in
    pub fn look(&mut self, zones: &[RefreshZone], players: &[Position], now_ms: u64) {
        for player in players {
            for index in self.grid.at(player.x, player.y) {
                if zones
                    .get(*index as usize)
                    .is_some_and(|zone| zone.players.holds([player.x, player.y, player.z]))
                {
                    self.visited_ms.insert(*index, now_ms);
                }
            }
        }
    }

    /// whether a zone of `spawner`, whose mob died at `died_ms`, had no player for its short
    /// circuit time. the time runs from the last player in the zone, also from before the death,
    /// and a later death does not start it again (466 of 780 retail returns fit, 448 when each
    /// death starts it). from the death when the zone was empty that long already
    pub fn emptied(
        &self,
        (spawner, died_ms): (&SpawnerRespawn, u64),
        zones: &[RefreshZone],
        now_ms: u64,
    ) -> bool {
        zones_of(spawner, zones).any(|(index, zone)| {
            let empty_ms = ms_of_s(zone.times.empty_s);
            let since_ms = self
                .visited_ms
                .get(&index)
                .copied()
                .filter(|visited_ms| visited_ms.saturating_add(empty_ms) > died_ms)
                .unwrap_or(died_ms);
            now_ms.saturating_sub(since_ms) >= empty_ms
        })
    }
}

/// a dead mob that waits
#[derive(Debug, Clone, Copy)]
pub(super) struct Waiting {
    pub index: u32,
    pub place: Position,
    pub died_ms: u64,
    /// when a player was last near its place, at first its death
    pub visited_ms: u64,
    /// [`ZoneVisits::emptied`]
    pub zone_emptied: bool,
    pub comeback: Comeback,
}

impl Waiting {
    /// its own time is over, with no look at its group
    fn ready(&self, now_ms: u64) -> bool {
        let dead_ms = now_ms.saturating_sub(self.died_ms);
        match self.comeback {
            Comeback::After(after_ms) => dead_ms >= after_ms,
            Comeback::Zone(after_ms) => self.zone_emptied || dead_ms >= after_ms,
            Comeback::Quiet(quiet_ms) => {
                let [times, over] = LONGEST_WAIT;
                dead_ms >= quiet_ms.saturating_mul(times) / over
            }
        }
    }

    fn quiet(&self, now_ms: u64) -> bool {
        matches!(self.comeback, Comeback::Quiet(quiet_ms)
            if now_ms.saturating_sub(self.visited_ms) >= quiet_ms)
    }
}

/// the mobs of `waiting` that come back at `now_ms`, in the order of `waiting`
pub(super) fn due(waiting: &[Waiting], now_ms: u64) -> Vec<u32> {
    let mut back: Vec<bool> = waiting.iter().map(|mob| mob.ready(now_ms)).collect();
    if waiting.iter().any(|mob| mob.quiet(now_ms)) {
        for group in groups(waiting) {
            if group.iter().all(|&at| {
                waiting[at].quiet(now_ms) || !matches!(waiting[at].comeback, Comeback::Quiet(_))
            }) {
                for at in group {
                    back[at] |= waiting[at].quiet(now_ms);
                }
            }
        }
    }
    waiting
        .iter()
        .zip(back)
        .filter_map(|(mob, back)| back.then_some(mob.index))
        .collect()
}

/// `waiting` by place: each group is a chain of links of up to [`LINK_M`]
fn groups(waiting: &[Waiting]) -> Vec<Vec<usize>> {
    let Some(mut grid) = SpatialGrid::new(LINK_M) else {
        return Vec::new();
    };
    for (at, mob) in waiting.iter().enumerate() {
        grid.insert(at, mob.place);
    }
    let mut taken = vec![false; waiting.len()];
    let mut groups = Vec::new();
    for first in 0..waiting.len() {
        if std::mem::replace(&mut taken[first], true) {
            continue;
        }
        let mut group = vec![first];
        let mut next = 0;
        while let Some(&at) = group.get(next) {
            next += 1;
            for (other, place) in grid.near(waiting[at].place) {
                if !taken[other] && waiting[at].place.distance(place) <= LINK_M {
                    taken[other] = true;
                    group.push(other);
                }
            }
        }
        groups.push(group);
    }
    groups
}

#[cfg(test)]
mod tests {
    use nw_world::refresh_zones::{RefreshTimes, ZoneShape};

    use super::*;

    const QUIET_MS: u64 = 120_000;
    const LONGEST_MS: u64 = 300_000;
    const ZONE_F: &str = "ConfigF_SpawnScaling";
    /// the times of [`ZONE_F`], and of the game's configs A, B, C and `Config_ElitePOI`
    const CONFIG_F: RefreshTimes = RefreshTimes {
        respawn_s: 300.0,
        limited_s: 90.0,
        empty_s: 120.0,
    };
    const ELITE: RefreshTimes = RefreshTimes {
        respawn_s: 360.0,
        limited_s: 360.0,
        empty_s: 120.0,
    };
    const EMPTY_MS: u64 = 120_000;
    const INSIDE: Position = Position {
        x: 5.0,
        y: 5.0,
        z: 0.0,
    };

    fn dead(index: u32, x: f32, died_ms: u64, visited_ms: u64) -> Waiting {
        Waiting {
            index,
            place: Position { x, y: 0.0, z: 0.0 },
            died_ms,
            visited_ms,
            zone_emptied: false,
            comeback: Comeback::Quiet(QUIET_MS),
        }
    }

    /// a zone of 10 m
    fn zone(config: &str, times: RefreshTimes) -> RefreshZone {
        let shape = ZoneShape {
            corners: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            ignores_height: true,
            ..ZoneShape::default()
        };
        RefreshZone {
            config: config.to_owned(),
            times,
            spawners: shape.clone(),
            players: shape,
        }
    }

    fn spawner(range_s: [f32; 2], zone_use: ZoneUse, zones: &[u32]) -> SpawnerRespawn {
        SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s,
            zone_use,
            zones: zones.to_vec(),
        }
    }

    /// retail: `Playthrough_Part_01` 2447.4 s, a limited spawner in a `ConfigF_SpawnScaling`
    /// zone after 90.0 s; `dtls` 1378.3 s, one outside all zones after its own 360.0 s;
    /// `0713_0101` in Shattered Mountain, four deaths in a `ConfigC` zone (242.8, 256.5, 434.1
    /// and 455.1 s), each back after 360.0 s
    #[test]
    fn the_spawner_and_its_zones_name_the_rule() {
        let zones = [
            zone(ZONE_F, CONFIG_F),
            zone("Config_ElitePOI", ELITE),
            zone("ConfigC", ELITE),
        ];
        let own = [360.0, 0.0];
        for (spawner, comeback) in [
            (
                spawner(own, ZoneUse::Refresh, &[0]),
                Comeback::Zone(300_000),
            ),
            (spawner(own, ZoneUse::Limited, &[0]), Comeback::Zone(90_000)),
            (
                spawner(own, ZoneUse::Refresh, &[1]),
                Comeback::Zone(360_000),
            ),
            (
                spawner(own, ZoneUse::Refresh, &[2]),
                Comeback::Zone(360_000),
            ),
            (
                spawner(own, ZoneUse::Refresh, &[1, 0]),
                Comeback::Zone(300_000),
            ),
            (
                spawner([240.0, 240.0], ZoneUse::OwnTime, &[0]),
                Comeback::Zone(240_000),
            ),
            (
                spawner(own, ZoneUse::Refresh, &[]),
                Comeback::After(360_000),
            ),
            (
                spawner([15.0, 15.0], ZoneUse::None, &[]),
                Comeback::After(15_000),
            ),
            (
                SpawnerRespawn {
                    kind: SpawnerKind::Area,
                    ..spawner([30.0, 60.0], ZoneUse::None, &[])
                },
                Comeback::After(45_000),
            ),
        ] {
            assert_eq!(
                Comeback::of(None, Some(&spawner), &zones, QUIET_MS),
                comeback,
                "{spawner:?}"
            );
        }
        assert_eq!(
            Comeback::of(None, None, &zones, QUIET_MS),
            Comeback::Quiet(QUIET_MS)
        );
    }

    /// retail: `CAP-0036` 77.2 s, a rifleman of a `ConfigB` zone back after 150.0 s, its config
    /// has 360 s
    #[test]
    fn a_zone_of_an_unproven_config_keeps_the_measured_rule() {
        let quiet = Comeback::Quiet(QUIET_MS);
        for config in UNPROVEN_CONFIGS {
            let zones = [zone(ZONE_F, CONFIG_F), zone(config, ELITE)];
            for (creature_type, most_s, comeback) in [
                ("Named_Solo", 360.0, Comeback::After(90_000)),
                ("Elite", 360.0, Comeback::After(360_000)),
                ("Normal", 360.0, quiet),
                ("Named_Solo", 0.0, quiet),
                ("Elite", 0.0, quiet),
            ] {
                let spawner = spawner([360.0, most_s], ZoneUse::Refresh, &[0, 1]);
                assert_eq!(
                    Comeback::of(Some(creature_type), Some(&spawner), &zones, QUIET_MS),
                    comeback,
                    "{config} {creature_type} {most_s}"
                );
            }
        }
    }

    /// retail: `12a_msq_20_collectcrown` 214.9 s, a bow knight back 169.1 s after its death and
    /// 120 s after the player left the zone
    #[test]
    fn an_empty_zone_brings_its_dead_back_together() {
        const LEFT_MS: u64 = 49_000;
        const LAST_DEATH_MS: u64 = 30_000;
        let zones = [zone(ZONE_F, CONFIG_F)];
        let first = spawner([360.0, 0.0], ZoneUse::Refresh, &[0]);
        let mut visits = ZoneVisits::of(&zones);
        visits.look(&zones, &[INSIDE], LEFT_MS);
        let now_ms = LEFT_MS + EMPTY_MS;
        visits.look(&zones, &[], now_ms);
        for died_ms in [0, LAST_DEATH_MS] {
            assert!(!visits.emptied((&first, died_ms), &zones, now_ms - 1));
            assert!(visits.emptied((&first, died_ms), &zones, now_ms));
        }

        let both = [(1, 0), (2, LAST_DEATH_MS)].map(|(index, died_ms)| Waiting {
            zone_emptied: true,
            comeback: Comeback::Zone(LONGEST_MS),
            ..dead(index, 0.0, died_ms, now_ms)
        });
        assert_eq!(due(&both, now_ms), [1, 2]);
    }

    /// zones far apart and on top of each other: a player visits those that hold it, no other
    #[test]
    fn a_player_visits_only_the_zones_that_hold_it() {
        const FAR_M: f32 = 5_000.0;
        const NOW_MS: u64 = 1_000;
        let near = zone(ZONE_F, CONFIG_F);
        let mut far = near.clone();
        for corner in &mut far.players.corners {
            *corner = corner.map(|value| value + FAR_M);
        }
        let zones = [near.clone(), far, near];
        let mut visits = ZoneVisits::of(&zones);
        visits.look(&zones, &[INSIDE], NOW_MS);
        assert_eq!(visits.visited_ms, HashMap::from([(0, NOW_MS), (2, NOW_MS)]));

        let in_far = Position {
            x: INSIDE.x + FAR_M,
            y: INSIDE.y + FAR_M,
            z: INSIDE.z,
        };
        visits.look(&zones, &[in_far], 2 * NOW_MS);
        assert_eq!(visits.visited_ms.get(&1), Some(&(2 * NOW_MS)));
        assert_eq!(visits.visited_ms.get(&0), Some(&NOW_MS));
    }

    /// a mob shot from outside its zone: the player left before it died, and its time runs from
    /// then. in a zone that was empty for longer it runs from the death
    #[test]
    fn the_empty_time_of_a_zone_runs_from_its_last_player() {
        const LEFT_MS: u64 = 1_000;
        const SOON_MS: u64 = 61_000;
        const LATE_MS: u64 = 400_000;
        let zones = [zone(ZONE_F, CONFIG_F)];
        let spider = spawner([360.0, 0.0], ZoneUse::Refresh, &[0]);
        let mut visits = ZoneVisits::of(&zones);
        assert!(
            !visits.emptied((&spider, LATE_MS), &zones, LATE_MS),
            "no player yet"
        );
        visits.look(&zones, &[INSIDE], LEFT_MS);
        for (died_ms, back_ms) in [(SOON_MS, LEFT_MS + EMPTY_MS), (LATE_MS, LATE_MS + EMPTY_MS)] {
            assert!(!visits.emptied((&spider, died_ms), &zones, back_ms - 1));
            assert!(visits.emptied((&spider, died_ms), &zones, back_ms));
        }
    }

    /// retail: `99f_msq_er_meetwiseman` 114.5 s, a spearman back 300.0 s after its death with
    /// the player in the zone all the time
    #[test]
    fn a_player_in_the_zone_waits_for_its_time() {
        let zones = [zone(ZONE_F, CONFIG_F)];
        let spearman = spawner([360.0, 0.0], ZoneUse::Refresh, &[0]);
        let mut visits = ZoneVisits::of(&zones);
        for now_ms in [EMPTY_MS, LONGEST_MS - 1, LONGEST_MS] {
            visits.look(&zones, &[INSIDE], now_ms);
            assert!(!visits.emptied((&spearman, 0), &zones, now_ms));
        }
        let mob = [Waiting {
            comeback: Comeback::Zone(LONGEST_MS),
            ..dead(1, 0.0, 0, LONGEST_MS)
        }];
        assert_eq!(due(&mob, LONGEST_MS - 1), [0; 0]);
        assert_eq!(due(&mob, LONGEST_MS), [1]);
    }

    #[test]
    fn a_visit_near_one_mob_keeps_its_whole_group_away() {
        const VISIT_MS: u64 = 50_000;
        // a chain of three, 25 m apart, and one mob far off
        let camp = [
            dead(1, 0.0, 0, 0),
            dead(2, 25.0, 0, 0),
            dead(3, 50.0, 0, VISIT_MS),
            dead(4, 90.0, 0, 0),
        ];
        assert_eq!(due(&camp, QUIET_MS - 1), [0; 0]);
        assert_eq!(due(&camp, QUIET_MS), [4]);
        assert_eq!(due(&camp[..3], VISIT_MS + QUIET_MS - 1), [0; 0]);
        assert_eq!(due(&camp[..3], VISIT_MS + QUIET_MS), [1, 2, 3]);
    }

    #[test]
    fn a_player_who_stays_waits_for_the_longest_time() {
        let mob = |now_ms| [dead(1, 0.0, 0, now_ms)];
        assert_eq!(due(&mob(LONGEST_MS - 1), LONGEST_MS - 1), [0; 0]);
        assert_eq!(due(&mob(LONGEST_MS), LONGEST_MS), [1]);
    }

    #[test]
    fn a_mob_with_its_own_time_does_not_hold_others_away() {
        let own_time = Waiting {
            comeback: Comeback::After(LONGEST_MS),
            ..dead(1, 0.0, 0, QUIET_MS)
        };
        assert_eq!(due(&[own_time, dead(2, 5.0, 0, 0)], QUIET_MS), [2]);
    }
}
