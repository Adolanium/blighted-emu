// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `Homing` step of a player's script: how much it turns and moves the body in one record to
//! the place that the client sent.
//!
//! **Observed** (build 25810808, C text): the client finds the target and writes its place in the
//! input record (`FUN_144604070` by the interface's entry `0x3e0`), and for a player both sides
//! read it there (`FUN_1446084a0`). The step's start `FUN_14460f6a0` keeps the body's place, its
//! update `FUN_1446145a0` turns the body (`FUN_144620bd0`) and moves it (`FUN_14460af50`:
//! `FUN_14460b180` by time, `FUN_14460b370` by velocity). **Inferred**: a homing by time takes the
//! body in place of the clip's root (it calls the interface's entries `0x600` and `0x640` with
//! zeros).
//!
//! The one step that also moves the body up (`m_allowUpwardsMovement`) moves it on the ground
//! plane only: the body's step has no height.

use super::steps::HomingStep;
use crate::character::{ScriptedStep, wrap_angle};
use crate::steering::yaw_gap;

/// The frame rate an exponential turn counts in (`_DAT_14808c56c`).
const EXPONENTIAL_FRAME_RATE: f32 = 30.000_028;
/// Places this near are one place, m, and ways this near one way, rad.
const CLOSE: f32 = 1e-3;
/// How many times its reach a homing follows a place that the client sent (`FUN_1446084a0`).
const REACHES_FOLLOWED: f32 = 2.0;
const ORIGIN: [f32; 3] = [0.0; 3];

/// The place a homing goes to, as the client sent it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomingAim {
    /// The place, m.
    pub at: [f32; 3],
    /// The place is the way of the keys and no target: the body turns to it and stays.
    pub only_turns: bool,
}

/// A homing of a player's script as it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct HomingRun {
    step: HomingStep,
    /// Where the body stood at its start, m.
    start: [f32; 3],
    /// The last place it could follow.
    aim: Option<HomingAim>,
    /// How long it moved by time, s.
    moved_s: f32,
    turned: bool,
    arrived: bool,
    /// The way it gave the body last, rad.
    yaw: f32,
}

fn between(from: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|axis| to[axis] - from[axis])
}

fn length(way: [f32; 3]) -> f32 {
    way.iter().map(|part| part * part).sum::<f32>().sqrt()
}

/// `way`, cut to `most_m`.
fn cut(way: [f32; 3], most_m: f32) -> [f32; 3] {
    let long_m = length(way);
    if long_m <= most_m {
        return way;
    }
    way.map(|part| part * most_m / long_m)
}

fn onward(from: [f32; 3], way: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|axis| from[axis] + way[axis])
}

impl HomingRun {
    /// The homing `step` of a body at `at` that looks along `yaw_rad`, in the record that sent
    /// `sent`. One with no target at its start takes none later.
    #[must_use]
    pub fn new(step: HomingStep, at: [f32; 3], yaw_rad: f32, sent: Option<HomingAim>) -> Self {
        Self {
            step,
            start: at,
            aim: None,
            moved_s: 0.0,
            turned: sent.is_none(),
            arrived: sent.is_none_or(|aim| aim.only_turns),
            yaw: yaw_rad,
        }
    }

    /// The way it turned the body last, rad; `None` while it has no target.
    #[must_use]
    pub fn yaw(&self) -> Option<f32> {
        self.aim.map(|_| self.yaw)
    }

    /// The place it follows in a record that sent `sent`, with the body at `at`: a record with
    /// none keeps the last one, and [`HomingStep::locks_place`] the first.
    fn follow(&mut self, at: [f32; 3], sent: Option<HomingAim>) -> Option<HomingAim> {
        let near =
            |aim: &HomingAim| length(between(at, aim.at)) <= REACHES_FOLLOWED * self.step.radius_m;
        let kept = self.aim.filter(|_| self.step.locks_place || sent.is_none());
        self.aim = kept.or_else(|| sent.filter(near));
        self.aim.filter(near)
    }

