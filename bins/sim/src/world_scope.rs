// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a sim world has of its own in a process that runs one for each of its layers: the ids of
//! its entities, its counters and the layer label on its metrics.
//!
//! The code of a world reaches these through its thread, so a world's loop thread runs inside its
//! scope ([`WorldScope::enter`]). The kept tick threads work for every world of the process: they
//! enter the scope of the loop that gave them the work ([`crate::tick_pool`]). A task that a loop
//! starts and that counts something carries the scope along ([`follow`]).
//!
//! Outside of any scope (a test, a tool with one world) the process shares one set.

use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

use metrics::{
    Counter, Gauge, Histogram, Key, KeyName, Label, Metadata, Recorder, SharedString, Unit,
};
use nw_bus::LayerId;
use nw_messages::entity_ids::IdRealm;

use crate::tail_trace::TickCounters;
use crate::wire_counts::WireCounts;

/// The label with the layer on every metric of a world.
pub const LAYER_LABEL: &str = "layer";
/// The [`LAYER_LABEL`] of a sim that all layers share.
pub const SHARED_LAYER: &str = "shared";

/// The metrics page of the process.
pub type MetricsPage = Arc<dyn Recorder + Send + Sync>;

/// The counters of one world.
#[derive(Debug, Default)]
pub struct WorldCounts {
    /// The wire messages by type.
    pub wire: WireCounts,
    /// The parts of its ticks.
    pub tick: TickCounters,
}

/// What a sim world has of its own in its process.
#[derive(Clone)]
pub struct WorldScope {
    ids: IdRealm,
    counts: Arc<WorldCounts>,
    page: Arc<LayerPage>,
}

thread_local! {
    static HERE: RefCell<Option<WorldScope>> = const { RefCell::new(None) };
}

/// Puts the scope of before back when the work in a scope ends, also by a panic.
struct ScopeBefore(Option<WorldScope>);

impl Drop for ScopeBefore {
    fn drop(&mut self) {
        HERE.set(self.0.take());
    }
}

impl WorldScope {
    /// The scope of a new world of `layer` (`None`: one that all layers share), whose metrics go
    /// on `page`.
    #[must_use]
    pub fn new(layer: Option<LayerId>, page: MetricsPage) -> Self {
        let layer = layer.map_or_else(|| SHARED_LAYER.to_owned(), |layer| layer.to_string());
        Self {
            ids: IdRealm::default(),
            counts: Arc::default(),
            page: Arc::new(LayerPage {
                page,
                layer: Label::new(LAYER_LABEL, layer),
            }),
        }
    }

    /// The scope this thread is in.
    #[must_use]
    pub fn here() -> Option<Self> {
        HERE.with_borrow(Clone::clone)
    }

    /// Runs `work` in this scope on this thread.
    pub fn enter<R>(&self, work: impl FnOnce() -> R) -> R {
        let _before = ScopeBefore(HERE.replace(Some(self.clone())));
        metrics::with_local_recorder(&*self.page, || self.ids.enter(work))
    }
}

/// Runs `work` in `scope`, or as it is without one.
pub fn within<R>(scope: Option<&WorldScope>, work: impl FnOnce() -> R) -> R {
    match scope {
        Some(scope) => scope.enter(work),
        None => work(),
    }
}

/// Runs `work` on the counters of the world of this thread.
pub fn counts<R>(work: impl FnOnce(&WorldCounts) -> R) -> R {
    static SHARED: OnceLock<WorldCounts> = OnceLock::new();
    HERE.with_borrow(|here| match here {
        Some(scope) => work(&scope.counts),
        None => work(SHARED.get_or_init(WorldCounts::default)),
    })
}

/// `task` in the scope of the thread that calls this, on whatever thread it then runs.
pub fn follow<F>(task: F) -> impl Future<Output = F::Output> + Send
where
    F: Future + Send,
{
    let scope = WorldScope::here();
    let mut task = Box::pin(task);
    std::future::poll_fn(move |context| within(scope.as_ref(), || task.as_mut().poll(context)))
}

/// The metrics page with the layer of one world on each metric.
struct LayerPage {
    page: MetricsPage,
    layer: Label,
}

impl LayerPage {
    fn labelled(&self, key: &Key) -> Key {
        key.with_extra_labels(vec![self.layer.clone()])
    }
}

impl Recorder for LayerPage {
    fn describe_counter(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.page.describe_counter(key, unit, description);
    }

    fn describe_gauge(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.page.describe_gauge(key, unit, description);
    }

    fn describe_histogram(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.page.describe_histogram(key, unit, description);
    }

    fn register_counter(&self, key: &Key, metadata: &Metadata<'_>) -> Counter {
        self.page.register_counter(&self.labelled(key), metadata)
    }

    fn register_gauge(&self, key: &Key, metadata: &Metadata<'_>) -> Gauge {
        self.page.register_gauge(&self.labelled(key), metadata)
    }

    fn register_histogram(&self, key: &Key, metadata: &Metadata<'_>) -> Histogram {
        self.page.register_histogram(&self.labelled(key), metadata)
    }
}

#[cfg(test)]
mod tests {
    use metrics_exporter_prometheus::PrometheusBuilder;
    use nw_common::prometheus::Scrape;
    use nw_messages::wire::raw_id_of_entity;

    use super::*;
    use crate::tail_trace::JoinSite;
    use crate::wire_counts::Way;

    const METRIC: &str = "sim_scope_test";
    /// A mob number that both layers have.
    const MOB: u64 = 1 << 34;
    const TYPE: u64 = 7;
    /// The parts of the work each world gives the pool.
    const PARTS: usize = 8;

    /// Two layers of one process: each has its own id for the same mob, its own counts and its
    /// own line on the metrics page, also in the work it gives to the tick threads and in its
    /// tasks.
    #[test]
    fn two_layers_of_one_process_share_nothing() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let shown = recorder.handle();
        let page: MetricsPage = Arc::new(recorder);
        let layer = |number| LayerId::try_from(number).expect("a layer number");
        let worlds = [1, 2].map(|number| WorldScope::new(Some(layer(number)), Arc::clone(&page)));
        let ids = worlds.each_ref().map(|world| {
            world.enter(|| {
                let on_the_loop = raw_id_of_entity(MOB);
                let mut items = [MOB; PARTS];
                let on_the_threads =
                    crate::tick_pool::map_parts(&mut items, PARTS, JoinSite::Think, |part| {
                        counts(|counts| counts.wire.count(Way::Sent, TYPE));
                        metrics::counter!(METRIC).increment(1);
                        raw_id_of_entity(part[0])
                    });
                assert!(on_the_threads.iter().all(|id| *id == on_the_loop));
                on_the_loop
            })
        });
        assert_ne!(
            ids[0], ids[1],
            "the same number is another mob on each layer"
        );
        let sent = |world: &WorldScope| world.enter(|| counts(|c| c.wire.get(Way::Sent, TYPE)));
        assert_eq!(worlds.each_ref().map(sent), [PARTS as u64; 2]);

        let task = worlds[1].enter(|| {
            follow(async {
                metrics::counter!(METRIC).increment(1);
                raw_id_of_entity(MOB)
            })
        });
        let id = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime")
            .block_on(task);
        assert_eq!(id, ids[1], "the task has the ids of its layer");
        let scrape = Scrape::parse(&shown.render());
        assert_eq!(
            scrape.total(METRIC, Some((LAYER_LABEL, "1"))) as usize,
            PARTS
        );
        assert_eq!(scrape.total(METRIC, Some((LAYER_LABEL, "2"))) as u64, 9);
        assert!(WorldScope::here().is_none(), "the thread is out of both");
    }
}
