// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where the time of a sim's loop thread goes. The whole loop of a sim (inputs, handoffs, ghosts,
//! hits, admits, the tick, the half tick, saves and the database jobs) runs on one thread, and
//! the tick part histograms (`sim_tick_part_seconds`) show only the world tick. Each loop part
//! adds its busy microseconds to a counter. The loop thread's own CPU time is read once a
//! heartbeat, so the time of the `select!` itself and its timers is the CPU less the parts.
//!
//! Cost: two clock reads and one counter add per timed call; no allocation.

use std::time::{Duration, Instant};

use metrics::Counter;

/// Metric: busy microseconds of the loop thread, by `part`.
pub const METRIC_LOOP_BUSY_MICROS: &str = "sim_loop_busy_microseconds_total";
/// Metric: calls of each loop part, by `part`.
pub const METRIC_LOOP_CALLS: &str = "sim_loop_calls_total";
/// Metric: CPU microseconds of the loop thread (Linux only; absent elsewhere).
pub const METRIC_LOOP_CPU_MICROS: &str = "sim_loop_thread_cpu_microseconds_total";
/// Label of a loop part.
const PART_LABEL: &str = "part";
/// The file of the calling thread's scheduler numbers: CPU ns, run-queue wait ns, slices.
pub const THREAD_SCHEDSTAT: &str = "/proc/thread-self/schedstat";
const NANOS_PER_MICRO: u64 = 1_000;

/// A part of the loop thread's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopPart {
    /// Input batches: their records, client calls and departures.
    Inputs,
    /// Handoff offers, cancels and their answers.
    Handoffs,
    /// Ghost parts of other sims.
    Ghosts,
    /// Hits from other sims.
    Hits,
    /// Admits.
    Admits,
    /// The world tick and what the loop does with its output.
    Tick,
    /// The players' states at the half tick.
    Half,
    /// The save rounds and the ends of saves.
    Saves,
    /// The ends of the database jobs (look-ups, economy, skins, store, clock, companies,
    /// territories) and the instance and queue news.
    Jobs,
    /// Every other branch: admin commands, cell tables, heartbeats, social deliveries, coin
    /// moves, report proofs and snapshots.
    Rest,
}

impl LoopPart {
    /// Every part, in [`Self::index`] order.
    pub const ALL: [Self; 10] = [
        Self::Inputs,
        Self::Handoffs,
        Self::Ghosts,
        Self::Hits,
        Self::Admits,
        Self::Tick,
        Self::Half,
        Self::Saves,
        Self::Jobs,
        Self::Rest,
    ];

    /// The place of the part in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The metric label and trace key of the part.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inputs => "inputs",
            Self::Handoffs => "handoffs",
            Self::Ghosts => "ghosts",
            Self::Hits => "hits",
            Self::Admits => "admits",
            Self::Tick => "tick",
            Self::Half => "half",
            Self::Saves => "saves",
            Self::Jobs => "jobs",
            Self::Rest => "rest",
        }
    }
}

/// Busy microseconds and calls of each loop part, in [`LoopPart::ALL`] order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoopTally {
    /// Busy microseconds by part.
    pub busy_us: [u64; LoopPart::ALL.len()],
    /// Calls by part.
    pub calls: [u32; LoopPart::ALL.len()],
}

impl LoopTally {
    /// The part with the most busy time and that time, us; `None` when no part was busy.
    #[must_use]
    pub fn busiest(&self) -> Option<(LoopPart, u64)> {
        LoopPart::ALL
            .into_iter()
            .zip(self.busy_us)
            .filter(|(_, busy_us)| *busy_us > 0)
            .max_by_key(|(_, busy_us)| *busy_us)
    }
}

/// The counters of the loop thread's parts, made once on the loop thread.
pub struct LoopClock {
    busy: [Counter; LoopPart::ALL.len()],
    calls: [Counter; LoopPart::ALL.len()],
    cpu: Counter,
    since_tick: LoopTally,
}

impl Default for LoopClock {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopClock {
    /// The counters, registered with the installed recorder.
    #[must_use]
    pub fn new() -> Self {
        Self {
            busy: LoopPart::ALL
                .map(|part| metrics::counter!(METRIC_LOOP_BUSY_MICROS, PART_LABEL => part.label())),
            calls: LoopPart::ALL
                .map(|part| metrics::counter!(METRIC_LOOP_CALLS, PART_LABEL => part.label())),
            cpu: metrics::counter!(METRIC_LOOP_CPU_MICROS),
            since_tick: LoopTally::default(),
        }
    }

