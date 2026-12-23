// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which block goes from a hot sim to a cool one of its layer while the world runs, with no I/O.
//!
//! A sim is hot when it took no new players for a time: its ticks run late or it is at its
//! player limit. It keeps at least one block. A sim is cool when it takes players and nearly no
//! tick of it runs late. The block that moves is the one that leaves the two sims most alike in
//! players, so a move never only swaps the hot sim for the cool one. A block that its sim holds
//! ([`BlockLoad::held`]) stays. The caller waits between two moves of a layer, so that the sims
//! show what the last one did.
//!
//! [`BlockLoad::held`]: nw_bus::BlockLoad::held

use std::time::Duration;

use nw_bus::{BusId, LayerId};

use crate::sims::SimLoad;

/// When the director moves blocks by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockMoveSettings {
    /// How long a sim takes no new players before it gives a block away.
    pub hot_for: Duration,
    /// The most late ticks of each thousand of a sim that takes a block.
    pub cool_late_permille: u32,
    /// The wait after a move before the next one of the same layer.
    pub pause: Duration,
}

/// One move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockMove {
    /// The block.
    pub block: u16,
    /// The hot sim.
    pub from: BusId,
    /// The cool sim.
    pub to: BusId,
}

/// The players of `sim` in all its blocks.
fn players(sim: &SimLoad) -> u32 {
    sim.blocks
        .iter()
        .fold(0, |sum, load| sum.saturating_add(load.players))
}

/// The move that helps layer `layer` most, with the sims `loads`; `None` when no sim of it is
/// hot, none is cool, or no move makes the fuller one of the two emptier.
#[must_use]
pub fn next_move(
    loads: &[SimLoad],
    layer: LayerId,
    settings: &BlockMoveSettings,
) -> Option<BlockMove> {
    let of_layer = || loads.iter().filter(|sim| sim.layer == layer);
    let hot = of_layer()
        .filter(|sim| {
            !sim.takes_players && sim.takes_for >= settings.hot_for && sim.blocks.len() > 1
        })
        .max_by_key(|sim| (sim.late_permille, players(sim), std::cmp::Reverse(&sim.id)))?;
    let cool = of_layer()
        .filter(|sim| sim.takes_players && sim.late_permille <= settings.cool_late_permille)
        .min_by_key(|sim| (players(sim), &sim.id))?;
    let (from, to) = (players(hot), players(cool));
    hot.blocks
        .iter()
        .filter(|load| !load.held)
        .map(|load| {
            let fuller = (from - load.players).max(to.saturating_add(load.players));
            (fuller, load.block)
        })
        .filter(|(fuller, _)| *fuller < from)
        .min()
        .map(|(_, block)| BlockMove {
            block,
            from: hot.id.clone(),
            to: cool.id.clone(),
        })
}

#[cfg(test)]
mod tests {
    use nw_bus::BlockLoad;

    use super::*;

    const SETTINGS: BlockMoveSettings = BlockMoveSettings {
        hot_for: Duration::from_secs(30),
        cool_late_permille: 10,
        pause: Duration::from_secs(120),
    };
    const LATE_PERMILLE: u32 = 400;

    fn sim(name: &str, late_for_s: u64, blocks: &[(u16, u32)]) -> SimLoad {
        SimLoad {
            id: BusId::try_from(name.to_owned()).expect("id"),
            layer: LayerId::FIRST,
            takes_players: late_for_s == 0,
            takes_for: Duration::from_secs(late_for_s),
            late_permille: if late_for_s == 0 { 0 } else { LATE_PERMILLE },
            blocks: blocks
                .iter()
                .map(|(block, players)| BlockLoad {
                    block: *block,
                    players: *players,
                    held: false,
                })
                .collect(),
        }
    }

    fn moved(loads: &[SimLoad]) -> Option<(u16, String, String)> {
        next_move(loads, LayerId::FIRST, &SETTINGS).map(|step| {
            (
                step.block,
                step.from.as_str().to_owned(),
                step.to.as_str().to_owned(),
            )
        })
    }

    #[test]
    fn a_hot_sim_gives_the_block_that_evens_the_two_to_the_emptiest_cool_sim() {
        let loads = [
            sim("a", 40, &[(0, 300), (1, 150), (2, 5)]),
            sim("b", 0, &[(3, 100)]),
            sim("c", 0, &[(4, 20)]),
        ];
        // 455 and 20: block 1 leaves 305 and 170, block 0 leaves 155 and 320.
        assert_eq!(moved(&loads), Some((1, "a".to_owned(), "c".to_owned())));
    }

    #[test]
    fn a_held_block_stays_and_the_next_best_one_moves() {
        let mut hot = sim("a", 40, &[(0, 300), (1, 150), (2, 5)]);
        hot.blocks[1].held = true;
        let cool = sim("c", 0, &[(4, 20)]);
        assert_eq!(
            moved(&[hot, cool]),
            Some((0, "a".to_owned(), "c".to_owned()))
        );
    }

    #[test]
    fn no_block_moves_when_that_does_not_help() {
        let cool = sim("b", 0, &[(3, 10)]);
        // Not hot for long enough.
        assert_eq!(
            moved(&[sim("a", 10, &[(0, 90), (1, 90)]), cool.clone()]),
            None
        );
        // One block only.
        assert_eq!(moved(&[sim("a", 40, &[(0, 180)]), cool.clone()]), None);
        // All its players are in one block: the move would only make the other sim hot.
        assert_eq!(moved(&[sim("a", 40, &[(0, 180), (1, 0)]), cool]), None);
        // Nobody can take it.
        let both_hot = [sim("a", 40, &[(0, 90), (1, 90)]), sim("b", 40, &[(3, 10)])];
        assert_eq!(moved(&both_hot), None);
        // A cool sim of another layer takes nothing.
        let mut other = sim("b", 0, &[(3, 10)]);
        other.layer = LayerId::try_from(2).expect("a layer");
        assert_eq!(moved(&[sim("a", 40, &[(0, 90), (1, 90)]), other]), None);
    }
}
