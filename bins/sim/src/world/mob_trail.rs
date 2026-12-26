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
/// How long the places stay: the latest a client shows a mob ([`shown_late_ms`]) with a round trip
/// of 200 ms. One with a longer trip meets the oldest place.
const TRAIL_MS: u64 = 350;
/// How late a client draws a mob behind its newest state, for a mob that sends a state each tick:
/// the longest time between two of its states (Observed: `FUN_144872840`).
const DRAW_DELAY_MS: u64 = TICK_MS;
/// The same when the mob starts to fight, and for how long: the client holds the delay of the
/// resting mob before it, cut to this (Observed: `FUN_144872440`, config
/// `javelin.alc-interpolation.delay-reduction.target-value-override-ms` and
/// `.increase-suppression-ms`).
const FIGHT_START_DELAY_MS: u64 = 150;
const FIGHT_START_MS: u64 = 1_000;
/// Then the delay falls by 3 ms with each frame of the client (Observed:
/// `g_actionStateDynInterpCurrentDecreaseAmount`), here at 60 frames in a second.
const DELAY_FALLS_MS: u64 = 3;
const FRAMES_A_SECOND: u64 = 60;
const MS_A_SECOND: u64 = 1_000;

/// One mob in one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobPlace {
    pub(super) mob: u64,
    pub(super) at: Position,
    /// where it faces; `None` for a ghost of another sim
    pub(super) yaw: Option<f32>,
    pub(super) fighting: bool,
    pub(super) alive: bool,
}

/// The recent places of one mob, oldest first.
#[derive(Debug, Default)]
struct Trail {
    places: VecDeque<(u64, Position, Option<f32>)>,
    /// since when it fights
    fights_ms: Option<u64>,
    /// since when it is dead
    died_ms: Option<u64>,
}

/// The recent places of the mobs.
#[derive(Debug, Default)]
pub(super) struct MobTrails {
    trails: HashMap<u64, Trail>,
}

