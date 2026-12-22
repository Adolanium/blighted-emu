// SPDX-License-Identifier: AGPL-3.0-or-later
//! `!stats`: live numbers of this sim for a game master, as system chat lines (the channel every
//! GM command answers on). Chat lines only add up, so `!stats` prints one block after one second
//! of counting for its rates; `!stats on` or `!stats <seconds>` prints one short line that often,
//! until `!stats off`, the logout or a handoff (the next sim does not know about it).
//!
//! Cost: the server loop hands each tick's times to a fixed ring ([`SimWorld::note_tick`]); the
//! bytes of a connection are counted only while its player watches. The rest is read from the
//! world when a line is due.

use std::time::Duration;

use bevy_ecs::entity::Entity;
use nw_bus::{ConnectionRef, LayerId};
use nw_sim_core::{MobState, TICKS_PER_SECOND};

use super::{Body, Player, SimWorld, TickParts};

const MS_PER_S: u64 = 1_000;
const MICROS_PER_SECOND: f64 = 1_000_000.0;
const MICROS_PER_MS: f64 = 1_000.0;
const PERCENT: f64 = 100.0;
const BITS_PER_BYTE: f64 = 8.0;
/// Ticks kept: one minute.
const KEPT_TICKS: usize = 60 * TICKS_PER_SECOND as usize;
/// Window of the tick rate.
const RATE_WINDOW_MS: u64 = 1_000;
/// Window of the tick times and the short late share.
const SHORT_WINDOW_MS: u64 = 10_000;
/// Window of the long late share.
const LONG_WINDOW_MS: u64 = 60_000;
/// The percentile of the tick time shown.
const TICK_PERCENTILE: usize = 99;
/// The refresh of `!stats on`, seconds (our choice).
const DEFAULT_EVERY_S: u64 = 2;
/// Shortest and longest refresh, seconds (our choice).
const MIN_EVERY_S: u64 = 1;
const MAX_EVERY_S: u64 = 60;
/// A print-once counts this long first, for its rates.
const ONCE_WAIT_MS: u64 = 1_000;
/// Tick parts, in [`TickParts::labelled`] order.
const PARTS: usize = 5;
/// The usage line.
pub(super) const USAGE: &str = "!stats [on|off|<seconds 1-60>]";
/// The answer to `!stats off`.
const STATS_OFF: &str = "Stats off.";
const ON: &str = "on";
const OFF: &str = "off";
/// The commit the sim is built from (`build.rs`).
const COMMIT: &str = env!("SIM_GIT_HASH");

/// The answer to `!stats on`.
fn stats_on(seconds: u64) -> String {
    format!("Stats every {seconds} s until !stats off or you leave this server.")
}

/// What `!stats` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatsCommand {
    /// One full block.
    Once,
    /// One short line every `seconds`.
    Every { seconds: u64 },
    /// No more lines.
    Off,
}

/// The `!stats` command of the words after it.
pub(super) fn read(words: &[&str]) -> Option<StatsCommand> {
    match words {
        [] => Some(StatsCommand::Once),
        [word] if word.eq_ignore_ascii_case(ON) => Some(StatsCommand::Every {
            seconds: DEFAULT_EVERY_S,
        }),
        [word] if word.eq_ignore_ascii_case(OFF) => Some(StatsCommand::Off),
        [word] => word
            .parse::<u64>()
            .ok()
            .filter(|seconds| (MIN_EVERY_S..=MAX_EVERY_S).contains(seconds))
            .map(|seconds| StatsCommand::Every { seconds }),
        _ => None,
    }
}

/// One tick as the server loop timed it.
#[derive(Debug, Clone, Copy, Default)]
struct TickSample {
    at_ms: u64,
    took_us: u32,
    missed: u32,
    parts_us: [u32; PARTS],
}

/// The last [`KEPT_TICKS`] ticks, allocated once.
pub(super) struct TickRing {
    samples: Box<[TickSample]>,
    next: usize,
    len: usize,
}

impl Default for TickRing {
    fn default() -> Self {
        Self {
            samples: vec![TickSample::default(); KEPT_TICKS].into_boxed_slice(),
            next: 0,
            len: 0,
        }
    }
}

