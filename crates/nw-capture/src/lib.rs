// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capture ledgers: records of decrypted carrier datagrams with their time, direction and
//! connection context (carrier captures note), and the class names of message types.
//!
//! The ledgers hold other players' data. Code here reads them; it prints nothing.

pub mod decode;
pub mod index;
pub mod ledger;
pub mod names;
pub mod places;
pub mod raw;
#[cfg(any(test, feature = "test-util"))]
pub mod test_support;

pub use decode::{
    Decoded, Decoder, DeliveredEnvelope, Detail, MemberFailure, MemberRef, RawRecordOutput,
    RecordOutput, describe,
};
pub use index::{
    SessionIndex, StreamFailure, Summary, TRACK_GAP_MS, Track, TrackPoint, TypeStats, message_bytes,
};
pub use ledger::{
    CLIENT_TO_SERVER, CaptureError, LEDGER_MAGIC, LedgerRecord, LedgerRecords, LedgerWriter,
    RECORD_HEADER_LEN, SERVER_TO_CLIENT, is_connect_request, ledger_records, parse_ledger,
};
pub use names::TypeNames;
pub use places::{
    LedgerPlaces, PLACE_GAP_MS, PLACE_SPAN_MS, TypePlace, UNNAMED_TRACK_POINTS, evenly,
    is_open_world_level, place_at, type_places,
};
pub use raw::{
    CONNECTION_SEPARATOR, ConnectionId, ConnectionMessages, ConnectionSpan, NOT_RETAIL_PARTS,
    RawMessage, connection_messages, connections, is_retail_capture_path,
};
