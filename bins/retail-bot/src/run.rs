// SPDX-License-Identifier: AGPL-3.0-or-later
//! One run of a retail window, without its connection: the retail side read from its ledger, the
//! script made from it, and the report of the bot's ledger when the run ended. The tool's `run`
//! plays it on a server over the network; an offline run plays it on a world in the same
//! process. Both read and judge here, so both judge alike.

use std::path::{Path, PathBuf};

use nw_capture::{
    CONNECTION_SEPARATOR, CaptureError, ConnectionId, ConnectionSpan, connection_messages,
    connections, is_retail_capture_path,
};
use nw_rep_client::own_state::{OwnState, own_states};

use crate::judge::{Side, Window, judge, weapon_difference};
use crate::report::{Judged, SideSource, render_run};
use crate::send::{Player, SETTLE_MS, Script, ScriptError};
use crate::setup::{StartReader, damage_difference, damage_taken};

/// Why reading or judging a run failed.
#[derive(Debug, thiserror::Error)]
pub enum RunFileError {
    /// A file cannot be read or written.
    #[error("{path}: {source}")]
    File {
        /// The file.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// A ledger does not read.
    #[error("{path}: {source}")]
    Ledger {
        /// The ledger.
        path: PathBuf,
        /// Cause.
        source: CaptureError,
    },
    /// A retail ledger path names a folder that holds no retail bytes.
    #[error("{0}: not a retail capture")]
    NotRetail(PathBuf),
    /// The ledger has no such connection, or more than one when none was named.
    #[error("{path}: choose a connection of: {connections}")]
    Connection {
        /// The ledger.
        path: PathBuf,
        /// Its connections.
        connections: String,
    },
    /// The window cannot be played.
    #[error(transparent)]
    Script(#[from] ScriptError),
}

/// One connection of a retail ledger.
pub struct RetailConnection {
    /// The ledger.
    pub path: PathBuf,
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// The connection.
    pub span: ConnectionSpan,
}

impl RetailConnection {
    /// Connection `connection` of the retail ledger at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`RunFileError`] when the ledger is not retail, does not read or has no such
    /// connection.
    pub fn open(path: &Path, connection: ConnectionId) -> Result<Self, RunFileError> {
        let bytes = read_retail(path)?;
        let span = pick(path, &bytes, Some(connection))?;
        Ok(Self {
            path: path.to_path_buf(),
            bytes,
            span,
        })
    }

    /// The script of `window` of this connection; `slots` stands in for the slot lists the
    /// ledger did not send ([`StartReader::with_slots_of`]).
    ///
    /// # Errors
    ///
    /// Returns [`RunFileError`] when the connection does not read or the window cannot be
    /// played.
    pub fn script(
        &self,
        window: Window,
        slots: Option<&StartReader>,
    ) -> Result<Script, RunFileError> {
        let retail = connection_messages(&self.bytes, self.span.id)
            .map_err(|source| ledger_error(&self.path, source))?;
        Ok(Script::of(
            &retail.messages,
            window,
            &own_states(&retail.messages).states,
            slots,
        )?)
    }
}

/// The start at its end of another ledger of the same character, whose last whole slot lists
/// and visible items stand in for the ones the retail ledger did not send
/// ([`StartReader::with_slots_of`]); its connection `connection`, or its only one.
///
/// # Errors
///
/// Returns [`RunFileError`] when the ledger is not retail, does not read or has no such
/// connection.
pub fn slots_of(
    path: &Path,
    connection: Option<ConnectionId>,
) -> Result<StartReader, RunFileError> {
    let ledger = read_retail(path)?;
    let span = pick(path, &ledger, connection)?;
    let read =
        connection_messages(&ledger, span.id).map_err(|source| ledger_error(path, source))?;
    Ok(StartReader::read(&read.messages, u64::MAX))
}

/// The report of a run of `player` on `retail`, judged on the bot's ledger at `bot_path`;
/// `stopped` is why the connection stopped, when it failed.
///
/// # Errors
///
/// Returns [`RunFileError`] when a ledger does not read.
pub fn run_report(
    retail: &RetailConnection,
    player: Player,
    bot_path: &Path,
    stopped: Option<String>,
) -> Result<String, RunFileError> {
    let windows = player
        .notes()
        .zero_ms
        .map(|zero_ms| player.script().judged_windows(zero_ms));
    let finished = player.finished();
    let phase = player.phase_name();
    let mut notes = player.into_notes();
    if !finished {
        notes
            .notes
            .push(format!("the run ended in the {phase} phase"));
    }
    if let Some(error) = stopped {
        notes.notes.push(format!("the run stopped: {error}"));
    }
    Ok(match windows {
        Some((retail_window, bot_window)) => {
            let bot_bytes = read(bot_path)?;
            let bot_span = pick(bot_path, &bot_bytes, None)?;
            let retail_side =
                SideData::read(&retail.path, &retail.bytes, retail.span.id, retail_window)?;
            let ours = SideData::read(bot_path, &bot_bytes, bot_span.id, bot_window)?;
            notes
                .start_differs
                .extend(damage_difference(retail_side.damage, ours.damage));
            notes
                .start_differs
                .extend(weapon_difference(retail_side.side(), ours.side()));
            let judgement = judge(retail_side.side(), ours.side());
            render_run(
                &notes,
                Some(Judged {
                    retail: &retail_side.source,
                    ours: &ours.source,
                    judgement: &judgement,
                }),
            )
        }
        None => render_run(&notes, None),
    })
}

/// One side of a judge run: its own states and where they came from.
pub struct SideData {
    states: Vec<OwnState>,
    /// Where the states came from.
    pub source: SideSource,
    /// The damage messages from the settle to the window end ([`damage_taken`]).
    pub damage: usize,
}

impl SideData {
    /// The own states of connection `id` of `ledger` (read from `path`) in `window`.
    ///
    /// # Errors
    ///
    /// Returns [`RunFileError`] when the connection does not read.
    pub fn read(
        path: &Path,
        ledger: &[u8],
        id: ConnectionId,
        window: Window,
    ) -> Result<Self, RunFileError> {
        let read = connection_messages(ledger, id).map_err(|source| ledger_error(path, source))?;
        let own = own_states(&read.messages);
        let damage = damage_taken(
            &read.messages,
            window.from_ms.saturating_sub(SETTLE_MS),
            window.to_ms,
        );
        Ok(Self {
            damage,
            states: own.states,
            source: SideSource {
                ledger: path.display().to_string(),
                connection: id,
                window,
                zero_ms: window.from_ms,
                unread: own.unread,
                failures: read.failures,
            },
        })
    }

    /// The side the judge reads.
    pub fn side(&self) -> Side<'_> {
        Side {
            states: &self.states,
            window: self.source.window,
            zero_ms: self.source.zero_ms,
        }
    }
}

/// The connection `wanted` of a ledger, or its only connection when none is named.
///
/// # Errors
///
/// Returns [`RunFileError`] when the ledger does not read or has no such connection.
pub fn pick(
    path: &Path,
    ledger: &[u8],
    wanted: Option<ConnectionId>,
) -> Result<ConnectionSpan, RunFileError> {
    let spans = connections(ledger).map_err(|source| ledger_error(path, source))?;
    let found = match wanted {
        Some(id) => spans.iter().find(|span| span.id == id).copied(),
        None if spans.len() == 1 => spans.first().copied(),
        None => None,
    };
    found.ok_or_else(|| RunFileError::Connection {
        path: path.to_path_buf(),
        connections: spans
            .iter()
            .map(|span| {
                format!(
                    "{}{CONNECTION_SEPARATOR}{} ({}..{} ms, {} records)",
                    span.id.context, span.id.number, span.first_ms, span.last_ms, span.records
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    })
}

/// The bytes of a retail ledger; a path in a folder of non-retail bytes is refused.
///
/// # Errors
///
/// Returns [`RunFileError`] when the path is not retail or the file cannot be read.
pub fn read_retail(path: &Path) -> Result<Vec<u8>, RunFileError> {
    if !is_retail_capture_path(path) {
        return Err(RunFileError::NotRetail(path.to_path_buf()));
    }
    read(path)
}

/// The bytes of the file at `path`.
///
/// # Errors
///
/// Returns [`RunFileError::File`] when it cannot be read.
pub fn read(path: &Path) -> Result<Vec<u8>, RunFileError> {
    std::fs::read(path).map_err(|source| RunFileError::File {
        path: path.to_path_buf(),
        source,
    })
}

/// A ledger of `path` that does not read.
pub fn ledger_error(path: &Path, source: CaptureError) -> RunFileError {
    RunFileError::Ledger {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_non_retail_bytes_is_refused() {
        let path = Path::new("local-data/captures/Not Retail Captures/a/ledger.bin");
        assert!(matches!(read_retail(path), Err(RunFileError::NotRetail(_))));
        let trace = Path::new("local-data/logs/client-trace/ledger.bin");
        assert!(matches!(
            read_retail(trace),
            Err(RunFileError::NotRetail(_))
        ));
    }
}
