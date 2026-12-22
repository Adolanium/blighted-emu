// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's stamina (stamina-wire session note, retail tutorial capture).
//!
//! Only three things take stamina (Observed): a dodge on land (45), a dash in the water (50) and
//! a mob hit on a blocking player (its block stamina). Each starts the regen delay of 1 s: the
//! state's `regen` child counts the seconds left down to 0, then `cur` grows by 33.33 per
//! second to the max. A land dodge starts the delay once more 500 ms after the press (Inferred:
//! the end of the roll), and so does each release of the block key. No regen runs while the
//! block key is held (newchar-retail: `cur` stayed 54.79 from 418195 to 421256 with block held).
//! Raising a block costs nothing (no `cur` drop at the block starts at 410572 and 418156,
//! although `StaminaData` lists `Block` 10). Attacks, sprinting and swimming cost nothing;
//! `max` and `multMax` never change. `multRegen` is the regen multiple of the held effects, and
//! `winded` counts the seconds of an exhaustion down ([`Stamina::tick`]).
//!
//! [`Stamina::tick`] runs once per server tick; [`Stamina::take_change`] gives the children
//! that changed since the last bundle, as retail sends them: `cur` and `regen` at a spend, `regen`
//! alone while the delay runs, `cur` alone while it grows.

use std::time::Duration;

use nw_messages::StaminaState;

/// Full stamina of a player (vitals row `Player`, `StaminaBaseMax`).
pub(super) const MAX_STAMINA: f32 = 100.0;
/// A spend that leaves the stamina at or below this exhausts the player
/// (`playeractions_global.actionlist`, action `Exhausted`: `IfStaminaValue ComparisonValue="0.00"
/// ComparisonValueIsPercentage="true" ComparisonType="LessThanOrEqual"`); it stays exhausted until
/// the stamina is full again (its deactivation `ComparisonValue="1.00"` `Equal`).
const EXHAUSTED_AT_STAMINA: f32 = 0.0;
/// The regen delay after a spend (vitals row `Player`, `StaminaRegenDelay` 1 s).
const REGEN_DELAY_MS: u64 = 1_000;
/// The regen delay that a blocked hit's first message shows: one tick of the delay is gone
/// (retail `regen` 0.9667 in the first message of all 10 blocked hits).
const BLOCKED_DELAY_MS: u64 = 967;
/// Stamina that regen gives per second (retail: 1.111 per 33 ms tick, 1.6665 per 50 ms tick).
const REGEN_PER_SECOND: f32 = 100.0 / 3.0;
/// Milliseconds per second.
const MS_PER_SECOND: f32 = 1_000.0;
/// Stamina that regen gives per second while a script asks for the rate of a block
/// (`m_blockRegenRate` 10, `m_blockRegenRateIsPercentage` off, `slices/player.dynamicslice`;
/// `FUN_14676ccf0` takes it in place of `m_regenRate` 33.33).
const BLOCK_REGEN_PER_SECOND: f32 = 10.0;
/// The regen multiple with no effect that changes it (`multRegen` of the first state).
const PLAIN_REGEN_SCALE: f32 = 1.0;
/// How long `winded` counts down after a spend that exhausts the player. Observed (component 42
/// of 60 open world ledgers): every one of the 100 exhaustions sent `cur` 0 with `winded` 2.0,
/// which then fell by 1/30 a 33 ms tick to 0 (`CATACOMBS6`, 136.121 s to 138.125 s). Inferred:
/// the sum of the vitals row `Player`'s `StaminaFullyDepletedDelay` (1 s) and
/// `StaminaRegenDelayOnEmpty` (1 s).
const WINDED_MS: u64 = 2_000;

/// What a blocked hit does to the guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Guard {
    /// The block holds: stamina is left.
    Held,
    /// The hit took the last stamina: the guard breaks.
    Broken,
}

