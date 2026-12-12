// SPDX-License-Identifier: AGPL-3.0-or-later
//! The carrier messages of one connection as they were sent: each payload exactly as the carrier
//! delivered it, with its record, time, direction, channel and reliable flag. A client to server
//! payload is the whole framed client message `[CRC BE][length BE][16 session bytes][envelope]`
//! (`nw_reflect::framing`); a server to client payload holds one or more length-prefixed
//! envelopes.
//!
//! The connections are those of [`Decoder`]: one capture context holds a new connection after
//! each client connect request that follows server messages. Connections are numbered from 0 in
//! each context.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use crate::decode::{Decoder, RawRecordOutput};
use crate::index::StreamFailure;
use crate::{CaptureError, LedgerRecord, ledger_records};

/// One connection of a ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId {
    /// The capture context.
    pub context: u64,
    /// The connection number in that context, from 0.
    pub number: u32,
}

/// Between the context and the number of a connection in text: `context:number`.
pub const CONNECTION_SEPARATOR: char = ':';
/// Path parts of capture folders that do not hold retail bytes: the captures of other servers,
/// and the traces of the patched client.
pub const NOT_RETAIL_PARTS: [&str; 2] = ["Not Retail Captures", "client-trace"];

/// Whether `path` may hold retail bytes: it lies in no folder of [`NOT_RETAIL_PARTS`].
pub fn is_retail_capture_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    !NOT_RETAIL_PARTS.iter().any(|part| text.contains(part))
}

impl FromStr for ConnectionId {
    type Err = String;

    /// `context:number`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (context, number) = text
            .split_once(CONNECTION_SEPARATOR)
            .ok_or_else(|| format!("{text}: expected context{CONNECTION_SEPARATOR}number"))?;
        Ok(Self {
            context: context
                .parse()
                .map_err(|error| format!("{context}: {error}"))?,
            number: number
                .parse()
                .map_err(|error| format!("{number}: {error}"))?,
        })
    }
}

/// Where one connection lies in its ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionSpan {
    /// The connection.
    pub id: ConnectionId,
    /// Time of its first record (Unix milliseconds).
    pub first_ms: u64,
    /// Time of its last record.
    pub last_ms: u64,
    /// Its records.
    pub records: u32,
}

/// One carrier message as it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawMessage {
    /// Record number in the ledger.
    pub record: u32,
    /// Unix milliseconds of the record.
    pub time_ms: u64,
    /// [`crate::SERVER_TO_CLIENT`] or [`crate::CLIENT_TO_SERVER`].
    pub direction: u32,
    /// Carrier channel.
    pub channel: u8,
    /// Whether the message came reliable.
    pub reliable: bool,
    /// The payload as the carrier delivered it.
    pub payload: Vec<u8>,
}

/// The messages of one connection, in ledger order, and the streams of it that stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionMessages {
    /// The messages.
    pub messages: Vec<RawMessage>,
    /// The carrier failures that stopped a stream of the connection: later records of that
    /// direction delivered nothing.
    pub failures: Vec<StreamFailure>,
}

/// Follows the connection of each context through a ledger.
#[derive(Debug, Default)]
struct ConnectionWalk {
    decoder: Decoder,
    numbers: BTreeMap<u64, u32>,
}

impl ConnectionWalk {
    /// The connection `record` belongs to and what the carrier delivered of it. A connect
    /// request that starts a new connection belongs to the new one.
    fn step(&mut self, record: &LedgerRecord<'_>) -> (ConnectionId, RawRecordOutput) {
        let output = self.decoder.record_raw(record);
        let number = self.numbers.entry(record.context).or_default();
        if output.new_connection {
            *number += 1;
        }
        let id = ConnectionId {
            context: record.context,
            number: *number,
        };
        (id, output)
    }
}