    /// Turns and moves the step `asked` of the body at `at` to the place `sent` of the record,
    /// which takes its layer `layer_s` seconds on: its times are the layer's, with the layer's
    /// speed (`FUN_144893e70`, which `FUN_14460b180`, `FUN_14460b370` and `FUN_144620bd0` ask).
    /// Once it moved by time, the clip and the keys move the body no more until the step ends,
    /// there or not (`FUN_14460af50`: while `+0x184` is above 0).
    #[must_use]
    pub fn drive(
        &mut self,
        asked: ScriptedStep,
        at: [f32; 3],
        sent: Option<HomingAim>,
        layer_s: f32,
    ) -> ScriptedStep {
        let asked = if self.moved_s > 0.0 {
            ScriptedStep {
                move_m: [0.0; 2],
                ..asked
            }
        } else {
            asked
        };
        let Some(aim) = self.follow(at, sent) else {
            self.turned = true;
            self.arrived = true;
            return asked;
        };
        let [x, y, _] = between(at, aim.at);
        let yaw = if x.hypot(y) > CLOSE {
            self.turn(asked.yaw, (-x).atan2(y), layer_s)
        } else {
            asked.yaw
        };
        if !self.step.moves || self.arrived {
            return ScriptedStep { yaw, ..asked };
        }
        let goal = self.goal(at, aim.at);
        let move_m = if self.step.velocity_mps > 0.0 {
            let [x, y, _] = self.by_velocity(at, goal, layer_s);
            [asked.move_m[0] + x, asked.move_m[1] + y]
        } else {
            let [x, y, _] = self.by_time(at, goal, layer_s);
            [x, y]
        };
        ScriptedStep {
            move_m,
            yaw,
            ..asked
        }
    }

    /// Where the body goes: [`HomingStep::stop_distance_m`] before the target, whatever the radius
    /// of either body (`FUN_14460af50`), its own place when it is nearer, and no farther from its
    /// start than [`HomingStep::most_distance_m`].
    fn goal(&self, at: [f32; 3], target: [f32; 3]) -> [f32; 3] {
        let to = between(at, target);
        let far_m = length(to) - self.step.stop_distance_m;
        let goal = onward(at, cut(to, far_m.max(0.0)));
        if self.step.most_distance_m <= 0.0 {
            return goal;
        }
        let way = cut(between(self.start, goal), self.step.most_distance_m);
        onward(self.start, way)
    }

    /// The move of a record by velocity. It ends with the goal still
    /// [`HomingStep::stop_distance_m`] away (`FUN_14460b370`).
    fn by_velocity(&mut self, at: [f32; 3], goal: [f32; 3], layer_s: f32) -> [f32; 3] {
        let left = between(at, goal);
        if left[0].hypot(left[1]) <= self.step.stop_distance_m.max(CLOSE) {
            self.arrived = !self.step.moves_on;
            return ORIGIN;
        }
        cut(left, self.step.velocity_mps * layer_s)
    }

    /// The move of a record by time: the smooth step `(3 - 2t)t²` of the way from the start to
    /// `goal`, at most the whole [`HomingStep::most_distance_m`] over the duration a second.
    fn by_time(&mut self, at: [f32; 3], goal: [f32; 3], layer_s: f32) -> [f32; 3] {
        self.moved_s += layer_s;
        let duration_s = self.step.duration_s;
        let time = if duration_s > 0.0 {
            (self.moved_s / duration_s).min(1.0)
        } else {
            1.0
        };
        let share = (3.0 - (time + time)) * time * time;
        let way = between(self.start, goal).map(|part| part * share);
        let mut step = between(at, onward(self.start, way));
        if self.step.most_distance_m > 0.0 && duration_s > 0.0 {
            step = cut(step, self.step.most_distance_m / duration_s * layer_s);
        }
        let [x, y, _] = between(onward(at, step), goal);
        let there = x.hypot(y) <= CLOSE && !self.step.moves_on;
        self.arrived = there || self.moved_s > duration_s;
        step
    }