/// A player's stamina and what of it the client does not know yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Stamina {
    cur: f32,
    /// What is left of the regen delay.
    delay_ms: u64,
    /// When a land dodge starts the delay again.
    restart_at_ms: Option<u64>,
    /// The time of the last tick.
    last_tick_ms: Option<u64>,
    /// The delay ended and regen has not sent its first step yet.
    regen_starting: bool,
    /// The block key is held: no regen.
    block_held: bool,
    /// The script's stops of the regen that run ([`Stamina::script_regen`]).
    regen_stops: i32,
    /// The script's asks for the regen rate of a block ([`Stamina::script_block_rate`]).
    block_rates: i32,
    /// A hit reaction that started while the player blocked holds the regen until then
    /// (`DisableStaminaRegen` of the `Reaction` action, [`Stamina::hold_regen_until`]).
    regen_held_until_ms: Option<u64>,
    /// A spend took the stamina to [`EXHAUSTED_AT_STAMINA`] and it is not full again yet: the
    /// player is exhausted and does not dodge.
    exhausted: bool,
    /// The regen multiple the client has (`multRegen`).
    regen_scale: f32,
    /// What is left of the exhaustion's `winded` countdown.
    winded_ms: u64,
    /// The children that changed since the last [`Stamina::take_change`].
    change: StaminaState,
}

impl Default for Stamina {
    fn default() -> Self {
        Self {
            cur: MAX_STAMINA,
            delay_ms: 0,
            restart_at_ms: None,
            last_tick_ms: None,
            regen_starting: false,
            block_held: false,
            regen_stops: 0,
            block_rates: 0,
            regen_held_until_ms: None,
            exhausted: false,
            regen_scale: PLAIN_REGEN_SCALE,
            winded_ms: 0,
            change: StaminaState::default(),
        }
    }
}

impl Stamina {
    /// The stamina a saved player had, from 0 to the max (a login); the client gets it with
    /// the next change.
    pub(super) fn restored(cur: f32) -> Self {
        let cur = cur.clamp(0.0, MAX_STAMINA);
        Self {
            cur,
            change: StaminaState {
                cur: Some(cur),
                ..StaminaState::default()
            },
            ..Self::default()
        }
    }

    /// The stamina now.
    pub(super) const fn current(&self) -> f32 {
        self.cur
    }

    /// The stamina now in whole segments, as the players who see this one get it (slot-0 child
    /// 44, [`nw_messages::stamina_segments`]).
    pub(super) fn segments(&self) -> u8 {
        nw_messages::stamina_segments(self.cur, MAX_STAMINA)
    }

    /// The stamina now as a share of the max.
    pub(super) fn share(&self) -> f64 {
        f64::from(self.cur / MAX_STAMINA)
    }

    /// A mob hit on the blocking player takes `loss`, at most all the stamina; the hit that
    /// takes the last of it breaks the guard (newchar-retail 422387: `cur` 24.265 to 0).
    pub(super) fn blocked_hit(&mut self, loss: f32) -> Guard {
        let broken = loss >= self.cur;
        self.spend(loss.min(self.cur), BLOCKED_DELAY_MS);
        if broken { Guard::Broken } else { Guard::Held }
    }

    /// A step of the script pays `cost`, at most all the stamina; with no stamina left it pays
    /// nothing (`FUN_1468a2660`, `FUN_14694b160`).
    pub(super) fn pay(&mut self, cost: f32) {
        if self.cur > 0.0 {
            self.spend(cost.min(self.cur), REGEN_DELAY_MS);
        }
    }

    /// A step of the script stops the regen or lets it run again. The client counts the stops
    /// (`FUN_14692bf70`: +1 and -1). The end of the last one starts the delay again: Inferred
    /// from the second start of a dodge's delay and from the start at the end of a block.
    pub(super) fn script_regen(&mut self, runs: bool) {
        let stopped = self.regen_stops > 0;
        self.regen_stops += if runs { -1 } else { 1 };
        if stopped && self.regen_stops <= 0 {
            self.block_released();
        }
    }

    /// The script asks for the regen rate of a block, or no longer. The client counts the asks
    /// (`0x14692def0`: +1 and -1).
    pub(super) const fn script_block_rate(&mut self, on: bool) {
        self.block_rates += if on { 1 } else { -1 };
    }

