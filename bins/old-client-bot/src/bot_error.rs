// SPDX-License-Identifier: AGPL-3.0-or-later
//! The failure of a test-client bot's step: the wire ([`RepError`] of `nw-rep-client`, which
//! knows no game message), a game message that cannot be built, or a route that cannot be
//! walked.

use thiserror::Error;

use crate::rep::RepError;
use crate::route::RouteError;

/// Why a bot's step failed; the run stops.
#[derive(Debug, Error)]
pub enum BotError {
    /// The client side of the connection failed.
    #[error(transparent)]
    Rep(#[from] RepError),
    /// A game message body cannot be built.
    #[error(transparent)]
    Message(#[from] nw_messages::MessageError),
    /// The route of a walking client cannot be walked.
    #[error(transparent)]
    Route(#[from] RouteError),
    /// The character has no bag (it was made with no archetype pick): the setup's gear, weapon
    /// and tools never reach it, and it cannot fight or gather.
    #[error(
        "the character has no bag (it was made with no archetype pick): the setup gives it no \
         gear, weapon or tools; play with a new account made with `--account <name> --backstory \
         Archetype_Soldier`"
    )]
    NoBag,
}
