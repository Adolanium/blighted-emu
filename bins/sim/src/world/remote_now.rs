// SPDX-License-Identifier: AGPL-3.0-or-later
//! The copies of the remote states at the half tick. Retail sent a player's states to the players
//! who see it on a steady 16 ms beat (Observed, 2026-11-18 timing study of 398 ledgers: gaps of
//! 12 to 16 ms in 66 %), and 63 % of them repeated the state number before them (Observed
//! 2026-12-07, 6 ledgers of `04-everfall`, 258,796 states). An outside capture read of the same
//! day: a new state per 30 Hz tick, each sent again about 16 ms later, the same but for its
//! absolute resync parts, whether or not its player sent new input, and no new state at the
//! half tick. The viewer's client sets its delay for another entity from the gaps between its
//! arrivals, and a copy counts as one (`FUN_144873bf0`, `FUN_144872440`, `FUN_144872840`).
//!
//! Ours made a new player state at the half tick when its player's input gave it a new number,
//! and sent nothing for the others. Now only the tick makes a player's new state; half a tick
//! later each viewer gets the copy of every remote player state it got at that tick
//! ([`super::replica::RemotePlan::take_copies`]), and the mobs' copies of their newest states
//! ([`super::mob_copies`]): no new state, card or other entity, and no player or mob work.
//!
//! The player's own state goes again too, byte for byte. Observed (10 retail ledgers, own ALC
//! slot 0, fix plan 2026-12-10 step 1): 49 to 60 own states a second, 22 to 29 new ids; the copy
//! came 14 to 18 ms after the first (p50 16) with the same id, times, place and children (an
//! absolute part only when the first had it), in 162,911 of 162,976 pairs of one ledger. Ours
//! sent the own state 30 times a second. Inferred: only a plain own step is copied; whether
//! retail copies a spawn or a teleport state is Unknown.

use nw_messages::{AlcState, BundleGroup, BundleMember, MemberState, MessageError};

use super::members::{log_mob_group, log_player_state};
use super::{
    Outgoing, Player, SimWorld, Vitals, others_held, positions_only, reliable_bundles,
    replication_outgoing, sequenced_bundles,
};

impl SimWorld {
    /// The copies of the states of the last tick, at the half tick `now_ms`: for each viewer,
    /// its own state of the tick, every remote player state it got at the tick and the mobs'
    /// state copies, in one bundle.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when a state cannot be encoded.
    pub fn states_now(&mut self, now_ms: u64) -> Result<Vec<Outgoing>, MessageError> {
        let mob_copies = self
            .mob_timelines
            .at_half_tick()
            .into_iter()
            .map(|(entity, component, step)| {
                let state = MemberState::Alc(AlcState::mob_step(&step)?);
                Ok((entity, BundleMember { component, state }))
            })
            .collect::<Result<Vec<_>, MessageError>>()?;
        if positions_only() {
            return Ok(Vec::new());
        }
        let replicas = &self.tick_replicas;
        let tick_ms = self.last_now_ms;
        let mut outgoing = Vec::new();
        let mut query = self.world.query::<(&mut Player, &Vitals)>();
        for (mut viewer, vitals) in query.iter_mut(&mut self.world) {
            let copies = viewer.remote_plan.take_copies();
            let own_copy = viewer
                .own_copy
                .take()
                .filter(|(copy_ms, _)| *copy_ms == tick_ms)
                .map(|(_, group)| group);
            if viewer.frozen {
                continue;
            }
            let mut groups: Vec<BundleGroup> = own_copy.into_iter().collect();
            if others_held(vitals.spawned, viewer.others_due_ms, now_ms) {
                outgoing.extend(Self::remote_bundles(&mut viewer, groups)?);
                continue;
            }
            let own = viewer.number;
            for number in copies {
                let (Some(&interest), Some(replica)) =
                    (viewer.slots.assigned().get(&number), replicas.get(&number))
                else {
                    continue;
                };
                let group = replica.copy_group(interest, viewer.remote_plan.sight(number))?;
                log_player_state(own, number, &group);
                groups.push(group);
            }
            for (entity, member) in &mob_copies {
                // A mob without a slot yet gets its card with the tick.
                let Some(&interest) = viewer.slots.assigned().get(entity) else {
                    continue;
                };
                let group = BundleGroup {
                    interest: u64::from(interest),
                    members: vec![member.clone()],
                };
                log_mob_group(*entity, false, &group);
                groups.push(group);
            }
            outgoing.extend(Self::remote_bundles(&mut viewer, groups)?);
        }
        Ok(outgoing)
    }

    /// The bundles of the remote states `groups` for `viewer`, on the replication channel.
    fn remote_bundles(
        viewer: &mut Player,
        groups: Vec<BundleGroup>,
    ) -> Result<Vec<Outgoing>, MessageError> {
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        let envelopes = sequenced_bundles(viewer, groups)?;
        Ok(replication_outgoing(&viewer.connection, reliable_bundles(), envelopes).collect())
    }
}
