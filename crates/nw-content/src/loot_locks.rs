// SPDX-License-Identifier: AGPL-3.0-or-later
//! The loot locks of a level: the lid that stands on a glyph chest, a tomb, a tarot chest or a
//! buried treasure, which a player opens before the chest under it.
//!
//! A chest capital with the slice `Master_LootLock` has a spawner for its lock. The client does
//! not run that spawner, so the server has to spawn the lock: without it the client draws no lid
//! and no chest. The chest's variant names the lock (`LootLockSlice`, `LootLockVariant`).
//!
//! Observed (retail captures, 25 kinds of lock that players opened): the lock stands on its
//! capital's place and turn. When it is opened its delayed events start, and some start only when
//! it closes again. They are the delayed events that the state events of its slice reach.
//!
//! The file is made by `content-tool loot-locks` from the game paks and the level's world file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, LOOT_LOCKS, write_atomic};
use crate::slice_signals::SpawnRow;

/// A bad loot locks file.
#[derive(Debug, thiserror::Error)]
pub enum LootLocksError {
    /// The file cannot be read or written.
    #[error("loot locks file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("loot locks file: {0}")]
    Json(#[from] serde_json::Error),
}

/// A delayed event of a lock that starts to count.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LockDelay {
    /// Its component number on the wire.
    pub component: u64,
    /// When it starts, seconds after the lock changed.
    pub after_s: f32,
    /// How long it counts, seconds.
    pub delay_s: f32,
}

/// One kind of lock.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LockKind {
    /// The pak path of its slice.
    pub slice: String,
    /// The slice's asset GUID, hex.
    pub asset: String,
    /// The component number of its place.
    pub place: u64,
    /// The first states of its other replicated components, hex, by component number.
    pub members: Vec<String>,
    /// The component number of its interact state, which only its changes send.
    pub interact: Option<u64>,
    /// The delayed events that start when a player opened it.
    pub opened: Vec<LockDelay>,
    /// The delayed events that start when it closes again.
    pub closed: Vec<LockDelay>,
}

/// a mob that comes out as a player opens a tomb.
///
/// Observed (retail, 63 openings of the tombs of Brimstone Sands): one came in 58 of them, 1.50 to
/// 1.61 s after the tomb opened, and its encounter went 20.0 s after its death. Unknown: why none
/// came in the 5 others. The tombs whose encounter holds nobody gave none in 22 openings
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockGuard {
    /// when it comes, seconds after the lock opened
    pub after_s: f32,
    /// how long it stays when nobody kills it, seconds; `None`: nothing takes it away
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stays_s: Option<f32>,
    /// its rows and its level
    pub row: SpawnRow,
    /// where it comes out
    pub position: [f32; 3],
    /// the way it faces, radians
    pub yaw_rad: f32,
    /// the areas around it
    pub territory_ids: Vec<u16>,
}

/// One lock of the level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LootLock {
    /// The entity id of its chest's capital.
    pub capital: u64,
    /// Its kind, by its place in [`LootLocks::kinds`].
    pub kind: usize,
    /// Where it stands.
    pub position: [f32; 3],
    /// Its turn, a quaternion x, y, z, w.
    pub rotation: [f32; 4],
    /// The gatherable a player opens it as.
    pub gatherable: String,
    /// Its variation state, hex, when its chest's variant names one.
    pub variation: Option<String>,
    /// The achievements a player needs to open it, as one expression: the lore pages of its
    /// glyphs or cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
    /// the mobs that come out as it opens
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<LockGuard>,
}

/// The loot locks of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LootLocks {
    /// The kinds of lock, by slice.
    pub kinds: Vec<LockKind>,
    /// The locks, in the capitals' file order.
    pub locks: Vec<LootLock>,
}

impl LootLocks {
    /// The file of level `level` of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`LootLocksError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout, level: &str) -> Result<Self, LootLocksError> {
        let path = layout.level_file(LOOT_LOCKS, level);
        let text =
            std::fs::read_to_string(&path).map_err(|source| LootLocksError::Io { path, source })?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Writes it to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LootLocksError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), LootLocksError> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes()).map_err(|source| {
            LootLocksError::Io {
                path: path.to_owned(),
                source,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_file_reads_back_the_same() {
        const LEVEL: &str = "newworld_vitaeeterna";
        let locks = LootLocks {
            kinds: vec![LockKind {
                slice: "slices/test/lock.dynamicslice".to_owned(),
                opened: vec![LockDelay {
                    component: 5,
                    after_s: 0.0,
                    delay_s: 3.0,
                }],
                ..LockKind::default()
            }],
            locks: vec![LootLock {
                position: [1.0, 2.0, 3.0],
                required: Some("Lore_unlock_a && Lore_unlock_b".to_owned()),
                guards: vec![LockGuard {
                    after_s: 1.5,
                    stays_s: Some(380.0),
                    row: SpawnRow {
                        vitals_id: 1,
                        category_id: 2,
                        level: 62,
                    },
                    position: [1.0, 2.0, 3.0],
                    yaw_rad: 0.5,
                    territory_ids: vec![16],
                }],
                ..LootLock::default()
            }],
        };
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let path = layout.level_file(LOOT_LOCKS, LEVEL);
        locks.write(&path).expect("write");
        assert_eq!(LootLocks::load(&layout, LEVEL).expect("load"), locks);
    }
}
