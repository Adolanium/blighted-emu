// SPDX-License-Identifier: AGPL-3.0-or-later
//! The start beach of a player who leaves the tutorial ([`SimWorld::tutorial_exits`]).
//!
//! When a player starts to leave, the tutorial sim asks the world's social service for its
//! friends and the players on each candidate beach ([`SimWorld::take_start_beach_asks`]; the
//! server sends the query and gives the answer back with [`SimWorld::start_beaches_found`]).
//! The beaches are shuffled, and retail's rule picks one ([`nw_sim_core::choose_start_beach`]).
//! Without an answer in [`START_BEACH_ANSWER_WAIT_MS`] (no social service, a lost query), the
//! first beach of the shuffled order wins: each beach then has the same chance.

use std::collections::{HashMap, HashSet};

use nw_bus::{StartBeachLoads, StartBeachQuery, StartBeachSpot};
use nw_sim_core::{BeachLoad, Dice, choose_start_beach};
use uuid::Uuid;

use super::SimWorld;

/// The longest wait for the social service's answer, in milliseconds. Our own choice: the
/// service answers from memory in a few milliseconds, and a player at the exit waits no longer
/// than this.
pub(crate) const START_BEACH_ANSWER_WAIT_MS: u64 = 2_000;

/// Where the beach pick of one leaving player is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BeachWait {
    /// The query for `spots` is out since `since_ms`.
    Asked {
        spots: Vec<StartBeachSpot>,
        since_ms: u64,
    },
    /// The service's loads of `spots`, in their order; `None` when no answer came.
    Done {
        spots: Vec<StartBeachSpot>,
        loads: Option<Vec<BeachLoad>>,
    },
}

/// What a leaving player's beach pick has now ([`SimWorld::start_beach_loads`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BeachReady {
    /// The answer is not here yet: the player waits.
    Wait,
    /// The loads of the candidate beaches, in their order; `None` without an answer.
    Ready(Option<Vec<BeachLoad>>),
}

/// The beach picks of the players that leave the tutorial now (module doc).
#[derive(Debug, Default)]
pub(crate) struct StartBeachAsks {
    /// The queries the server sends next, by player number.
    out: Vec<(u64, StartBeachQuery)>,
    /// The pick of each leaving player, by player number.
    waits: HashMap<u64, BeachWait>,
}

impl SimWorld {
    /// The loads of `spots`, the candidate beaches of the leaving player `number` (`character`),
    /// at `now_ms`. The first call for these spots sends the query.
    pub(super) fn start_beach_loads(
        &mut self,
        number: u64,
        character: Uuid,
        spots: &[StartBeachSpot],
        now_ms: u64,
    ) -> BeachReady {
        let asks = &mut self.start_beach_asks;
        match asks.waits.get(&number) {
            Some(BeachWait::Done {
                spots: asked,
                loads,
            }) if asked == spots => BeachReady::Ready(loads.clone()),
            Some(BeachWait::Asked {
                spots: asked,
                since_ms,
            }) if asked == spots => {
                if now_ms < since_ms.saturating_add(START_BEACH_ANSWER_WAIT_MS) {
                    BeachReady::Wait
                } else {
                    BeachReady::Ready(None)
                }
            }
            // No query yet, or the candidates changed since it (a sim of a beach went away).
            _ => {
                asks.waits.insert(
                    number,
                    BeachWait::Asked {
                        spots: spots.to_vec(),
                        since_ms: now_ms,
                    },
                );
                asks.out.push((
                    number,
                    StartBeachQuery {
                        character,
                        beaches: spots.to_vec(),
                    },
                ));
                BeachReady::Wait
            }
        }
    }

    /// The start beach queries the server sends now, each with its player's number.
    pub(crate) fn take_start_beach_asks(&mut self) -> Vec<(u64, StartBeachQuery)> {
        std::mem::take(&mut self.start_beach_asks.out)
    }

    /// The social service's answer to the query of player `number`; `None` when none came. An
    /// answer with another count of beaches than the query is not used.
    pub(crate) fn start_beaches_found(&mut self, number: u64, answer: Option<StartBeachLoads>) {
        let Some(BeachWait::Asked { spots, .. }) = self.start_beach_asks.waits.get(&number) else {
            return;
        };
        let loads = answer
            .map(|answer| answer.loads)
            .filter(|loads| loads.len() == spots.len());
        let spots = spots.clone();
        self.start_beach_asks
            .waits
            .insert(number, BeachWait::Done { spots, loads });
    }

    /// Forgets the beach pick of player `number`: it left the tutorial.
    pub(super) fn start_beach_picked(&mut self, number: u64) {
        self.start_beach_asks.waits.remove(&number);
    }

    /// Forgets the beach picks of the players that are not among `players` any more.
    pub(super) fn keep_start_beach_picks(&mut self, players: &HashSet<u64>) {
        self.start_beach_asks
            .waits
            .retain(|number, _| players.contains(number));
    }
}

