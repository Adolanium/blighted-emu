// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the tests on the retail capture ledgers share.

use std::path::PathBuf;

use client_bot::recipe::Proof;
use nw_capture::RawMessage;

/// The environment variable of the captures folder.
const CAPTURES_DIR_ENV: &str = "NW_CAPTURES_DIR";
/// The captures folder when `NW_CAPTURES_DIR` is not set: the main checkout's.
const DEFAULT_CAPTURES_DIR: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../local-data/captures");

/// The retail captures folder.
pub fn captures_dir() -> PathBuf {
    std::env::var_os(CAPTURES_DIR_ENV).map_or_else(|| DEFAULT_CAPTURES_DIR.into(), PathBuf::from)
}

/// Every message of the connection `proof` names, in ledger order.
pub fn proof_messages(proof: &Proof) -> Vec<RawMessage> {
    let bytes = std::fs::read(captures_dir().join(&proof.ledger)).expect("the proof ledger reads");
    let id = proof.connection_id().expect("the proof connection reads");
    nw_capture::connection_messages(&bytes, id)
        .expect("the connection reads")
        .messages
}
