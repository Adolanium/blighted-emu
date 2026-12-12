// SPDX-License-Identifier: AGPL-3.0-or-later
//! The light client bot uses no server code (plan hard rule 1): the walk of
//! `nw_rep_client::no_server_code` finds no server package it reaches, by any dependency kind.
//! It reads the game's data from the client's own files only.

use nw_rep_client::no_server_code::assert_reaches_no_server_package;

#[test]
fn the_bot_reaches_no_server_package() {
    assert_reaches_no_server_package(env!("CARGO_PKG_NAME"));
}
