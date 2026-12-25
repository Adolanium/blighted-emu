// SPDX-License-Identifier: AGPL-3.0-or-later
//! The work of a bot in a capture the flag match, as retail players play it (`CTF01` to `CTF04`
//! and `CTF_QueueAndJoin_PickUpSpeedHealthAndFlagThenDied`): it takes the power-ups on its way
//! and the other team's flag, runs with it to the base of its own flag, and touches its own flag
//! when a carrier dropped it.

use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::TRIGGER_KIND;
use nw_messages::gde::asset_guid;

use crate::brain::distance;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::matches::foe_near;
use crate::quest::{QuestNext, flat};

/// The recipe that touches a flag.
const TOUCH_RECIPE: &str = "flag_touch";
/// The status of a flag at its base (Observed: 3 at the start of each match).
const SAFE: u64 = 3;
/// The status of a flag that its carrier dropped (Observed: 2 from each carrier's death on).
const DROPPED: u64 = 2;
/// How long the bot waits for a touch to work before it touches again, ms (Observed: the flag
/// answers 0.42 to 0.45 s after the touch, `CTF01`, `CTF02` and `CTF03`; two of `CTF01` had no
/// answer).
const TOUCH_AGAIN_MS: u64 = 2_000;
/// How near the middle of the dropzone the bot runs, m (the client's slices: a cylinder with a
/// radius of 2.25 m).
const DROPZONE_REACH_M: f32 = 1.0;

/// The slices of the power-ups for speed, damage and health: a player takes one when it walks
/// into it (Observed: 31 of 31 stand there again 30 s later, `CTF02` and `CTF04`).
const POWER_UPS: [[u8; RAW_ID_LEN]; 3] = [
    asset_guid("26a2edb1416256f8b91f05c4d8d1e705"),
    asset_guid("79460361555c5c73bc9ddb8dc3885d5e"),
    asset_guid("393471c8fd795472b9c29a71696c4909"),
];
/// How far out of its way the bot goes for a power-up, m.
const POWER_UP_WALK_M: f32 = 15.0;
/// How near the middle of a power-up the bot walks, m (the client's slices: a sphere with a
/// radius of 1.25 m).
const POWER_UP_REACH_M: f32 = 0.6;

/// What the client knows of one team's flag: the slice a player takes, and the values of the
/// game mode state (Observed by their values in the five ledgers; no string of the client gives
/// their names).
struct Flag {
    pickup: [u8; RAW_ID_LEN],
    status: u32,
    /// The facet entity of its carrier while a player carries it.
    holder: u32,
    /// 1 while a player may touch it.
    open: u32,
}

/// The red flag of team 0 and the blue flag of team 1.
const FLAGS: [Flag; 2] = [
    Flag {
        pickup: asset_guid("224cb695559250a0b2d6cf05065a841b"),
        status: 0xf5c0_e5d2,
        holder: 0xf870_d972,
        open: 0xa38b_c334,
    },
    Flag {
        pickup: asset_guid("67019cab42325497856db759e7ab1da1"),
        status: 0x82c7_d544,
        holder: 0x8f77_e9e4,
        open: 0xb4a3_a7f4,
    },
];

/// The flag work of one bot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlagRun {
    /// The base of each team's flag, east and north, m, once the bot saw the flag there.
    bases: [Option<[f32; 2]>; 2],
    /// When the bot may touch a flag again, ms.
    touch_ms: u64,
}

