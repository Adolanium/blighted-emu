// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bot that died in a group fight and stands outside the closed arena: it watches the fight
//! through the spectator object in front of it (26 of 26 retail 6845 come after a use of kind 33
//! with the name `@ui_spectate`, in 13 ledgers), then ends the view.
//!
//! The object comes with the fight and goes with it, with a new id each time (`gorgon_arva_2`,
//! `Glacial`). That only a player the fight shut out uses it is Inferred.

use std::collections::BTreeSet;
use std::sync::Arc;

use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::TRIGGER_KIND;

use crate::brain::distance;
use crate::errand::{Errands, ObjectUse, Scene, USE_OBJECT_RECIPE};
use crate::matches::play;
use crate::quest::{QuestNext, flat};

/// The slice asset of the object (9 of 9 cards read, in 4 ledgers).
const SPECTATOR_ASSET: [u8; RAW_ID_LEN] = [
    0x56, 0x93, 0x24, 0xe3, 0x88, 0x7d, 0x51, 0x92, 0x98, 0xdd, 0x87, 0x9f, 0x22, 0x2a, 0x26, 0x4b,
];
/// The name its use gives.
const SPECTATE_NAME: &str = "@ui_spectate";
/// The recipe that ends the view.
const STOP_RECIPE: &str = "spectate_stop";
/// How far the bot goes to it, m.
const SPECTATOR_NEAR_M: f32 = 40.0;
/// How long the bot watches, ms (retail: 1.7 to 241 s, the middle about 18 s).
const WATCH_MS: u64 = 18_000;

/// What a bot does at the spectator objects of its expeditions.
#[derive(Debug)]
pub struct Spectator {
    errands: Errands,
    /// Whether the bot died since it last watched.
    died: bool,
    /// The ids of the objects it used.
    used: BTreeSet<Option<u64>>,
    /// The end of the view.
    until_ms: Option<u64>,
}

impl Spectator {
    /// Interaction ids from the seed `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            errands: Errands::new(Arc::default(), seed),
            died: false,
            used: BTreeSet::new(),
            until_ms: None,
        }
    }

    /// The bot is dead now.
    pub const fn dies(&mut self) {
        self.died = true;
    }

    /// The bot is in no expedition: the next one starts over.
    pub fn leave(&mut self) {
        self.died = false;
        self.used.clear();
        self.until_ms = None;
    }

    /// The next step of a bot that is alive with no enemy near; `None` with nothing to watch.
    pub fn step(&mut self, scene: &Scene<'_>) -> Option<QuestNext> {
        let object = scene
            .world
            .nearest_of_asset(SPECTATOR_ASSET, scene.here)
            .filter(|object| distance(scene.here, flat(object.place)) <= SPECTATOR_NEAR_M);
        if let Some(until_ms) = self.until_ms {
            // the view ends with the fight
            let Some(object) = object else {
                self.until_ms = None;
                return None;
            };
            if self.used.contains(&object.id) && scene.now_ms < until_ms {
                return Some(QuestNext::Stand);
            }
            self.until_ms = None;
            return Some(play(STOP_RECIPE, Vec::new(), scene.here));
        }
        let object = object.filter(|object| self.died && !self.used.contains(&object.id))?;
        let how = ObjectUse {
            recipe: USE_OBJECT_RECIPE,
            kind: TRIGGER_KIND,
            name: SPECTATE_NAME,
            gatherable: None,
            hold_ms: 0,
        };
        let next = self
            .errands
            .use_object(scene, &object, how, Vec::new())
            .ok()?;
        if matches!(next, QuestNext::Play { .. }) {
            self.died = false;
            self.used.insert(object.id);
            self.until_ms = Some(scene.now_ms + WATCH_MS);
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::World;

    fn step(spectator: &mut Spectator, world: &World, now_ms: u64) -> Option<QuestNext> {
        spectator.step(&Scene {
            world,
            here: [0.0, 0.0],
            now_ms,
            near: &[],
        })
    }

    fn recipe_of(next: Option<QuestNext>) -> Option<&'static str> {
        match next {
            Some(QuestNext::Play { recipe, .. }) => Some(recipe),
            _ => None,
        }
    }

    #[test]
    fn a_bot_that_died_watches_a_fight_once_and_ends_the_view() {
        let fight = World::with_spawned(Some(([3; RAW_ID_LEN], SPECTATOR_ASSET)), [0.0; 3], 0.0);
        let mut spectator = Spectator::new(1);
        assert_eq!(step(&mut spectator, &fight, 0), None, "it did not die");
        spectator.dies();
        assert_eq!(
            recipe_of(step(&mut spectator, &fight, 0)),
            Some(USE_OBJECT_RECIPE)
        );
        assert_eq!(step(&mut spectator, &fight, 1), Some(QuestNext::Stand));
        assert_eq!(
            recipe_of(step(&mut spectator, &fight, WATCH_MS)),
            Some(STOP_RECIPE)
        );
        spectator.dies();
        assert_eq!(step(&mut spectator, &fight, WATCH_MS), None, "once a fight");
    }

    #[test]
    fn a_view_whose_fight_is_over_needs_no_stop() {
        let fight = World::with_spawned(Some(([3; RAW_ID_LEN], SPECTATOR_ASSET)), [0.0; 3], 0.0);
        let mut spectator = Spectator::new(1);
        spectator.dies();
        step(&mut spectator, &fight, 0);
        assert_eq!(step(&mut spectator, &World::default(), 1), None);
        assert_eq!(step(&mut spectator, &World::default(), WATCH_MS), None);
    }
}