/// The place among `count` candidate beaches of the one a leaving player goes to: the candidates
/// in an order shuffled with `dice`, then retail's rule over their `loads` (in candidate order),
/// or the first of the order without loads. `None` when there is no candidate.
pub(super) fn pick_start_beach(
    dice: &mut Dice,
    count: usize,
    loads: Option<&[BeachLoad]>,
) -> Option<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    // Fisher-Yates, as retail shuffles its candidates.
    for last in (1..order.len()).rev() {
        let below = u32::try_from(last + 1).unwrap_or(u32::MAX);
        let other = usize::try_from(dice.below(below)).unwrap_or(last);
        order.swap(last, other);
    }
    let at = match loads {
        Some(loads) => {
            let shuffled: Vec<BeachLoad> = order
                .iter()
                .filter_map(|candidate| loads.get(*candidate).copied())
                .collect();
            choose_start_beach(&shuffled)?
        }
        None => 0,
    };
    order.get(at).copied()
}

#[cfg(test)]
mod tests {
    use nw_bus::LayerId;

    use super::*;

    /// A made-up combat seed.
    const SEED: u64 = 7;
    /// Players on the busy beach.
    const BUSY_PLAYERS: u32 = 30;
    /// Players on the quiet beach.
    const QUIET_PLAYERS: u32 = 2;
    /// Shuffles over which both beaches must win at least once without loads.
    const SHUFFLES: usize = 64;

    #[test]
    fn the_friends_and_then_the_fewest_players_pick_the_beach_in_any_order() {
        let mut dice = Dice::new(SEED);
        let busy_with_friend = BeachLoad {
            friends: 1,
            players: BUSY_PLAYERS,
        };
        let quiet = BeachLoad {
            friends: 0,
            players: QUIET_PLAYERS,
        };
        let busy = BeachLoad {
            friends: 0,
            players: BUSY_PLAYERS,
        };
        for _ in 0..SHUFFLES {
            assert_eq!(
                pick_start_beach(&mut dice, 2, Some(&[quiet, busy_with_friend])),
                Some(1),
                "the friend's beach"
            );
            assert_eq!(
                pick_start_beach(&mut dice, 2, Some(&[busy, quiet])),
                Some(1),
                "the quiet beach"
            );
        }
        assert_eq!(pick_start_beach(&mut dice, 0, None), None);
    }

    #[test]
    fn without_loads_each_beach_wins_sometimes() {
        let mut dice = Dice::new(SEED);
        let picks: HashSet<Option<usize>> = (0..SHUFFLES)
            .map(|_| pick_start_beach(&mut dice, 2, None))
            .collect();
        assert_eq!(picks, HashSet::from([Some(0), Some(1)]));
        let ties: HashSet<Option<usize>> = (0..SHUFFLES)
            .map(|_| {
                let tie = BeachLoad {
                    friends: 0,
                    players: QUIET_PLAYERS,
                };
                pick_start_beach(&mut dice, 2, Some(&[tie, tie]))
            })
            .collect();
        assert_eq!(ties, HashSet::from([Some(0), Some(1)]), "a tie is random");
    }

    #[test]
    fn a_pick_waits_for_its_answer_and_goes_on_without_one() {
        let mut world = crate::world::tests::tutorial_world();
        const NUMBER: u64 = 41;
        const NOW_MS: u64 = 1_000;
        let character = Uuid::from_u128(1);
        let spots = [StartBeachSpot {
            area: nw_sim_core::StartBeach::Windsward.area(),
            layer: LayerId::FIRST,
        }];
        assert_eq!(
            world.start_beach_loads(NUMBER, character, &spots, NOW_MS),
            BeachReady::Wait
        );
        let asks = world.take_start_beach_asks();
        assert_eq!(asks.len(), 1, "one query");
        assert_eq!(asks[0].1.beaches, spots);
        assert_eq!(
            world.start_beach_loads(NUMBER, character, &spots, NOW_MS + 1),
            BeachReady::Wait,
            "no second query while it waits"
        );
        assert!(world.take_start_beach_asks().is_empty());
        let load = BeachLoad {
            friends: 1,
            players: QUIET_PLAYERS,
        };
        world.start_beaches_found(NUMBER, Some(StartBeachLoads { loads: vec![load] }));
        assert_eq!(
            world.start_beach_loads(NUMBER, character, &spots, NOW_MS + 2),
            BeachReady::Ready(Some(vec![load]))
        );
        world.start_beach_picked(NUMBER);
        assert_eq!(
            world.start_beach_loads(NUMBER, character, &spots, NOW_MS + 3),
            BeachReady::Wait,
            "a new pick asks again"
        );
        assert_eq!(
            world.start_beach_loads(
                NUMBER,
                character,
                &spots,
                NOW_MS + 3 + START_BEACH_ANSWER_WAIT_MS
            ),
            BeachReady::Ready(None),
            "no answer in time"
        );
        world.start_beaches_found(NUMBER, Some(StartBeachLoads::default()));
        world.keep_start_beach_picks(&HashSet::new());
        assert!(
            world.start_beach_asks.waits.is_empty(),
            "the player is gone"
        );
    }
}