    /// The yaw `from` turned toward `to` for `layer_s` seconds. It stops once it is there, but
    /// for [`HomingStep::turns_on`].
    fn turn(&mut self, from: f32, to: f32, layer_s: f32) -> f32 {
        if self.turned {
            self.yaw = from;
            return from;
        }
        let gap = yaw_gap(from, to);
        let rate = self.step.turn_rate;
        let most = if self.step.exponential {
            let kept = (1.0 - rate).clamp(0.0, 1.0);
            (1.0 - kept.powf(layer_s * EXPONENTIAL_FRAME_RATE)) * gap.abs()
        } else {
            (rate * layer_s).to_radians()
        };
        let turn = gap.clamp(-most, most);
        self.turned = turn.abs() <= CLOSE && !self.step.turns_on;
        self.yaw = wrap_angle(from + turn);
        self.yaw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_S: f32 = 1.0 / 30.0;
    const REACH_M: f32 = 5.0;
    const DURATION_S: f32 = 0.3;
    const STOP_M: f32 = 1.2;
    const REST: ScriptedStep = ScriptedStep {
        move_m: [0.0; 2],
        yaw: 0.0,
        lift_m: 0.0,
        gravity: 1.0,
    };

    fn step() -> HomingStep {
        HomingStep {
            locks_place: false,
            exponential: false,
            turn_rate: 720.0,
            radius_m: REACH_M,
            moves: true,
            stop_distance_m: STOP_M,
            duration_s: DURATION_S,
            velocity_mps: 0.0,
            most_distance_m: 0.0,
            turns_on: false,
            moves_on: false,
        }
    }

    fn aim(x: f32, y: f32) -> HomingAim {
        HomingAim {
            at: [x, y, 0.0],
            only_turns: false,
        }
    }

    /// Runs `step` for a second with a clip that asks for `asked` and the place `sent` in each
    /// record; gives the body's last place and yaw.
    fn play(
        step: HomingStep,
        asked: ScriptedStep,
        sent: impl Fn(usize) -> Option<HomingAim>,
    ) -> ([f32; 2], f32) {
        let mut at = ORIGIN;
        let mut yaw = 0.0;
        let mut run = HomingRun::new(step, at, yaw, sent(0));
        for record in 0..30 {
            let done = run.drive(ScriptedStep { yaw, ..asked }, at, sent(record), FRAME_S);
            at[0] += done.move_m[0];
            at[1] += done.move_m[1];
            yaw = done.yaw;
        }
        ([at[0], at[1]], yaw)
    }

    /// The body goes to the place and stops at the clip's distance from it, turned to it.
    #[test]
    fn it_takes_the_body_to_its_target() {
        let target = aim(1.0, 3.0);
        let (at, yaw) = play(step(), REST, |_| Some(target));
        let left = (target.at[0] - at[0]).hypot(target.at[1] - at[1]);
        assert!((left - STOP_M).abs() < 0.01, "{at:?}");
        assert!((yaw - (-1.0_f32).atan2(3.0)).abs() < 0.01, "{yaw}");
    }

    /// A homing by time holds the body at its goal after its time, whatever its clip asks
    /// (`FUN_14460af50` turns the clip's root off in each record until the step ends).
    #[test]
    fn it_holds_the_body_where_it_took_it() {
        const CLIP_M: f32 = 0.05;
        let clip = ScriptedStep {
            move_m: [0.0, CLIP_M],
            ..REST
        };
        let (at, _) = play(step(), clip, |_| Some(aim(0.0, 3.0)));
        assert!((3.0 - at[1] - STOP_M).abs() < 0.01, "{at:?}");
    }

    /// the client's own places in a lunge of the void gauntlet's heavy attack (client trace of
    /// 2026-12-24, records 2615 to 2621): it ends 1 m from the mob's middle, and its time is the
    /// attack layer's, slower than the records. ours ended 2.2 m from the mob
    #[test]
    fn a_lunge_goes_as_the_client_s() {
        const CLOSE_M: f32 = 0.02;
        const START: [f32; 2] = [7776.906, 3573.032];
        const MOB: [f32; 2] = [7775.336, 3576.029];
        /// how far each record took the layer on, s, and where the client was after it
        const RECORDS: [(f32, [f32; 2]); 7] = [
            (0.033_33, [7776.824, 3573.188]),
            (0.027_04, [7776.662, 3573.492]),
            (0.026_88, [7776.454, 3573.889]),
            (0.026_88, [7776.229, 3574.313]),
            (0.026_88, [7776.021, 3574.702]),
            (0.033_33, [7775.843, 3575.044]),
            (0.033_33, [7775.795, 3575.132]),
        ];
        let lunge = HomingStep {
            stop_distance_m: 1.0,
            duration_s: 0.2,
            most_distance_m: 4.25,
            radius_m: 3.75,
            ..step()
        };
        let sent = Some(aim(MOB[0], MOB[1]));
        let yaw = (START[0] - MOB[0]).atan2(MOB[1] - START[1]);
        let mut at = [START[0], START[1], 0.0];
        let mut run = HomingRun::new(lunge, at, yaw, sent);
        for (layer_s, client) in RECORDS {
            let done = run.drive(ScriptedStep { yaw, ..REST }, at, sent, layer_s);
            at[0] += done.move_m[0];
            at[1] += done.move_m[1];
            let off_m = (at[0] - client[0]).hypot(at[1] - client[1]);
            assert!(off_m < CLOSE_M, "{at:?}, the client {client:?}");
        }
    }

    /// the client's own places in the lunge of a spear's skewer at a boar of scale 1.4 (client trace
    /// of 2026-12-25, records 7808 to 7815): it goes to the boar's surface and not to its middle.
    /// that log holds no sent place: this one is the point that the client's own way
    /// (`FUN_14682a0a0`) gives on the boar's body, at the height of its feet as in retail inputs
    #[test]
    fn a_lunge_ends_at_the_surface_of_a_long_body() {
        const CLOSE_M: f32 = 0.02;
        const START: [f32; 3] = [7309.534, 3105.0, 44.588];
        const SENT: [f32; 3] = [7_311.506_5, 3_107.278_8, 44.9397];
        /// how far each record took the layer on, s, and where the client was after it
        const RECORDS: [(f32, [f32; 2]); 8] = [
            (0.033_33, [7309.552, 3105.023]),
            (0.028_03, [7309.594, 3105.073]),
            (0.028_03, [7309.654, 3105.147]),
            (0.028_03, [7309.734, 3105.236]),
            (0.028_03, [7309.826, 3105.341]),
            (0.028_03, [7309.925, 3105.456]),
            (0.028_03, [7310.032, 3105.575]),
            (0.028_08, [7310.146, 3105.692]),
        ];
        let lunge = HomingStep {
            stop_distance_m: 1.5,
            duration_s: 0.4,
            ..step()
        };
        let sent = Some(HomingAim {
            at: SENT,
            only_turns: false,
        });
        let mut at = START;
        let mut run = HomingRun::new(lunge, at, 0.0, sent);
        for (layer_s, client) in RECORDS {
            let done = run.drive(REST, at, sent, layer_s);
            at[0] += done.move_m[0];
            at[1] += done.move_m[1];
            let off_m = (at[0] - client[0]).hypot(at[1] - client[1]);
            assert!(off_m < CLOSE_M, "{at:?}, the client {client:?}");
        }
    }

    /// client trace of 2026-12-25, records 9641 and 10882 of a flail: the client took a mob 51 and
    /// 80 degrees off its way, less than 1 m aside. the body turns to the place the client sent,
    /// whatever its angle
    #[test]
    fn it_turns_to_a_near_target_aside() {
        for (away_m, degrees) in [(0.94_f32, 51.0_f32), (0.91, 80.0)] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let sent = Some(aim(away_m * sin, away_m * cos));
            let (at, yaw) = play(step(), REST, |_| sent);
            assert_eq!(at, [0.0; 2], "nearer than its stop distance");
            assert!((yaw + degrees.to_radians()).abs() < 0.01, "{yaw}");
        }
    }