    /// The script that stopped the regen is gone, and its stops and its asks for the rate of a
    /// block with it: the delay starts again.
    pub(super) fn drop_script_stops(&mut self) {
        self.block_rates = 0;
        if std::mem::take(&mut self.regen_stops) > 0 {
            self.block_released();
        }
    }

    /// A step of the script sets the seconds until the stamina comes back.
    pub(super) fn script_delay(&mut self, delay: Duration) {
        self.delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
        self.regen_starting = self.delay_ms == 0;
        self.change.regen = Some(seconds(self.delay_ms));
    }

    /// A used consumable gives `amount` (its status effect's `Stamina`), at most to the max.
    pub(super) fn gain(&mut self, amount: f32) {
        let gained = (self.cur + amount).min(MAX_STAMINA);
        if gained > self.cur {
            self.cur = gained;
            self.change.cur = Some(self.cur);
            self.note_full();
        }
    }

    /// A full stamina ends the exhaustion.
    fn note_full(&mut self) {
        if self.cur >= MAX_STAMINA {
            self.exhausted = false;
        }
    }

    /// No regen until `until_ms` (`playeractions_reaction.actionlist`: the `Reaction` action of
    /// a player with the `Blocking` tag, `BlockingReaction`, disables the stamina regen on its
    /// start and enables it on its end); a later hold replaces it.
    pub(super) fn hold_regen_until(&mut self, until_ms: u64) {
        self.regen_held_until_ms = Some(until_ms);
    }

    /// The player let go of the block key: the regen delay starts again.
    pub(super) fn block_released(&mut self) {
        self.delay_ms = REGEN_DELAY_MS;
        self.regen_starting = false;
        self.change.regen = Some(seconds(self.delay_ms));
    }

    fn spend(&mut self, amount: f32, delay_ms: u64) {
        self.cur -= amount;
        if self.cur <= EXHAUSTED_AT_STAMINA {
            self.exhausted = true;
            self.winded_ms = WINDED_MS;
            self.change.winded = Some(seconds(self.winded_ms));
        }
        self.delay_ms = delay_ms;
        self.regen_starting = false;
        self.change.cur = Some(self.cur);
        self.change.regen = Some(seconds(self.delay_ms));
    }

    /// One server tick at `now_ms`: the second start of a dodge's delay, the delay counting down,
    /// or regen at `regen_scale` times the plain rate (the held effects' `StaminaRate`). A new
    /// `regen_scale` goes to the client as `multRegen`. Retail (ledger `98_m_01_combatprowess`,
    /// component 42): `multRegen` 1.2 in 23 states and 1.0 in 20; client data: the effect
    /// `Attack_Regen_Bonus` holds `StaminaRate` 0.2.
    pub(super) fn tick(&mut self, now_ms: u64, regen_scale: f32) {
        if (regen_scale - self.regen_scale).abs() > f32::EPSILON {
            self.regen_scale = regen_scale;
            self.change.mult_regen = Some(regen_scale);
        }
        let elapsed_ms = self
            .last_tick_ms
            .map_or(0, |last| now_ms.saturating_sub(last));
        self.last_tick_ms = Some(now_ms);
        if self.winded_ms > 0 && elapsed_ms > 0 {
            self.winded_ms = self.winded_ms.saturating_sub(elapsed_ms);
            self.change.winded = Some(seconds(self.winded_ms));
        }
        if self.restart_at_ms.is_some_and(|at| now_ms >= at) {
            self.restart_at_ms = None;
            self.block_released();
            return;
        }
        if self.delay_ms > 0 {
            self.delay_ms = self.delay_ms.saturating_sub(elapsed_ms);
            self.regen_starting = self.delay_ms == 0;
            self.change.regen = Some(seconds(self.delay_ms));
            return;
        }
        if self
            .regen_held_until_ms
            .is_some_and(|until_ms| now_ms < until_ms)
        {
            return;
        }
        self.regen_held_until_ms = None;
        if self.cur < MAX_STAMINA && !self.block_held && self.regen_stops <= 0 {
            let per_second = if self.block_rates > 0 {
                BLOCK_REGEN_PER_SECOND
            } else {
                REGEN_PER_SECOND
            };
            #[allow(clippy::cast_precision_loss, reason = "a tick is a few ms")]
            let step = per_second * regen_scale * elapsed_ms as f32 / MS_PER_SECOND;
            self.cur = (self.cur + step).min(MAX_STAMINA);
            self.change.cur = Some(self.cur);
            self.note_full();
            // Retail sends `regen` 0 once more with the first step.
            if std::mem::take(&mut self.regen_starting) {
                self.change.regen = Some(0.0);
            }
        }
    }

