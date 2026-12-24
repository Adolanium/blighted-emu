// SPDX-License-Identifier: AGPL-3.0-or-later
//! The timeline of the Fire Cannon of a breaking walls vignette
//! ([`NodeLayout::BreakingWallsCannon`]).
//!
//! Observed in every retail use (8 uses of 4 cannons: `canonfire_marked`, `quests-cannon`,
//! `12a_msq_08_destroyrune`, `12a_msq_09_returnregent`, `S8_ledger`), from the card that shows the
//! cannon depleted with its timeline stopped:
//! - 47 to 70 ms: the timeline plays, a state of that member alone;
//! - 30.03 s: the timeline is stopped at its end, again a state of that member alone.
//!
//! The server's timeline thus starts one tick after the harvest ([`TIMELINE_CLOCK_MS`]) and shows
//! one tick after that: the clip `Cannon_Projectile_Damaging` of `gimmick_breakingwallscannon_01`
//! starts at 2.0 s and the timeline is 30 s long. The wall and its teleport volume follow the
//! same clock ([`super::super::stated_solids`]).

use super::*;

/// When the server's timeline of a harvested node starts, from the harvest: one tick.
pub(in crate::world) const TIMELINE_CLOCK_MS: u64 = 33;
/// When its playing state goes out, from the start of the timeline: one tick.
pub(super) const TIMELINE_SHOWN_MS: u64 = 33;
/// How long the cannon's timeline plays.
pub(super) const CANNON_TIMELINE_MS: u64 = 30_000;

/// The cannon timeline's play head at its end, seconds.
#[allow(clippy::cast_precision_loss, reason = "a timeline of seconds")]
pub(super) fn cannon_timeline_end_s() -> f32 {
    CANNON_TIMELINE_MS as f32 / MS_PER_SECOND
}

/// The cannon timeline of one harvest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CannonPlay {
    /// When it starts.
    starts_ms: u64,
    /// The clients know that it plays.
    pub(super) shown: bool,
}

/// What a [`CannonPlay`] does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CannonStep {
    /// The clients get its playing state.
    Show,
    /// It stops at its end.
    End,
}

impl CannonPlay {
    /// The timeline of a harvest `ago_ms` before `now_ms`; `None` when it is over.
    pub(super) fn of_harvest(now_ms: u64, ago_ms: u64) -> Option<Self> {
        let past_ms = ago_ms.saturating_sub(TIMELINE_CLOCK_MS);
        (past_ms < CANNON_TIMELINE_MS).then(|| Self {
            starts_ms: now_ms
                .saturating_add(TIMELINE_CLOCK_MS)
                .saturating_sub(ago_ms),
            shown: false,
        })
    }

    /// The next step due at `now_ms`, oldest first; each comes once, and nothing after the end.
    pub(super) fn step(&mut self, now_ms: u64) -> Option<CannonStep> {
        let due = |after_ms: u64| now_ms >= self.starts_ms.saturating_add(after_ms);
        if !self.shown && due(TIMELINE_SHOWN_MS) {
            self.shown = true;
            return Some(CannonStep::Show);
        }
        due(CANNON_TIMELINE_MS).then_some(CannonStep::End)
    }
}