    /// The body follows a target that runs, as far as the client sends its place, and keeps the
    /// last place in the records that hold none.
    #[test]
    fn it_follows_the_place_of_each_record() {
        const RECORDS: usize = 5;
        const RUN_M: f32 = 0.2;
        let ran = |record: usize| aim(0.0, RUN_M.mul_add(record as f32, 3.0));
        let (at, _) = play(step(), REST, |record| {
            (record < RECORDS).then(|| ran(record))
        });
        let left = ran(RECORDS - 1).at[1] - at[1];
        assert!((left - STOP_M).abs() < 0.01, "{at:?}");
        let locked = HomingStep {
            locks_place: true,
            ..step()
        };
        let (at, _) = play(locked, REST, |record| Some(ran(record)));
        assert!((ran(0).at[1] - at[1] - STOP_M).abs() < 0.01, "{at:?}");
    }

    /// A homing with a velocity goes by it and ends with its goal the stop distance away.
    #[test]
    fn a_velocity_moves_it_by_the_record() {
        const SPEED_MPS: f32 = 6.0;
        const FAR_M: f32 = 4.0;
        let fast = HomingStep {
            velocity_mps: SPEED_MPS,
            ..step()
        };
        let sent = Some(aim(0.0, FAR_M));
        let mut run = HomingRun::new(fast.clone(), ORIGIN, 0.0, sent);
        let done = run.drive(REST, ORIGIN, sent, FRAME_S);
        assert!((done.move_m[1] - SPEED_MPS * FRAME_S).abs() < CLOSE);
        let (at, _) = play(fast, REST, |_| sent);
        let past_m = at[1] - (FAR_M - 2.0 * STOP_M);
        assert!((0.0..=SPEED_MPS * FRAME_S).contains(&past_m), "{at:?}");
    }

