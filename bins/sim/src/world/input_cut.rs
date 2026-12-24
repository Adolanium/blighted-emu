// SPDX-License-Identifier: AGPL-3.0-or-later
//! Inputs with many new records, cut into small ones. A record runs the player's whole script,
//! 5 to 23 ms (live 2026-12-23), and a client that waited (a login, a change of sim, a network
//! delay) sends up to 18 at once.

use nw_bus::ConnectionRef;
use nw_messages::client_input::ClientInputMsg;

use super::attack::counter_is_newer;
use super::{Player, SimWorld};

/// The most new records the loop runs in one go: what a client sends in one tick.
const RECORDS_AT_ONCE: usize = 2;

impl SimWorld {
    /// The inputs with the older new records of `input`, oldest first, as its client would have
    /// sent them one by one. They run before `input` itself, which then has at most
    /// [`RECORDS_AT_ONCE`] new ones. None for an input that is small enough.
    pub fn older_inputs(
        &mut self,
        connection: &ConnectionRef,
        input: &ClientInputMsg,
    ) -> Vec<ClientInputMsg> {
        let Some(mut player) = self
            .by_connection
            .get(connection)
            .and_then(|entity| self.world.get_mut::<Player>(*entity))
            .filter(|player| !player.frozen)
        else {
            return Vec::new();
        };
        let last = player.input_counter;
        let new = input
            .records
            .iter()
            .take_while(|record| {
                last.is_none_or(|last| counter_is_newer(record.u16_after_mask, last))
            })
            .count();
        if new <= RECORDS_AT_ONCE {
            return Vec::new();
        }
        if player.input_time.at_ms.is_none() {
            player.first_input_to = input.records.first().map(|record| record.u16_after_mask);
        }
        let records = input.filled_records();
        records[RECORDS_AT_ONCE..new]
            .rchunks(RECORDS_AT_ONCE)
            .map(|older| ClientInputMsg {
                records: older.to_vec(),
                ..input.clone()
            })
            .collect()
    }
}
