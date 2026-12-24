// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the bots of a fleet see of each other: each bot posts its own place, life and gear, and each
//! other bot that has its card in view holds what it sees against that post. A real client
//! shows a player in the wrong place, alive while dead or in other clothes when the two differ.
//! A bot whose group fellow posts a near place must also have that fellow's card: a group meets in
//! one layer, also after a border.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use nw_messages::RAW_ID_LEN;
use nw_messages::alc::AlcPosture;

use crate::world::World;

/// How far the place seen may be from the place posted, m (Inferred: a sprint of 1 s, for the
/// time a state takes from one client to the other).
const NEAR_ENOUGH_M: f32 = 8.0;
/// How near a group fellow must be for its card to be in view, m (Inferred: far inside the view
/// distance of a player).
const MEET_M: f32 = 30.0;
/// How long a difference must last before it counts, ms.
const LASTS_MS: u64 = 5_000;
/// How often a bot posts and looks, ms.
const LOOK_EVERY_MS: u64 = 500;

/// What a bot says of itself.
#[derive(Debug, Clone, PartialEq)]
struct Post {
    place: [f32; 2],
    dead: bool,
    posture: Option<AlcPosture>,
    /// The item index in each paperdoll slot others see.
    gear: BTreeMap<u32, u32>,
    /// Its group and the level it is in.
    group: Option<[u8; RAW_ID_LEN]>,
    level: Option<&'static str>,
}

/// The posts of a fleet's bots, by the facet entity of each bot's character.
#[derive(Debug, Default)]
pub struct Posts(Mutex<BTreeMap<u64, Post>>);

/// How often one thing was seen as posted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sighting {
    looks: u32,
    right: u32,
    /// Since when it is seen wrong, ms.
    wrong_since_ms: Option<u64>,
    /// How many times it was seen wrong for [`LASTS_MS`].
    wrong: u32,
}

/// What a bot saw of one other bot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Other {
    /// Its place and its life.
    body: Sighting,
    gear: Sighting,
    /// Whether it stands, crouches, lies or rides.
    posture: Sighting,
    /// Whether its card is in view while it is a near group fellow.
    met: Sighting,
}

/// What one bot sees of the others.
#[derive(Debug, Default)]
pub struct Sight {
    from_ms: u64,
    seen: BTreeMap<u64, Other>,
}

impl Sight {
    /// Posts what the bot of `world` is and looks at the others in view, at `now_ms`.
    pub fn look(&mut self, posts: &Posts, world: &World, now_ms: u64) {
        if now_ms < self.from_ms {
            return;
        }
        self.from_ms = now_ms + LOOK_EVERY_MS;
        let mut posts = posts.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(own), Some(place), Some(dead)) =
            (world.own_entity(), world.own_place(), world.own_dead())
        {
            posts.insert(
                own,
                Post {
                    place: [place.x, place.y],
                    dead,
                    posture: world.own_posture(),
                    gear: world.visible_gear(),
                    group: world.own_group(),
                    level: world.level_folder(),
                },
            );
        }
        let in_view: BTreeMap<u64, _> = world
            .cards()
            .map(|(facet, place, seen)| (facet, (place, seen)))
            .collect();
        if let (Some(group), Some(place)) = (world.own_group(), world.own_place()) {
            let fellows = posts.iter().filter(|(facet, post)| {
                world.own_entity() != Some(**facet)
                    && post.group == Some(group)
                    && post.level == world.level_folder()
                    && (post.place[0] - place.x).hypot(post.place[1] - place.y) <= MEET_M
            });
            for (facet, _) in fellows {
                let met = &mut self.seen.entry(*facet).or_default().met;
                met.note(in_view.contains_key(facet), now_ms);
            }
        }
        for (facet, (place, seen)) in in_view {
            if let Some(post) = posts.get(&facet) {
                let near = (place[0] - post.place[0]).hypot(place[1] - post.place[1]);
                let right = near <= NEAR_ENOUGH_M && seen.dead == post.dead;
                let other = self.seen.entry(facet).or_default();
                other.body.note(right, now_ms);
                other.gear.note(seen.visible_gear() == post.gear, now_ms);
                if let (Some(shown), Some(own)) = (seen.posture, post.posture) {
                    other.posture.note(shown == own, now_ms);
                }
            }
        }
    }

    /// The bot leaves the game: nobody sees it from now on.
    pub fn leave(&mut self, posts: &Posts, world: &World) {
        if let Some(own) = world.own_entity() {
            let mut posts = posts.0.lock().unwrap_or_else(PoisonError::into_inner);
            posts.remove(&own);
        }
    }

    /// The report lines for each other bot: its place and life, its gear, and whether the bot met
    /// it as a group fellow.
    pub fn lines(&self) -> Vec<String> {
        self.seen
            .iter()
            .flat_map(|(facet, other)| {
                [
                    ("place and life", other.body),
                    ("gear", other.gear),
                    ("posture", other.posture),
                    ("near group fellow in view", other.met),
                ]
                .into_iter()
                .filter(|(_, sighting)| sighting.looks > 0)
                .map(move |(what, sighting)| {
                    format!(
                        "bot {facet:016x}, {what}: right in {} of {} looks, wrong for {} s or \
                         more {} times",
                        sighting.right,
                        sighting.looks,
                        LASTS_MS / 1_000,
                        sighting.wrong
                    )
                })
            })
            .collect()
    }
}

impl Sighting {
    fn note(&mut self, right: bool, now_ms: u64) {
        self.looks += 1;
        if right {
            self.right += 1;
            self.wrong_since_ms = None;
        } else {
            let since = *self.wrong_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= LASTS_MS {
                self.wrong += 1;
                self.wrong_since_ms = Some(now_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER: u64 = 7;
    const GROUP: [u8; RAW_ID_LEN] = [3; RAW_ID_LEN];

    fn posts_at(place: [f32; 2]) -> Posts {
        Posts(Mutex::new(BTreeMap::from([(
            OTHER,
            Post {
                place,
                dead: false,
                posture: None,
                gear: BTreeMap::new(),
                group: Some(GROUP),
                level: None,
            },
        )])))
    }

    #[test]
    fn a_bot_seen_far_from_its_place_counts_once_the_difference_lasts() {
        let world = World::with_card(OTHER, [100.0, 0.0]);
        let mut sight = Sight::default();
        sight.look(&posts_at([101.0, 0.0]), &world, 0);
        for turn in 1..=(LASTS_MS / LOOK_EVERY_MS + 1) {
            sight.look(&posts_at([0.0, 0.0]), &world, turn * LOOK_EVERY_MS);
        }
        let other = sight.seen[&OTHER];
        assert_eq!((other.body.right, other.body.wrong), (1, 1));
        assert_eq!(other.gear.wrong, 0);
        assert_eq!(sight.lines().len(), 2);
    }

    #[test]
    fn a_near_group_fellow_with_no_card_counts_as_missing() {
        let world = World::in_group_at(GROUP, [0.0, 0.0]);
        let mut sight = Sight::default();
        for turn in 0..=(LASTS_MS / LOOK_EVERY_MS) {
            sight.look(&posts_at([1.0, 0.0]), &world, turn * LOOK_EVERY_MS);
        }
        let met = sight.seen[&OTHER].met;
        assert_eq!((met.right, met.wrong), (0, 1));
    }

    #[test]
    fn a_card_of_no_bot_is_left_out() {
        let world = World::with_card(OTHER + 1, [0.0, 0.0]);
        let mut sight = Sight::default();
        sight.look(&posts_at([0.0, 0.0]), &world, 0);
        assert!(sight.lines().is_empty());
    }
}