/// The tick numbers of one stats line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct TickSummary {
    /// Ticks run in the last second.
    hz: f64,
    /// Tick time over the short window, ms.
    mean_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    /// Ticks run late of all due ticks, percent, over the short and the long window.
    late_short_pct: f64,
    late_long_pct: f64,
    /// Tick time of the short window's wall time, percent.
    busy_pct: f64,
    /// Mean time of each part over the short window, ms.
    parts_ms: [f64; PARTS],
}

#[allow(
    clippy::cast_precision_loss,
    reason = "counts and times of a stats line"
)]
fn as_f64(value: u64) -> f64 {
    value as f64
}

fn percent(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        part * PERCENT / whole
    } else {
        0.0
    }
}

impl TickRing {
    fn push(&mut self, sample: TickSample) {
        let cap = self.samples.len();
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % cap;
        self.len = (self.len + 1).min(cap);
    }

    /// The samples of the last `window_ms` before `now_ms`, newest first.
    fn within(&self, now_ms: u64, window_ms: u64) -> impl Iterator<Item = &TickSample> {
        let cap = self.samples.len();
        (1..=self.len)
            .map(move |back| &self.samples[(self.next + cap - back) % cap])
            .take_while(move |sample| now_ms.saturating_sub(sample.at_ms) < window_ms)
    }

    /// Ticks run late of all due ticks over `window_ms`, percent.
    fn late_pct(&self, now_ms: u64, window_ms: u64) -> f64 {
        let (run, missed) = self
            .within(now_ms, window_ms)
            .fold((0_u64, 0_u64), |(run, missed), sample| {
                (run + 1, missed + u64::from(sample.missed))
            });
        percent(as_f64(missed), as_f64(run + missed))
    }

    fn summary(&self, now_ms: u64) -> TickSummary {
        let mut took: Vec<u32> = Vec::new();
        let mut parts = [0_u64; PARTS];
        for sample in self.within(now_ms, SHORT_WINDOW_MS) {
            took.push(sample.took_us);
            for (sum, part) in parts.iter_mut().zip(sample.parts_us) {
                *sum += u64::from(part);
            }
        }
        let count = took.len();
        let total_us: u64 = took.iter().copied().map(u64::from).sum();
        took.sort_unstable();
        let at = |index: usize| {
            took.get(index)
                .map_or(0.0, |us| f64::from(*us) / MICROS_PER_MS)
        };
        let mean_ms = |sum: u64| {
            if count == 0 {
                0.0
            } else {
                as_f64(sum) / as_f64(count as u64) / MICROS_PER_MS
            }
        };
        let ticks_in_rate_window = self.within(now_ms, RATE_WINDOW_MS).count() as u64;
        TickSummary {
            hz: as_f64(ticks_in_rate_window) * as_f64(MS_PER_S) / as_f64(RATE_WINDOW_MS),
            mean_ms: mean_ms(total_us),
            p99_ms: at((count * TICK_PERCENTILE)
                .div_ceil(PERCENT as usize)
                .saturating_sub(1)),
            max_ms: at(count.saturating_sub(1)),
            late_short_pct: self.late_pct(now_ms, SHORT_WINDOW_MS),
            late_long_pct: self.late_pct(now_ms, LONG_WINDOW_MS),
            busy_pct: percent(as_f64(total_us) / MICROS_PER_MS, as_f64(SHORT_WINDOW_MS)),
            parts_ms: parts.map(mean_ms),
        }
    }
}

/// A game master who asked for stats.
#[derive(Debug, Clone)]
struct Watcher {
    connection: ConnectionRef,
    /// `None`: one block, then gone.
    every_ms: Option<u64>,
    due_ms: u64,
    /// Start of the counting window.
    from_ms: u64,
    sent_bytes: u64,
    received_bytes: u64,
}

/// The `!stats` state of a sim.
#[derive(Default)]
pub(super) struct LiveStats {
    ticks: TickRing,
    watchers: Vec<Watcher>,
}

/// The numbers of one stats answer.
#[derive(Debug, Clone, PartialEq, Default)]
struct StatsView {
    sim: String,
    /// Its layer; `None` for a sim that all layers share.
    layer: Option<LayerId>,
    level: &'static str,
    cell: Option<(u32, u32)>,
    cell_owner: Option<String>,
    gateway: String,
    uptime_ms: u64,
    tick: TickSummary,
    players_here: usize,
    mobs_awake: usize,
    mobs_total: usize,
    ghost_players: usize,
    ghost_mobs: usize,
    view_players: usize,
    view_mobs: usize,
    window_ms: u64,
    sent_bytes: u64,
    received_bytes: u64,
}

