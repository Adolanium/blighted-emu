// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pick of the random encounter masters ([`nw_world::random_encounters`]): each master keeps
//! the vitals spawns of one choice, rolled by weight, and the spawns of its other choices go
//! ([`SpawnLooks::drop_spawns`]).
//!
//! Inferred: every sim of the open world rolls the same choices, so a choice whose mobs stand in
//! the cells of two sims stands whole. The dice take the day ([`day_seed`]): a sim started
//! another day rolls anew.

use std::time::{SystemTime, UNIX_EPOCH};

use nw_sim_core::{Dice, weighted};
use nw_world::alias_spawners::SpawnLooks;
use nw_world::random_encounters::EncounterSpawns;

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;
/// The weight of a choice of no `Percent`: it may still be picked.
const MIN_CHOICE_WEIGHT: u32 = 1;

/// The seed of the masters' dice: the days since 1970 (UTC); 0 when the clock is before then.
pub fn day_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / SECONDS_PER_DAY)
}

/// Drops from `looks` the vitals spawns of every choice of `masters` but the one each master
/// rolls with dice of `seed`. Gives the number of spawns dropped.
pub fn keep_picked_choices(
    looks: &mut SpawnLooks,
    masters: &[EncounterSpawns],
    seed: u64,
) -> usize {
    let mut dice = Dice::new(seed);
    let mut dropped = Vec::new();
    for master in masters {
        let picked = weighted(
            |total| dice.below(total),
            &master.choices,
            |choice| choice.percent.max(MIN_CHOICE_WEIGHT),
        );
        if let Some(picked) = picked {
            dropped.extend(master.dropped_with(picked));
        }
    }
    let count = dropped.len();
    looks.drop_spawns(dropped);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use nw_world::random_encounters::ChoiceSpawns;

    const SEED: u64 = 7;

    fn master() -> EncounterSpawns {
        EncounterSpawns {
            choices: vec![
                ChoiceSpawns {
                    percent: 100,
                    spawns: vec![0, 1],
                },
                ChoiceSpawns {
                    percent: 100,
                    spawns: vec![2, 3, 4],
                },
            ],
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

    #[test]
    fn every_sim_rolls_the_same_choices_with_the_same_seed() {
        let masters = vec![master(); 8];
        let mut first = SpawnLooks::default();
        let mut second = SpawnLooks::default();

        keep_picked_choices(&mut first, &masters, SEED);
        keep_picked_choices(&mut second, &masters, SEED);

        assert_eq!(first, second);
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
