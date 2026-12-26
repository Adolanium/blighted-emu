// SPDX-License-Identifier: AGPL-3.0-or-later
//! How a bot gets through a wall that a Fire Cannon breaks. The wall comes back about 30 s after
//! the shot, so a player fires the cannon on the inner side to get out again (Observed: the
//! capture `quests-cannon` and the one of `12A_MSQ_08_DestroyRune` hold a use on each side).
//!
//! The way map has no such wall. A bot that comes no farther at one goes to the cannon on its own
//! side, fires it and walks on through that cannon's wall. The other walls stay closed on its way.

use nw_formats::quest_guide::{GuideGatherable, GuideObject, QuestGuide};

use crate::brain::distance;
use crate::errand::{Errands, Scene};
use crate::quest::{QuestNext, flat};
use crate::ways::Way;

/// What the ids of the cannons that break a wall start with.
const WALL_CANNON: &str = "Gimmick_BreakingWallsCannon";
/// A place this near a cannon is at its wall, m: the walls of the rune cave are 4 m from theirs.
const WALL_NEAR_M: f32 = 10.0;
/// A bot at a wall that is farther than this from the wall's cannon has the wall between, m: at
/// the rune cave a bot stands 3.9 m and 4.6 m from the cannon on its side, 7.7 m from the other.
const SAME_SIDE_M: f32 = 6.0;
/// How far the next cannon of the same cave may be, m: 39 m at the rune cave.
const CAVE_M: f32 = 60.0;
/// How long the bot tries to reach and fire one cannon, ms.
const FIRE_WAIT_MS: u64 = 60_000;

/// The cannon a bot goes to.
#[derive(Debug, Clone, PartialEq)]
struct InHand {
    id: String,
    place: [f32; 3],
    /// The places closed on the way that this cannon does not open.
    closed: Vec<[f32; 2]>,
    since_ms: u64,
}

/// What a bot does at the walls that a cannon breaks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WallCannon {
    in_hand: Option<InHand>,
}

/// The cannons of `guide` that break a wall.
fn cannons(guide: &QuestGuide) -> impl Iterator<Item = (&GuideGatherable, &GuideObject)> {
    guide
        .gatherables
        .iter()
        .filter(|gatherable| gatherable.id.starts_with(WALL_CANNON))
        .flat_map(|gatherable| {
            gatherable
                .objects
                .iter()
                .map(move |object| (gatherable, object))
        })
}

/// The cannon that lets a bot at `scene` on, which stopped at the places `closed`: the nearest one
/// on its side of the walls that it can use now.
fn cannon_for(
    guide: &QuestGuide,
    errands: &Errands,
    scene: &Scene<'_>,
    closed: &[[f32; 2]],
) -> Option<InHand> {
    let here = scene.here;
    let shut = |object: &GuideObject| {
        closed.iter().any(|place| {
            distance(*place, flat(object.place)) <= WALL_NEAR_M
                && distance(*place, here) <= WALL_NEAR_M
        })
    };
    let wall = cannons(guide).find(|(_, object)| shut(object))?.1;
    let (gatherable, object) = cannons(guide)
        .filter(|(_, object)| {
            distance(flat(object.place), flat(wall.place)) <= CAVE_M
                && (!shut(object) || distance(flat(object.place), here) <= SAME_SIDE_M)
                && errands.may_use(scene, object)
        })
        .min_by(|(_, a), (_, b)| {
            distance(flat(a.place), here).total_cmp(&distance(flat(b.place), here))
        })?;
    let mut closed = closed.to_vec();
    closed.retain(|place| distance(*place, flat(object.place)) > WALL_NEAR_M);
    Some(InHand {
        id: gatherable.id.clone(),
        place: object.place,
        closed,
        since_ms: scene.now_ms,
    })
}