/// `3h12m`, `4m05s`, `12s`.
fn uptime(ms: u64) -> String {
    const SECONDS_PER_MINUTE: u64 = 60;
    const SECONDS_PER_HOUR: u64 = 3_600;
    let seconds = ms / MS_PER_S;
    let (hours, minutes, seconds) = (
        seconds / SECONDS_PER_HOUR,
        seconds / SECONDS_PER_MINUTE % SECONDS_PER_MINUTE,
        seconds % SECONDS_PER_MINUTE,
    );
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m{seconds:02}s"),
        _ => format!("{hours}h{minutes:02}m"),
    }
}

/// Bytes over `window_ms` as kbit/s.
fn kbit_s(bytes: u64, window_ms: u64) -> f64 {
    as_f64(bytes) * BITS_PER_BYTE / as_f64(window_ms.max(1))
}

impl StatsView {
    fn place(&self) -> String {
        let cell = match (self.cell, &self.cell_owner) {
            (Some((column, row)), Some(owner)) if *owner == self.sim => {
                format!("{column},{row} (this sim)")
            }
            (Some((column, row)), Some(owner)) => format!("{column},{row} of {owner}"),
            (Some((column, row)), None) => format!("{column},{row} (no owner)"),
            (None, _) => "none".to_owned(),
        };
        let layer = self
            .layer
            .map_or_else(|| "all".to_owned(), |layer| layer.to_string());
        format!(
            "Where: sim {}, layer {layer}, level {}, cell {cell}, gateway {}",
            self.sim, self.level, self.gateway
        )
    }

    /// The block of `!stats`.
    fn full_lines(&self) -> Vec<String> {
        let tick = &self.tick;
        let parts = [
            TickParts::GHOSTS,
            TickParts::MOBS,
            TickParts::GAMEPLAY,
            TickParts::CARDS,
            TickParts::BUNDLES,
        ]
        .iter()
        .zip(tick.parts_ms)
        .map(|(name, ms)| format!("{name} {ms:.2}"))
        .collect::<Vec<_>>()
        .join(", ");
        vec![
            format!("Stats: commit {COMMIT}, sim up {}", uptime(self.uptime_ms)),
            self.place(),
            format!(
                "Tick: {:.1} Hz, mean {:.1} ms, p99 {:.1} ms, max {:.1} ms (10 s); late {:.1}% (10 s), {:.1}% (1 min); tick busy {:.0}%",
                tick.hz,
                tick.mean_ms,
                tick.p99_ms,
                tick.max_ms,
                tick.late_short_pct,
                tick.late_long_pct,
                tick.busy_pct
            ),
            format!("Tick parts, mean ms: {parts}"),
            format!(
                "Load: {} players on this sim; mobs {} awake of {}; ghosts {} players, {} mobs",
                self.players_here,
                self.mobs_awake,
                self.mobs_total,
                self.ghost_players,
                self.ghost_mobs
            ),
            format!(
                "You: in view {} players, {} mobs; to you {:.0} kbit/s, from you {:.0} kbit/s (payload)",
                self.view_players,
                self.view_mobs,
                kbit_s(self.sent_bytes, self.window_ms),
                kbit_s(self.received_bytes, self.window_ms)
            ),
        ]
    }

    /// The line of `!stats on`.
    fn short_line(&self) -> String {
        let tick = &self.tick;
        format!(
            "Stats {:.1} Hz | tick {:.1}/{:.1} ms p99 | late {:.1}% | {} pl, mobs {}/{} | view {} pl {} mobs | you {:.0}/{:.0} kbit/s",
            tick.hz,
            tick.mean_ms,
            tick.p99_ms,
            tick.late_short_pct,
            self.players_here,
            self.mobs_awake,
            self.mobs_total,
            self.view_players,
            self.view_mobs,
            kbit_s(self.sent_bytes, self.window_ms),
            kbit_s(self.received_bytes, self.window_ms)
        )
    }
}

