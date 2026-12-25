// SPDX-License-Identifier: AGPL-3.0-or-later
//! when a dead mob of the world comes back
//!
//! no client table holds these times: they are measured on the 422 clean open world returns of
//! the retail captures (research note `2026-12-24-mobs-against-retail.md`). within 2 s of retail:
//!
//! - a mob of an area spawner: the spawner's own range (36 of 47)
//! - a named mob on a point spawner with a most cooldown: 90.0 s (40 of 49)
//! - an elite on such a spawner: that cooldown, 360 s (23 of 26)
//! - every other mob: once no player was near its place, or near a dead mob linked to it, for
//!   120 s, at the latest 300 s after its death, a group in one moment (107 of 300)
//!
//! one time of 129 s for all mobs fits 13 of the 422

use nw_sim_core::{Position, SpatialGrid};
use nw_world::level_script::SpawnerKind;
use nw_world::records::SpawnerRespawn;

const MS_PER_S: u64 = 1_000;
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
    /// this long with no player near its group
    Quiet(u64),
}

impl Comeback {
    /// the rule of a mob of `creature_type` whose spawner has the times `spawner`; `quiet_ms` is
    /// the quiet time of a normal mob
    pub fn of(creature_type: Option<&str>, spawner: Option<SpawnerRespawn>, quiet_ms: u64) -> Self {
        let creature_type = creature_type.unwrap_or_default();
        match spawner {
            Some(SpawnerRespawn {
                kind: SpawnerKind::Area,
                range_s: [least_s, most_s],
            }) => Self::After(super::ms_of_s(f32::midpoint(least_s, most_s))),
            Some(SpawnerRespawn {
                kind: SpawnerKind::Point,
                range_s: [_, most_s],
            }) if most_s > 0.0 => {
                if NAMED_TYPES
                    .iter()
                    .any(|named| creature_type.starts_with(named))
                {
                    Self::After(NAMED_COMEBACK_MS)
                } else if creature_type.starts_with(ELITE_TYPES) {
                    Self::After(super::ms_of_s(most_s))
                } else {
                    Self::Quiet(quiet_ms)
                }
            }
            _ => Self::Quiet(quiet_ms),
        }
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
    pub comeback: Comeback,
}

impl Waiting {
    /// its own time is over, with no look at its group
    fn ready(&self, now_ms: u64) -> bool {
        let dead_ms = now_ms.saturating_sub(self.died_ms);
        match self.comeback {
            Comeback::After(after_ms) => dead_ms >= after_ms,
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
                waiting[at].quiet(now_ms) || matches!(waiting[at].comeback, Comeback::After(_))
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
    use super::*;

    const QUIET_MS: u64 = 120_000;
    const LONGEST_MS: u64 = 300_000;

    fn dead(index: u32, x: f32, died_ms: u64, visited_ms: u64) -> Waiting {
        Waiting {
            index,
            place: Position { x, y: 0.0, z: 0.0 },
            died_ms,
            visited_ms,
            comeback: Comeback::Quiet(QUIET_MS),
        }
    }

    #[test]
    fn the_type_and_the_spawner_name_the_rule() {
        let spawner = |kind, range_s| Some(SpawnerRespawn { kind, range_s });
        let point = spawner(SpawnerKind::Point, [360.0, 360.0]);
        let no_most = spawner(SpawnerKind::Point, [360.0, 0.0]);
        let named = Comeback::After(90_000);
        let elite = Comeback::After(360_000);
        let normal = Comeback::Quiet(QUIET_MS);
        for (kind, spawner, comeback) in [
            (Some("Named_Solo+"), point, named),
            (Some("Solo+"), point, named),
            (
                Some("SoloBoss"),
                spawner(SpawnerKind::Point, [30.0, 60.0]),
                named,
            ),
            (Some("Elite-"), point, elite),
            (Some("Solo"), point, normal),
            (Some("Solo_StarterBeach"), point, normal),
            (Some("Solo+"), no_most, normal),
            (Some("Elite"), no_most, normal),
            (Some("Elite"), None, normal),
            (None, point, normal),
            (
                Some("Critter"),
                spawner(SpawnerKind::Area, [30.0, 60.0]),
                Comeback::After(45_000),
            ),
        ] {
            assert_eq!(
                Comeback::of(kind, spawner, QUIET_MS),
                comeback,
                "{kind:?} {spawner:?}"
            );
        }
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
    fn a_named_mob_does_not_hold_its_guards_away() {
        let named = Waiting {
            comeback: Comeback::After(LONGEST_MS),
            ..dead(1, 0.0, 0, QUIET_MS)
        };
        assert_eq!(due(&[named, dead(2, 5.0, 0, 0)], QUIET_MS), [2]);
    }
}
