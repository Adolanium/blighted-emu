// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pairs of a fleet: bot `2k` and bot `2k + 1` are partners. A duel challenge and a group
//! invite name the partner's character id; each bot gives its own id from its login answer
//! (the game service's token) once it is admitted, and reads its partner's id here.

use std::collections::BTreeMap;
use std::sync::Mutex;

/// Bots in a pair.
const PAIR_SIZE: usize = 2;

/// The character ids of a fleet's bots, by bot number.
#[derive(Debug, Default)]
pub struct Pairs {
    characters: Mutex<BTreeMap<usize, String>>,
}

impl Pairs {
    /// The partner of bot `seat`.
    pub const fn partner_of(seat: usize) -> usize {
        seat ^ 1
    }

    /// Whether bot `seat` is the first of its pair: it invites, its partner answers.
    pub const fn first(seat: usize) -> bool {
        seat.is_multiple_of(PAIR_SIZE)
    }

    /// Bot `seat` has the character id `character` (UUID text).
    pub fn admit(&self, seat: usize, character: String) {
        self.with(|characters| {
            characters.insert(seat, character);
        });
    }

    /// The character id of the partner of bot `seat`, once the partner was admitted.
    pub fn partner(&self, seat: usize) -> Option<String> {
        self.with(|characters| characters.get(&Self::partner_of(seat)).cloned())
    }

    fn with<T>(&self, read: impl FnOnce(&mut BTreeMap<usize, String>) -> T) -> T {
        // A bot that panicked while it held the lock left the map whole: an insert is one step.
        let mut characters = self
            .characters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        read(&mut characters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_bot_reads_its_partner_once_the_partner_is_admitted() {
        let pairs = Pairs::default();
        assert_eq!(pairs.partner(0), None);
        pairs.admit(1, "b".to_owned());
        pairs.admit(2, "c".to_owned());
        assert_eq!(pairs.partner(0).as_deref(), Some("b"));
        assert_eq!(pairs.partner(1), None);
        assert_eq!(pairs.partner(3).as_deref(), Some("c"));
        assert!(Pairs::first(2) && !Pairs::first(3));
    }
}
