// SPDX-License-Identifier: AGPL-3.0-or-later
//! The help for a downed player: the bot walks to a player who is no opponent and lies at
//! death's door, and raises them, as a player holds the interact key beside them.

use std::collections::BTreeMap;

use nw_messages::client_input::REVIVE_PLAYER_KIND;

use crate::brain::distance;
use crate::errand::{ObjectUse, USE_REACH_M};
use crate::quest::QuestNext;
use crate::rng::Rng;
use crate::world::World;

/// The recipe of a revive.
pub const REVIVE_RECIPE: &str = "revive";
/// How far away a downed player the bot goes to may lie, m.
pub(crate) const RESCUE_M: f32 = 30.0;
/// The time until the bot tries the same player again, ms: longer than the held key of the
/// recipe (99 inputs, 3.3 s), so the answer of the first try can come.
const AGAIN_MS: u64 = 5_000;

/// What the bot does for downed players.
#[derive(Debug)]
pub struct Rescue {
    ids: Rng,
    /// The time from which a player is tried again, ms, by its entity.
    tried: BTreeMap<u64, u64>,
}

impl Rescue {
    /// The rescue whose interaction ids come from `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            ids: Rng::new(seed),
            tried: BTreeMap::new(),
        }
    }

    /// The next step to the nearest downed player that is no opponent; `None` with none near.
    pub fn next(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> Option<QuestNext> {
        self.tried.retain(|_, again_ms| now_ms < *again_ms);
        let (entity, target, place) = world
            .downed_fellows()
            .filter(|(entity, _)| !self.tried.contains_key(entity))
            .filter_map(|(entity, seen)| {
                let place = seen.place?;
                Some((entity, seen.id?, [place.x, place.y]))
            })
            .filter(|(_, _, place)| distance(here, *place) <= RESCUE_M)
            .min_by(|(_, _, a), (_, _, b)| distance(here, *a).total_cmp(&distance(here, *b)))?;
        if distance(here, place) > USE_REACH_M {
            return Some(QuestNext::Walk {
                to: place.into(),
                arrive_m: USE_REACH_M,
            });
        }
        self.tried.insert(entity, now_ms + AGAIN_MS);
        let how = ObjectUse {
            recipe: REVIVE_RECIPE,
            kind: REVIVE_PLAYER_KIND,
            name: "",
            gatherable: None,
            hold_ms: 0,
        };
        Some(QuestNext::Play {
            recipe: how.recipe,
            choices: how.choices(target, self.ids.next(), Vec::new()),
            face: place,
            hold_ms: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ways::Goal;

    const FRIEND: u64 = 9;

    #[test]
    fn a_bot_walks_to_a_downed_player_and_raises_them_once_per_try() {
        let world = World::with_downed_fellow(FRIEND, [10.0, 0.0]);
        let mut rescue = Rescue::new(1);
        assert!(matches!(
            rescue.next(&world, [0.0, 0.0], 0),
            Some(QuestNext::Walk {
                to: Goal {
                    place: [10.0, 0.0],
                    ..
                },
                ..
            })
        ));
        assert!(matches!(
            rescue.next(&world, [9.5, 0.0], 0),
            Some(QuestNext::Play {
                recipe: REVIVE_RECIPE,
                ..
            })
        ));
        assert!(rescue.next(&world, [9.5, 0.0], 1).is_none(), "one try runs");
        assert!(rescue.next(&world, [9.5, 0.0], AGAIN_MS).is_some());
    }

    #[test]
    fn a_bot_leaves_a_living_or_far_player_alone() {
        let mut rescue = Rescue::new(1);
        let far = World::with_downed_fellow(FRIEND, [RESCUE_M + 1.0, 0.0]);
        assert!(rescue.next(&far, [0.0, 0.0], 0).is_none());
        assert!(rescue.next(&World::default(), [0.0, 0.0], 0).is_none());
    }
}
