// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `Homing` step of a player's script: which target it turns and moves the body to, and by
//! how much in one record.
//!
//! **Observed** (build 25810808, C text): the step's start `FUN_14460f6a0` keeps the body's place
//! and way, its update `FUN_1446145a0` finds the target (`FUN_144604070`, the score
//! `FUN_145be0ea0`), turns the body (`FUN_144620bd0`) and moves it (`FUN_14460af50`:
//! `FUN_14460b180` by time, `FUN_14460b370` by velocity). **Inferred**: the best target is the
//! one with the highest score, and a homing by time takes the body in place of the clip's root
//! (it calls the interface's entries `0x600` and `0x640` with zeros).
//!
//! The one step that also moves the body up (`m_allowUpwardsMovement`) moves it on the ground
//! plane only: the body's step has no height.

use super::steps::HomingStep;
use crate::among::CharacterBody;
use crate::character::{ScriptedStep, wrap_angle, yaw_axes};
use crate::steering::yaw_gap;

/// The frame rate an exponential turn counts in (`_DAT_14808c56c`).
const EXPONENTIAL_FRAME_RATE: f32 = 30.000_028;
/// Places this near are one place, m, and ways this near one way, rad.
const CLOSE: f32 = 1e-3;
/// Half, for the width of the cone on each side.
const HALF: f32 = 0.5;

/// The width of the cone of a step that gives none, m: the least width of the player's own target
/// wedge (`m_targetScanWedge.m_minConeWidth` of `slices/player.dynamicslice`; `FUN_14460f6a0` asks
/// for it by `FUN_1406ca400`).
const OWN_CONE_WIDTH_M: f32 = 2.0;

/// The longest `m_radius` of the 229 homings of the player's script (step table of 2026-12-20,
/// build 25810808: 20 m in one, at most 8 m in 220; the 8 that set none keep the 7 m of the step's
/// constructor `FUN_1445fe860`), m.
pub const LONGEST_RADIUS_M: f32 = 20.0;

/// A body it can go to, with its number.
pub type Target = (u64, CharacterBody);

/// A homing of a player's script as it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct HomingRun {
    step: HomingStep,
    /// Where the body stood at its start, m.
    start: [f32; 3],
    /// The way it looks for targets, rad: its keys', or the body's with none.
    way_rad: f32,
    /// The target it keeps ([`HomingStep::locks_place`], [`HomingStep::switches_target`]).
    target: Option<Target>,
    /// How long it moved by time, s.
    moved_s: f32,
    turned: bool,
    arrived: bool,
    /// The way it gave the body last, rad.
    yaw: f32,
}

/// What a homing reads of the body in one record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomingBody {
    /// Where it stands, m.
    pub at: [f32; 3],
    /// the way its keys ask for, rad. `None` with no key and for a player whose attacks face with
    /// the body (`FUN_144604e50` asks for the setting `AttackFacing`)
    pub input_way_rad: Option<f32>,
}

impl HomingRun {
    /// The homing `step` of a body at `body.at` that looks along `yaw_rad`.
    #[must_use]
    pub fn new(step: HomingStep, body: HomingBody, yaw_rad: f32) -> Self {
        Self {
            step,
            start: body.at,
            way_rad: body.input_way_rad.unwrap_or(yaw_rad),
            target: None,
            moved_s: 0.0,
            turned: false,
            arrived: false,
            yaw: yaw_rad,
        }
    }

    /// The way it turned the body last, rad; `None` while it has no target.
    #[must_use]
    pub fn yaw(&self) -> Option<f32> {
        self.target.map(|_| self.yaw)
    }

    /// Whether it follows the body `number`, or that body at `at` on the ground plane is at most
    /// `more_m` out of its reach.
    #[must_use]
    pub fn may_read(&self, number: u64, at: [f32; 2], more_m: f32) -> bool {
        self.target.is_some_and(|(held, _)| held == number)
            || (at[0] - self.start[0]).hypot(at[1] - self.start[1]) <= self.step.radius_m + more_m
    }

