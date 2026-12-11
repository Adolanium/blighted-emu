// SPDX-License-Identifier: AGPL-3.0-or-later
//! The kept threads of the tick. The mob trees and the bundles split their work over one pool
//! that lives as long as the sim process, so no tick starts or ends a thread. Observed (250-bot
//! runs of 2026-12-10): starting the threads again each tick cost 0.17 to 0.32 ms a tick under
//! load.

use std::time::Instant;

use rayon::prelude::*;

use crate::tail_trace::{JoinSite, join_wait};

/// Starts the pool of the process with `threads` threads (0: one for every core).
///
/// # Errors
///
/// Returns [`rayon::ThreadPoolBuildError`] when the pool cannot start or the process already has
/// one.
pub fn start(threads: usize) -> Result<(), rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|index| format!("tick-{index}"))
        .build_global()
}

/// The results of `work` on `items` cut into `parts` runs of neighbouring items, in the items'
/// order. One part (or no item) runs on the calling thread; more parts run on the pool while the
/// caller waits, timed as `site`.
pub fn map_parts<T: Send, R: Send>(
    items: &mut [T],
    parts: usize,
    site: JoinSite,
    work: impl Fn(&mut [T]) -> R + Sync + Send,
) -> Vec<R> {
    if parts <= 1 || items.is_empty() {
        return vec![work(items)];
    }
    let waiting = Instant::now();
    let results = items
        .par_chunks_mut(items.len().div_ceil(parts))
        .map(work)
        .collect();
    join_wait(site, waiting);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_give_the_results_of_one_run_in_order() {
        const ITEMS: u32 = 1000;
        const PARTS: [usize; 4] = [1, 2, 7, 64];
        let sums = |parts| {
            let mut items: Vec<u32> = (0..ITEMS).collect();
            map_parts(&mut items, parts, JoinSite::Bundles, |part| {
                part.iter_mut()
                    .map(|item| {
                        *item *= 2;
                        *item
                    })
                    .collect::<Vec<u32>>()
            })
            .into_iter()
            .flatten()
            .collect::<Vec<u32>>()
        };
        let one = sums(1);
        assert_eq!(one, (0..ITEMS).map(|item| item * 2).collect::<Vec<u32>>());
        for parts in PARTS {
            assert_eq!(sums(parts), one, "{parts} parts");
        }
        let mut none: Vec<u32> = Vec::new();
        assert_eq!(
            map_parts(&mut none, PARTS[3], JoinSite::Think, |part| part.len()),
            [0]
        );
    }
}