    /// Adds one call of `elapsed` to `part`.
    pub fn add(&mut self, part: LoopPart, elapsed: Duration) {
        let index = part.index();
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.busy[index].increment(micros);
        self.calls[index].increment(1);
        self.since_tick.busy_us[index] = self.since_tick.busy_us[index].saturating_add(micros);
        self.since_tick.calls[index] = self.since_tick.calls[index].saturating_add(1);
    }

    /// Adds the time since `started` to `part`.
    pub fn since(&mut self, part: LoopPart, started: Instant) {
        self.add(part, started.elapsed());
    }

    /// Runs `work` and adds its time to `part`.
    pub fn time<T>(&mut self, part: LoopPart, work: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let out = work();
        self.since(part, started);
        out
    }

    /// The busy time and calls of each part since the last call, for the late tick trace.
    pub fn take_since_tick(&mut self) -> LoopTally {
        std::mem::take(&mut self.since_tick)
    }

    /// Sets the CPU counter to the calling thread's CPU time; call it from the loop thread.
    pub fn sample_thread_cpu(&self) {
        if let Some(cpu_us) = std::fs::read_to_string(THREAD_SCHEDSTAT)
            .ok()
            .and_then(|text| schedstat(&text))
            .map(|sched| sched.cpu_ns / NANOS_PER_MICRO)
        {
            self.cpu.absolute(cpu_us);
        }
    }
}

/// The CPU and run-queue wait of one thread, nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sched {
    /// Nanoseconds on a CPU.
    pub cpu_ns: u64,
    /// Nanoseconds ready to run but waiting for a CPU.
    pub queued_ns: u64,
}

/// The first two fields of a `schedstat` line; `None` when they do not read.
#[must_use]
pub fn schedstat(text: &str) -> Option<Sched> {
    let mut fields = text.split_whitespace().map(str::parse::<u64>);
    let cpu_ns = fields.next()?.ok()?;
    let queued_ns = fields.next()?.ok()?;
    Some(Sched { cpu_ns, queued_ns })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_part_is_the_one_with_the_most_busy_time() {
        const SLOW_US: u64 = 90_000;
        let mut tally = LoopTally::default();
        assert_eq!(tally.busiest(), None, "no part was busy");
        tally.busy_us[LoopPart::Inputs.index()] = 1_000;
        tally.busy_us[LoopPart::Saves.index()] = SLOW_US;
        assert_eq!(tally.busiest(), Some((LoopPart::Saves, SLOW_US)));
    }

    #[test]
    fn a_schedstat_line_gives_its_cpu_and_wait() {
        assert_eq!(
            schedstat("123456789 2000 31\n"),
            Some(Sched {
                cpu_ns: 123_456_789,
                queued_ns: 2_000
            })
        );
        assert_eq!(schedstat(""), None);
        assert_eq!(schedstat("x 1 2"), None);
        assert_eq!(schedstat("5"), None);
    }

    #[test]
    fn every_part_has_its_own_label_and_place() {
        let mut labels: Vec<&str> = LoopPart::ALL.iter().map(|part| part.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), LoopPart::ALL.len());
        for (place, part) in LoopPart::ALL.iter().enumerate() {
            assert_eq!(part.index(), place);
        }
    }

    #[test]
    fn the_tally_since_a_tick_starts_again_after_it_is_taken() {
        let mut clock = LoopClock::new();
        clock.add(LoopPart::Inputs, Duration::from_micros(40));
        clock.add(LoopPart::Inputs, Duration::from_micros(2));
        clock.add(LoopPart::Saves, Duration::from_micros(7));
        let tally = clock.take_since_tick();
        assert_eq!(tally.busy_us[LoopPart::Inputs.index()], 42);
        assert_eq!(tally.calls[LoopPart::Inputs.index()], 2);
        assert_eq!(tally.busy_us[LoopPart::Saves.index()], 7);
        assert_eq!(clock.take_since_tick(), LoopTally::default());
    }
}
