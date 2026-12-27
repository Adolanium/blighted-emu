// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where each mob stood in the last moments (lag compensation): a client shows a mob where the
//! server had it a little earlier (its interpolation and the network), and a mob's lunge moves it
//! metres in a few ticks. Retail confirms a melee hit on a target up to 0.2 s back
//! (`javelin.server-melee-hit-confirmation-max-lookback-time-sec`), so a swing tests the mob at
//! each of its places of that time. A player's body meets the mob where the player's own client
//! shows it ([`MobTrails::shown`]).

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use nw_sim_core::Position;

use crate::config::TICK_MS;

/// How far back a swing looks: the default of
/// `javelin.server-melee-hit-confirmation-max-lookback-time-sec`, 0.2 s (Observed: the client
/// registers it with the `f32` at .rdata 0x147fbe048, `cdcc4c3e`, in `FUN_141082780`).
const LOOK_BACK_MS: u64 = 200;
/// How long the places stay: the latest a client shows a mob ([`MobTrails::shown`]) with a round
/// trip of 200 ms. One with a longer trip meets the oldest place.
const TRAIL_MS: u64 = 550;
/// How long an input's answer waits in the mean: an input runs as it comes, and its answer leaves on
/// the next beat of half a tick ([`super::remote_now`]).
const ANSWER_WAIT_MS: u64 = TICK_MS / 4;
/// The delay of a new mob, and the most (Observed: `g_actionStateDynInterpMaxRemotePlayerDelay`).
const MOST_DELAY_MS: u64 = 350;
/// How long the client looks at the gaps before it cuts the delay (Observed:
/// `g_actionStateDynInterpMaxSamplePeriodInMS`).
const WINDOW_MS: u64 = 750;
/// For how long after a state its copies come: a window that ends then ends with a state.
const COPIES_MS: u64 = TICK_MS;
/// Shorter gaps cut it only when they are this much shorter (Observed:
/// `g_actionStateDynInterpValueDecreaseThreshold`).
const SHORTER_MS: u64 = 5;
/// The cut at a fight's start: from this delay up, to this one, then toward this target, and for how
/// long no longer gap makes it grow (Observed: `threshold-ms`, `current-value-override-ms`,
/// `target-value-override-ms` and `increase-suppression-ms` of
/// `javelin.alc-interpolation.delay-reduction`).
const CUT_FROM_MS: u64 = 175;
const CUT_TO_MS: u64 = 100;
const CUT_TARGET_MS: u64 = 150;
const CUT_HOLDS_MS: u64 = 1_000;
/// What the drawn delay falls and rises in a tick: 3 and 2 ms in each frame (Observed:
/// `g_actionStateDynInterpCurrentDecreaseAmount` and `IncreaseAmount`), here at 60 frames a second.
const FRAMES_A_TICK: u64 = 2;
const FALLS_MS: u64 = 3 * FRAMES_A_TICK;
const RISES_MS: u64 = 2 * FRAMES_A_TICK;

/// One mob in one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobPlace {
    pub(super) mob: u64,
    pub(super) at: Position,
    /// where it faces; `None` for a ghost of another sim
    pub(super) yaw: Option<f32>,
    /// when its newest state went out (server ms); `None` for one that no client sees
    pub(super) sent_ms: Option<u64>,
    pub(super) fighting: bool,
    pub(super) alive: bool,
}

/// How late a client draws a mob behind its newest state: the longest gap between two states, so
/// little for a mob that walks and much for one that rests (Observed: `FUN_144872440` and
/// `FUN_144872840`). The copies of a state do not shorten the gap: the client counts how far it draws
/// past a state too (`FUN_144872150`).
///
/// Checked with 624 places of a moving target that the client sent in homing inputs (retail
/// recordings): the middle error is 4 cm for a mob that walks for over 2 s (67 moves) and 1 cm at a
/// fight's start (19 moves). Only a few moves are of a mob just off its rest: 5 in the first 0.75 s
/// (1 cm), 2 up to 2 s (2 cm).
///
/// The window ends in the first frame after [`WINDOW_MS`], with a state or without one, and only one
/// that ends with a state cuts the delay (`FUN_144872440`). The server cannot know in which frame a
/// client's windows end. Against a copy of the client's code this is 36 ms off in the mean in the
/// first 4 s of a walk from a long rest, 8 ms of it too early; two clients of equal streams are
/// 28 ms apart. A gap that still runs counts too (`FUN_144872840` in each frame): without it a mob
/// that stops was 46 ms off in place of 27 ms.
#[derive(Debug)]
struct DrawDelay {
    drawn_ms: u64,
    target_ms: u64,
    /// the newest state
    newest_ms: Option<u64>,
    fights: bool,
    /// since when it looks at the gaps, and the longest since then
    window_ms: u64,
    longest_ms: u64,
    cut_ms: Option<u64>,
}

