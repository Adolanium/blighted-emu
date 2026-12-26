// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pick of the random encounter masters ([`nw_world::random_encounters`]): each master keeps
//! the vitals spawns of as many choices as its live count, rolled by weight, each at a location
//! of its own, and the spawns of its other choices go ([`SpawnLooks::drop_spawns`]). A mob of a
//! choice with a luck stands only when its own roll succeeds.
//!
//! Inferred: every sim of the open world rolls the same choices, so a choice whose mobs stand in
//! the cells of two sims stands whole. The dice take the day ([`day_seed`]): a sim started
//! another day rolls anew. Unknown: when a retail spawner of a scene whose luck failed rolls again
//! (its `m_cooldownAfterConstraintFail` is set). A spawner that the level places itself throws again
//! after its cooldown ([`throw_succeeds`]).

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use nw_sim_core::{Dice, weighted};
use nw_world::alias_spawners::SpawnLooks;
use nw_world::level_script::SpawnLuck;
use nw_world::random_encounters::{ChoiceSpawns, EncounterSpawns};

use crate::mobs::ms_of_s;

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;
/// The weight of a choice of no `Percent`: it may still be picked.
const MIN_CHOICE_WEIGHT: u32 = 1;
/// The fewest choices of a master that stand (a file without live counts).
const MIN_LIVE_COUNT: u32 = 1;
/// The luck of a mob that always stands, percent.
const CERTAIN_PERCENT: f32 = 100.0;

/// The seed of the masters' dice: the days since 1970 (UTC); 0 when the clock is before then.
pub fn day_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / SECONDS_PER_DAY)
}

/// Drops from `looks` the vitals spawns of every choice of `masters` but the ones each master
/// rolls with dice of `seed` (its live count of them, one at a location), and those of their mobs
/// whose luck fails. Gives the number of spawns dropped.
pub fn keep_picked_choices(
    looks: &mut SpawnLooks,
    masters: &[EncounterSpawns],
    seed: u64,
) -> usize {
    let mut dice = Dice::new(seed);
    let mut dropped = Vec::new();
    for master in masters {
        let mut free: Vec<&ChoiceSpawns> = master.choices.iter().collect();
        let mut kept: HashSet<usize> = HashSet::new();
        for _ in 0..master.live_count.max(MIN_LIVE_COUNT) {
            let Some(picked) = weighted(
                |total| dice.below(total),
                &free,
                |choice| choice.percent.max(MIN_CHOICE_WEIGHT),
            )
            .copied() else {
                break;
            };
            kept.extend(
                picked
                    .spawns
                    .iter()
                    .filter(|spawn| {
                        spawn
                            .luck_percent
                            .is_none_or(|luck| dice.chance(f64::from(luck / CERTAIN_PERCENT)))
                    })
                    .map(|spawn| spawn.index),
            );
            free.retain(|choice| choice.location != picked.location);
        }
        dropped.extend(master.dropped_but(&kept));
    }
    let count = dropped.len();
    looks.drop_spawns(dropped);
    count
}

/// Whether the throw of spawner `spawner` (its index in the level's list) with luck `luck`
/// succeeds at `now_ms`. It throws one time in each cooldown ([`SpawnLuck::again_s`]), so every
/// look within one cooldown sees the same throw.
///
/// Observed (retail captures): no ghost scare in 41 passes within 4 m, so a lucky throw does not
/// wait for a player.
pub fn throw_succeeds(luck: SpawnLuck, spawner: u64, now_ms: u64) -> bool {
    let throw = now_ms / ms_of_s(luck.again_s).max(1);
    Dice::new((spawner << u32::BITS) ^ throw).chance(f64::from(luck.percent / CERTAIN_PERCENT))
}

#[cfg(test)]
mod tests {
    use super::*;

    use nw_world::random_encounters::MobSpawn;

    const SEED: u64 = 7;

    /// The ghost scares' masters: 1 % and 300 s.
    #[test]
    fn a_spawner_with_a_luck_throws_one_time_in_each_cooldown() {
        const COOLDOWN_MS: u64 = 300_000;
        const THROWS: u64 = 20_000;
        const GHOST: SpawnLuck = SpawnLuck {
            percent: 1.0,
            again_s: 300.0,
        };
        for spawner in [0, 1, 77] {
            let lucky: Vec<u64> = (0..THROWS)
                .filter(|throw| throw_succeeds(GHOST, spawner, throw * COOLDOWN_MS))
                .collect();
            assert!((150..=250).contains(&lucky.len()), "{}", lucky.len());
            for throw in lucky {
                let last_ms = (throw + 1) * COOLDOWN_MS - 1;
                assert!(throw_succeeds(GHOST, spawner, last_ms), "one throw");
            }
        }
    }

