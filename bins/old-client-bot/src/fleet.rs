// SPDX-License-Identifier: AGPL-3.0-or-later
//! What `swarm`, `hunt` and `gather` share: the fleet runner of the light bot
//! ([`client_bot::fleet`]) and the checks of the old bot's own bundles.

use std::time::Duration;

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub use client_bot::fleet::{
    BOTS_STARTED_MARK, Check, FleetSettings, MAX_BOTS, METRICS_READ, NAME_SUFFIX_LETTERS,
    NO_REFUSED_MOVES, NewBot, NewClient, P99_SHARE, SimTotals, TICKS_FAST, bot_names, error_kinds,
    p99, ratio, started_line, udp_receive_errors,
};
use nw_sim_core::TICKS_PER_SECOND;
use reqwest::Client;
use tokio::sync::watch;

use crate::bot_error::BotError;
use crate::play::send_time_sync;
use crate::rep::RepClient;
use crate::udp::RepOutcome;

#[cfg(test)]
pub(crate) use client_bot::fleet::test_support;

/// Check: every bot got registration status 0.
pub const BOTS_REGISTERED: &str = "every bot registered";
/// Check: no bot was closed by the server.
pub const BOTS_CONNECTED: &str = "no bot was closed";
/// Check: no gap between two own bundles was longer than the limit.
pub const BUNDLES_STEADY: &str = "the bundles never stopped";

/// The logic of one bot of a scenario.
pub trait FleetBot: Send + 'static {
    /// What the bot reports at the end.
    type Report: Send + 'static;

    /// One tick of the REP run, `since` the registration.
    ///
    /// # Errors
    ///
    /// Returns [`BotError`] when a message cannot be sent; the run stops.
    fn tick(
        &mut self,
        client: &mut RepClient,
        outcome: &mut RepOutcome,
        since: Duration,
    ) -> Result<(), BotError>;

    /// The own number once, when the first time sync request is due
    /// ([`crate::view::OwnView::time_sync_due`]); the run sends it after the tick.
    fn time_sync_due(&mut self) -> Option<u64>;

    /// The report of a run that ended.
    fn report(self, outcome: &RepOutcome) -> Self::Report;

    /// The report of a bot that could not run.
    fn failed(error: String) -> Self::Report;
}

/// A [`FleetBot`] on the light bot's runner: its time sync request goes after its tick.
struct Synced<B>(B);

impl<B: FleetBot> client_bot::fleet::FleetBot for Synced<B> {
    type Report = B::Report;
    type Error = BotError;

    fn tick(
        &mut self,
        client: &mut RepClient,
        outcome: &mut RepOutcome,
        since: Duration,
    ) -> Result<(), BotError> {
        self.0.tick(client, outcome, since)?;
        self.0
            .time_sync_due()
            .map_or(Ok(()), |own| send_time_sync(client, own))
    }

    fn report(self, outcome: &RepOutcome) -> B::Report {
        self.0.report(outcome)
    }

    fn failed(error: String) -> B::Report {
        B::failed(error)
    }
}

/// The reports of a run ([`client_bot::fleet::FleetRun`]), with the checks of each scenario.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FleetRun<R>(pub client_bot::fleet::FleetRun<R>);

impl<R> Deref for FleetRun<R> {
    type Target = client_bot::fleet::FleetRun<R>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<R> DerefMut for FleetRun<R> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Runs every bot on the light bot's runner ([`client_bot::fleet::run_fleet`]).
pub async fn run_fleet<B: FleetBot>(
    http: &Client,
    fleet: Arc<FleetSettings>,
    new_client: NewClient,
    new_bot: NewBot<B>,
    stop: watch::Receiver<bool>,
    report: impl FnMut(String),
) -> FleetRun<B::Report> {
    let synced: NewBot<Synced<B>> = Arc::new(move |n| Synced(new_bot(n)));
    FleetRun(client_bot::fleet::run_fleet(http, fleet, new_client, synced, stop, report).await)
}

/// When a bot's own bundles came, from its registration on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BundleClock {
    first: Option<Duration>,
    last: Option<Duration>,
    received: u64,
    max_gap: Duration,
}

impl BundleClock {
    /// No bundle yet.
    pub const fn new() -> Self {
        Self {
            first: None,
            last: None,
            received: 0,
            max_gap: Duration::ZERO,
        }
    }

    /// `count` own bundles arrived `since` the registration.
    pub fn saw(&mut self, count: usize, since: Duration) {
        if count == 0 {
            return;
        }
        if let Some(last) = self.last {
            self.max_gap = self.max_gap.max(since.saturating_sub(last));
        }
        self.first.get_or_insert(since);
        self.last = Some(since);
        self.received += count as u64;
    }

    /// Own bundles received, and those the ticks from the first one to `end` (the end of the
    /// bot's run, after its registration) hold.
    pub fn bundles(&self, end: Duration) -> (u64, u64) {
        let expected = match self.first {
            Some(first) => {
                let ticks = end.saturating_sub(first).as_secs_f64() * TICKS_PER_SECOND as f64;
                // A run is minutes long, so the tick count fits u64.
                ticks.round() as u64 + 1
            }
            None => 0,
        };
        (self.received, expected)
    }

    /// The longest time without an own bundle, also from the last one to `end`.
    pub fn max_gap(&self, end: Duration) -> Duration {
        let tail = self
            .last
            .map_or(Duration::ZERO, |last| end.saturating_sub(last));
        self.max_gap.max(tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(33);

    #[test]
    fn bundles_are_counted_against_the_ticks() {
        let mut clock = BundleClock::new();
        let second = Duration::from_secs(1);
        clock.saw(1, second);
        for tick in 1..TICKS_PER_SECOND {
            clock.saw(1, second + TICK * tick as u32);
        }
        let end = second + TICK * (TICKS_PER_SECOND - 1) as u32;
        assert_eq!(clock.bundles(end), (TICKS_PER_SECOND, TICKS_PER_SECOND));
        assert!(clock.max_gap(end) <= TICK);
        // The bundles stop halfway through the run: they count as lost, and as a gap.
        let later = end + Duration::from_secs(1);
        let (received, expected) = clock.bundles(later);
        assert_eq!(received, TICKS_PER_SECOND);
        assert!(expected >= 2 * TICKS_PER_SECOND - 1);
        assert!(clock.max_gap(later) >= Duration::from_secs(1));
        clock.saw(0, later * 2);
        assert_eq!(
            clock.bundles(later).0,
            TICKS_PER_SECOND,
            "no bundle, no count"
        );
    }
}