/// How long before `now_ms` the server had a mob where the client of a player of round trip
/// `round_trip` showed it when that player made the input that runs now. The trip goes from an
/// input to the state that answers it, so it holds the wait for the tick too, half a one: that wait
/// is not in the age. `fights_ms` is since when the mob fights.
///
/// Observed (two retail recordings, 127 contacts of the own player with a mob that moves): the
/// bodies touch most often with the mob's place of up to 0.1 s before, and seldom with the one of
/// 0.2 s before, which was used for all here.
fn shown_late_ms(now_ms: u64, fights_ms: Option<u64>, round_trip: Duration) -> u64 {
    let trip_ms = u64::try_from(round_trip.as_millis())
        .unwrap_or(u64::MAX)
        .saturating_sub(TICK_MS / 2);
    let seen_fighting_ms = fights_ms.and_then(|since| now_ms.checked_sub(since + trip_ms));
    let delay_ms = seen_fighting_ms.map_or(DRAW_DELAY_MS, |fights_for| {
        let falls_for = fights_for.saturating_sub(FIGHT_START_MS);
        FIGHT_START_DELAY_MS
            .saturating_sub(falls_for * DELAY_FALLS_MS * FRAMES_A_SECOND / MS_A_SECOND)
            .max(DRAW_DELAY_MS)
    });
    trip_ms.saturating_add(delay_ms)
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
            fighting,
            alive,
        } in mobs
        {
            let mut trail = self.trails.remove(&mob).unwrap_or_default();
            trail.places.push_back((now_ms, at, yaw));
            while trail
                .places
                .front()
                .is_some_and(|(at_ms, _, _)| *at_ms < oldest_ms)
            {
                trail.places.pop_front();
            }
            trail.fights_ms = fighting.then(|| trail.fights_ms.unwrap_or(now_ms));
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
            .map_or(0, |last| last.0);
        places
            .into_iter()
            .flatten()
            .filter(move |(at_ms, _, _)| *at_ms + LOOK_BACK_MS >= newest_ms)
            .map(|(_, at, _)| *at)
    }

    /// When, where and how turned the client of a player of round trip `round_trip` shows mob `mob`
    /// at `now_ms` ([`shown_late_ms`]), between the two places next to that time as the client does;
    /// its first place when it is younger. `None` once that client shows it dead (Observed, the same
    /// recordings: the player walks into a dead mob at once, in 21 of 68 within 0.2 s).
    pub(super) fn shown(
        &self,
        mob: u64,
        now_ms: u64,
        round_trip: Duration,
    ) -> Option<(u64, Position, Option<f32>)> {
        let trail = self.trails.get(&mob)?;
        let shown_ms = now_ms.saturating_sub(shown_late_ms(now_ms, trail.fights_ms, round_trip));
        if trail.died_ms.is_some_and(|died_ms| died_ms <= shown_ms) {
            return None;
        }
        let next = trail
            .places
            .partition_point(|(at_ms, _, _)| *at_ms <= shown_ms);
        let after = trail.places.get(next).or(trail.places.back())?;
        let before = next
            .checked_sub(1)
            .and_then(|last| trail.places.get(last))
            .unwrap_or(after);
        let span_ms = after.0.saturating_sub(before.0);
        if span_ms == 0 {
            return Some((shown_ms, before.1, before.2));
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "both are under a trail's length"
        )]
        let share = (shown_ms - before.0) as f32 / span_ms as f32;
        let between = |from: f32, to: f32| from + (to - from) * share;
        let at = Position {
            x: between(before.1.x, after.1.x),
            y: between(before.1.y, after.1.y),
            z: between(before.1.z, after.1.z),
        };
        Some((shown_ms, at, before.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOB: u64 = 9;
    const TRIP: Duration = Duration::from_millis(66);
    /// the age of a mob that walks or fights for long: the trip without half a tick, and one tick
    const STEADY_LATE_MS: u64 = 66 - TICK_MS / 2 + DRAW_DELAY_MS;
    const M_A_TICK: f32 = 0.1;

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn place(x: f32) -> MobPlace {
        MobPlace {
            mob: MOB,
            at: at(x),
            yaw: None,
            fighting: false,
            alive: true,
        }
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

    /// A mob that goes 0.1 m a tick for `ticks`, and the metres that its client shows it behind.
    fn behind_m(ticks: u16, fights_from: u16) -> f32 {
        let mut trails = MobTrails::default();
        for tick in 0..=ticks {
            let place = MobPlace {
                fighting: tick >= fights_from,
                ..place(f32::from(tick) * M_A_TICK)
            };
            trails.record(u64::from(tick) * TICK_MS, std::iter::once(place));
        }
        let now_ms = u64::from(ticks) * TICK_MS;
        let (_, shown, _) = trails.shown(MOB, now_ms, TRIP).expect("shown");
        f32::from(ticks) * M_A_TICK - shown.x
    }

    #[test]
    fn a_client_shows_a_mob_later_in_the_first_second_of_its_fight() {
        const NEVER: u16 = u16::MAX;
        #[allow(clippy::cast_precision_loss, reason = "under a second")]
        let metres = |late_ms: u64| late_ms as f32 / TICK_MS as f32 * M_A_TICK;
        let near = |is: f32, late_ms: u64| {
            let wanted = metres(late_ms);
            assert!((is - wanted).abs() < 1e-3, "{is} m behind, not {wanted}");
        };
        near(behind_m(90, NEVER), STEADY_LATE_MS);
        let started = STEADY_LATE_MS - DRAW_DELAY_MS + FIGHT_START_DELAY_MS;
        near(behind_m(90, 75), started);
        near(behind_m(90, 0), STEADY_LATE_MS);
        assert!(behind_m(90, 50) < metres(started), "the delay falls");
        assert!(behind_m(90, 50) > metres(STEADY_LATE_MS), "it is not over");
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
        assert!(!shown_at(DIES_MS + STEADY_LATE_MS));
        assert!(!shown_at(DIES_MS + TRAIL_MS + TICK_MS));
    }
}
