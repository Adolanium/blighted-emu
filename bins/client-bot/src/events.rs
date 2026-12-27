// SPDX-License-Identifier: AGPL-3.0-or-later
//! The events of the world map that a bot goes to: corrupted breaches, world bosses and the
//! others. The server lists each running event as a point of the world map (3780), with a type
//! and, for a breach, its difficulty. The quest guide names the level of its creatures and the
//! game events that reward its end ([`GuideEvent`], from the game paks).
//!
//! The bot goes to the nearest event whose creatures it can beat, fights what is there and
//! gathers what the fight leaves: the core of a breach.
//! The event is won when one of its reward events comes into the own game event state (497), as
//! in retail `Monolith-lvl25`: the end of the breach and `Darkness_Minor_DT1_T1` in one record.

use std::collections::BTreeSet;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideEvent, QuestGuide};
use nw_messages::global_map_data::MapPoint;

use crate::brain::distance;
use crate::errand::{Errands, Scene};
use crate::quest::{KILL_AREA_M, QuestNext};
use crate::scan::hex;
use crate::world::World;

/// How far from the point of an event its fight goes, m.
const EVENT_AREA_M: f32 = 60.0;
/// The creatures of an event are at most this many levels above the bot.
const LEVELS_ABOVE: u32 = 3;
/// The level a bot needs for an event whose creatures the data does not name.
const TOP_LEVEL: u32 = 65;
/// The longest wait for an event that fits the bot, ms: a minor breach comes again after 1,500 s.
const NO_EVENT_MS: u64 = 1_800_000;
/// The longest stay at one event, ms (Observed: a won invasion of 1,638 s is the longest fight).
const EVENT_TIMEOUT_MS: u64 = 1_800_000;
/// How long the reward may come after the point left the map, ms.
const REWARD_WAIT_MS: u64 = 30_000;

/// The event the bot is at.
#[derive(Debug, Clone, PartialEq)]
struct AtEvent {
    key: u64,
    kind: u16,
    number: u32,
    place: [f32; 2],
    /// Since when the bot stands in its area, ms.
    since_ms: Option<u64>,
    /// Since when its point is off the map, ms.
    gone_ms: Option<u64>,
    /// The game events the bot had before it: the time and the id.
    before: BTreeSet<(u64, u32)>,
}

/// The events a bot plays, one after the other.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Events {
    wanted: u32,
    at: Option<AtEvent>,
    waits_since_ms: Option<u64>,
    /// The points the bot was at.
    tried: BTreeSet<u64>,
    won: u32,
    lines: Vec<String>,
    over: bool,
}

impl Events {
    /// `wanted` events of the world map.
    pub fn new(wanted: u32) -> Self {
        Self {
            wanted,
            ..Self::default()
        }
    }

    /// Whether the bot has nothing more to do here.
    pub const fn over(&self) -> bool {
        self.over
    }

    /// Whether the bot won every event it wanted.
    pub const fn won_all(&self) -> bool {
        self.won >= self.wanted
    }

    /// One report line.
    pub fn line(&self) -> String {
        format!(
            "map events: {} of {} won; {}",
            self.won,
            self.wanted,
            if self.lines.is_empty() {
                "none visited".to_owned()
            } else {
                self.lines.join("; ")
            }
        )
    }

    /// The next step of the bot in `scene`, by the guide of its level.
    pub fn step(
        &mut self,
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
    ) -> QuestNext {
        let Scene {
            world,
            here,
            now_ms,
            ..
        } = *scene;
        if self.tried.len() >= self.wanted as usize && self.at.is_none() {
            self.over = true;
            return QuestNext::Stand;
        }
        if self.at.is_none() {
            self.at = self.nearest(guide, world, here);
            if self.at.is_none() {
                let since = *self.waits_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= NO_EVENT_MS {
                    self.lines
                        .push("no event for the bot's level came on the map".to_owned());
                    self.over = true;
                }
                return QuestNext::Stand;
            }
            self.waits_since_ms = None;
        }
        let Some(at) = self.at.as_mut() else {
            return QuestNext::Stand;
        };
        let place = at.place;
        if at.since_ms.is_none() && distance(here, place) <= EVENT_AREA_M {
            at.since_ms = Some(now_ms);
        }
        at.gone_ms = if world.map_points().contains_key(&at.key) {
            None
        } else {
            at.gone_ms.or(Some(now_ms))
        };
        let rewards = guide
            .event(at.kind)
            .map(|event| event.rewards.as_slice())
            .unwrap_or_default();
        let reward = rewards.iter().find(|reward| {
            let id = lowercase_crc32(reward);
            world
                .game_events()
                .any(|event| event.1 == id && !at.before.contains(&event))
        });
        let late = |since: Option<u64>, wait_ms: u64| {
            since.is_some_and(|since| now_ms.saturating_sub(since) >= wait_ms)
        };
        let end = if let Some(reward) = reward {
            self.won += 1;
            Some(format!("won, reward {reward}"))
        } else if at.since_ms.is_none() && at.gone_ms.is_some() {
            Some("it was over before the bot came".to_owned())
        } else if late(at.gone_ms, REWARD_WAIT_MS) {
            Some(if rewards.is_empty() {
                "it is over; the data names no reward: Unknown".to_owned()
            } else {
                "FAILED: it is over and no reward came".to_owned()
            })
        } else if late(at.since_ms, EVENT_TIMEOUT_MS) {
            Some("FAILED: it did not end".to_owned())
        } else {
            None
        };
        if let Some(end) = end {
            let [x, y] = place;
            self.lines.push(format!(
                "type {} number {} at ({x:.0}, {y:.0}): {end}",
                at.kind, at.number
            ));
            self.tried.insert(at.key);
            self.at = None;
            return QuestNext::Stand;
        }
        work_at(guide, errands, scene, place)
    }