    fn always(index: usize) -> MobSpawn {
        MobSpawn {
            index,
            luck_percent: None,
        }
    }

    fn master() -> EncounterSpawns {
        EncounterSpawns {
            choices: vec![
                ChoiceSpawns {
                    percent: 100,
                    location: 0,
                    spawns: vec![always(0), always(1)],
                },
                ChoiceSpawns {
                    percent: 100,
                    location: 1,
                    spawns: vec![always(2), always(3), always(4)],
                },
            ],
            live_count: 1,
            held: HashSet::from([0, 1, 2, 3, 4, 5]),
        }
    }

    #[test]
    fn a_master_keeps_the_spawns_of_one_choice_only() {
        let mut looks = SpawnLooks::default();

        let dropped = keep_picked_choices(&mut looks, &[master()], SEED);

        let kept = looks.kept(&[0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(dropped + kept.len(), 7);
        assert!(
            kept == vec![0, 1, 6] || kept == vec![2, 3, 4, 6],
            "one whole choice and the spawn of no master: {kept:?}"
        );
    }

    /// A master of ten scenes, seven locations and `m_liveCount` 5.
    #[test]
    fn a_master_of_live_count_five_keeps_five_scenes_at_five_locations() {
        const SCENES: usize = 10;
        const LOCATIONS: usize = 7;
        const LIVE_COUNT: u32 = 5;
        const DAYS: u64 = 50;
        let all: Vec<usize> = (0..SCENES * LOCATIONS).collect();
        let ebonscale = EncounterSpawns {
            choices: all
                .iter()
                .map(|index| ChoiceSpawns {
                    percent: 100,
                    location: index / SCENES,
                    spawns: vec![always(*index)],
                })
                .collect(),
            live_count: LIVE_COUNT,
            held: all.iter().copied().collect(),
        };

        for day in 0..DAYS {
            let mut looks = SpawnLooks::default();
            keep_picked_choices(&mut looks, std::slice::from_ref(&ebonscale), day);
            let kept = looks.kept(&all);
            let locations: HashSet<usize> = kept.iter().map(|index| index / SCENES).collect();
            assert_eq!(kept.len(), LIVE_COUNT as usize, "day {day}");
            assert_eq!(locations.len(), kept.len(), "day {day}: one at a location");
        }
    }

    #[test]
    fn every_sim_rolls_the_same_choices_with_the_same_seed() {
        let masters = vec![master(); 8];
        let mut first = SpawnLooks::default();
        let mut second = SpawnLooks::default();

        keep_picked_choices(&mut first, &masters, SEED);
        keep_picked_choices(&mut second, &masters, SEED);

        assert_eq!(first, second);
    }

    /// The ten coyotes of `randomencounter_jackal01_16bs_generic` with their lucks: 2.70
    /// stood in the mean of 61 retail views.
    #[test]
    fn the_mobs_of_a_choice_stand_as_often_as_their_luck_says() {
        const LUCK_PERCENTS: [f32; 10] =
            [10.0, 10.0, 30.0, 10.0, 10.0, 65.0, 10.0, 100.0, 10.0, 15.0];
        const CERTAIN: usize = 7;
        const DAYS: u64 = 2_000;
        const MEAN: f64 = 2.7;
        const MEAN_TOLERANCE: f64 = 0.15;
        let coyotes = EncounterSpawns {
            choices: vec![ChoiceSpawns {
                percent: 100,
                location: 0,
                spawns: LUCK_PERCENTS
                    .iter()
                    .enumerate()
                    .map(|(index, luck)| MobSpawn {
                        index,
                        luck_percent: Some(*luck),
                    })
                    .collect(),
            }],
            live_count: 1,
            held: (0..LUCK_PERCENTS.len()).collect(),
        };
        let spawns: Vec<usize> = (0..LUCK_PERCENTS.len()).collect();

        let mut stood = 0;
        for day in 0..DAYS {
            let mut looks = SpawnLooks::default();
            keep_picked_choices(&mut looks, std::slice::from_ref(&coyotes), day);
            let kept = looks.kept(&spawns);
            assert!(kept.contains(&CERTAIN), "day {day}: {kept:?}");
            stood += kept.len();
        }

        let mean = stood as f64 / DAYS as f64;
        assert!((mean - MEAN).abs() < MEAN_TOLERANCE, "{mean}");
    }

    #[test]
    fn both_choices_come_up_over_the_days() {
        let picks: HashSet<Vec<usize>> = (0..16)
            .map(|day| {
                let mut looks = SpawnLooks::default();
                keep_picked_choices(&mut looks, &[master()], day);
                looks.kept(&[0, 1, 2, 3, 4, 5])
            })
            .collect();

        assert_eq!(picks.len(), 2, "{picks:?}");
    }
}
