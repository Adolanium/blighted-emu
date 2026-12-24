// SPDX-License-Identifier: AGPL-3.0-or-later
//! How a player goes a long way: from the map to a town or a shrine it has discovered when that
//! saves a long walk, and on its mount for the rest.
//!
//! The bot asks for a fast travel and stands while it channels. Its own place tells it whether
//! the travel came through; when it did not (too little azoth, for one), the bot goes on its feet
//! and asks for no other for [`TRAVEL_AGAIN_MS`].

use nw_formats::quest_guide::{GuideLandmark, QuestGuide};

use crate::brain::distance;
use crate::quest::flat;
use crate::world::World;

/// A fast travel must save this much of the walk, m (Inferred: it costs azoth, and a player
/// walks to a near place).
const TRAVEL_SAVES_M: f32 = 700.0;
/// How long the bot waits at most for a fast travel to come through, ms: the channel and the
/// loading screen.
const TRAVEL_WAIT_MS: u64 = 40_000;
/// How near the landmark the bot stands after its travel, m: the arrival point of a town lies
/// beside its landmark.
const ARRIVED_M: f32 = 150.0;
/// After a fast travel that did not come through the bot asks for no other for this long, ms.
const TRAVEL_AGAIN_MS: u64 = 600_000;
/// A way longer than this is ridden, m; the bot gets off this near the goal, m.
const RIDE_M: f32 = 90.0;
const GET_OFF_M: f32 = 10.0;
/// How long the bot waits for its mount after the summon, ms.
const SUMMON_WAIT_MS: u64 = 6_000;
/// After a summon that gave no mount the bot walks for this long, ms.
const SUMMON_AGAIN_MS: u64 = 60_000;

/// What the bot does for its way before it walks on.
#[derive(Debug, Clone, PartialEq)]
pub enum Travel {
    /// Go on, on foot or on the mount.
    Go,
    /// Stand: a channel or a summon runs.
    Stand,
    /// Ask for the fast travel to this landmark.
    To(GuideLandmark),
    /// Summon the mount.
    Mount,
    /// Get off the mount.
    Dismount,
}

/// The travels of one bot.
#[derive(Debug, Clone, Default)]
pub struct Traveller {
    /// The landmark of the travel that runs, and until when the bot waits for it, ms.
    channel: Option<([f32; 2], u64)>,
    /// When the bot may ask for a fast travel again, ms.
    travel_from_ms: u64,
    /// Until when a summon runs, ms.
    summon: Option<u64>,
    /// When the bot may summon again, ms.
    summon_from_ms: u64,
}

impl Traveller {
    /// What the bot at `here` in `world` does for its way to `goal` at `now_ms`; `guide` is the
    /// guide of its level.
    pub fn step(
        &mut self,
        guide: &QuestGuide,
        world: &World,
        here: [f32; 2],
        goal: [f32; 2],
        now_ms: u64,
    ) -> Travel {
        if let Some((landmark, until_ms)) = self.channel {
            if distance(here, landmark) <= ARRIVED_M {
                self.channel = None;
            } else if now_ms < until_ms {
                return Travel::Stand;
            } else {
                self.channel = None;
                self.travel_from_ms = now_ms + TRAVEL_AGAIN_MS;
            }
        }
        let left = distance(here, goal);
        if now_ms >= self.travel_from_ms
            && let Some(landmark) = shortcut(guide, world, here, goal)
        {
            self.channel = Some((flat(landmark.place), now_ms + TRAVEL_WAIT_MS));
            return Travel::To(landmark.clone());
        }
        if world.mounted() && left <= GET_OFF_M {
            self.summon = None;
            return Travel::Dismount;
        }
        self.ride(world, left > RIDE_M, now_ms)
    }

    /// How the bot gets on its mount and stays on it, when it `rides`; else it goes on.
    pub fn ride(&mut self, world: &World, rides: bool, now_ms: u64) -> Travel {
        if world.mounted() {
            self.summon = None;
            return Travel::Go;
        }
        if let Some(until_ms) = self.summon {
            if now_ms < until_ms {
                return Travel::Stand;
            }
            self.summon = None;
            self.summon_from_ms = now_ms + SUMMON_AGAIN_MS;
        }
        if rides && world.may_ride() && now_ms >= self.summon_from_ms {
            self.summon = Some(now_ms + SUMMON_WAIT_MS);
            return Travel::Mount;
        }
        Travel::Go
    }
}

/// The discovered landmark of `guide` that saves the most of the way from `here` to `goal`, when
/// it saves [`TRAVEL_SAVES_M`].
fn shortcut<'a>(
    guide: &'a QuestGuide,
    world: &World,
    here: [f32; 2],
    goal: [f32; 2],
) -> Option<&'a GuideLandmark> {
    let rest = |landmark: &GuideLandmark| distance(flat(landmark.place), goal);
    guide
        .landmarks
        .iter()
        .filter(|landmark| world.has_achievement(landmark.discovered))
        .min_by(|a, b| rest(a).total_cmp(&rest(b)))
        .filter(|landmark| distance(here, goal) - rest(landmark) >= TRAVEL_SAVES_M)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOWN: [f32; 3] = [5_000.0, 5_000.0, 80.0];
    const GOAL: [f32; 2] = [5_100.0, 5_000.0];
    const FAR: [f32; 2] = [1_000.0, 5_000.0];
    const DISCOVERED: u32 = 7;
    const LEVEL: u32 = 10;

    fn guide() -> QuestGuide {
        QuestGuide {
            landmarks: vec![GuideLandmark {
                kind: 1,
                territory: 3,
                place: TOWN,
                discovered: DISCOVERED,
            }],
            ..QuestGuide::default()
        }
    }

    #[test]
    fn a_far_goal_takes_the_discovered_town_and_a_failed_travel_walks() {
        let guide = guide();
        let world = World::with_progress(LEVEL, &[DISCOVERED]);
        let mut traveller = Traveller::default();
        let step = traveller.step(&guide, &world, FAR, GOAL, 0);
        assert_eq!(step, Travel::To(guide.landmarks[0].clone()));
        assert_eq!(
            traveller.step(&guide, &world, FAR, GOAL, 1_000),
            Travel::Stand
        );
        assert_eq!(
            traveller.step(&guide, &world, FAR, GOAL, TRAVEL_WAIT_MS),
            Travel::Go,
            "it did not come through"
        );
        let mut traveller = Traveller::default();
        traveller.step(&guide, &world, FAR, GOAL, 0);
        assert_eq!(
            traveller.step(&guide, &world, flat(TOWN), GOAL, 20_000),
            Travel::Go,
            "it arrived"
        );
    }

    #[test]
    fn an_unknown_town_and_a_near_goal_are_walked() {
        let guide = guide();
        let stranger = World::with_progress(LEVEL, &[]);
        let known = World::with_progress(LEVEL, &[DISCOVERED]);
        let mut traveller = Traveller::default();
        assert_eq!(traveller.step(&guide, &stranger, FAR, GOAL, 0), Travel::Go);
        let near = [4_800.0, 5_000.0];
        assert_eq!(traveller.step(&guide, &known, near, GOAL, 0), Travel::Go);
    }
}