    /// The nearest event on the map that the bot was not at and whose creatures it can beat.
    fn nearest(&self, guide: &QuestGuide, world: &World, here: [f32; 2]) -> Option<AtEvent> {
        world
            .map_points()
            .values()
            .filter(|point| !self.tried.contains(&point.key))
            .filter(|point| beatable(guide, world, point).is_some())
            .min_by(|a, b| distance(here, [a.x, a.y]).total_cmp(&distance(here, [b.x, b.y])))
            .map(|point| AtEvent {
                key: point.key,
                kind: point.kind,
                number: point.number,
                place: [point.x, point.y],
                since_ms: None,
                gone_ms: None,
                before: world.game_events().collect(),
            })
    }
}

/// The event of `point`, when the bot of `world` can beat its creatures.
fn beatable<'g>(guide: &'g QuestGuide, world: &World, point: &MapPoint) -> Option<&'g GuideEvent> {
    guide.event(point.kind).filter(|event| {
        event.levels.get(&point.number).map_or_else(
            || world.level() >= TOP_LEVEL,
            |level| *level <= world.level() + LEVELS_ABOVE,
        )
    })
}

/// The place of the nearest event on the map that ends with the game event `reward` and whose
/// creatures the bot can beat.
pub fn place_of_reward(
    guide: &QuestGuide,
    world: &World,
    here: [f32; 2],
    reward: &str,
) -> Option<[f32; 2]> {
    let gives = |event: &GuideEvent| {
        let mut rewards = event.rewards.iter();
        rewards.any(|known| known.eq_ignore_ascii_case(reward))
    };
    world
        .map_points()
        .values()
        .filter(|point| beatable(guide, world, point).is_some_and(gives))
        .map(|point| [point.x, point.y])
        .min_by(|a, b| distance(here, *a).total_cmp(&distance(here, *b)))
}

/// The next step of the bot at the event of `place`: the way there, the fight, then the gather of
/// what the fight leaves.
pub fn work_at(
    guide: &QuestGuide,
    errands: &mut Errands,
    scene: &Scene<'_>,
    place: [f32; 2],
) -> QuestNext {
    let Scene { world, here, .. } = *scene;
    if distance(here, place) > EVENT_AREA_M {
        return QuestNext::Walk {
            to: place.into(),
            arrive_m: KILL_AREA_M,
        };
    }
    let foe = world
        .enemies()
        .filter_map(|(_, seen)| seen.place)
        .map(|foe| [foe.x, foe.y])
        .filter(|foe| distance(*foe, place) <= EVENT_AREA_M)
        .min_by(|a, b| distance(here, *a).total_cmp(&distance(here, *b)));
    if let Some(at) = foe {
        return QuestNext::Fight { at };
    }
    let left = world.whole_object_of(here, (place, EVENT_AREA_M), |asset, _| {
        guide.event_objects.get(&hex(asset)).map(String::as_str)
    });
    left.and_then(|(at, gatherable)| errands.gather_at(scene, gatherable, at).ok())
        .unwrap_or(QuestNext::Stand)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::*;

    const BREACH: u16 = 8001;
    const REWARD: &str = "Darkness_Minor_DT1_T1";
    const PLACE: [f32; 2] = [500.0, 0.0];

    fn point(key: u64, number: u32, x: f32) -> MapPoint {
        MapPoint {
            key,
            x,
            y: 0.0,
            kind: BREACH,
            number,
            flag: false,
        }
    }

    fn guide() -> QuestGuide {
        QuestGuide {
            events: vec![GuideEvent {
                kind: BREACH,
                levels: BTreeMap::from([(1, 1), (2, 60)]),
                rewards: vec![REWARD.to_owned()],
            }],
            ..QuestGuide::default()
        }
    }

    fn step(events: &mut Events, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        let guide = guide();
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        events.step(&guide, &mut errands, &scene)
    }

    #[test]
    fn a_bot_goes_to_the_event_it_can_beat_and_wins_by_its_reward() {
        let mut events = Events::new(1);
        // A harder breach is nearer.
        let mut world = World::with_map_points([point(1, 2, 100.0), point(2, 1, PLACE[0])]);
        assert_eq!(
            step(&mut events, &world, [0.0, 0.0], 0),
            QuestNext::Walk {
                to: PLACE.into(),
                arrive_m: KILL_AREA_M
            }
        );
        assert_eq!(step(&mut events, &world, PLACE, 1), QuestNext::Stand);
        world.add_game_event(7, lowercase_crc32(REWARD));
        step(&mut events, &world, PLACE, 2);
        assert!(events.won_all(), "{}", events.line());
        step(&mut events, &world, PLACE, 3);
        assert!(events.over());
    }

    #[test]
    fn a_reward_is_looked_for_at_an_event_the_bot_can_beat() {
        let world = World::with_map_points([point(1, 2, 100.0), point(2, 1, PLACE[0])]);
        let place = |reward: &str| place_of_reward(&guide(), &world, [0.0, 0.0], reward);
        assert_eq!(place(&REWARD.to_lowercase()), Some(PLACE));
        assert_eq!(place("Another_Reward"), None);
    }

    #[test]
    fn an_event_that_ends_without_a_reward_fails() {
        let mut events = Events::new(1);
        let world = World::with_map_points([point(2, 1, PLACE[0])]);
        step(&mut events, &world, PLACE, 0);
        let empty = World::with_map_points([]);
        step(&mut events, &empty, PLACE, 1);
        step(&mut events, &empty, PLACE, 1 + REWARD_WAIT_MS);
        assert!(!events.won_all());
        assert!(events.line().contains("FAILED"), "{}", events.line());
    }
}