    /// The children that changed since the last call; `None` when nothing changed.
    pub(super) fn take_change(&mut self) -> Option<StaminaState> {
        let change = std::mem::take(&mut self.change);
        (change != StaminaState::default()).then_some(change)
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "the delay is at most a few seconds"
)]
fn seconds(ms: u64) -> f32 {
    ms as f32 / MS_PER_SECOND
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 10_000;
    const TICK: u64 = 33;
    const PLAIN_REGEN: f32 = 1.0;
    const CLOSE: f32 = 0.01;

    fn change(cur: Option<f32>, regen: Option<f32>) -> Option<StaminaState> {
        Some(StaminaState {
            cur,
            regen,
            ..StaminaState::default()
        })
    }

    /// Ticks from `from` until `to`, one per [`TICK`], and gives the time after the last.
    fn run(stamina: &mut Stamina, from: u64, to: u64) -> u64 {
        let mut now = from;
        while now < to {
            stamina.tick(now, PLAIN_REGEN);
            stamina.take_change();
            now += TICK;
        }
        now
    }

    #[test]
    fn a_held_regen_waits_until_its_end_then_grows() {
        const HOLD_MS: u64 = 500;
        let mut stamina = Stamina::default();
        stamina.blocked_hit(40.0);
        let after_delay = run(&mut stamina, NOW, NOW + REGEN_DELAY_MS + TICK);
        stamina.hold_regen_until(after_delay + HOLD_MS);
        let before = stamina.current();
        let held_until = run(&mut stamina, after_delay, after_delay + HOLD_MS);
        let held = stamina.current();
        assert!(
            (held - before).abs() < CLOSE,
            "no regen while held: {before} to {held}"
        );
        run(&mut stamina, held_until, held_until + 10 * TICK);
        assert!(stamina.current() > held, "it grows again after the hold");
    }

    /// Two stops need two ends; the last end starts the delay again.
    #[test]
    fn the_script_s_stops_of_the_regen_count() {
        const COST: f32 = 40.0;
        let mut stamina = Stamina::default();
        stamina.script_regen(false);
        stamina.script_regen(false);
        stamina.pay(COST);
        let now = run(&mut stamina, NOW, NOW + 2 * REGEN_DELAY_MS);
        assert_eq!(stamina.current(), MAX_STAMINA - COST);
        stamina.script_regen(true);
        let now = run(&mut stamina, now, now + 2 * REGEN_DELAY_MS);
        assert_eq!(stamina.current(), MAX_STAMINA - COST, "one stop is left");
        stamina.script_regen(true);
        assert_eq!(stamina.take_change(), change(None, Some(1.0)));
        let now = run(&mut stamina, now, now + REGEN_DELAY_MS);
        assert_eq!(stamina.current(), MAX_STAMINA - COST, "the delay");
        run(&mut stamina, now, now + REGEN_DELAY_MS);
        assert!(stamina.current() > MAX_STAMINA - COST);
    }

    /// The regen runs at the rate of a block while the script asks for it.
    #[test]
    fn the_script_asks_for_the_regen_rate_of_a_block() {
        const COST: f32 = 80.0;
        let gained = |asks: bool| {
            let mut stamina = Stamina::default();
            stamina.pay(COST);
            stamina.script_block_rate(true);
            stamina.script_block_rate(asks);
            if !asks {
                assert_eq!(stamina.block_rates, 0);
            }
            run(&mut stamina, NOW, NOW + 2 * REGEN_DELAY_MS);
            stamina.current() - (MAX_STAMINA - COST)
        };
        let (plain, blocking) = (gained(false), gained(true));
        assert!(plain > 0.0);
        let expected = plain * BLOCK_REGEN_PER_SECOND / REGEN_PER_SECOND;
        assert!((blocking - expected).abs() < CLOSE, "{blocking} of {plain}");
    }

    /// Retail (`CATACOMBS6`, component 42, 136.121 s): the exhausting spend sends `cur` 0 and
    /// `winded` 2.0, then `winded` falls each tick to 0 and stops.
    #[test]
    fn an_exhausting_spend_sends_winded_and_counts_it_down() {
        let mut stamina = Stamina::default();
        stamina.blocked_hit(MAX_STAMINA);
        let first = stamina.take_change().expect("the spend");
        assert_eq!(
            (first.cur, first.winded),
            (Some(0.0), Some(seconds(WINDED_MS)))
        );
        stamina.tick(NOW, PLAIN_REGEN);
        stamina.take_change();
        stamina.tick(NOW + TICK, PLAIN_REGEN);
        let winded = stamina.take_change().and_then(|change| change.winded);
        assert!(
            winded.is_some_and(|winded| (winded - seconds(WINDED_MS - TICK)).abs() < CLOSE),
            "{winded:?}"
        );
        let end = run(&mut stamina, NOW + 2 * TICK, NOW + WINDED_MS);
        stamina.tick(end, PLAIN_REGEN);
        assert_eq!(
            stamina.take_change().and_then(|change| change.winded),
            Some(0.0),
            "it ends at 0"
        );
        stamina.tick(end + TICK, PLAIN_REGEN);
        assert_eq!(stamina.take_change().and_then(|change| change.winded), None);
        let mut held = Stamina::default();
        held.blocked_hit(MAX_STAMINA / 2.0);
        assert_eq!(
            held.take_change().and_then(|change| change.winded),
            None,
            "not exhausted"
        );
    }

    #[test]
    fn a_new_regen_multiple_goes_to_the_client_once() {
        /// `Attack_Regen_Bonus` (`StaminaRate` 0.2) held.
        const BONUS_SCALE: f32 = 1.2;
        let mut stamina = Stamina::default();
        stamina.tick(NOW, PLAIN_REGEN);
        assert_eq!(
            stamina.take_change(),
            None,
            "the plain multiple is the first state's"
        );
        stamina.tick(NOW + TICK, BONUS_SCALE);
        assert_eq!(
            stamina.take_change(),
            Some(StaminaState {
                mult_regen: Some(BONUS_SCALE),
                ..StaminaState::default()
            })
        );
        stamina.tick(NOW + 2 * TICK, BONUS_SCALE);
        assert_eq!(stamina.take_change(), None, "sent once");
        stamina.tick(NOW + 3 * TICK, PLAIN_REGEN);
        assert_eq!(
            stamina.take_change().and_then(|change| change.mult_regen),
            Some(PLAIN_REGEN),
            "the bonus ends"
        );
    }

    #[test]
    fn a_blocked_hit_takes_its_loss_and_a_release_starts_the_delay() {
        let mut stamina = Stamina::default();
        stamina.tick(NOW, PLAIN_REGEN);
        assert_eq!(stamina.blocked_hit(25.55), Guard::Held);
        let hit = stamina.take_change().expect("hit");
        assert!((hit.cur.expect("cur") - 74.45).abs() < CLOSE, "retail");
        assert_eq!(hit.regen, Some(0.967), "retail");
        assert_eq!(
            stamina.blocked_hit(1_000.0),
            Guard::Broken,
            "the last stamina"
        );
        assert_eq!(stamina.current(), 0.0, "never below 0");
        stamina.take_change();
        stamina.block_released();
        assert_eq!(
            stamina.take_change(),
            change(None, Some(1.0)),
            "retail 01 08 3f800000"
        );
    }
}
