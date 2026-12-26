// SPDX-License-Identifier: AGPL-3.0-or-later
//! Work of many clients that waits for the loop: each client's in its order, and the clients take
//! turns, so one with much work holds up no other.

use std::collections::VecDeque;

/// The queue. `K` names the client.
#[derive(Debug)]
pub struct TurnQueue<K, T> {
    clients: VecDeque<(K, VecDeque<T>)>,
}

impl<K, T> Default for TurnQueue<K, T> {
    fn default() -> Self {
        Self {
            clients: VecDeque::new(),
        }
    }
}

impl<K: PartialEq + Clone, T> TurnQueue<K, T> {
    fn work_of(&mut self, client: &K) -> &mut VecDeque<T> {
        let known = self.clients.iter().position(|(known, _)| known == client);
        let at = known.unwrap_or_else(|| {
            self.clients.push_back((client.clone(), VecDeque::new()));
            self.clients.len() - 1
        });
        &mut self.clients[at].1
    }

    /// Puts `work` behind the other work of `client`.
    pub fn push(&mut self, client: &K, work: T) {
        self.work_of(client).push_back(work);
    }

    /// Puts `work`, in its order, before the other work of `client`.
    pub fn put_first(&mut self, client: &K, work: Vec<T>) {
        let waiting = self.work_of(client);
        for work in work.into_iter().rev() {
            waiting.push_front(work);
        }
    }

    /// The client whose turn it is.
    #[must_use]
    pub fn next_client(&self) -> Option<&K> {
        self.clients.front().map(|(client, _)| client)
    }

    /// The oldest work of the client whose turn it is.
    pub fn next_turn(&mut self) -> Option<(K, T)> {
        let (client, mut waiting) = self.clients.pop_front()?;
        let work = waiting.pop_front()?;
        if !waiting.is_empty() {
            self.clients.push_back((client.clone(), waiting));
        }
        Some((client, work))
    }

    /// Whether no work waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live 2026-12-23 22:07:25: 18 input records of one player at a login held the loop for
    /// 421 ms.
    #[test]
    fn clients_take_turns_and_each_keeps_its_order() {
        let mut queue = TurnQueue::default();
        for work in 1..=3 {
            queue.push(&'a', work);
        }
        queue.push(&'b', 10);
        assert_eq!(queue.next_client(), Some(&'a'));
        assert_eq!(queue.next_turn(), Some(('a', 1)));
        assert_eq!(queue.next_client(), Some(&'b'));
        queue.put_first(&'a', vec![7, 8]);
        let rest: Vec<(char, i32)> = std::iter::from_fn(|| queue.next_turn()).collect();
        assert_eq!(rest, [('b', 10), ('a', 7), ('a', 8), ('a', 2), ('a', 3)]);
        assert!(queue.is_empty());
        assert_eq!(queue.next_client(), None);
    }

    /// With more clients than a batch holds, each batch starts with the client after the last one
    /// of the batch before: no client is the first of each.
    #[test]
    fn a_batch_starts_where_the_last_one_ended() {
        const BATCH: usize = 3;
        let mut queue = TurnQueue::default();
        for work in 1..=3 {
            for client in ['a', 'b', 'c', 'd'] {
                queue.push(&client, work);
            }
        }
        let turns: Vec<char> = std::iter::from_fn(|| queue.next_turn())
            .map(|(client, _)| client)
            .collect();
        let firsts: Vec<char> = turns.chunks(BATCH).map(|batch| batch[0]).collect();
        assert_eq!(firsts, ['a', 'd', 'c', 'b']);
    }
}
