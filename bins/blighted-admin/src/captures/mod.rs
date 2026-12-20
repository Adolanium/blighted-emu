// SPDX-License-Identifier: AGPL-3.0-or-later
//! The capture viewer (admin tools spec section 4): the session list and the type names.

pub mod api;
pub mod catalog;
pub mod open;
pub mod packet_catalog;
pub mod replay;

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use nw_capture::TypeNames;

use crate::config::CapturesConfig;
use catalog::{SessionEntry, scan};
use packet_catalog::{CatalogTypes, TypeLabels};

/// The captures folder and its sessions.
#[derive(Debug, Clone, Default)]
struct Listed {
    folder: PathBuf,
    sessions: Arc<[SessionEntry]>,
}

impl Listed {
    /// Scans `folder`, with no link out of `fence` (it reads the disk).
    fn scan(folder: &Path, discord_dir: &Path, fence: Option<&[PathBuf]>) -> Self {
        let sessions = scan(folder, discord_dir, fence);
        tracing::info!(sessions = sessions.len(), folder = %folder.display(), "capture sessions found");
        Self {
            folder: folder.to_path_buf(),
            sessions: sessions.into(),
        }
    }
}

/// The sessions and the type labels, read at start; the sessions again when the captures
/// folder changes.
#[derive(Debug, Default)]
pub struct Captures {
    /// The captures folder and its sessions, sorted by id.
    listed: RwLock<Listed>,
    /// The saved Discord threads that name open-world sessions.
    discord_dir: PathBuf,
    /// Type labels.
    pub labels: TypeLabels,
    /// The open sessions.
    pub open: open::OpenSessions,
}

impl Captures {
    /// Scans the captures folder and reads the type names. Our names need the install folder
    /// (`game_dir`, for its `typeindex.json`); without it, or when a file cannot be read, only
    /// the packet catalog's names are used.
    pub fn load(config: &CapturesConfig, game_dir: Option<&Path>) -> Self {
        let ours = game_dir.and_then(|dir| {
            TypeNames::load(&dir.join(&config.type_index), &config.type_names)
                .inspect_err(|error| tracing::warn!(%error, "our type names skipped"))
                .ok()
        });
        Self {
            listed: RwLock::new(Listed::scan(
                &config.captures_dir,
                &config.discord_dir,
                None,
            )),
            discord_dir: config.discord_dir.clone(),
            labels: TypeLabels::new(ours, CatalogTypes::load(&config.packet_catalog_dir)),
            open: open::OpenSessions::default(),
        }
    }

    /// Captures with `sessions` and no type labels.
    pub fn with_sessions(sessions: Vec<SessionEntry>) -> Self {
        Self {
            listed: RwLock::new(Listed {
                folder: PathBuf::new(),
                sessions: sessions.into(),
            }),
            ..Self::default()
        }
    }

    fn listed(&self) -> Listed {
        self.listed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every session, sorted by id.
    pub fn sessions(&self) -> Arc<[SessionEntry]> {
        self.listed().sessions
    }

    /// The captures folder listed now.
    pub fn folder(&self) -> PathBuf {
        self.listed().folder
    }

    /// Scans `folder` and lists its sessions from now on; a link out of `fence` is not followed
    /// (it reads the disk: call it off the request threads).
    pub fn rescan(&self, folder: &Path, fence: Option<&[PathBuf]>) {
        let listed = Listed::scan(folder, &self.discord_dir, fence);
        *self.listed.write().unwrap_or_else(PoisonError::into_inner) = listed;
    }
}
