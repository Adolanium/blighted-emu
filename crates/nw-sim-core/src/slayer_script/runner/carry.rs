// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's runner on its way to the next sim: what it holds past the template, as bytes.
//! Both sims build the template from the same table, so its memory is the same on both.
//!
//! Observed (live 2026-12-23 22:10:26, server log and client trace): a taker with a new runner
//! played the mount-up (sequence 2373) for a galloping rider and held its body still, while the
//! client rode on. The client then moved back 3.3 m.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::super::components::set_tables;
use super::super::machine::MachineChanges;
use super::super::player::{HostChanges, PlayerHost, PlayerObjects};
use super::super::value::Address;
use super::{PlayerRunner, RunnerTemplate};
use crate::slayer_script::MachineError;

/// The most bytes of a carried runner. A bus message holds 1 MiB, with the player's items and
/// quests in it.
const MOST_CARRIED_BYTES: usize = 512 * 1024;
/// The most bytes a carried runner unpacks to.
const MOST_UNPACKED_BYTES: usize = 32 * 1024 * 1024;
/// The bytes of the unpacked length before the packed runner.
const LENGTH_BYTES: usize = 4;

#[derive(Serialize, Deserialize)]
struct Carried {
    machine: MachineChanges,
    host: HostChanges,
    objects: PlayerObjects,
    condition_name: Address,
}

fn fault(error: impl std::fmt::Display) -> MachineError {
    MachineError::Carry(error.to_string())
}

impl RunnerTemplate {
    /// `runner`, which this template made, as bytes for the next sim.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Carry`] for a runner too large for a bus message.
    pub fn pack(&self, runner: &PlayerRunner) -> Result<Vec<u8>, MachineError> {
        let bytes = postcard::to_allocvec(&Carried {
            machine: runner.machine.changes(&self.machine),
            host: runner.machine.host.changes(),
            objects: runner.objects,
            condition_name: runner.condition_name,
        })
        .map_err(fault)?;
        let packed = lz4_flex::block::compress_prepend_size(&bytes);
        if packed.len() > MOST_CARRIED_BYTES {
            return Err(fault(format!("{} bytes", packed.len())));
        }
        Ok(packed)
    }

    /// The runner of the player whose main entity is `entity`, as the sim before packed it.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Carry`] for bytes that do not read or that come from another
    /// template.
    pub fn unpack(&self, entity: u64, packed: &[u8]) -> Result<PlayerRunner, MachineError> {
        let length = packed
            .first_chunk::<LENGTH_BYTES>()
            .map(|length| u32::from_le_bytes(*length) as usize)
            .filter(|length| *length <= MOST_UNPACKED_BYTES)
            .ok_or_else(|| fault("no length, or one too large"))?;
        let bytes = lz4_flex::block::decompress(&packed[LENGTH_BYTES..], length).map_err(fault)?;
        let carried: Carried = postcard::from_bytes(&bytes).map_err(fault)?;
        let mut machine = self.machine.clone();
        machine.host = PlayerHost::new(entity, &self.inputs, self.stack_config.clone());
        set_tables(&mut machine.host, Arc::clone(&self.tables));
        if !machine.apply(carried.machine) {
            return Err(fault("it comes from another template"));
        }
        machine.host.apply(carried.host);
        Ok(PlayerRunner {
            machine,
            objects: carried.objects,
            condition_name: carried.condition_name,
        })
    }
}
