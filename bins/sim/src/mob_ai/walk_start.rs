// SPDX-License-Identifier: AGPL-3.0-or-later
//! The moves a mob walks off with: it turns to its way, starts to walk, and only then plays the
//! move of its walk.
//!
//! - Observed (1,476 retail recordings, 85 kinds of mob): a walk whose navigation config names a
//!   start move played it 17,253 times of 17,267, and none of 326,028 other walks had one. Two
//!   kinds are left out: the invasion grunts, whose start moves have no clip. They never played
//!   the start or the turn (1,455 walks).
//! - Observed: with the way 90 degrees or more from its facing the mob turned first 1,031 times
//!   of 1,053, below 75 degrees 21 times of 204. The limit of 90 degrees is Inferred.
//! - Observed: a turn moves the mob by its root only, a start takes it 1.5 to 4.2 m by its root
//!   while it turns on to its way, and the walk after it has its full speed at once.

use nw_ai::data::{CageAction, FacingMode, NO_FACING_RAD, NavConfig};
use nw_ai::node::{NodeId, NodeKind};
use nw_ai::value::NameId;
use nw_sim_core::steering::turn_toward;
use nw_sim_core::way_search::{GOAL_REACH_M, PATH_GOAL_SLACK_M};
use nw_sim_core::{Position, yaw_gap, yaw_toward};

use super::{MS_PER_S, MindState, MobAi, Motion, MotionKind, WindowAct};

/// The gap between its facing and its way from which a mob turns before it walks.
const TURN_FIRST_RAD: f32 = std::f32::consts::FRAC_PI_2;

/// The moves before a walk that are still to come.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WalkStart {
    /// The CAGE task of the walk itself.
    task: NameId,
    /// `m_turnActionName`.
    turn: Option<NameId>,
    /// `m_startActionName`.
    start: Option<NameId>,
    /// When the one that plays ends; `None` before the first.
    until_ms: Option<u64>,
}

impl WalkStart {
    /// What a walk of navigation node `node` with `config` playing `task` starts with, for a mob
    /// of archetype `archetype` with `tags`: the node's own moves before the config's.
    pub(super) fn of(
        ai: &MobAi,
        archetype: u32,
        tags: &[NameId],
        node: NodeId,
        config: Option<&NavConfig>,
        task: NameId,
    ) -> Option<Self> {
        let NodeKind::Navigation(nav) = &ai.data().node(node).kind else {
            return None;
        };
        let plays = |task: &NameId| {
            ai.action_of_task(archetype, *task)
                .is_some_and(|(_, cage)| cage.variant(&|tag| tags.contains(&tag)).is_some())
        };
        let turn = nav
            .turn_action_override
            .or_else(|| config?.turn_action)
            .filter(plays);
        let start = nav.start_action_override.or_else(|| config?.start_action);
        if start.is_some_and(|start| !plays(&start)) || turn.or(start).is_none() {
            return None;
        }
        Some(Self {
            task,
            turn,
            start,
            until_ms: None,
        })
    }

    /// Whether one of its moves plays.
    pub(super) const fn plays(&self) -> bool {
        self.until_ms.is_some()
    }
}

/// How far the start of a walk is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WalkStep {
    /// The mob turns or starts.
    Starts,
    /// The start took it to its goal.
    Arrived,
    /// It walks.
    Walks,
}

impl MindState {
    /// Where the mob walks to next: the next place of its way to `goal`, else `goal`.
    fn next_place(&self, goal: Position) -> Position {
        self.path
            .as_ref()
            .filter(|plan| plan.goal.horizontal_distance(goal) <= PATH_GOAL_SLACK_M)
            .and_then(|plan| plan.next_point())
            .unwrap_or(goal)
    }

    /// The facing an action of facing mode `facing` turns the mob at `at` to: its target at
    /// `target_at`, else its way.
    pub(super) fn faces(
        &self,
        facing: Option<FacingMode>,
        at: Position,
        target_at: Option<Position>,
    ) -> Option<f32> {
        let to = match (facing, target_at) {
            (Some(FacingMode::AngleToTarget), Some(target_at)) => target_at,
            _ => self.next_place(self.motion_goal()?),
        };
        Some(yaw_toward(at, to))
    }

