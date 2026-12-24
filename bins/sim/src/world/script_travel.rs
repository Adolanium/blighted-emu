// SPDX-License-Identifier: AGPL-3.0-or-later
//! The first runner of a player that comes to this sim without one (a login, a new level or
//! layer). Its making takes 80 to 190 ms, several ticks, so another thread does it while the
//! player's client loads.
//!
//! Observed (live 2026-12-23, server log): the first input record after a login or a change of
//! sim took 190 to 198 ms, and the ticks of the sim stood still for it.

use std::sync::Arc;
use std::thread::{Builder, JoinHandle};

use nw_sim_core::slayer_script::PlayerGear;
use nw_sim_core::slayer_script::runner::PlayerRunner;

use super::script_facts::{BodyClock, LastStep, script_body};
use super::{Player, SimWorld};

const THREAD_NAME: &str = "player-script";

/// A runner another thread makes.
#[derive(Debug)]
pub(super) struct Making(JoinHandle<Option<PlayerRunner>>);

impl Making {
    /// The runner, once it is made; `None` when its making failed.
    pub(super) fn made(self) -> Option<PlayerRunner> {
        self.0.join().ok().flatten()
    }
}

impl SimWorld {
    /// Has the first runner of player `number` made on another thread, unless it brought one. The
    /// first record sets its body and gear.
    pub(super) fn prepare_script(&mut self, number: u64) {
        if !self.combat.scripts.is_built() {
            return;
        }
        let Some(entity) = self.player_by_number(number) else {
            return;
        };
        let Some(mut player) = self
            .world
            .get_mut::<Player>(entity)
            .filter(|player| !player.script.has_runner())
        else {
            return;
        };
        let level = player.level_ground(&self.ground);
        let body = script_body(
            &player.tracked,
            (&*level, self.settings.ocean_level_m),
            BodyClock {
                number: 0,
                time_us: 0,
            },
            LastStep::default(),
        );
        let scripts = Arc::clone(&self.combat.scripts);
        let making = Builder::new().name(THREAD_NAME.to_owned()).spawn(move || {
            let template = scripts.template().ok()?;
            template
                .player(number, &body, &PlayerGear::default())
                .inspect_err(|error| tracing::error!(%error, "player script not made"))
                .ok()
        });
        match making {
            Ok(making) => player.script.wait_for(Making(making)),
            Err(error) => tracing::warn!(%error, "no thread for a player script"),
        }
    }
}