    /// How well `body` fits as its target; `None` when it is out of reach.
    fn score(&self, body: &CharacterBody) -> Option<f32> {
        let step = &self.step;
        let height = body.feet_m - self.start[2];
        if height.abs() > step.height_m {
            return None;
        }
        let near = body.nearest_middle(self.start[0], self.start[1]);
        let to = [near[0] - self.start[0], near[1] - self.start[1]];
        let edge_m = if step.ai_radius { body.radius_m } else { 0.0 };
        let distance = (to[0].hypot(to[1]) - edge_m).max(0.0);
        if distance > step.radius_m {
            return None;
        }
        let whole = to[0].hypot(to[1]);
        if whole <= CLOSE {
            return Some(0.0);
        }
        let (forward, right) = yaw_axes(self.way_rad);
        let ahead = (forward[0] * to[0] + forward[1] * to[1]) / whole;
        let aside_m = (right[0] * to[0] + right[1] * to[1]).abs();
        let edge = step.max_angle_deg.to_radians().cos();
        let width_m = if step.cone_width_m > 0.0 {
            step.cone_width_m
        } else {
            OWN_CONE_WIDTH_M
        };
        let in_cone = ahead >= edge || (ahead >= 0.0 && aside_m <= width_m * HALF);
        if !in_cone {
            return None;
        }
        let level = if step.height_m > 0.0 {
            1.0 - (height / step.height_m).abs()
        } else {
            1.0
        };
        let share = distance / step.radius_m.max(CLOSE);
        let angle = ((ahead - edge) / (1.0 - edge).max(f32::EPSILON)).clamp(0.0, 1.0);
        Some(
            level * step.height_weight
                + (1.0 - share * share) * step.radius_weight
                + angle * step.angle_weight,
        )
    }

