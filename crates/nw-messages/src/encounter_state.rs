// SPDX-License-Identifier: AGPL-3.0-or-later
//! The states of an encounter's entity: the encounter manager's status (6786) and the status
//! history of each stage (2133), `01 01 status:u32` and
//! `01 01 count:u8 (sequence:u32 status:u32)*count`. The status values are the client's
//! `eEncounterStatus_*` names in their order in `NewWorld.exe` (Inferred: 0 to 4); a history
//! starts as retail's waiting stages do, `(0, 0) (1, 1)`.

/// `MB::EncounterManagerComponentReplicatedState`.
pub const MANAGER_CLASS: u64 = 6786;
/// `MB::EncounterComponentReplicatedState`.
pub const STAGE_CLASS: u64 = 2133;
/// The slot byte and child mask of a manager or stage state.
const STATE_HEAD: [u8; 2] = [0x01, 0x01];
/// `eEncounterStatus_Uninitialized`.
pub const STATUS_UNINITIALIZED: u32 = 0;
/// `eEncounterStatus_NotStarted`.
pub const STATUS_NOT_STARTED: u32 = 1;
/// `eEncounterStatus_InProgress`.
pub const STATUS_IN_PROGRESS: u32 = 2;
/// `eEncounterStatus_Succeeded`.
pub const STATUS_SUCCEEDED: u32 = 3;
/// `eEncounterStatus_Failed`.
pub const STATUS_FAILED: u32 = 4;
/// The most entries a stage history keeps (Observed: the corrupted breach ledgers of
/// 2026-10-28 send histories of up to 10 entries, the longest from sequence 150 to 159: the
/// stage's newest 10, as a ring).
const MAX_HISTORY: usize = 10;

/// The status history of one stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    /// Its entries, oldest first: (sequence, status).
    entries: Vec<(u32, u32)>,
    /// The sequence of the next entry.
    next: u32,
}

impl Default for History {
    fn default() -> Self {
        Self {
            entries: vec![(0, STATUS_UNINITIALIZED), (1, STATUS_NOT_STARTED)],
            next: 2,
        }
    }
}

impl History {
    /// Its newest status.
    pub fn status(&self) -> u32 {
        self.entries
            .last()
            .map_or(STATUS_UNINITIALIZED, |entry| entry.1)
    }

    /// Adds `status` when it is not the newest; `true` when it changed.
    pub fn set(&mut self, status: u32) -> bool {
        if self.status() == status {
            return false;
        }
        self.entries.push((self.next, status));
        self.next += 1;
        if self.entries.len() > MAX_HISTORY {
            self.entries.remove(0);
        }
        true
    }

    /// Its state body.
    pub fn body(&self) -> Vec<u8> {
        let mut body = STATE_HEAD.to_vec();
        body.push(u8::try_from(self.entries.len()).unwrap_or(u8::MAX));
        for (sequence, status) in &self.entries {
            body.extend_from_slice(&sequence.to_be_bytes());
            body.extend_from_slice(&status.to_be_bytes());
        }
        body
    }
}

/// The spawn settings state of an encounter's root.
pub const SPAWN_TAG_CLASS: u64 = 4005;
/// The slot byte and child mask of the spawn settings' tag alone.
const SPAWN_TAG_ONLY: [u8; 2] = [0x01, 0x02];
/// The spawn tag of an encounter without a difficulty.
pub const NO_SPAWN_TAG: u32 = 0;

/// The spawn settings state body of `tag` (`01 02 tag:u32`): the difficulty whose slices the
/// encounter spawns, as the `_dtN` at their names' end says it (Observed: the breaches' roots of
/// 2 to 6 over the cores of the same number).
pub fn spawn_tag_body(tag: u32) -> Vec<u8> {
    let mut body = SPAWN_TAG_ONLY.to_vec();
    body.extend_from_slice(&tag.to_be_bytes());
    body
}

/// The encounter manager state body of `status` (`01 01 status:u32`).
pub fn manager_body(status: u32) -> Vec<u8> {
    let mut body = STATE_HEAD.to_vec();
    body.extend_from_slice(&status.to_be_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_keeps_its_newest_entries() {
        // A repeated wave, as the breaches' sub-waves run: in progress and waiting by turns.
        const TURNS: u32 = 5;
        let mut history = History::default();
        for _ in 0..TURNS {
            assert!(history.set(STATUS_IN_PROGRESS));
            assert!(history.set(STATUS_NOT_STARTED));
        }
        assert!(history.set(STATUS_SUCCEEDED));
        assert!(
            !history.set(STATUS_SUCCEEDED),
            "the same status adds nothing"
        );
        assert_eq!(history.entries.len(), MAX_HISTORY);
        assert_eq!(history.entries.first(), Some(&(3, STATUS_NOT_STARTED)));
        assert_eq!(history.entries.last(), Some(&(12, STATUS_SUCCEEDED)));
        // Retail breach body (2026-10-28 ledgers): its first and last bytes.
        let body = history.body();
        assert_eq!(&body[..3], &[1, 1, 10]);
        assert_eq!(&body[body.len() - 8..], &[0, 0, 0, 12, 0, 0, 0, 3]);
    }
}