impl SimWorld {
    /// The server loop ran a tick at `now_ms` in `took`, after `missed` ticks it ran late, with
    /// `parts`; the due stats lines are queued.
    pub fn note_tick(&mut self, now_ms: u64, missed: u64, took: Duration, parts: &TickParts) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a tick part time, never negative"
        )]
        let micros = |seconds: f64| (seconds * MICROS_PER_SECOND) as u32;
        self.live_stats.ticks.push(TickSample {
            at_ms: now_ms,
            took_us: u32::try_from(took.as_micros()).unwrap_or(u32::MAX),
            missed: u32::try_from(missed).unwrap_or(u32::MAX),
            parts_us: parts.labelled().map(|(_, seconds)| micros(seconds)),
        });
        if !self.live_stats.watchers.is_empty() {
            self.stats_due(now_ms);
        }
    }

    /// `envelopes` go to `connection` (counted only while its player watches).
    pub fn note_sent(&mut self, connection: &ConnectionRef, envelopes: &[Vec<u8>]) {
        if self.live_stats.watchers.is_empty() {
            return;
        }
        let bytes: usize = envelopes.iter().map(Vec::len).sum();
        for watcher in &mut self.live_stats.watchers {
            if watcher.connection == *connection {
                watcher.sent_bytes += u64::try_from(bytes).unwrap_or(u64::MAX);
            }
        }
    }

    /// `bytes` came from `connection` (counted only while its player watches).
    pub fn note_received(&mut self, connection: &ConnectionRef, bytes: usize) {
        if self.live_stats.watchers.is_empty() {
            return;
        }
        for watcher in &mut self.live_stats.watchers {
            if watcher.connection == *connection {
                watcher.received_bytes += u64::try_from(bytes).unwrap_or(u64::MAX);
            }
        }
    }

    /// `!stats` of the game master `sender`: the answer now; the stats lines come later.
    pub(super) fn stats_command(
        &mut self,
        sender: Entity,
        command: StatsCommand,
        now_ms: u64,
    ) -> Vec<String> {
        let Some(player) = self.world.get::<Player>(sender) else {
            return Vec::new();
        };
        let connection = player.connection.clone();
        let watcher = |every_ms: Option<u64>| Watcher {
            connection: connection.clone(),
            every_ms,
            due_ms: now_ms + every_ms.unwrap_or(ONCE_WAIT_MS),
            from_ms: now_ms,
            sent_bytes: 0,
            received_bytes: 0,
        };
        let watchers = &mut self.live_stats.watchers;
        match command {
            StatsCommand::Off => {
                watchers.retain(|watcher| watcher.connection != connection);
                vec![STATS_OFF.to_owned()]
            }
            StatsCommand::Once => {
                watchers.retain(|watcher| {
                    watcher.connection != connection || watcher.every_ms.is_some()
                });
                watchers.push(watcher(None));
                Vec::new()
            }
            StatsCommand::Every { seconds } => {
                watchers.retain(|watcher| {
                    watcher.connection != connection || watcher.every_ms.is_none()
                });
                watchers.push(watcher(Some(seconds * MS_PER_S)));
                vec![stats_on(seconds)]
            }
        }
    }

    /// Queues the stats lines due at `now_ms`; a watcher who left is dropped.
    fn stats_due(&mut self, now_ms: u64) {
        if !self
            .live_stats
            .watchers
            .iter()
            .any(|watcher| watcher.due_ms <= now_ms)
        {
            return;
        }
        let mut watchers = std::mem::take(&mut self.live_stats.watchers);
        watchers.retain_mut(|watcher| {
            if watcher.due_ms > now_ms {
                return true;
            }
            let Some(view) = self.take_stats_view(watcher, now_ms) else {
                return false;
            };
            let lines = match watcher.every_ms {
                None => view.full_lines(),
                Some(_) => vec![view.short_line()],
            };
            let connection = watcher.connection.clone();
            self.answer_gm_chat(&connection, lines);
            match watcher.every_ms {
                None => false,
                Some(every_ms) => {
                    // The beat stays; a late sim does not stack lines.
                    watcher.due_ms = (watcher.due_ms + every_ms).max(now_ms + 1);
                    true
                }
            }
        });
        self.live_stats.watchers = watchers;
    }

    /// The numbers for `watcher` at `now_ms`, and a new counting window from now; `None` when
    /// its player is not on this sim.
    fn take_stats_view(&self, watcher: &mut Watcher, now_ms: u64) -> Option<StatsView> {
        let entity = *self.by_connection.get(&watcher.connection)?;
        let at = self.world.get::<Body>(entity)?.motion.position();
        let player = self.world.get::<Player>(entity)?;
        let in_view = player.slots.assigned();
        let view_players = self
            .by_connection
            .values()
            .filter_map(|other| self.world.get::<Player>(*other))
            .filter(|other| other.number != player.number && in_view.contains_key(&other.number))
            .count();
        let mut view_mobs = in_view
            .keys()
            .filter(|entity| self.mobs.get(**entity).is_some())
            .count();
        let (mut ghost_players, mut ghost_mobs, mut view_ghosts) = (0, 0, 0);
        for ghost in self.ghosts.values().flat_map(|ghosts| &ghosts.entities) {
            let seen = in_view.contains_key(&ghost.entity);
            if ghost.player.is_some() {
                ghost_players += 1;
                view_ghosts += usize::from(seen);
            } else if ghost.mob.is_some() {
                ghost_mobs += 1;
                view_mobs += usize::from(seen);
            }
        }
        let counts = self.mobs.counts();
        let mobs_total: usize = counts.iter().map(|(_, count)| count).sum();
        let asleep = counts
            .iter()
            .find(|(state, _)| *state == MobState::Asleep)
            .map_or(0, |(_, count)| *count);
        let cells = self.cells.as_ref();
        let view = StatsView {
            sim: self.me.id.to_string(),
            layer: self.settings.layer,
            level: self.settings.level.folder,
            cell: cells
                .and_then(|cells| cells.owners.grid().cell_of(at.x, at.y))
                .map(|cell| (cell.column, cell.row)),
            cell_owner: cells.and_then(|cells| {
                let owner = cells.owners.owner_at(at)?;
                cells
                    .sims
                    .get(usize::from(owner))
                    .map(|slot| slot.id.to_string())
            }),
            gateway: watcher.connection.gateway.to_string(),
            uptime_ms: now_ms,
            tick: self.live_stats.ticks.summary(now_ms),
            players_here: self.players(),
            mobs_awake: mobs_total - asleep,
            mobs_total,
            ghost_players,
            ghost_mobs,
            view_players: view_players + view_ghosts,
            view_mobs,
            window_ms: now_ms.saturating_sub(watcher.from_ms).max(1),
            sent_bytes: watcher.sent_bytes,
            received_bytes: watcher.received_bytes,
        };
        watcher.from_ms = now_ms;
        watcher.sent_bytes = 0;
        watcher.received_bytes = 0;
        Some(view)
    }
}