impl Default for DrawDelay {
    fn default() -> Self {
        Self {
            drawn_ms: MOST_DELAY_MS,
            target_ms: MOST_DELAY_MS,
            newest_ms: None,
            fights: false,
            window_ms: 0,
            longest_ms: 0,
            cut_ms: None,
        }
    }
}

impl DrawDelay {
    /// The tick at `now_ms`, with the mob's newest state of `sent_ms`; gives the delay, ms.
    fn tick(&mut self, now_ms: u64, sent_ms: Option<u64>, fights: bool) -> u64 {
        if let Some(sent_ms) = sent_ms {
            self.look(now_ms, sent_ms, fights);
        }
        self.drawn_ms = if self.drawn_ms > self.target_ms {
            self.drawn_ms.saturating_sub(FALLS_MS).max(self.target_ms)
        } else {
            (self.drawn_ms + RISES_MS).min(self.target_ms)
        };
        self.drawn_ms
    }

    /// Looks at the gap to the newest state, or at the one that still runs after it, and sets the
    /// delay to come.
    fn look(&mut self, now_ms: u64, sent_ms: u64, fights: bool) {
        let new = self.newest_ms != Some(sent_ms);
        let starts = new && fights && !self.fights;
        if new {
            self.fights = fights;
        }
        let Some(before_ms) = self.newest_ms.replace(sent_ms) else {
            self.window_ms = now_ms;
            return;
        };
        let until_ms = if new { sent_ms } else { now_ms };
        self.longest_ms = self.longest_ms.max(until_ms.saturating_sub(before_ms));
        let released = self
            .cut_ms
            .take_if(|cut_ms| now_ms.saturating_sub(*cut_ms) >= CUT_HOLDS_MS)
            .is_some();
        if starts && self.target_ms >= CUT_FROM_MS {
            self.drawn_ms = CUT_TO_MS;
            self.target_ms = CUT_TARGET_MS;
            self.cut_ms = Some(now_ms);
        } else if self.longest_ms > self.target_ms
            && self.target_ms < MOST_DELAY_MS
            && self.cut_ms.is_none()
        {
            self.target_ms = self.longest_ms.min(MOST_DELAY_MS);
        } else if released || now_ms.saturating_sub(self.window_ms) > WINDOW_MS {
            let with_state = now_ms.saturating_sub(sent_ms) <= COPIES_MS;
            if with_state && self.longest_ms + SHORTER_MS < self.target_ms {
                self.target_ms = self.longest_ms;
            }
        } else {
            return;
        }
        self.window_ms = now_ms;
        self.longest_ms = 0;
    }
}

/// Where a mob stood at one tick, and how late a client drew it then.
#[derive(Debug, Clone, Copy)]
struct Stood {
    at_ms: u64,
    at: Position,
    yaw: Option<f32>,
    delay_ms: u64,
}

/// The recent places of one mob, oldest first.
#[derive(Debug, Default)]
struct Trail {
    places: VecDeque<Stood>,
    delay: DrawDelay,
    /// since when it is dead
    died_ms: Option<u64>,
}

impl Trail {
    /// The place at or before `at_ms`, and the one after it; the end when one is not there.
    fn around(&self, at_ms: u64) -> Option<(Stood, Stood)> {
        let next = self.places.partition_point(|stood| stood.at_ms <= at_ms);
        let after = *self.places.get(next).or(self.places.back())?;
        let before = next.checked_sub(1).and_then(|last| self.places.get(last));
        Some((before.copied().unwrap_or(after), after))
    }
}

/// The recent places of the mobs.
#[derive(Debug, Default)]
pub(super) struct MobTrails {
    trails: HashMap<u64, Trail>,
}

