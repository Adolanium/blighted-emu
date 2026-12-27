// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level mobs of a block that moves to another sim ([`nw_bus::BlockHandover`]). A level
//! mob has the same spawn index on every sim, so the new owner puts each one where the old one
//! had it. A mob forgets whom it fought: its tree starts anew, and a hit makes it fight again.

use nw_bus::{DeadMob, HandoverMob, Point};
use nw_sim_core::{Health, Position};

use super::{Mind, Mobs, mob_entity, position_of};

/// How far from its spawn a mob still stands as a new one, metres.
const AT_SPAWN_M: f32 = 0.5;

impl Mobs {
    /// How the level mobs of the spawns that `moves` are at `now_ms`, by spawn: those that are
    /// not as a new spawn is, and those that players see in a look of their own.
    pub fn handed_over(&self, moves: impl Fn(Position) -> bool, now_ms: u64) -> Vec<HandoverMob> {
        let mut handed: Vec<HandoverMob> = self
            .live
            .iter()
            .filter_map(|(index, mob)| {
                let home = position_of(self.spawns.get(*index as usize)?);
                if !moves(home) {
                    return None;
                }
                let asset = self.rolled_looks.get(index).copied();
                // one at death's door goes as dead: the other sim has no door for it
                let since = mob
                    .dead_since_ms
                    .or_else(|| self.doors.contains_key(index).then_some(now_ms));
                let dead = since.map(|since| DeadMob {
                    for_ms: now_ms.saturating_sub(since),
                    buried: mob.buried,
                    skinned_for_ms: None,
                });
                let at_home = !mob.grounded || mob.position.horizontal_distance(home) <= AT_SPAWN_M;
                let as_new = dead.is_none()
                    && at_home
                    && mob.health.current() == mob.health.max()
                    && !(mob.awake && asset.is_some());
                (!as_new).then(|| HandoverMob {
                    spawn: *index,
                    asset,
                    position: Point::from(mob.position),
                    yaw: match &mob.mind {
                        Mind::Tree(mind) if mind.turned() => Some(mind.yaw()),
                        _ => None,
                    },
                    health: mob.health.of_plain_max(),
                    dead,
                })
            })
            .collect();
        handed.sort_unstable_by_key(|mob| mob.spawn);
        handed
    }

    /// Takes over `mobs` of another sim at `now_ms`: each one that lives here is as it was
    /// there. A mob that died before this sim started counts as dead since that start.
    pub fn take_over(&mut self, mobs: &[HandoverMob], now_ms: u64) {
        for handed in mobs {
            let index = handed.spawn;
            if !self.live.contains_key(&index) {
                continue;
            }
            let Some(spawn) = self.spawns.get(index as usize).cloned() else {
                continue;
            };
            let Some(mut mob) = self.make(index, &spawn, handed.asset) else {
                continue;
            };
            if let Some(asset) = handed.asset {
                self.rolled_looks.insert(index, asset);
            }
            mob.awake = self.awake.contains(&index);
            mob.position = Position::from(handed.position);
            mob.grounded = true;
            mob.health = Health::at(handed.health, mob.health.max());
            if let (Mind::Tree(mind), Some(yaw)) = (&mut mob.mind, handed.yaw) {
                mind.face(yaw);
            }
            self.live.insert(index, mob);
            self.multiply_health(mob_entity(index));
            let Some(dead) = handed.dead else {
                continue;
            };
            self.died(mob_entity(index), now_ms);
            if let Some(mob) = self.live.get_mut(&index) {
                mob.dead_since_ms = Some(now_ms.saturating_sub(dead.for_ms));
                mob.buried = dead.buried;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{SPAWN_X, every, spawn_at};
    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
    use crate::combat::tests::test_combat;

    const NOW_MS: u64 = 50_000;
    const DEAD_FOR_MS: u64 = 4_000;
    const HEALTH_LEFT: u32 = 3;
    const YAW: f32 = 1.25;

    /// Three test mobs, 10 m apart, on this sim.
    fn mobs() -> Mobs {
        let spawns = [0.0, 10.0, 20.0].map(|x| spawn_at(SPAWN_X + x, TEST_MOB, TEST_LEVEL));
        let mut mobs = Mobs::new(spawns.to_vec().into(), &test_combat());
        mobs.set_cells(every);
        mobs
    }

    #[test]
    fn a_hurt_a_moved_and_a_dead_mob_are_the_same_on_the_new_sim() {
        const HURT: u32 = 0;
        const DEAD: u32 = 1;
        let [hurt, dead] = [HURT, DEAD].map(mob_entity);
        let mut old = mobs();
        let moved_to = {
            let mob = old.live.get_mut(&HURT).expect("the hurt mob");
            mob.health = Health::at(HEALTH_LEFT, mob.health.max());
            mob.position.x += 2.0 * AT_SPAWN_M;
            mob.grounded = true;
            if let Mind::Tree(mind) = &mut mob.mind {
                mind.face(YAW);
            }
            mob.position
        };
        old.live.get_mut(&DEAD).expect("the dead mob").health = Health::at(0, 1);
        old.died(dead, NOW_MS - DEAD_FOR_MS);
        let handed = old.handed_over(every, NOW_MS);
        assert_eq!(handed.len(), 2, "the third mob is as a new one: {handed:?}");
        assert!(old.handed_over(|_| false, NOW_MS).is_empty());

        let mut new = mobs();
        new.take_over(&handed, NOW_MS);
        assert_eq!(new.health(hurt), Some(HEALTH_LEFT));
        assert_eq!(new.places(hurt).map(|(at, _)| at), Some(moved_to));
        assert_eq!(new.facing(hurt), old.facing(hurt));
        assert_eq!(new.health(dead), Some(0));
        assert_eq!(new.died_ms(dead), Some(NOW_MS - DEAD_FOR_MS));
    }
}