#[cfg(test)]
mod tests {
    use super::super::gm_chat::tests::{answers, chat};
    use super::*;
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};

    const GM: u64 = 41;
    const PLAYER: u64 = 42;
    const TICK_MS: u64 = 33;
    /// A made-up tick time, ms.
    const TOOK_MS: u64 = 10;

    fn world() -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        let gm = nw_bus::Admit {
            game_master: true,
            ..admit_at(GM, 0.0, true)
        };
        world.admit(&gm, NOW, SERVER_TIME).expect("gm");
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("player");
        world.take_messages();
        world
    }

    /// Ticks of `took_ms` from `from_ms` to `to_ms`, one every [`TICK_MS`].
    fn ticks(world: &mut SimWorld, from_ms: u64, to_ms: u64, took_ms: u64) {
        let parts = TickParts {
            gameplay: as_f64(took_ms) / 2_000.0,
            ..TickParts::default()
        };
        for at in (from_ms..to_ms).step_by(usize::try_from(TICK_MS).expect("tick")) {
            world.note_tick(at, 0, Duration::from_millis(took_ms), &parts);
        }
    }

    fn texts(world: &mut SimWorld, number: u64) -> Vec<String> {
        answers(world, number)
            .into_iter()
            .map(|line| line.body)
            .collect()
    }

    #[test]
    fn stats_reads_once_on_off_and_seconds() {
        assert_eq!(read(&[]), Some(StatsCommand::Once));
        assert_eq!(
            read(&["on"]),
            Some(StatsCommand::Every {
                seconds: DEFAULT_EVERY_S
            })
        );
        assert_eq!(read(&["OFF"]), Some(StatsCommand::Off));
        assert_eq!(read(&["5"]), Some(StatsCommand::Every { seconds: 5 }));
        assert_eq!(read(&["0"]), None);
        assert_eq!(read(&["61"]), None);
        assert_eq!(read(&["on", "2"]), None);
    }

    #[test]
    fn a_player_without_the_rank_gets_no_stats_and_the_line_stays_chat() {
        let mut world = world();
        assert!(chat(&mut world, PLAYER, "!stats").is_none());
        ticks(&mut world, NOW, NOW + 2_000, TOOK_MS);
        assert!(texts(&mut world, PLAYER).is_empty());
    }

    #[test]
    fn stats_prints_one_block_after_a_second_with_the_commit() {
        let mut world = world();
        assert!(chat(&mut world, GM, "!stats").is_some());
        assert!(
            texts(&mut world, GM).is_empty(),
            "nothing before the second"
        );
        ticks(&mut world, NOW, NOW + ONCE_WAIT_MS + TICK_MS, TOOK_MS);
        let lines = texts(&mut world, GM);
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert!(lines[0].starts_with(&format!("Stats: commit {COMMIT}, sim up ")));
        assert!(lines[2].starts_with("Tick: "), "{lines:?}");
        assert!(lines[4].contains("2 players on this sim"), "{lines:?}");
        // Once only.
        ticks(&mut world, NOW + 2_000, NOW + 5_000, TOOK_MS);
        assert!(texts(&mut world, GM).is_empty());
    }

    #[test]
    fn stats_on_refreshes_until_off() {
        let mut world = world();
        chat(&mut world, GM, "!stats 1");
        assert_eq!(texts(&mut world, GM), [stats_on(1)]);
        // One tick past the third second, so the third line is due.
        let third_ms = NOW + 3_000 + TICK_MS;
        ticks(&mut world, NOW, third_ms, TOOK_MS);
        let lines = texts(&mut world, GM);
        assert_eq!(lines.len(), 3, "one line a second: {lines:?}");
        assert!(lines.iter().all(|line| line.starts_with("Stats ")));
        chat(&mut world, GM, "!stats off");
        assert_eq!(texts(&mut world, GM), [STATS_OFF]);
        ticks(&mut world, third_ms, third_ms + 3_000, TOOK_MS);
        assert!(texts(&mut world, GM).is_empty());
    }

    #[test]
    fn the_refresh_stops_when_the_player_leaves() {
        let mut world = world();
        chat(&mut world, GM, "!stats on");
        world.take_messages();
        world.leave(&crate::world::tests::connection(GM));
        ticks(&mut world, NOW, NOW + 5_000, TOOK_MS);
        assert!(world.live_stats.watchers.is_empty());
    }

    #[test]
    fn late_ticks_and_the_tick_times_count_over_their_windows() {
        let mut ring = TickRing::default();
        for step in 0..300_u64 {
            ring.push(TickSample {
                at_ms: step * TICK_MS,
                took_us: u32::try_from(step % 10 + 1).expect("small") * 1_000,
                missed: u32::from(step % 100 == 0),
                parts_us: [0, 0, 1_000, 0, 0],
            });
        }
        let now = 300 * TICK_MS;
        let summary = ring.summary(now);
        assert!((summary.hz - 30.0).abs() < 1.5, "{summary:?}");
        assert!((summary.mean_ms - 5.5).abs() < 0.1, "{summary:?}");
        assert!((summary.max_ms - 10.0).abs() < 1e-9, "{summary:?}");
        assert!((summary.parts_ms[2] - 1.0).abs() < 1e-9, "{summary:?}");
        assert!(summary.late_short_pct > 0.0 && summary.late_short_pct < 2.0);
    }

    #[test]
    fn the_ring_keeps_one_minute() {
        let mut ring = TickRing::default();
        for step in 0..(KEPT_TICKS as u64 * 2) {
            ring.push(TickSample {
                at_ms: step,
                ..TickSample::default()
            });
        }
        assert_eq!(ring.len, KEPT_TICKS);
        assert_eq!(ring.within(u64::MAX / 2, u64::MAX).count(), KEPT_TICKS);
    }

    #[test]
    fn uptime_reads_short() {
        assert_eq!(uptime(12_000), "12s");
        assert_eq!(uptime(245_000), "4m05s");
        assert_eq!(uptime(11_520_000), "3h12m");
    }
}