impl MobTrails {
    /// The mobs `mobs` stand where they are at `now_ms`; mobs not among them are forgotten.
    pub(super) fn record(&mut self, now_ms: u64, mobs: impl Iterator<Item = MobPlace>) {
        let oldest_ms = now_ms.saturating_sub(TRAIL_MS);
        let mut seen = HashMap::with_capacity(self.trails.len());
        for MobPlace {
            mob,
            at,
            yaw,
            sent_ms,
            fighting,
            alive,
        } in mobs
        {
            let mut trail = self.trails.remove(&mob).unwrap_or_default();
            let delay_ms = trail.delay.tick(now_ms, sent_ms, fighting);
            trail.places.push_back(Stood {
                at_ms: now_ms,
                at,
                yaw,
                delay_ms,
            });
            while trail
                .places
                .front()
                .is_some_and(|stood| stood.at_ms < oldest_ms)
            {
                trail.places.pop_front();
            }
            trail.died_ms = (!alive).then(|| trail.died_ms.unwrap_or(now_ms));
            seen.insert(mob, trail);
        }
        self.trails = seen;
    }

    /// Where mob `mob` stood in the last [`LOOK_BACK_MS`], oldest first.
    pub(super) fn recent(&self, mob: u64) -> impl Iterator<Item = Position> + '_ {
        let places = self.trails.get(&mob).map(|trail| &trail.places);
        let newest_ms = places
            .and_then(|places| places.back())
            .map_or(0, |last| last.at_ms);
        places
            .into_iter()
            .flatten()
            .filter(move |stood| stood.at_ms + LOOK_BACK_MS >= newest_ms)
            .map(|stood| stood.at)
    }

    /// How fast mob `mob` went over the ground in the [`LOOK_BACK_MS`] up to `at_ms`, m/s; 0
    /// without two places.
    pub(super) fn speed_mps(&self, mob: u64, at_ms: u64) -> f32 {
        let Some(trail) = self.trails.get(&mob) else {
            return 0.0;
        };
        let at = |ms| trail.around(ms).map(|(before, _)| before);
        let Some((from, to)) = at(at_ms.saturating_sub(LOOK_BACK_MS)).zip(at(at_ms)) else {
            return 0.0;
        };
        // under a trail's length
        #[allow(clippy::cast_precision_loss)]
        let seconds = to.at_ms.saturating_sub(from.at_ms) as f32 / 1_000.0;
        if seconds > 0.0 {
            from.at.horizontal_distance(to.at) / seconds
        } else {
            0.0
        }
    }

    /// When, where and how turned the client of a player of round trip `round_trip` showed mob `mob`
    /// as it made the input that runs at `now_ms`, between the two places next to that time as the
    /// client does; its first place when it is younger. The newest state it had then left the server
    /// the round trip before, but for the wait of the answer ([`ANSWER_WAIT_MS`]), and the client
    /// draws the mob its delay behind that ([`DrawDelay`]). `None` once that client shows it dead
    /// (Observed, two retail recordings: the player walks into 10 dead mobs in their first second, the
    /// first after 52 ms, and stops at the edge of none).
    pub(super) fn shown(
        &self,
        mob: u64,
        now_ms: u64,
        round_trip: Duration,
    ) -> Option<(u64, Position, Option<f32>)> {
        let trail = self.trails.get(&mob)?;
        let trip_ms = u64::try_from(round_trip.as_millis())
            .unwrap_or(u64::MAX)
            .saturating_sub(ANSWER_WAIT_MS);
        let had_ms = now_ms.saturating_sub(trip_ms);
        let (newest, _) = trail.around(had_ms)?;
        let shown_ms = had_ms.saturating_sub(newest.delay_ms);
        if trail.died_ms.is_some_and(|died_ms| died_ms <= shown_ms) {
            return None;
        }
        let (before, after) = trail.around(shown_ms)?;
        let span_ms = after.at_ms.saturating_sub(before.at_ms);
        if span_ms == 0 {
            return Some((shown_ms, before.at, before.yaw));
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "both are under a trail's length"
        )]
        let share = (shown_ms - before.at_ms) as f32 / span_ms as f32;
        let between = |from: f32, to: f32| from + (to - from) * share;
        let at = Position {
            x: between(before.at.x, after.at.x),
            y: between(before.at.y, after.at.y),
            z: between(before.at.z, after.at.z),
        };
        Some((shown_ms, at, before.yaw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOB: u64 = 9;
    const TRIP: Duration = Duration::from_millis(66);
    /// the age of a mob that walks for long: the trip without the wait of the answer, and one tick
    const TRIP_MS: u64 = 66 - ANSWER_WAIT_MS;
    const STEADY_LATE_MS: u64 = TRIP_MS + TICK_MS;
    /// how often a mob that rests sends a state
    const REST_TICKS: u64 = 10;
    const REST_DELAY_MS: u64 = REST_TICKS * TICK_MS;
    const M_A_TICK: f32 = 0.1;

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn place(x: f32) -> MobPlace {
        MobPlace {
            mob: MOB,
            at: at(x),
            yaw: None,
            sent_ms: None,
            fighting: false,
            alive: true,
        }
    }

    #[test]
    fn a_trail_gives_the_pace_of_its_mob() {
        const TOLERANCE_MPS: f32 = 0.1;
        let mut trails = MobTrails::default();
        assert_eq!(trails.speed_mps(MOB, 0), 0.0, "an unknown mob");
        let ticks = 2 * LOOK_BACK_MS / TICK_MS;
        for tick in 0..=ticks {
            #[allow(clippy::cast_precision_loss)]
            let walked_m = tick as f32 * M_A_TICK;
            trails.record(tick * TICK_MS, std::iter::once(place(walked_m)));
        }
        #[allow(clippy::cast_precision_loss)]
        let pace = M_A_TICK * 1_000.0 / TICK_MS as f32;
        let measured = trails.speed_mps(MOB, ticks * TICK_MS);
        assert!((measured - pace).abs() < TOLERANCE_MPS, "{measured}");
    }

    #[test]
    fn a_trail_keeps_the_last_places_and_forgets_gone_mobs() {
        let mut trails = MobTrails::default();
        trails.record(0, std::iter::once(place(0.0)));
        trails.record(TICK_MS, std::iter::once(place(1.0)));
        assert_eq!(trails.recent(MOB).collect::<Vec<_>>(), [at(0.0), at(1.0)]);
        trails.record(LOOK_BACK_MS + TICK_MS, std::iter::once(place(2.0)));
        assert_eq!(
            trails.recent(MOB).collect::<Vec<_>>(),
            [at(1.0), at(2.0)],
            "a swing does not look at older places"
        );
        trails.record(LOOK_BACK_MS + 2 * TICK_MS, std::iter::empty());
        assert_eq!(trails.recent(MOB).count(), 0, "a gone mob is forgotten");
        assert_eq!(trails.shown(MOB, LOOK_BACK_MS + 2 * TICK_MS, TRIP), None);
    }

    /// How late a client draws a mob in each tick; `mob` says of a tick whether the mob walks, which
    /// sends a state each tick, and whether it fights.
    fn delays(ticks: u64, mob: impl Fn(u64) -> (bool, bool)) -> Vec<u64> {
        let (mut delay, mut sent_ms, mut fought) = (DrawDelay::default(), 0, false);
        (0..ticks)
            .map(|tick| {
                let now_ms = tick * TICK_MS;
                let (walks, fights) = mob(tick);
                if walks || fights != fought || now_ms >= sent_ms + REST_TICKS * TICK_MS {
                    sent_ms = now_ms;
                }
                fought = fights;
                delay.tick(now_ms, Some(sent_ms), fights)
            })
            .collect()
    }

    #[test]
    fn a_resting_mob_is_drawn_late_and_a_walking_one_is_not() {
        assert_eq!(delays(200, |_| (false, false))[199], REST_DELAY_MS);
        assert_eq!(delays(200, |_| (true, false))[199], TICK_MS);
        let stops = delays(300, |tick| (tick < 200, false));
        assert!(
            stops[202] > TICK_MS,
            "the delay grows with the gap, before the next state"
        );
        assert_eq!(stops[299], REST_DELAY_MS);
    }

    #[test]
    fn only_the_fight_of_a_mob_that_rested_cuts_the_delay() {
        const FIGHTS_FROM: u64 = 200;
        const AT: usize = 200;
        let rested = delays(300, |tick| (tick >= FIGHTS_FROM, tick >= FIGHTS_FROM));
        assert_eq!(rested[AT - 1], REST_DELAY_MS);
        assert_eq!(rested[AT], CUT_TO_MS + RISES_MS, "the cut");
        assert_eq!(rested[AT + 15], CUT_TARGET_MS);
        assert_eq!(rested[299], TICK_MS, "it walked for long");
        let walked = delays(300, |tick| (true, tick >= FIGHTS_FROM));
        assert!(
            walked[AT..].iter().all(|delay_ms| *delay_ms == TICK_MS),
            "a mob that walked keeps its delay"
        );
    }

    #[test]
    fn a_mob_that_just_left_its_rest_is_still_drawn_late() {
        let leaves = delays(300, |tick| (tick >= 200, false));
        assert_eq!(leaves[210], REST_DELAY_MS);
        assert_eq!(leaves[299], TICK_MS);
    }

    /// The windows of a mob at rest end by time and not with its next state: a walk that starts
    /// at any moment is drawn late for two windows at most, and for one that began in the last rest
    /// at least.
    #[test]
    fn a_mob_s_delay_falls_in_the_second_window_of_its_walk() {
        const WINDOW_TICKS: usize = (WINDOW_MS / TICK_MS) as usize + 1;
        for starts in 200..200 + WINDOW_TICKS {
            let leaves = delays(300, |tick| (tick >= starts as u64, false));
            let falls = leaves
                .iter()
                .skip(starts)
                .position(|delay_ms| *delay_ms < REST_DELAY_MS)
                .expect("it falls");
            assert!(
                (WINDOW_TICKS - REST_TICKS as usize..=2 * WINDOW_TICKS).contains(&falls),
                "{falls} ticks after a start at {starts}"
            );
        }
    }

    #[test]
    fn a_walking_mob_is_shown_a_trip_and_its_delay_behind() {
        const TICKS: u16 = 200;
        let mut trails = MobTrails::default();
        for tick in 0..=TICKS {
            let now_ms = u64::from(tick) * TICK_MS;
            let place = MobPlace {
                sent_ms: Some(now_ms),
                ..place(f32::from(tick) * M_A_TICK)
            };
            trails.record(now_ms, std::iter::once(place));
        }
        let now_ms = u64::from(TICKS) * TICK_MS;
        let (_, shown, _) = trails.shown(MOB, now_ms, TRIP).expect("shown");
        #[allow(clippy::cast_precision_loss, reason = "under a second")]
        let wanted_m = STEADY_LATE_MS as f32 / TICK_MS as f32 * M_A_TICK;
        let behind_m = f32::from(TICKS) * M_A_TICK - shown.x;
        assert!((behind_m - wanted_m).abs() < 1e-3, "{behind_m} m behind");
    }

    /// An ability pulls a mob that rests: the player's body still meets it at the old place until
    /// the client can draw the pull (owner's run 2026-12-26 06:29:27: a mob hopped back and was
    /// pulled, and the client still stood against it).
    #[test]
    fn a_pulled_mob_stays_where_the_client_draws_it() {
        const PULL_TICK: u64 = 200;
        const PULL_MS: u64 = PULL_TICK * TICK_MS;
        const PULLED_TO_M: f32 = 3.0;
        const CLIENT_LATE_MS: u64 = TRIP_MS + REST_DELAY_MS;
        let mut trails = MobTrails::default();
        let mut sent_ms = 0;
        let mut shown_x = |tick: u64| {
            let now_ms = tick * TICK_MS;
            let pulled = tick >= PULL_TICK;
            if tick.is_multiple_of(REST_TICKS) {
                sent_ms = now_ms;
            }
            let place = MobPlace {
                sent_ms: Some(sent_ms),
                ..place(if pulled { PULLED_TO_M } else { 0.0 })
            };
            trails.record(now_ms, std::iter::once(place));
            trails.shown(MOB, now_ms, TRIP).expect("shown").1.x
        };
        for tick in 0..PULL_TICK + 2 * REST_TICKS {
            let x = shown_x(tick);
            let now_ms = tick * TICK_MS;
            if now_ms + TICK_MS <= PULL_MS + CLIENT_LATE_MS {
                assert_eq!(x, 0.0, "the client cannot show the pull at {now_ms}");
            } else if now_ms >= PULL_MS + CLIENT_LATE_MS {
                assert_eq!(x, PULLED_TO_M, "the client shows it at {now_ms}");
            }
        }
    }

    #[test]
    fn a_dead_mob_s_body_stays_until_the_client_shows_the_death() {
        const DIES_MS: u64 = 10 * TICK_MS;
        let mut trails = MobTrails::default();
        let mut shown_at = |now_ms: u64| {
            let place = MobPlace {
                alive: now_ms < DIES_MS,
                ..place(1.0)
            };
            trails.record(now_ms, std::iter::once(place));
            trails.shown(MOB, now_ms, TRIP).is_some()
        };
        for tick in 0..10 {
            assert!(shown_at(tick * TICK_MS));
        }
        assert!(shown_at(DIES_MS), "the client does not know");
        assert!(shown_at(DIES_MS + TRIP_MS), "it draws the mob late");
        assert!(!shown_at(DIES_MS + TRIP_MS + MOST_DELAY_MS));
        assert!(!shown_at(DIES_MS + TRAIL_MS + TICK_MS));
    }
}
