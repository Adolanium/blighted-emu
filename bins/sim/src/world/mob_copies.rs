// SPDX-License-Identifier: AGPL-3.0-or-later
//! The copies of each mob state. Retail runs a mob at 30 Hz (a new state steps the mob's clock by
//! 33 ms, or by 333 ms for an idle mob) and sends each state again on the next beats of its
//! 16 ms send: a moving mob's state twice (its tick and the half tick; the next tick has a new
//! one), an idle mob's 3 to 5 times, median 4, 32 to 64 ms from the first to the last copy, nearly
//! all with the same bytes (Observed 2026-12-07: 330,682 mob arrivals of 6 ledgers of
//! `01-starting-zone` and `04-everfall`, about 70 % copies; findings
//! `2026-12-07-input-clock-check.md`, section 4). The client's delay for a remote entity follows
//! the gaps between its arrivals, and a copy counts as an arrival (`FUN_144872440`,
//! `FUN_144872840`).
//!
//! A mob's new state goes with its tick ([`super::members::mob_group`]); the next
//! [`MOB_STATE_COPIES`] beats (half tick, tick, half tick) send it again, unless a newer state
//! came first.

use nw_messages::MobStep;

/// The sends of a mob state after its first: retail's median of 4 sends in all.
pub(super) const MOB_STATE_COPIES: u8 = 3;

/// The newest state of one mob and the copies of it still to send.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MobCopy {
    /// The component of the mob's `ALCReplicatedState`.
    component: u64,
    /// The state, as its tick sent it.
    step: MobStep,
    /// The copies still to send.
    left: u8,
}

/// The newest state of a mob, while it has copies to send.
#[derive(Debug, Clone, Default)]
pub(super) struct MobCopies(Option<MobCopy>);

impl MobCopies {
    /// At a tick: keeps the mob's new state `step` (ALC component `component`), which goes with
    /// the tick, and gives no copy; with no new state, gives the copy of this beat.
    pub(super) fn at_tick(&mut self, component: u64, step: Option<MobStep>) -> Option<MobStep> {
        match step {
            Some(step) => {
                self.0 = Some(MobCopy {
                    component,
                    step,
                    left: MOB_STATE_COPIES,
                });
                None
            }
            None => self.take().map(|(_, step)| step),
        }
    }

    /// The copy of this beat, as (ALC component, state); the last one forgets the state.
    pub(super) fn take(&mut self) -> Option<(u64, MobStep)> {
        let copy = self.0.as_mut()?;
        copy.left -= 1;
        let sent = (copy.component, copy.step);
        if copy.left == 0 {
            self.0 = None;
        }
        Some(sent)
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::AlcStamp;

    use super::*;

    const COMPONENT: u64 = 5;

    fn step(id: u16) -> MobStep {
        MobStep {
            stamp: AlcStamp {
                id,
                anchor_us: 0,
                offset_ms: 0,
            },
            anchored: false,
            position: None,
            facing: None,
            scope: None,
            awake: false,
            fighting: None,
            stamina_segments: None,
        }
    }

    /// An idle mob (a new state per 333 ms, ten ticks): its state goes with its tick and on the
    /// next three beats, four sends in all, as retail's median.
    #[test]
    fn an_idle_mob_state_goes_four_times_on_the_beats_after_its_tick() {
        let mut copies = MobCopies::default();
        assert_eq!(copies.at_tick(COMPONENT, Some(step(2))), None);
        assert_eq!(copies.take(), Some((COMPONENT, step(2))));
        assert_eq!(copies.at_tick(COMPONENT, None), Some(step(2)));
        assert_eq!(copies.take(), Some((COMPONENT, step(2))));
        assert_eq!(copies.at_tick(COMPONENT, None), None);
        assert_eq!(copies.take(), None);
    }

    /// A moving mob (a new state each tick): each state goes twice, at its tick and at the half
    /// tick, as retail's.
    #[test]
    fn a_moving_mob_state_goes_twice() {
        let mut copies = MobCopies::default();
        for id in 2..6 {
            assert_eq!(copies.at_tick(COMPONENT, Some(step(id))), None);
            assert_eq!(copies.take(), Some((COMPONENT, step(id))));
        }
    }
}