impl WallCannon {
    /// The step to the cannon that lets the bot on, and its use; `None` when the bot's `way` did
    /// not stop at such a wall.
    pub fn step(
        &mut self,
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
        way: &mut Way,
    ) -> Option<QuestNext> {
        let cannon = match self.in_hand.take() {
            Some(cannon) if scene.now_ms.saturating_sub(cannon.since_ms) > FIRE_WAIT_MS => {
                errands.leave_alone(flat(cannon.place), scene.now_ms);
                return None;
            }
            Some(cannon) => cannon,
            None => cannon_for(guide, errands, scene, way.closed())?,
        };
        let next = errands.gather_at(scene, &cannon.id, cannon.place).ok()?;
        match next {
            QuestNext::Play { .. } => way.start_over(cannon.closed),
            // Another player fired it: its wall is open for some seconds.
            QuestNext::Stand => {
                way.start_over(cannon.closed);
                return None;
            }
            _ => self.in_hand = Some(cannon),
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_messages::HEALTHY_GATHERABLE;
    use nw_messages::level_info::OPEN_WORLD_LEVEL;

    use super::*;
    use crate::errand::USE_REACH_M;
    use crate::ways::{WAY_MAP_FILE, WayFinder};
    use crate::world::World;

    /// The cannons and the walls of the rune cave.
    const NORTH: [f32; 3] = [7813.3, 3606.9, 187.6];
    const SOUTH: [f32; 3] = [7807.0, 3568.3, 187.6];
    const NORTH_WALL: [f32; 2] = [7815.3, 3602.0];
    const SOUTH_WALL: [f32; 2] = [7802.0, 3566.0];
    /// Where a bot stands inside, at each wall.
    const INSIDE_NORTH: [f32; 2] = [7815.4, 3599.4];
    const INSIDE_SOUTH: [f32; 2] = [7803.0, 3566.0];
    /// Where a bot stands outside, at the north wall.
    const OUTSIDE_NORTH: [f32; 2] = [7815.2, 3603.5];

    fn guide() -> Arc<QuestGuide> {
        let object = |place| GuideObject {
            place,
            ..GuideObject::default()
        };
        Arc::new(QuestGuide {
            gatherables: vec![GuideGatherable {
                id: format!("{WALL_CANNON}_Vignette"),
                objects: vec![object(NORTH), object(SOUTH)],
                ..GuideGatherable::default()
            }],
            ..QuestGuide::default()
        })
    }

    struct Bot {
        guide: Arc<QuestGuide>,
        errands: Errands,
        cannon: WallCannon,
        way: Way,
        world: World,
    }

    impl Bot {
        fn stopped_at(closed: &[[f32; 2]]) -> Self {
            let guide = guide();
            let levels = tempfile::tempdir().expect("a folder");
            let level = levels.path().join(OPEN_WORLD_LEVEL.folder);
            std::fs::create_dir(&level).expect("the level folder");
            std::fs::write(level.join(WAY_MAP_FILE), []).expect("the map");
            let finder = WayFinder::of_levels(levels.path().to_path_buf()).expect("a finder");
            let mut way = Way::new(finder, 1);
            way.start_over(closed.to_vec());
            Self {
                errands: Errands::new(Arc::clone(&guide), 1),
                guide,
                cannon: WallCannon::default(),
                way,
                world: World::with_gatherables(&[
                    (NORTH, HEALTHY_GATHERABLE),
                    (SOUTH, HEALTHY_GATHERABLE),
                ]),
            }
        }

        fn step(&mut self, here: [f32; 2], now_ms: u64) -> Option<QuestNext> {
            let scene = Scene {
                world: &self.world,
                here,
                now_ms,
                near: &[],
            };
            self.cannon
                .step(&self.guide, &mut self.errands, &scene, &mut self.way)
        }
    }

    fn walk_to(place: [f32; 3]) -> Option<QuestNext> {
        Some(QuestNext::Walk {
            to: place.into(),
            arrive_m: USE_REACH_M,
        })
    }

    #[test]
    fn a_bot_in_the_cave_fires_the_inner_cannon_and_keeps_the_other_wall_closed() {
        let mut bot = Bot::stopped_at(&[NORTH_WALL]);
        assert_eq!(
            bot.step(INSIDE_NORTH, 0),
            walk_to(SOUTH),
            "not through the wall"
        );
        assert_eq!(
            bot.step([7810.0, 3580.0], 1),
            walk_to(SOUTH),
            "it stays in hand"
        );
        assert!(matches!(
            bot.step(flat(SOUTH), 2),
            Some(QuestNext::Play { .. })
        ));
        assert_eq!(bot.way.closed(), [NORTH_WALL]);
        assert_eq!(bot.step(INSIDE_SOUTH, 3), None, "it walks out");
    }

    #[test]
    fn a_bot_at_the_inner_wall_opens_that_wall() {
        let mut bot = Bot::stopped_at(&[NORTH_WALL, SOUTH_WALL]);
        assert_eq!(bot.step(INSIDE_SOUTH, 0), walk_to(SOUTH));
        assert!(matches!(
            bot.step(flat(SOUTH), 1),
            Some(QuestNext::Play { .. })
        ));
        assert_eq!(bot.way.closed(), [NORTH_WALL], "its own wall is open");
    }

    #[test]
    fn a_bot_outside_fires_the_cannon_beside_it() {
        let mut bot = Bot::stopped_at(&[NORTH_WALL]);
        assert_eq!(bot.step(OUTSIDE_NORTH, 0), walk_to(NORTH));
    }

    #[test]
    fn a_bot_that_stopped_elsewhere_fires_no_cannon() {
        assert_eq!(Bot::stopped_at(&[]).step(INSIDE_SOUTH, 0), None);
        let elsewhere = [7830.0, 3576.0];
        assert_eq!(Bot::stopped_at(&[elsewhere]).step(elsewhere, 0), None);
        let mut far_off = Bot::stopped_at(&[NORTH_WALL]);
        assert_eq!(far_off.step([7830.0, 3576.0], 0), None, "it left the wall");
    }

    #[test]
    fn a_cannon_the_bot_cannot_reach_is_given_up() {
        let mut bot = Bot::stopped_at(&[NORTH_WALL]);
        assert_eq!(bot.step(INSIDE_NORTH, 0), walk_to(SOUTH));
        assert_eq!(bot.step(INSIDE_NORTH, FIRE_WAIT_MS + 1), None);
        assert_eq!(bot.step(INSIDE_NORTH, FIRE_WAIT_MS + 2), None);
    }
}