    /// The step of `dt_s` before the walk `motion` to `goal` of the mob at `at`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the mob, its walk, its target and the step"
    )]
    pub(super) fn step_walk_start(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        motion: &mut Motion,
        at: Position,
        goal: Position,
        target_at: Option<Position>,
        now_ms: u64,
        dt_s: f32,
    ) -> WalkStep {
        let Some(mut walk) = motion.start else {
            return WalkStep::Walks;
        };
        self.stall = None;
        let way = yaw_toward(at, self.next_place(goal));
        let gap = yaw_gap(self.yaw, way);
        let left_m = at.horizontal_distance(goal);
        let turning = self.turn.is_some();
        // The root of the start goes its own length, so it can pass a near goal.
        let passed = walk.plays() && !turning && gap.abs() > TURN_FIRST_RAD;
        if left_m <= motion.steering.arrival_m || (passed && left_m <= GOAL_REACH_M) {
            return WalkStep::Arrived;
        }
        if walk.until_ms.is_some_and(|until| now_ms < until) {
            if !turning {
                let turn_rad = motion.steering.turn_rate_deg_s.to_radians() * dt_s;
                self.yaw = turn_toward(self.yaw, way, turn_rad);
                self.turned = true;
            }
            motion.start = Some(walk);
            return WalkStep::Starts;
        }
        let first = !walk.plays();
        self.turn = None;
        let turn = walk
            .turn
            .take()
            .filter(|_| first && gap.abs() >= TURN_FIRST_RAD);
        if let Some((action, cage)) = turn.and_then(|turn| ai.action_of_task(self.archetype, turn))
        {
            // `Alert_Turn` and `Combat_Turn` look at the target, the `_ToNav` turns at the way.
            let facing = match (cage.facing, target_at) {
                (Some(FacingMode::AngleToTarget), Some(target_at)) => yaw_toward(at, target_at),
                _ => way,
            };
            let turn_rad = yaw_gap(self.yaw, facing);
            if let Some(until) = ends_ms(cage, tags, turn_rad, now_ms) {
                let task = turn.unwrap_or(walk.task);
                self.play(
                    ai,
                    tags,
                    motion.slot,
                    task,
                    action,
                    Some(until),
                    turn_rad,
                    now_ms,
                );
                self.turn = Some((now_ms, until, self.yaw));
                walk.until_ms = Some(until);
                motion.start = Some(walk);
                return WalkStep::Starts;
            }
        }
        let started = walk.start.is_none() && walk.plays();
        if let Some(start) = walk.start.take()
            && let Some((action, cage)) = ai.action_of_task(self.archetype, start)
            && let Some(until) = ends_ms(cage, tags, NO_FACING_RAD, now_ms)
        {
            self.play(
                ai,
                tags,
                motion.slot,
                start,
                action,
                Some(until),
                NO_FACING_RAD,
                now_ms,
            );
            self.strikes_nobody_in_flight(motion.kind);
            walk.until_ms = Some(until);
            motion.start = Some(walk);
            return WalkStep::Starts;
        }
        motion.start = None;
        self.show_walk(ai, tags, motion, walk.task, now_ms);
        if started && !turning {
            self.speed_mps = motion.steering.max_speed_mps;
        }
        WalkStep::Walks
    }

    /// The walk `motion` shows its own move `task` from `now_ms` on.
    pub(super) fn show_walk(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        motion: &Motion,
        task: NameId,
        now_ms: u64,
    ) {
        self.show(ai, motion.slot, task, now_ms);
        if let Some(cage) = self.shown.and_then(|shown| ai.cage_action(shown.action)) {
            self.open_windows(ai, tags, cage, now_ms, None, true);
        }
        self.begin_shown_triggers(ai, tags, now_ms);
        self.strikes_nobody_in_flight(motion.kind);
    }

    /// A run away from its target strikes nobody (live 2026-12-11: a bison's ended flight
    /// trampled the player beside it each tick). Inferred for a flight to its picked point: in
    /// 1,221 retail ledgers a bison hit a player once.
    fn strikes_nobody_in_flight(&mut self, kind: MotionKind) {
        if matches!(kind, MotionKind::Away | MotionKind::Flight { .. }) {
            self.windows
                .retain(|window| !matches!(window.act, WindowAct::Strike { .. }));
        }
    }
}