impl FlagRun {
    /// The next step; `None` when a foe is near or no flag needs the bot: it fights.
    pub fn step(&mut self, errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
        let world = scene.world;
        let value = |key: u32| world.match_view().values.get(&key).copied();
        for (flag, base) in FLAGS.iter().zip(&mut self.bases) {
            if value(flag.status) == Some(SAFE)
                && let Some(seen) = world.nearest_of_asset(flag.pickup, scene.here)
            {
                *base = Some(flat(seen.place));
            }
        }
        let own = usize::from(world.own_team()?);
        let other = FLAGS.len().checked_sub(own + 1)?;
        let carries = value(FLAGS[other].holder).is_some_and(|id| world.own_entity() == Some(id));
        if carries {
            return self.bases[own].map(|to| QuestNext::Walk {
                to: to.into(),
                arrive_m: DROPZONE_REACH_M,
            });
        }
        if foe_near(world, scene.here) {
            return None;
        }
        let power_up = POWER_UPS
            .iter()
            .filter_map(|asset| world.nearest_of_asset(*asset, scene.here))
            .map(|object| flat(object.place))
            .find(|place| distance(scene.here, *place) <= POWER_UP_WALK_M);
        if let Some(to) = power_up {
            return Some(QuestNext::Walk {
                to: to.into(),
                arrive_m: POWER_UP_REACH_M,
            });
        }
        let wanted = [(own, [DROPPED].as_slice()), (other, &[SAFE, DROPPED])];
        let may_touch = scene.now_ms >= self.touch_ms;
        let bases = self.bases;
        let next = wanted.into_iter().find_map(|(team, statuses)| {
            let flag = &FLAGS[team];
            if !value(flag.status).is_some_and(|status| statuses.contains(&status)) {
                return None;
            }
            let Some(pickup) = world.nearest_of_asset(flag.pickup, scene.here) else {
                return bases[team].map(|to| QuestNext::Walk {
                    to: to.into(),
                    arrive_m: DROPZONE_REACH_M,
                });
            };
            if value(flag.open) == Some(0) || !may_touch {
                return Some(QuestNext::Stand);
            }
            let touch = ObjectUse {
                recipe: TOUCH_RECIPE,
                kind: TRIGGER_KIND,
                name: "",
                gatherable: None,
                hold_ms: 0,
            };
            errands.use_object(scene, &pickup, touch, Vec::new()).ok()
        });
        if matches!(next, Some(QuestNext::Play { .. })) {
            self.touch_ms = scene.now_ms + TOUCH_AGAIN_MS;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_formats::quest_guide::QuestGuide;

    use super::*;
    use crate::matches::MatchView;
    use crate::world::World;

    const OWN: u64 = 77;
    const RED_BASE: [f32; 2] = [0.0, 0.0];
    const BLUE_BASE: [f32; 2] = [120.0, 0.0];

    fn view(values: &[(u32, u64)]) -> MatchView {
        MatchView {
            values: values.iter().copied().collect(),
            ..MatchView::default()
        }
    }

    #[test]
    fn a_bot_takes_the_other_flag_and_runs_home_with_it() {
        let [red, blue] = &FLAGS;
        let mut run = FlagRun::default();
        let mut errands = Errands::new(Arc::new(QuestGuide::default()), 7);
        let mut step = |world: &World, here| {
            let scene = Scene {
                world,
                here,
                now_ms: 0,
                near: &[],
            };
            run.step(&mut errands, &scene)
        };
        let safe = [
            (red.status, SAFE),
            (blue.status, SAFE),
            (red.open, 1),
            (blue.open, 1),
        ];
        let both = [(red.pickup, RED_BASE), (blue.pickup, BLUE_BASE)];
        let start = World::in_match_with((OWN, 0), view(&safe), &both);
        assert!(matches!(
            step(&start, RED_BASE),
            Some(QuestNext::Walk { to, .. }) if to.place == BLUE_BASE
        ));
        assert!(matches!(
            step(&start, BLUE_BASE),
            Some(QuestNext::Play { recipe, .. }) if recipe == TOUCH_RECIPE
        ));
        let carried = [(red.status, SAFE), (blue.status, 0), (blue.holder, OWN)];
        let taken = World::in_match_with((OWN, 0), view(&carried), &both[..1]);
        assert!(matches!(
            step(&taken, BLUE_BASE),
            Some(QuestNext::Walk { to, .. }) if to.place == RED_BASE
        ));
        let by_a_fellow = [(red.status, SAFE), (blue.status, 0), (blue.holder, OWN + 1)];
        let fellow = World::in_match_with((OWN, 0), view(&by_a_fellow), &both[..1]);
        assert_eq!(step(&fellow, RED_BASE), None, "no flag needs the bot");
    }
}