    /// Its target among `bodies`: the locked one `locked` when it is in reach, else the best.
    fn find<'b>(&self, locked: Option<u64>, bodies: &'b [Target]) -> Option<&'b Target> {
        let scored = || {
            bodies
                .iter()
                .filter_map(|target| Some((self.score(&target.1)?, target)))
        };
        scored()
            .find(|(_, target)| Some(target.0) == locked)
            .or_else(|| scored().max_by(|one, other| one.0.total_cmp(&other.0)))
            .map(|(_, target)| target)
    }

    /// Finds its target among `bodies` for this record. It follows the one it has, but for a lock
    /// on another and for [`HomingStep::switches_target`].
    fn follow(&mut self, locked: Option<u64>, bodies: &[Target]) {
        let held = self
            .target
            .filter(|_| locked.is_none() && !self.step.switches_target);
        self.target = match held {
            Some((number, _)) => bodies.iter().find(|target| target.0 == number).copied(),
            None => self.find(locked, bodies).copied(),
        }
        .or(self.target);
    }

    /// Turns and moves the step `asked` of the body `body`, with the target `locked` of the
    /// player's lock and the bodies `bodies` around it, in a record that takes its layer `layer_s`
    /// seconds on: its times are the layer's, with the layer's speed (`FUN_144893e70`, which
    /// `FUN_14460b180`, `FUN_14460b370` and `FUN_144620bd0` ask). Once it moved by time, the clip
    /// and the keys move the body no more until the step ends, there or not (`FUN_14460af50`:
    /// while `+0x184` is above 0). One that finds no target ends there and takes none later: it only
    /// turns to its way if it falls back (`FUN_14460f6a0` sets `+0x181` and `+0x182`).
    #[must_use]
    pub fn drive(
        &mut self,
        asked: ScriptedStep,
        body: HomingBody,
        (locked, bodies): (Option<u64>, &[Target]),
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
        if !(self.step.locks_place && self.target.is_some()) {
            if !self.step.repeats_input {
                self.way_rad = body.input_way_rad.unwrap_or(asked.yaw);
            }
            self.follow(locked, bodies);
        }
        let at = [body.at[0], body.at[1]];
        let Some((_, target)) = self.target else {
            self.arrived = true;
            self.turned |= !self.step.falls_back_to_input;
            let yaw = self.turn(asked.yaw, self.way_rad, layer_s);
            return ScriptedStep { yaw, ..asked };
        };
        let point = target.homing_point(self.start, yaw_axes(self.way_rad).0);
        let to = [point[0] - at[0], point[1] - at[1]];
        let distance = to[0].hypot(to[1]);
        if distance <= CLOSE {
            return asked;
        }
        let yaw = self.turn(asked.yaw, (-to[0]).atan2(to[1]), layer_s);
        if !self.step.moves || self.arrived {
            return ScriptedStep { yaw, ..asked };
        }
        let by_time = self.step.velocity_mps <= 0.0;
        let goal = self.goal(at, point, distance, self.step.stop_distance_m);
        let left = [goal[0] - at[0], goal[1] - at[1]];
        let left_m = left[0].hypot(left[1]);
        let move_m = if by_time {
            self.by_time(at, goal, layer_s)
        } else if left_m > CLOSE {
            let share = (self.step.velocity_mps * layer_s / left_m).min(1.0);
            left.map(|part| part * share)
        } else {
            [0.0; 2]
        };
        let still_m = (left[0] - move_m[0]).hypot(left[1] - move_m[1]);
        let over = by_time && self.moved_s > self.step.duration_s;
        self.arrived = over || (still_m <= CLOSE && !self.step.moves_on);
        let move_m = if by_time {
            move_m
        } else {
            [asked.move_m[0] + move_m[0], asked.move_m[1] + move_m[1]]
        };
        ScriptedStep {
            move_m,
            yaw,
            ..asked
        }
    }

    /// Where the body goes: `gap` metres before the target's point `point`
    /// ([`CharacterBody::homing_point`]), whatever its own radius (`FUN_14460af50`), its own place
    /// when it is nearer, and no farther from its start than [`HomingStep::most_distance_m`].
    fn goal(&self, at: [f32; 2], point: [f32; 2], distance: f32, gap: f32) -> [f32; 2] {
        if distance <= gap {
            return at;
        }
        let share = gap / distance;
        let goal = [
            point[0] - (point[0] - at[0]) * share,
            point[1] - (point[1] - at[1]) * share,
        ];
        let way = [goal[0] - self.start[0], goal[1] - self.start[1]];
        let way_m = way[0].hypot(way[1]);
        let most_m = self.step.most_distance_m;
        if most_m <= 0.0 || way_m <= most_m {
            return goal;
        }
        [
            self.start[0] + way[0] * most_m / way_m,
            self.start[1] + way[1] * most_m / way_m,
        ]
    }

    /// The move of a record by time: the smooth step `(3 - 2t)t²` of the way from the start to
    /// `goal`, at most the whole [`HomingStep::most_distance_m`] over the duration a second.
    fn by_time(&mut self, at: [f32; 2], goal: [f32; 2], layer_s: f32) -> [f32; 2] {
        self.moved_s += layer_s;
        let duration_s = self.step.duration_s;
        let time = if duration_s > 0.0 {
            (self.moved_s / duration_s).min(1.0)
        } else {
            1.0
        };
        let share = (3.0 - (time + time)) * time * time;
        let step = [0, 1]
            .map(|axis| self.start[axis] + (goal[axis] - self.start[axis]) * share - at[axis]);
        let step_m = step[0].hypot(step[1]);
        if self.step.most_distance_m <= 0.0 || duration_s <= 0.0 {
            return step;
        }
        let most_m = self.step.most_distance_m / duration_s * layer_s;
        if step_m <= most_m {
            return step;
        }
        step.map(|part| part * most_m / step_m)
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
    const RADIUS_M: f32 = 0.4;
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
            falls_back_to_input: false,
            repeats_input: false,
            turn_rate: 720.0,
            radius_m: REACH_M,
            max_angle_deg: 45.0,
            height_m: 2.0,
            radius_weight: 1.0,
            angle_weight: 1.0,
            height_weight: 0.0,
            cone_width_m: 0.0,
            moves: true,
            stop_distance_m: STOP_M,
            duration_s: DURATION_S,
            velocity_mps: 0.0,
            most_distance_m: 0.0,
            turns_on: false,
            moves_on: false,
            upwards: false,
            ai_radius: false,
            camera_lock: false,
            arc: false,
            switches_target: false,
            arc_ahead: 0.0,
            arc_raise_m: 0.0,
        }
    }

    fn foe(x: f32, y: f32) -> CharacterBody {
        CharacterBody {
            x,
            y,
            feet_m: 0.0,
            radius_m: RADIUS_M,
            height_m: 1.8,
            half_line_m: [0.0; 2],
        }
    }

    /// Runs `run` for a second among `bodies`; gives the body's last place and yaw.
    fn play(run: HomingRun, bodies: &[Target]) -> ([f32; 2], f32) {
        play_with(run, REST, bodies)
    }

    /// [`play`] with a clip and keys that ask for `asked` in each record.
    fn play_with(mut run: HomingRun, asked: ScriptedStep, bodies: &[Target]) -> ([f32; 2], f32) {
        let mut at = [0.0; 3];
        let mut yaw = 0.0;
        for _ in 0..30 {
            let body = HomingBody {
                at,
                input_way_rad: None,
            };
            let done = run.drive(ScriptedStep { yaw, ..asked }, body, (None, bodies), FRAME_S);
            at[0] += done.move_m[0];
            at[1] += done.move_m[1];
            yaw = done.yaw;
        }
        ([at[0], at[1]], yaw)
    }

    fn from_rest(step: HomingStep) -> HomingRun {
        let body = HomingBody {
            at: [0.0; 3],
            input_way_rad: None,
        };
        HomingRun::new(step, body, 0.0)
    }

    /// The body goes to a target in reach and stops at the clip's distance from its middle, turned
    /// to it.
    #[test]
    fn it_takes_the_body_to_its_target() {
        let target = foe(1.0, 3.0);
        let (at, yaw) = play(from_rest(step()), &[(1, target)]);
        let left = (target.x - at[0]).hypot(target.y - at[1]);
        assert!((left - STOP_M).abs() < 0.01, "{at:?}");
        assert!((yaw - (-1.0_f32).atan2(3.0)).abs() < 0.01, "{yaw}");
    }

    /// A homing by time holds the body at its goal after its time, whatever its clip asks
    /// (`FUN_14460af50` turns the clip's root off in each record until the step ends).
    #[test]
    fn it_holds_the_body_where_it_took_it() {
        const CLIP_M: f32 = 0.05;
        let target = foe(0.0, 3.0);
        let clip = ScriptedStep {
            move_m: [0.0, CLIP_M],
            ..REST
        };
        let (at, _) = play_with(from_rest(step()), clip, &[(1, target)]);
        let left = target.y - at[1];
        assert!((left - STOP_M).abs() < 0.01, "{at:?}");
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
        let body = |at: [f32; 2]| HomingBody {
            at: [at[0], at[1], 0.0],
            input_way_rad: None,
        };
        let yaw = (START[0] - MOB[0]).atan2(MOB[1] - START[1]);
        let mut run = HomingRun::new(lunge, body(START), yaw);
        let mut at = START;
        for (layer_s, client) in RECORDS {
            let bodies = [(1, foe(MOB[0], MOB[1]))];
            let done = run.drive(
                ScriptedStep { yaw, ..REST },
                body(at),
                (None, &bodies),
                layer_s,
            );
            at = [at[0] + done.move_m[0], at[1] + done.move_m[1]];
            let off_m = (at[0] - client[0]).hypot(at[1] - client[1]);
            assert!(off_m < CLOSE_M, "{at:?}, the client {client:?}");
        }
    }

    /// the client's own places in the lunge of a spear's skewer at a boar of scale 1.4 (client trace
    /// of 2026-12-25, records 7808 to 7815): it goes to the boar's surface. ours went to its middle
    /// line, up to 0.5 m off. the boar's facing is Inferred, the one that fits these records best
    #[test]
    fn a_lunge_ends_at_the_surface_of_a_long_body() {
        const CLOSE_M: f32 = 0.015;
        const START: [f32; 3] = [7309.534, 3105.0, 44.588];
        const WAY_RAD: f32 = -0.6675;
        const BOAR: CharacterBody = CharacterBody {
            x: 7_312.603_5,
            y: 3_108.037_8,
            feet_m: 44.9397,
            radius_m: 0.77,
            height_m: 1.8,
            half_line_m: [-0.4874, -0.3413],
        };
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
            exponential: true,
            turn_rate: 0.3,
            ..step()
        };
        let body = |at: [f32; 2]| HomingBody {
            at: [at[0], at[1], START[2]],
            input_way_rad: Some(WAY_RAD),
        };
        let mut at = [START[0], START[1]];
        let mut yaw = WAY_RAD;
        let mut run = HomingRun::new(lunge, body(at), yaw);
        for (layer_s, client) in RECORDS {
            let asked = ScriptedStep { yaw, ..REST };
            let done = run.drive(asked, body(at), (None, &[(1, BOAR)]), layer_s);
            at = [at[0] + done.move_m[0], at[1] + done.move_m[1]];
            yaw = done.yaw;
            let off_m = (at[0] - client[0]).hypot(at[1] - client[1]);
            assert!(off_m < CLOSE_M, "{at:?}, the client {client:?}");
        }
    }

    /// A homing with a velocity goes by it.
    #[test]
    fn a_velocity_moves_it_by_the_record() {
        const SPEED_MPS: f32 = 6.0;
        let mut run = from_rest(HomingStep {
            velocity_mps: SPEED_MPS,
            ..step()
        });
        let body = HomingBody {
            at: [0.0; 3],
            input_way_rad: None,
        };
        let done = run.drive(REST, body, (None, &[(1, foe(0.0, 4.0))]), FRAME_S);
        assert!((done.move_m[1] - SPEED_MPS * FRAME_S).abs() < CLOSE);
    }

    /// Targets behind the body, too far and too high are out of reach: the body stays.
    #[test]
    fn it_leaves_a_target_out_of_reach() {
        let high = CharacterBody {
            feet_m: 3.0,
            ..foe(0.0, 2.0)
        };
        for body in [foe(0.0, -2.0), foe(0.0, REACH_M + 1.0), high] {
            assert_eq!(play(from_rest(step()), &[(1, body)]), ([0.0; 2], 0.0));
        }
    }

    /// The foe `away_m` from the start, `degrees` off the way.
    fn foe_off(away_m: f32, degrees: f32) -> CharacterBody {
        let (sin, cos) = degrees.to_radians().sin_cos();
        foe(away_m * sin, away_m * cos)
    }

    /// client trace of 2026-12-25, records 9641 and 10882 of a flail: the client took a mob 51 and
    /// 80 degrees off its way, less than 1 m aside. ours took none and turned to another
    #[test]
    fn a_near_target_aside_is_found_by_the_player_s_own_width() {
        for near in [foe_off(0.94, 51.0), foe_off(0.91, 80.0)] {
            let mut run = from_rest(step());
            run.follow(None, &[(1, near)]);
            assert_eq!(run.target, Some((1, near)));
        }
    }

    /// The same trace, record 10916: the client left a mob 1.2 m aside. One behind the body is out
    /// of the cone at any width.
    #[test]
    fn a_target_past_the_width_or_behind_is_not_found() {
        const ASIDE_M: f32 = 1.2;
        for far in [foe(ASIDE_M, 0.5), foe_off(0.5, 100.0)] {
            assert_eq!(from_rest(step()).find(None, &[(1, far)]), None);
        }
    }

    /// A step that gives a width keeps it, a narrower one too.
    #[test]
    fn a_step_s_own_width_wins() {
        const ASIDE_M: f32 = 0.8;
        let target = (1, foe(ASIDE_M, 0.5));
        for (cone_width_m, found) in [(1.0, None), (3.0, Some(&target))] {
            let run = from_rest(HomingStep {
                cone_width_m,
                ..step()
            });
            assert_eq!(run.find(None, &[target]), found, "{cone_width_m} m");
        }
    }

    /// client trace of 2026-12-24, records 16004 to 16012: a lunge with no mob ahead goes on by its
    /// clip. ours turned back to a mob that came into reach
    #[test]
    fn a_lunge_with_no_target_at_its_start_takes_none_later() {
        const CLIP_M: f32 = 0.5;
        let mut run = from_rest(step());
        let clip = ScriptedStep {
            move_m: [0.0, CLIP_M],
            ..REST
        };
        let near = [(1, foe(1.0, 3.0))];
        for bodies in [&[][..], &near] {
            let body = HomingBody {
                at: [0.0; 3],
                input_way_rad: None,
            };
            assert_eq!(run.drive(clip, body, (None, bodies), FRAME_S), clip);
        }
    }

    /// It reads the bodies in its reach from its start and, wherever that is, the one it follows.
    #[test]
    fn it_reads_the_bodies_in_reach_and_the_one_it_follows() {
        const MORE_M: f32 = 1.0;
        const FAR: [f32; 2] = [0.0, 100.0];
        let mut run = from_rest(step());
        assert!(run.may_read(1, [0.0, REACH_M + MORE_M], MORE_M));
        assert!(!run.may_read(1, [0.0, REACH_M + MORE_M + 0.1], MORE_M));
        run.follow(None, &[(1, foe(0.0, 2.0))]);
        assert!(run.may_read(1, FAR, MORE_M));
        assert!(!run.may_read(2, FAR, MORE_M));
    }

    /// The nearer of two targets on one line wins; the lock wins over both.
    #[test]
    fn the_score_and_the_lock_pick_the_target() {
        let (near, far) = ((1, foe(0.0, 2.0)), (2, foe(0.0, 4.0)));
        let run = from_rest(step());
        assert_eq!(run.find(None, &[far, near]), Some(&near));
        assert_eq!(run.find(Some(far.0), &[near, far]), Some(&far));
    }

    /// It follows its first target when a nearer one comes, but for a homing that switches.
    #[test]
    fn it_keeps_its_target() {
        let (near, far) = ((1, foe(0.0, 2.0)), (2, foe(0.0, 4.0)));
        for (switches_target, held) in [(false, far.0), (true, near.0)] {
            let mut run = from_rest(HomingStep {
                switches_target,
                ..step()
            });
            run.follow(None, &[far]);
            run.follow(None, &[near, far]);
            assert_eq!(run.target.map(|target| target.0), Some(held));
        }
    }

    /// It goes no farther than its most distance.
    #[test]
    fn it_stops_at_its_most_distance() {
        const MOST_M: f32 = 1.0;
        let (at, _) = play(
            from_rest(HomingStep {
                most_distance_m: MOST_M,
                ..step()
            }),
            &[(1, foe(0.0, 4.5))],
        );
        assert!(at[1] <= MOST_M + CLOSE && at[1] > 0.8, "{at:?}");
    }
}
