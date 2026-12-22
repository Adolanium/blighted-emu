// SPDX-License-Identifier: AGPL-3.0-or-later
//! How many wire messages of each type a sim world handled, ignored, could not read and sent,
//! since it started ([`crate::world_scope::counts`]). A fixed table of relaxed atomic counters indexed by the type's file slot,
//! so counting costs one add; the heartbeat copies the counts that are not zero to the metrics
//! page, where the admin site's coverage list reads them.

use std::sync::atomic::{AtomicU64, Ordering};

/// Metric: wire messages by `way` and `type` (the file slot, or [`OTHER_LABEL`]).
pub const METRIC_WIRE_MESSAGES: &str = "sim_wire_messages_total";
/// Metric: the Unix time in milliseconds the counts start from (the sim's start).
pub const METRIC_WIRE_COUNTS_SINCE: &str = "sim_wire_counts_since_unix_ms";
/// The label of a way.
pub const WAY_LABEL: &str = "way";
/// The label of a type.
pub const TYPE_LABEL: &str = "type";
/// Slots of the table. The client's type table has about 7050 file slots.
pub const TYPE_SLOTS: usize = 8192;
/// The slot of every file slot past the table; no client type uses it.
const OTHER_SLOT: usize = TYPE_SLOTS - 1;
/// The `type` label of [`OTHER_SLOT`].
pub const OTHER_LABEL: &str = "other";

/// What happened to one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// A client message this sim read and acted on.
    Handled,
    /// A client message of a type this sim does not read ("ignored client message").
    Ignored,
    /// A client message of a type this sim reads, whose body did not read.
    Unread,
    /// A server message this sim sent.
    Sent,
}

impl Way {
    /// Every way, in table order.
    pub const ALL: [Self; 4] = [Self::Handled, Self::Ignored, Self::Unread, Self::Sent];

    /// The `way` label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Handled => "handled",
            Self::Ignored => "ignored",
            Self::Unread => "unread",
            Self::Sent => "sent",
        }
    }

    const fn row(self) -> usize {
        self as usize
    }
}

/// The counts of every way and type.
#[derive(Debug)]
pub struct WireCounts {
    counts: Box<[[AtomicU64; TYPE_SLOTS]]>,
}

impl WireCounts {
    /// A table with every count at zero.
    pub fn new() -> Self {
        Self {
            counts: Way::ALL
                .iter()
                .map(|_| [const { AtomicU64::new(0) }; TYPE_SLOTS])
                .collect(),
        }
    }

    fn slot(index: u64) -> usize {
        usize::try_from(index).map_or(OTHER_SLOT, |slot| slot.min(OTHER_SLOT))
    }

    /// Counts one message of type `index`.
    pub fn count(&self, way: Way, index: u64) {
        self.counts[way.row()][Self::slot(index)].fetch_add(1, Ordering::Relaxed);
    }

    /// The count of `way` and type `index`.
    pub fn get(&self, way: Way, index: u64) -> u64 {
        self.counts[way.row()][Self::slot(index)].load(Ordering::Relaxed)
    }

    /// Every count that is not zero: the way, the `type` label and the count.
    pub fn non_zero(&self) -> impl Iterator<Item = (Way, String, u64)> + '_ {
        Way::ALL.into_iter().flat_map(move |way| {
            self.counts[way.row()]
                .iter()
                .enumerate()
                .filter_map(move |(slot, count)| {
                    let count = count.load(Ordering::Relaxed);
                    (count > 0).then(|| {
                        let label = if slot == OTHER_SLOT {
                            OTHER_LABEL.to_owned()
                        } else {
                            slot.to_string()
                        };
                        (way, label, count)
                    })
                })
        })
    }

    /// Copies the counts to the metrics page, with the start time `since_unix_ms`.
    pub fn publish(&self, since_unix_ms: u64) {
        metrics::gauge!(METRIC_WIRE_COUNTS_SINCE).set(since_unix_ms as f64);
        for (way, label, count) in self.non_zero() {
            metrics::counter!(METRIC_WIRE_MESSAGES, WAY_LABEL => way.label(), TYPE_LABEL => label)
                .absolute(count);
        }
    }
}

impl Default for WireCounts {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOVE: u64 = 1589;
    const PAST_THE_TABLE: u64 = 9_000;

    #[test]
    fn each_way_counts_apart() {
        let counts = Box::new(WireCounts::new());
        counts.count(Way::Handled, MOVE);
        counts.count(Way::Handled, MOVE);
        counts.count(Way::Ignored, MOVE);
        counts.count(Way::Sent, MOVE);
        assert_eq!(counts.get(Way::Handled, MOVE), 2);
        assert_eq!(counts.get(Way::Ignored, MOVE), 1);
        assert_eq!(counts.get(Way::Unread, MOVE), 0);
        assert_eq!(counts.get(Way::Sent, MOVE), 1);
    }

    #[test]
    fn only_counts_past_zero_are_listed_and_far_types_share_one_slot() {
        let counts = Box::new(WireCounts::new());
        counts.count(Way::Unread, MOVE);
        counts.count(Way::Sent, PAST_THE_TABLE);
        counts.count(Way::Sent, u64::MAX);
        let listed: Vec<(Way, String, u64)> = counts.non_zero().collect();
        assert_eq!(
            listed,
            vec![
                (Way::Unread, MOVE.to_string(), 1),
                (Way::Sent, OTHER_LABEL.to_owned(), 2),
            ]
        );
    }
}
