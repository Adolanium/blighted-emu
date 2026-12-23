// SPDX-License-Identifier: AGPL-3.0-or-later
//! The load limit of a sim: while its ticks run late it takes no new players.
//!
//! The gate counts the late ticks of the last [`LoadGateConfig::window_s`]. It closes when more
//! than `close_permille` of them ran late, and opens again only when at most `open_permille` did:
//! the space between the two keeps it from going on and off with each login. A sim without
//! players is always open: with nobody to leave, a closed one could never open again. The hard
//! stop is `max_players`.
//!
//! The director reads the gate from the heartbeat and sends new players elsewhere. A player that
//! walks over a border or comes back from an instance is never refused by it: it is in the world
//! already.

use std::collections::VecDeque;

use nw_sim_core::tick::TICKS_PER_SECOND;
use serde::Deserialize;

/// The length by default of the time the gate looks back: a short hitch closes nothing.
pub const DEFAULT_WINDOW_S: u64 = 10;
/// The late ticks of each thousand by default above which a sim takes no new players: 15 late
/// ticks in ten seconds, which players begin to feel.
pub const DEFAULT_CLOSE_PERMILLE: u32 = 50;
/// The late ticks of each thousand by default at which it takes players again.
pub const DEFAULT_OPEN_PERMILLE: u32 = 10;
/// All ticks, in thousandths.
pub const PERMILLE: u32 = 1_000;
const MS_PER_SECOND: u64 = 1_000;

/// The `[load_gate]` section of the sim settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoadGateConfig {
    /// How far back the gate looks, in seconds.
    pub window_s: u64,
    /// More late ticks of each thousand than this close the sim; 1000 never does.
    pub close_permille: u32,
    /// At most this many late ticks of each thousand open it again.
    pub open_permille: u32,
}

impl Default for LoadGateConfig {
    fn default() -> Self {
        Self {
            window_s: DEFAULT_WINDOW_S,
            close_permille: DEFAULT_CLOSE_PERMILLE,
            open_permille: DEFAULT_OPEN_PERMILLE,
        }
    }
}

impl LoadGateConfig {
    /// Whether the values make a gate: a window, and a lower limit to open than to close.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.window_s > 0
            && self.close_permille <= PERMILLE
            && self.open_permille < self.close_permille
    }
}

/// The ticks of one call of the loop.
#[derive(Debug, Clone, Copy)]
struct Ticks {
    at_ms: u64,
    due: u64,
    late: u64,
}

/// The gate of one sim.
#[derive(Debug)]
pub struct LoadGate {
    config: LoadGateConfig,
    window: VecDeque<Ticks>,
    due: u64,
    late: u64,
    closed: bool,
}

impl LoadGate {
    /// An open gate.
    #[must_use]
    pub const fn new(config: LoadGateConfig) -> Self {
        Self {
            config,
            window: VecDeque::new(),
            due: 0,
            late: 0,
            closed: false,
        }
    }

    /// Notes `due` ticks at `now_ms`, of which `late` ran late, on a sim with `players` players.
    /// Returns whether the gate opened or closed by it.
    pub fn note(&mut self, now_ms: u64, (due, late): (u64, u64), players: usize) -> bool {
        self.window.push_back(Ticks {
            at_ms: now_ms,
            due,
            late,
        });
        self.due += due;
        self.late += late;
        let window_ms = self.config.window_s.saturating_mul(MS_PER_SECOND);
        while let Some(oldest) = self.window.front()
            && now_ms.saturating_sub(oldest.at_ms) >= window_ms
        {
            self.due -= oldest.due;
            self.late -= oldest.late;
            self.window.pop_front();
        }
        let late_permille = self.late_permille();
        let closed = players > 0
            && if self.closed {
                late_permille > self.config.open_permille
            } else {
                late_permille > self.config.close_permille
            };
        std::mem::replace(&mut self.closed, closed) != closed
    }

    /// Whether the sim takes new players.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        !self.closed
    }

    /// The late ticks of each thousand in the window. A sim that just started counts as on time
    /// before its start: one late tick among its first ones is no load.
    #[must_use]
    pub fn late_permille(&self) -> u32 {
        let whole_window = self.config.window_s.saturating_mul(TICKS_PER_SECOND);
        let permille = (self.late * u64::from(PERMILLE))
            .checked_div(self.due.max(whole_window))
            .unwrap_or(0);
        u32::try_from(permille).unwrap_or(PERMILLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK_MS: u64 = 33;
    const TICKS_PER_WINDOW: u64 = DEFAULT_WINDOW_S * MS_PER_SECOND / TICK_MS;

    /// Runs one window of ticks from `from_ms`; each `every`th runs late (0: none).
    fn window(gate: &mut LoadGate, from_ms: u64, every: u64, players: usize) -> u64 {
        for tick in 0..=TICKS_PER_WINDOW {
            let late = every > 0 && tick % every == 0;
            gate.note(from_ms + tick * TICK_MS, (1, u64::from(late)), players);
        }
        from_ms + (TICKS_PER_WINDOW + 1) * TICK_MS
    }

    #[test]
    fn a_late_sim_closes_and_opens_only_when_it_is_well_on_time_again() {
        const ONE_PLAYER: usize = 1;
        let mut gate = LoadGate::new(LoadGateConfig::default());
        let now = window(&mut gate, 0, 0, ONE_PLAYER);
        assert!(gate.is_open());
        // One tick of ten runs late: 100 of a thousand.
        let now = window(&mut gate, now, 10, ONE_PLAYER);
        assert!(!gate.is_open());
        assert!(gate.late_permille() > DEFAULT_CLOSE_PERMILLE);
        // One of thirty: below the limit to close, above the one to open.
        let now = window(&mut gate, now, 30, ONE_PLAYER);
        assert!(!gate.is_open(), "the margin");
        window(&mut gate, now, 0, ONE_PLAYER);
        assert!(gate.is_open());
    }

    #[test]
    fn a_hitch_at_the_start_closes_nothing() {
        let mut gate = LoadGate::new(LoadGateConfig::default());
        assert!(!gate.note(TICK_MS, (3, 2), 1));
        assert!(gate.is_open());
    }

    #[test]
    fn a_sim_without_players_is_open() {
        let mut gate = LoadGate::new(LoadGateConfig::default());
        let now = window(&mut gate, 0, 2, 1);
        assert!(!gate.is_open());
        assert!(gate.note(now, (1, 1), 0), "it opened");
        assert!(gate.is_open());
    }

    #[test]
    fn the_two_limits_need_a_space() {
        assert!(LoadGateConfig::default().is_valid());
        let same = LoadGateConfig {
            open_permille: DEFAULT_CLOSE_PERMILLE,
            ..LoadGateConfig::default()
        };
        assert!(!same.is_valid());
    }
}
