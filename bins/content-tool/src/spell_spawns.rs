// SPDX-License-Identifier: AGPL-3.0-or-later
//! what the spawners in the slice of a spell bring on their own clock: the walls of the frozen
//! ghost, the pools of the fire naga, the grunts of Isabella.
//!
//! Observed (1,476 recordings): the clients get no card of the spawner itself, only of what comes
//! out of it.

use std::collections::{BTreeMap, BTreeSet};

use nw_content::Tables;
use nw_content::slice_signals::{SignalDeeds, SignalSpawn};

use crate::collision::PakIndex;
use crate::error::ToolError;
use crate::slice_spawns::SliceSpawns;
use crate::spell_slices::slice_paths;
use crate::spell_volumes::signals::{SignalsBySlice, whole_signals};

/// the spawners whose things have no end of their own and go with them, and how long such a thing
/// stands.
///
/// Observed (140 cards of the burn ground of the charred ghost): half of them stand 6.68 to 6.73 s,
/// none longer
const MEASURED_THING_LIVES_MS: [(&str, u64); 1] = [(
    "slices/characters/spellslices/ghost_charred_immolated_ground_explosion.dynamicslice",
    6_700,
)];

/// the deeds of the row of each of `paths` that has a spawner: what it brings, and when it goes
/// when that is measured
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn spawner_deeds(
    index: &PakIndex,
    paths: BTreeSet<String>,
) -> Result<BTreeMap<String, SignalDeeds>, ToolError> {
    let spawns = SliceSpawns::of_starts(index, paths.iter().cloned())?;
    let with_spawner = paths.into_iter().filter(|path| !spawns.of(path).is_empty());
    let with_spawner: BTreeSet<String> = with_spawner.collect();
    let signals = whole_signals(index, &spawns, with_spawner.clone())?;
    Ok(own_deeds(&with_spawner, signals))
}

/// the slices that the spawners of the spells of `tables` bring
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn brought_by_spells(
    index: &PakIndex,
    tables: &Tables,
) -> Result<BTreeSet<String>, ToolError> {
    let paths = slice_paths(tables).into_values().collect();
    let deeds = spawner_deeds(index, paths)?;
    let spawns = deeds.values().flat_map(|deeds| &deeds.spawns);
    let choices = spawns.flat_map(SignalSpawn::choices);
    Ok(choices.map(|choice| choice.slice.clone()).collect())
}

/// the spawns of the slices `paths` in `signals`; the rest of what such a slice does is its
/// spell's own
fn own_deeds(paths: &BTreeSet<String>, signals: SignalsBySlice) -> BTreeMap<String, SignalDeeds> {
    let brings = signals
        .into_iter()
        .filter(|(path, own)| paths.contains(path) && !own.loads.spawns.is_empty());
    brings
        .map(|(path, own)| {
            let spawns = own.loads.spawns;
            let last_ms = spawns.iter().map(|spawn| spawn.at_ms).max();
            let measured = MEASURED_THING_LIVES_MS
                .iter()
                .find(|(spawner, _)| *spawner == path);
            let gone_ms = measured
                .zip(last_ms)
                .map(|((_, life_ms), last_ms)| last_ms + life_ms);
            let deeds = SignalDeeds {
                spawns,
                gone_ms,
                ..SignalDeeds::default()
            };
            (path, deeds)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_content::slice_signals::{SignalChoice, SliceSignals};

    use super::*;

    const CHARRED: &str = MEASURED_THING_LIVES_MS[0].0;
    const WALLS: &str = "slices/characters/spellslices/ghost_frozen_ice_wall_spawner.dynamicslice";

    fn brings(at_ms: u64) -> SliceSignals {
        let spawn = SignalSpawn {
            at_ms,
            first: SignalChoice {
                slice: "a".to_owned(),
                asset: [1; 16],
                share: 0,
            },
            others: Vec::new(),
            stays: false,
            count: 1,
            places: Vec::new(),
            lap: None,
            again_ms: None,
            row: None,
        };
        SliceSignals {
            loads: SignalDeeds {
                spawns: vec![spawn],
                gone_ms: Some(at_ms),
                ..SignalDeeds::default()
            },
            ..SliceSignals::default()
        }
    }

    #[test]
    fn the_burn_ground_of_the_charred_ghost_stands_as_long_as_retail() {
        let paths = BTreeSet::from([CHARRED.to_owned(), WALLS.to_owned()]);
        let signals = SignalsBySlice::from([
            (CHARRED.to_owned(), brings(1_500)),
            (WALLS.to_owned(), brings(50)),
            ("a".to_owned(), brings(0)),
        ]);
        let deeds = own_deeds(&paths, signals);
        assert_eq!(deeds[CHARRED].gone_ms, Some(8_200));
        // its walls have their own end
        assert_eq!(deeds[WALLS].gone_ms, None);
        assert_eq!(deeds.len(), 2, "a thing that is brought is no spell");
    }
}