/// When `cage` that starts at `now_ms` with a turn of `turn_rad` is done; `None`: Unknown.
fn ends_ms(cage: &CageAction, tags: &[NameId], turn_rad: f32, now_ms: u64) -> Option<u64> {
    let seconds = cage.done_after_s(&|tag| tags.contains(&tag), turn_rad)?;
    // Seconds of a fragment.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "seconds of a fragment"
    )]
    let length_ms = (seconds * MS_PER_S).round() as u64;
    Some(now_ms + length_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mob_ai::{AiRates, LookAssets, Surroundings, TreeMind};
    use nw_ai::build::{Build, COMPLETION_OFFSET_S};
    use nw_ai::data::{AiData, FragmentLength};
    use nw_ai::node::PositionType;
    use nw_content::player_attacks::AttackMotion;
    use nw_sim_core::Seen;
    use nw_sim_core::test_support::FlatGround;

    const WALK: &str = "Move_Combat";
    const TURN: &str = "Combat_Turn_ToNav";
    const START_MOVE: &str = "Combat_Run_Start";
    const CONFIG: &str = "RunToTarget";
    const TURN_S: f32 = 1.2;
    const START_S: f32 = 0.9;
    const START_M: f32 = 1.6;
    const RUN_MPS: f32 = 5.0;
    const STEP_MS: u64 = 33;
    const RUN_MS: u64 = 3_000;
    const GOAL_M: f32 = 12.0;
    const FROM: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 5.0,
    };

    /// A mob that runs to its target by a config with the turn and start moves of retail's
    /// `RunToTarget`.
    fn runner() -> AiData {
        let mut build = Build::default();
        let run = build.navigation_to(WALK, Some(CONFIG), PositionType::Target);
        build.action(
            TURN,
            FragmentLength::Seconds(TURN_S),
            Vec::new(),
            Vec::new(),
        );
        build.action(
            START_MOVE,
            FragmentLength::Seconds(START_S),
            Vec::new(),
            Vec::new(),
        );
        let (kind, turn, start) = (build.name(CONFIG), build.name(TURN), build.name(START_MOVE));
        let mut data = build.finish(run);
        data.cage_actions[1].facing = Some(FacingMode::AngleToDestination);
        let walks_off = &mut data.cage_actions[2];
        walks_off.motion_multiplier = Some(1.0);
        walks_off.variants[0].root_motion = Some(AttackMotion {
            step_ms: (START_S - COMPLETION_OFFSET_S) * MS_PER_S,
            offsets: vec![[0.0, 0.0], [0.0, START_M]],
            inherit_velocity: false,
            inherit_max_mps: None,
            decel_mps2: [0.0; 2],
        });
        data.archetypes[0].ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: 30.0,
        });
        data.archetypes[0].nav_configs = vec![NavConfig {
            kind,
            max_speed: RUN_MPS,
            min_speed: 1.0,
            turn_rate_deg: 360.0,
            linear_acceleration: 5.0,
            linear_deceleration: 5.0,
            arrival_threshold: 0.5,
            target_repath_distance: 0.5,
            select_position: None,
            teleport: false,
            turn_action: Some(turn),
            start_action: Some(start),
            start_rule: 1,
            action_params: Vec::new(),
        }];
        data
    }

    /// The moves a mob of `data` that faces north shows on its run to a player at `goal`, each
    /// with its start, its turn and where the mob stood then.
    fn shown(data: AiData, goal: Position) -> Vec<(String, u64, Option<f32>, Position)> {
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(FROM.z);
        let mut mind = TreeMind::new(&ai, 0, FROM, 0.0, 1, None).expect("a tree");
        let mut at = FROM;
        let mut found: Vec<(String, u64, Option<f32>, Position)> = Vec::new();
        let mut serial = None;
        for now_ms in (0..RUN_MS).step_by(STEP_MS as usize) {
            let seen = [Seen {
                entity: 7,
                position: goal,
                facing: None,
            }];
            mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms,
                    seen: &seen,
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                },
            );
            let Some(shown) = mind.shown() else { continue };
            if serial.replace(shown.serial) != Some(shown.serial) {
                let action = ai.cage_action(shown.action).expect("an action");
                let name = ai.name(action.action).to_owned();
                found.push((name, shown.started_ms, shown.turn_rad, at));
            }
        }
        found
    }

    fn named(moves: &[(String, u64, Option<f32>, Position)]) -> Vec<&str> {
        moves.iter().map(|(name, ..)| name.as_str()).collect()
    }

    #[test]
    fn a_mob_with_its_way_behind_it_turns_then_starts_then_runs() {
        let behind = Position { y: -GOAL_M, ..FROM };
        let moves = shown(runner(), behind);
        assert_eq!(named(&moves)[..3], [TURN, START_MOVE, WALK]);
        let turn_rad = moves[0].2.expect("a turn says its angle");
        assert!(
            (turn_rad.abs() - std::f32::consts::PI).abs() < 0.01,
            "{turn_rad}"
        );
        assert_eq!(moves[1].3, moves[0].3, "the turn does not move it");
        let went_m = moves[2].3.horizontal_distance(moves[1].3);
        assert!(
            (went_m - START_M).abs() < 0.2,
            "the start goes by its root: {went_m}"
        );
        assert!(moves[2].3.y < 0.0, "toward the player");
        let near = |from: usize, seconds: f32| {
            let took = moves[from + 1].1 - moves[from].1;
            let wanted = ((seconds - COMPLETION_OFFSET_S) * MS_PER_S) as u64;
            assert!(
                took.abs_diff(wanted) <= 2 * STEP_MS,
                "{took} against {wanted}"
            );
        };
        near(0, TURN_S);
        near(1, START_S);
    }

    #[test]
    fn a_mob_that_faces_its_way_starts_without_a_turn() {
        let ahead = Position { y: GOAL_M, ..FROM };
        let moves = shown(runner(), ahead);
        assert_eq!(named(&moves)[..2], [START_MOVE, WALK]);
        assert_eq!(moves[0].2, None);
    }

    /// The invasion grunts: their config names a start move that has no clip for them.
    #[test]
    fn a_mob_without_a_clip_for_its_start_runs_at_once() {
        let mut data = runner();
        data.cage_actions[2].variants.clear();
        let behind = Position { y: -GOAL_M, ..FROM };
        assert_eq!(named(&shown(data, behind))[..1], [WALK]);
    }

    /// A start longer than the way ends at the goal, not beyond it.
    #[test]
    fn a_start_past_a_near_goal_arrives_there() {
        let near = Position { y: 1.2, ..FROM };
        let moves = shown(runner(), near);
        assert!(moves.iter().all(|(.., at)| at.y < near.y), "{moves:?}");
    }
}
