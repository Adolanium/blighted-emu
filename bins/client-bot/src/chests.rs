// SPDX-License-Identifier: AGPL-3.0-or-later
//! An elite chest run: the bot goes from one large chest of an elite area to the next, fights
//! what guards it and opens it. A chest counts as open when the server shows its gatherable as
//! spent after the bot used it.

use std::collections::BTreeSet;

use nw_formats::quest_guide::{GuideGatherable, GuideObject, QuestGuide};

use crate::brain::distance;
use crate::errand::{Errands, OBJECT_MATCH_M, Scene};
use crate::quest::{QuestNext, flat};

/// How near a guard fights before the bot opens the chest, m.
const GUARD_M: f32 = 20.0;
/// The longest stay at one chest, ms.
const CHEST_TIMEOUT_MS: u64 = 300_000;

/// The chest the bot goes to.
#[derive(Debug, Clone, PartialEq)]
struct AtChest {
    gatherable: String,
    place: [f32; 3],
    /// Since when the bot is at it, ms.
    since_ms: Option<u64>,
    used: bool,
}

/// A run over elite chests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChestRun {
    wanted: u32,
    at: Option<AtChest>,
    /// The places of the chests the bot was at.
    tried: BTreeSet<[u32; 2]>,
    opened: u32,
    lines: Vec<String>,
    over: bool,
}

impl ChestRun {
    /// `wanted` chests to open.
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

    /// Whether the bot opened every chest it wanted.
    pub const fn opened_all(&self) -> bool {
        self.opened >= self.wanted
    }

    /// One report line.
    pub fn line(&self) -> String {
        format!(
            "elite chests: {} of {} opened; {}",
            self.opened,
            self.wanted,
            self.lines.join("; ")
        )
    }

    /// The next step of the bot in `scene`, by the guide of its level.
    pub fn step(
        &mut self,
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
    ) -> QuestNext {
        if self.opened_all() {
            self.over = true;
            return QuestNext::Stand;
        }
        if self.at.is_none() {
            self.at = self.nearest(guide, scene.here);
        }
        let Some(at) = self.at.as_mut() else {
            self.lines.push("no other chest is in the data".to_owned());
            self.over = true;
            return QuestNext::Stand;
        };
        let place = flat(at.place);
        if at.since_ms.is_none() && distance(scene.here, place) > GUARD_M {
            return QuestNext::Walk {
                to: place.into(),
                arrive_m: GUARD_M,
            };
        }
        let since = *at.since_ms.get_or_insert(scene.now_ms);
        let spent = scene.world.spent_at(at.place, OBJECT_MATCH_M);
        let end = match (spent, at.used) {
            (true, true) => {
                self.opened += 1;
                Some("opened".to_owned())
            }
            (true, false) => Some("open before the bot came".to_owned()),
            (false, _) if scene.now_ms.saturating_sub(since) >= CHEST_TIMEOUT_MS => {
                Some("FAILED: it did not open".to_owned())
            }
            (false, _) => None,
        };
        if let Some(end) = end {
            return self.leave(&end);
        }
        let guard = scene
            .world
            .enemies()
            .filter_map(|(_, seen)| seen.place)
            .map(|guard| [guard.x, guard.y])
            .filter(|guard| distance(*guard, place) <= GUARD_M)
            .min_by(|a, b| distance(scene.here, *a).total_cmp(&distance(scene.here, *b)));
        if let Some(guard) = guard {
            return QuestNext::Fight { at: guard };
        }
        match errands.gather_at(scene, &at.gatherable, at.place) {
            Ok(next) => {
                at.used |= matches!(next, QuestNext::Play { .. });
                next
            }
            Err(why) => self.leave(&why),
        }
    }

    /// Ends the stay at the chest with the word `end`.
    fn leave(&mut self, end: &str) -> QuestNext {
        if let Some(AtChest {
            gatherable, place, ..
        }) = self.at.take()
        {
            let [x, y] = flat(place);
            self.lines
                .push(format!("{gatherable} at ({x:.0}, {y:.0}): {end}"));
            self.tried.insert([x, y].map(f32::to_bits));
        }
        QuestNext::Stand
    }

    /// The nearest chest the bot was not at.
    fn nearest(&self, guide: &QuestGuide, here: [f32; 2]) -> Option<AtChest> {
        let away = |object: &GuideObject| distance(here, flat(object.place));
        guide
            .elite_chests
            .iter()
            .flat_map(|GuideGatherable { id, objects, .. }| {
                objects.iter().map(move |object| (id, object))
            })
            .filter(|(_, object)| !self.tried.contains(&flat(object.place).map(f32::to_bits)))
            .min_by(|(_, a), (_, b)| away(a).total_cmp(&away(b)))
            .map(|(id, object)| AtChest {
                gatherable: id.clone(),
                place: object.place,
                since_ms: None,
                used: false,
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::world::World;

    const CHEST: &str = "LootLargeT3ElitePOI";
    const PLACE: [f32; 3] = [100.0, 0.0, 0.0];
    const HEALTHY: u8 = 4;
    const DEPLETED: u8 = 8;

    #[test]
    fn a_chest_counts_once_the_server_shows_it_open_after_the_use() {
        let chest = GuideGatherable {
            id: CHEST.to_owned(),
            objects: vec![GuideObject {
                place: PLACE,
                ..GuideObject::default()
            }],
            ..GuideGatherable::default()
        };
        let guide = QuestGuide {
            gatherables: vec![chest.clone()],
            elite_chests: vec![chest],
            ..QuestGuide::default()
        };
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let mut run = ChestRun::new(1);
        let mut step = |state: u8, here: [f32; 2], now_ms: u64| {
            let world = World::with_gatherables(&[(PLACE, state)]);
            let scene = Scene {
                world: &world,
                here,
                now_ms,
                near: &[],
            };
            let next = run.step(&guide, &mut errands, &scene);
            (next, run.opened)
        };
        assert!(matches!(
            step(HEALTHY, [0.0, 0.0], 0),
            (QuestNext::Walk { .. }, 0)
        ));
        assert!(matches!(
            step(HEALTHY, flat(PLACE), 1),
            (QuestNext::Play { .. }, 0)
        ));
        assert_eq!(step(DEPLETED, flat(PLACE), 2), (QuestNext::Stand, 1));
    }
}