/// The connections of a ledger, in order of their first record.
///
/// # Errors
///
/// Returns [`CaptureError`] when a record of the ledger is broken.
pub fn connections(ledger: &[u8]) -> Result<Vec<ConnectionSpan>, CaptureError> {
    let mut walk = ConnectionWalk::default();
    let mut spans: Vec<ConnectionSpan> = Vec::new();
    let mut places: BTreeMap<ConnectionId, usize> = BTreeMap::new();
    for record in ledger_records(ledger) {
        let record = record?;
        let (id, _) = walk.step(&record);
        let place = *places.entry(id).or_insert_with(|| {
            spans.push(ConnectionSpan {
                id,
                first_ms: record.time_ms,
                last_ms: record.time_ms,
                records: 0,
            });
            spans.len() - 1
        });
        let span = &mut spans[place];
        span.last_ms = span.last_ms.max(record.time_ms);
        span.records += 1;
    }
    Ok(spans)
}

/// The carrier messages of connection `id`, in ledger order, with the payload of each as it
/// was sent.
///
/// # Errors
///
/// Returns [`CaptureError`] when a record of the ledger is broken.
pub fn connection_messages(
    ledger: &[u8],
    id: ConnectionId,
) -> Result<ConnectionMessages, CaptureError> {
    let mut walk = ConnectionWalk::default();
    let mut out = ConnectionMessages::default();
    for (number, record) in ledger_records(ledger).enumerate() {
        let record = record?;
        let (at, output) = walk.step(&record);
        if at != id {
            continue;
        }
        let number = u32::try_from(number).unwrap_or(u32::MAX);
        if let Some(reason) = output.error {
            out.failures.push(StreamFailure {
                record: number,
                reason,
            });
        }
        out.messages
            .extend(output.messages.into_iter().map(|message| RawMessage {
                record: number,
                time_ms: record.time_ms,
                direction: record.direction,
                channel: message.channel,
                reliable: message.reliable,
                payload: message.payload,
            }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_connection_parses_from_its_text_and_retail_paths_are_told() {
        assert_eq!(
            "7:1".parse::<super::ConnectionId>(),
            Ok(super::ConnectionId {
                context: 7,
                number: 1
            })
        );
        assert!("7".parse::<super::ConnectionId>().is_err());
        assert!(super::is_retail_capture_path(std::path::Path::new(
            "captures/own/x/ledger.bin"
        )));
        assert!(!super::is_retail_capture_path(std::path::Path::new(
            "captures/Not Retail Captures/x/ledger.bin"
        )));
    }

    use nw_reflect::{PING_MSG_TYPE_INDEX, decode_client_message, encode_client_message};

    use super::*;
    use crate::test_support::{
        RELIABLE_START, TEST_CONTEXT, TEST_TIME_MS, ZERO_SESSION, client_datagram,
        connect_request_datagram, envelope, record_at, server_datagram_at,
    };
    use crate::{CLIENT_TO_SERVER, SERVER_TO_CLIENT, parse_ledger};

    const PING_BODY: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
    const STEP_MS: u64 = 10;
    const CLIENT_SEQUENCE: u16 = 10;

    fn ping() -> Vec<u8> {
        envelope(PING_MSG_TYPE_INDEX, PING_BODY.to_vec())
    }

    /// A server message, a client message, a connect request, then a server message of the
    /// second connection.
    fn two_connections() -> Vec<u8> {
        let mut ledger = record_at(
            TEST_TIME_MS,
            SERVER_TO_CLIENT,
            &server_datagram_at(RELIABLE_START, &[ping()]),
        );
        ledger.extend(record_at(
            TEST_TIME_MS + STEP_MS,
            CLIENT_TO_SERVER,
            &client_datagram(CLIENT_SEQUENCE, &[ping()]),
        ));
        ledger.extend(record_at(
            TEST_TIME_MS + 2 * STEP_MS,
            CLIENT_TO_SERVER,
            &connect_request_datagram(),
        ));
        ledger.extend(record_at(
            TEST_TIME_MS + 3 * STEP_MS,
            SERVER_TO_CLIENT,
            &server_datagram_at(nw_carrier::receiver::FIRST_RELIABLE_SEQUENCE, &[ping()]),
        ));
        ledger
    }

    fn first() -> ConnectionId {
        ConnectionId {
            context: TEST_CONTEXT,
            number: 0,
        }
    }

    fn second() -> ConnectionId {
        ConnectionId {
            context: TEST_CONTEXT,
            number: 1,
        }
    }

    #[test]
    fn a_connect_request_after_server_traffic_starts_the_next_connection() {
        let spans = connections(&two_connections()).expect("connections");
        assert_eq!(
            spans,
            vec![
                ConnectionSpan {
                    id: first(),
                    first_ms: TEST_TIME_MS,
                    last_ms: TEST_TIME_MS + STEP_MS,
                    records: 2,
                },
                ConnectionSpan {
                    id: second(),
                    first_ms: TEST_TIME_MS + 2 * STEP_MS,
                    last_ms: TEST_TIME_MS + 3 * STEP_MS,
                    records: 2,
                },
            ]
        );
    }

    #[test]
    fn a_client_payload_is_the_whole_framed_message() {
        let ledger = two_connections();
        let read = connection_messages(&ledger, first()).expect("messages");
        assert!(read.failures.is_empty());
        assert_eq!(read.messages.len(), 2);
        let client = &read.messages[1];
        assert_eq!(
            (client.record, client.direction, client.time_ms),
            (1, CLIENT_TO_SERVER, TEST_TIME_MS + STEP_MS)
        );
        assert_eq!((client.channel, client.reliable), (0, true));
        assert_eq!(
            client.payload,
            encode_client_message(&ZERO_SESSION, &ping()).expect("frame")
        );
        assert_eq!(
            decode_client_message(&client.payload)
                .expect("framing")
                .envelope,
            ping()
        );
    }

    #[test]
    fn the_messages_of_a_connection_are_only_its_own() {
        let ledger = two_connections();
        let read = connection_messages(&ledger, second()).expect("messages");
        assert_eq!(read.messages.len(), 1);
        assert_eq!(read.messages[0].record, 3);
        assert_eq!(read.messages[0].direction, SERVER_TO_CLIENT);
        assert!(
            connection_messages(
                &ledger,
                ConnectionId {
                    context: TEST_CONTEXT + 1,
                    number: 0,
                },
            )
            .expect("messages")
            .messages
            .is_empty()
        );
    }

    #[test]
    fn the_raw_read_delivers_what_the_envelope_read_delivers() {
        let ledger = two_connections();
        let mut decoder = Decoder::new();
        let mut envelopes = 0;
        for record in parse_ledger(&ledger).expect("ledger") {
            envelopes += decoder.record(&record).envelopes.len();
        }
        let raw: usize = [first(), second()]
            .into_iter()
            .map(|id| {
                connection_messages(&ledger, id)
                    .expect("messages")
                    .messages
                    .len()
            })
            .sum();
        assert_eq!(raw, envelopes, "one envelope in each test message");
    }

    #[test]
    fn a_carrier_failure_is_listed_with_its_record() {
        let mut ledger = record_at(TEST_TIME_MS, CLIENT_TO_SERVER, &[0xFF, 0xFF]);
        ledger.extend(record_at(
            TEST_TIME_MS,
            CLIENT_TO_SERVER,
            &client_datagram(CLIENT_SEQUENCE, &[ping()]),
        ));
        let read = connection_messages(&ledger, first()).expect("messages");
        assert_eq!(read.failures.len(), 1);
        assert_eq!(read.failures[0].record, 0);
        assert!(
            read.messages.is_empty(),
            "the stopped stream delivers nothing"
        );
    }

    #[test]
    fn a_broken_ledger_is_an_error() {
        let ledger = two_connections();
        let cut = &ledger[..ledger.len() - 1];
        assert!(connections(cut).is_err());
        assert!(connection_messages(cut, first()).is_err());
    }
}
