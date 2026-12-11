// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON tables that `content-tool` writes from the content bundle for the services that load
//! no bundle (the `services` topic: the leaderboard table, the territory names): their read and
//! their write.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::layout::{BuildFile, ContentLayout, write_atomic};

/// A service table cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ServiceTableError {
    /// The file cannot be read or written.
    #[error("cannot read or write the content table {}: {source}", .path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The file is not the table it should be.
    #[error("the content table {} is not valid: {source}", .path.display())]
    Json {
        /// The file.
        path: PathBuf,
        /// The JSON error.
        #[source]
        source: serde_json::Error,
    },
}

/// Reads the table `file` of `layout`.
///
/// # Errors
///
/// Returns [`ServiceTableError`] when the file cannot be read or is not a `T`.
pub fn load<T: DeserializeOwned>(
    layout: &ContentLayout,
    file: BuildFile,
) -> Result<T, ServiceTableError> {
    let path = layout.file(file);
    let bytes = std::fs::read(&path).map_err(|source| ServiceTableError::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| ServiceTableError::Json { path, source })
}

/// Writes `table` to `path`, creating parent folders.
///
/// # Errors
///
/// Returns [`ServiceTableError`] when the file cannot be written.
pub fn write<T: Serialize>(table: &T, path: &Path) -> Result<(), ServiceTableError> {
    let bytes = serde_json::to_vec_pretty(table).map_err(|source| ServiceTableError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    write_atomic(path, &bytes).map_err(|source| ServiceTableError::Io {
        path: path.to_path_buf(),
        source,
    })
}