    /// A place farther than twice the reach moves nobody, so a client can send the body no
    /// farther than its attack may go.
    #[test]
    fn it_leaves_a_place_out_of_reach() {
        let far = REACHES_FOLLOWED * REACH_M + 0.1;
        for place in [[0.0, far, 0.0], [0.0, 0.0, far], [f32::NAN, 0.0, 0.0]] {
            let sent = Some(HomingAim {
                at: place,
                only_turns: false,
            });
            assert_eq!(play(step(), REST, |_| sent), ([0.0; 2], 0.0));
        }
    }

    /// client trace of 2026-12-24, records 16004 to 16012: a lunge with no mob ahead goes on by its
    /// clip. ours turned back to a mob that came into reach
    #[test]
    fn a_lunge_with_no_target_at_its_start_takes_none_later() {
        const CLIP_M: f32 = 0.5;
        let clip = ScriptedStep {
            move_m: [0.0, CLIP_M],
            ..REST
        };
        let mut run = HomingRun::new(step(), ORIGIN, 0.0, None);
        for sent in [None, Some(aim(1.0, 3.0))] {
            assert_eq!(run.drive(clip, ORIGIN, sent, FRAME_S), clip);
        }
    }

    /// The way of the keys turns the body and moves it nowhere.
    #[test]
    fn it_only_turns_to_the_way_of_the_keys() {
        let way = HomingAim {
            only_turns: true,
            ..aim(-1.0, 0.0)
        };
        let (at, yaw) = play(step(), REST, |_| Some(way));
        assert_eq!(at, [0.0; 2]);
        assert!((yaw - std::f32::consts::FRAC_PI_2).abs() < 0.01, "{yaw}");
    }

    /// It goes no farther than its most distance.
    #[test]
    fn it_stops_at_its_most_distance() {
        const MOST_M: f32 = 1.0;
        let short = HomingStep {
            most_distance_m: MOST_M,
            ..step()
        };
        let (at, _) = play(short, REST, |_| Some(aim(0.0, 4.5)));
        assert!(at[1] <= MOST_M + CLOSE && at[1] > 0.8, "{at:?}");
    }
}
