// SPDX-License-Identifier: AGPL-3.0-or-later
//! The groups of a fleet: bots `k * size` to `k * size + size - 1` are one group, and its first
//! bot leads it. A duel pair is a group of two. A duel challenge and a group invite name the
//! partner's character id; each bot gives its own id from its login answer (the game service's
//! token) once it is admitted, and reads its partner's id here. The leader's partner is the
//! member its next call names; a member's partner is its leader.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// The group size of a bot that plays alone.
pub const ALONE: usize = 1;
/// Bots in a duel pair, the default group.
pub const PAIR_SIZE: usize = 2;

/// Where a bot stands in its play with its partner ([`crate::duet`]), told to the partner: the
/// part that two players say to each other.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Post {
    /// The stop it plays or waits to begin; each one before it is over.
    pub stop: usize,
    /// The recipes it played in that stop, in order.
    pub played: Vec<&'static str>,
    /// The stops it did not play to their end.
    pub gave_up: BTreeSet<usize>,
    /// Its place, east and north, m.
    pub place: [f32; 2],
    /// Its level.
    pub level: Option<&'static str>,
    /// Its faction.
    pub faction: u8,
}

/// What a bot knows of its partner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Partner {
    /// Its character id (UUID text), once it was admitted.
    pub character: Option<String>,
    /// Where it stands in the play of the two, once it plays.
    pub post: Option<Post>,
}

/// The character ids of a fleet's bots, by bot number, and the size of its groups.
#[derive(Debug)]
pub struct Pairs {
    size: usize,
    partners: Mutex<BTreeMap<usize, Partner>>,
}

impl Default for Pairs {
    fn default() -> Self {
        Self::new(PAIR_SIZE)
    }
}

impl Pairs {
    /// Groups of `size` bots (at least one).
    pub fn new(size: usize) -> Self {
        Self {
            size: size.max(1),
            partners: Mutex::default(),
        }
    }

    /// Bots in each group.
    pub const fn size(&self) -> usize {
        self.size
    }

    /// The leader of bot `seat`'s group.
    pub const fn leader_of(&self, seat: usize) -> usize {
        seat - seat % self.size
    }

    /// Whether bot `seat` leads its group: it invites, its members answer.
    pub const fn leads(&self, seat: usize) -> bool {
        seat.is_multiple_of(self.size)
    }

    /// The partner of bot `seat` for its call number `call` (0 first): a member's leader, or
    /// the leader's member `call + 1` (its last member once every member was named). `None`
    /// for a group of one.
    pub const fn partner_of(&self, seat: usize, call: usize) -> Option<usize> {
        if self.size == 1 {
            return None;
        }
        if !self.leads(seat) {
            return Some(self.leader_of(seat));
        }
        let member = if call + 2 < self.size {
            call + 1
        } else {
            self.size - 1
        };
        Some(seat + member)
    }

    /// Bot `seat` has the character id `character` (UUID text).
    pub fn admit(&self, seat: usize, character: String) {
        self.with(|partners| partners.entry(seat).or_default().character = Some(character));
    }

    /// Bot `seat` stands at `post` in the play with its partner.
    pub fn post(&self, seat: usize, post: Post) {
        self.with(|partners| partners.entry(seat).or_default().post = Some(post));
    }

    /// What is known of the partner of bot `seat` for its call number `call`: nothing before
    /// the partner was admitted.
    pub fn partner(&self, seat: usize, call: usize) -> Partner {
        self.partner_of(seat, call)
            .and_then(|partner| self.with(|partners| partners.get(&partner).cloned()))
            .unwrap_or_default()
    }

    fn with<T>(&self, read: impl FnOnce(&mut BTreeMap<usize, Partner>) -> T) -> T {
        // A bot that panicked while it held the lock left the map whole: each write is one step.
        let mut partners = self
            .partners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        read(&mut partners)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_bot_reads_its_partner_once_the_partner_is_admitted() {
        let pairs = Pairs::default();
        assert_eq!(pairs.partner(0, 0), Partner::default());
        pairs.admit(1, "b".to_owned());
        pairs.admit(2, "c".to_owned());
        assert_eq!(pairs.partner(0, 0).character.as_deref(), Some("b"));
        assert_eq!(
            pairs.partner(0, 9).character.as_deref(),
            Some("b"),
            "a pair keeps its partner"
        );
        assert_eq!(pairs.partner(1, 0).character, None);
        assert_eq!(pairs.partner(3, 0).character.as_deref(), Some("c"));
        assert!(pairs.leads(2) && !pairs.leads(3));
    }

    #[test]
    fn a_post_keeps_the_character_and_the_character_keeps_the_post() {
        let pairs = Pairs::default();
        let post = Post {
            stop: 2,
            ..Post::default()
        };
        pairs.post(1, post.clone());
        pairs.admit(1, "b".to_owned());
        let partner = pairs.partner(0, 0);
        assert_eq!(partner.character.as_deref(), Some("b"));
        assert_eq!(partner.post, Some(post));
    }

    #[test]
    fn a_leader_names_each_member_in_turn_and_each_member_names_its_leader() {
        const GROUP: usize = 5;
        let groups = Pairs::new(GROUP);
        let calls: Vec<Option<usize>> = (0..6).map(|call| groups.partner_of(5, call)).collect();
        assert_eq!(
            calls,
            [Some(6), Some(7), Some(8), Some(9), Some(9), Some(9)],
            "the leader of seats 5 to 9"
        );
        assert_eq!(groups.partner_of(8, 0), Some(5));
        assert_eq!(groups.leader_of(9), 5);
        assert!(groups.leads(10));
        assert_eq!(Pairs::new(1).partner_of(3, 0), None, "a group of one");
    }
}
