// SPDX-License-Identifier: AGPL-3.0-or-later
//! One state for a gather node that the players of two sims reach.
//!
//! Each sim tells its neighbours of the same layer what its own players do to a node: they start
//! or stop a gather, or they harvest it. The neighbour then holds the node the same way: in use,
//! or empty since the same moment, with the same timeline and the same come-back time. Live
//! 2026-12-23: a player fired a cannon on one sim and walked over the line in front of its wall;
//! the other sim did not know of the fire, and its wall stayed closed.
//!
//! Each sim grows a node back by itself at the shared time, so a come-back needs no message. A
//! message only goes to a sim that owns ground near the node ([`Cells::sims_near`]), and those are
//! all of one layer, so no state goes from layer to layer.
//!
//! A cannon's ball goes the same way: the harvest time is in the message, so each sim fires its
//! own ball at that time for its own players ([`super::wall_cannon`]). A sim that hears of the use
//! after the shot shows none.
//!
//! [`Cells::sims_near`]: super::super::layer::Cells::sims_near

use nw_bus::{NodeNews, SharedNode, SharedNodeState};

use super::*;

/// The most nodes in one message (our engineering limit: some 100 KB).
const NODES_PER_NEWS: usize = 500;

/// Two sims' players started to gather the same node: the sooner start keeps it. Both sims
/// compare the same two pairs, so they agree.
type GatherStart<'a> = (u64, &'a BusId);

impl Node {
    /// Whether it is in a state that a sim has to be told when it is new.
    fn off_default(&self) -> bool {
        self.depleted() || !self.gatherers.is_empty()
    }
}

impl Nodes {
    /// The nodes that players of this sim changed since the last call.
    fn take_untold(&mut self) -> Vec<Node> {
        self.nodes
            .iter_mut()
            .filter_map(|node| std::mem::take(&mut node.untold).then(|| node.clone()))
            .collect()
    }

    /// Every node that is not as it grew goes to the neighbours again: they are new.
    pub(in crate::world) fn tell_again(&mut self) {
        for node in &mut self.nodes {
            node.untold |= node.off_default();
        }
    }

    /// No player of a sim that `stays` refuses gathers any node here now.
    pub(in crate::world) fn forget_sims(&mut self, stays: impl Fn(&BusId) -> bool) {
        for node in &mut self.nodes {
            let before = node.elsewhere.len();
            node.elsewhere.retain(|(sim, _)| stays(sim));
            if node.elsewhere.len() != before {
                node.interactors_changed();
            }
        }
    }

    /// The nodes at the places `inside` that are not as they grew.
    fn off_default_in(&self, inside: impl Fn(Position) -> bool) -> Vec<Node> {
        self.nodes
            .iter()
            .filter(|node| node.off_default() && inside(node.position))
            .cloned()
            .collect()
    }

    /// This sim's own node of `shared`: the one with its id, whatever point of its kind this sim
    /// gave it, else a new one.
    fn held(&mut self, shared: &SharedNode, layout: Option<NodeLayout>) -> Option<&mut Node> {
        let point = match self.by_ref.get(&shared.gde_ref) {
            Some(index) => self.nodes[*index].point,
            None => usize::try_from(shared.point).ok()?,
        };
        self.node_at(shared.gde_ref, point, shared.position.into(), layout)
    }

    /// Another sim harvested node `shared`: it is empty here too until `respawn_at_ms`, its
    /// timeline played for `ago_ms`. Whether that is news.
    fn emptied_elsewhere(
        &mut self,
        shared: &SharedNode,
        harvested_at_unix_ms: Option<u64>,
        ago_ms: Option<u64>,
        now_ms: u64,
        respawn_at_ms: u64,
        layout: Option<NodeLayout>,
    ) -> bool {
        let Some(node) = self.held(shared, layout) else {
            return false;
        };
        // Two harvests of one growth: the sooner one is the node's. A harvest after the time this
        // sim waits for is the next growth's.
        let known = node.respawn_at_ms.is_some_and(|own_respawn_ms| {
            let harvested_ms = now_ms.saturating_sub(ago_ms.unwrap_or(0));
            harvested_ms < own_respawn_ms
                && harvested_at_unix_ms
                    .is_none_or(|theirs| node.harvested_at_unix_ms.is_some_and(|own| own <= theirs))
        });
        if known {
            return false;
        }
        node.empty(respawn_at_ms, harvested_at_unix_ms);
        node.version = node.version.max(shared.version);
        match ago_ms {
            Some(ago_ms) => node.play_timeline(now_ms, ago_ms),
            None => node.timeline_was_played(),
        }
        let turn = ago_ms.map_or(NodeTurn::Restored, |ago_ms| NodeTurn::Harvested { ago_ms });
        self.turned.push((shared.gde_ref, turn));
        true
    }

    /// `gatherers` players of sim `from` gather node `shared`. Nothing while it is empty here:
    /// that sim hears of the harvest.
    fn gathered_elsewhere(
        &mut self,
        shared: &SharedNode,
        from: &BusId,
        gatherers: u32,
        layout: Option<NodeLayout>,
    ) {
        let Some(node) = self.held(shared, layout) else {
            return;
        };
        if node.depleted() {
            return;
        }
        let before = node.interactors();
        node.elsewhere.retain(|(sim, _)| sim != from);
        if gatherers > 0 {
            node.elsewhere.push((from.clone(), gatherers));
        }
        if node.interactors() != before {
            node.interactors_changed();
            node.version = node.version.max(shared.version);
        }
    }
}

impl SimWorld {
    /// `node` as the other sims take it.
    fn shared_node(&self, node: &Node) -> SharedNode {
        let unix_of = self.unix_clock();
        let state = match node.respawn_at_ms {
            Some(respawn_at_ms) => SharedNodeState::Empty {
                harvested_at_unix_ms: node.harvested_at_unix_ms,
                respawn_at_unix_ms: unix_of(respawn_at_ms),
            },
            None => SharedNodeState::Grown {
                gatherers: u32::try_from(node.gatherers.len()).unwrap_or(u32::MAX),
                since_unix_ms: self.gathered_since(&node.gde_ref).map_or(0, unix_of),
                work_left_ms: self.kept_gathers.left(&node.gde_ref),
            },
        };
        SharedNode {
            gde_ref: node.gde_ref,
            point: u32::try_from(node.point).unwrap_or(u32::MAX),
            position: node.position.into(),
            version: node.version,
            state,
        }
    }

    /// When the first running gather of node `target` started, ms.
    fn gathered_since(&self, target: &[u8; RAW_ID_LEN]) -> Option<u64> {
        self.open_gathers
            .iter()
            .filter(|gather| gather.of_node(target))
            .map(|gather| gather.started_ms)
            .min()
    }

    /// What the neighbours have to know of the nodes since the last call, each part with its sim.
    pub(crate) fn take_node_news(&mut self) -> Vec<(BusId, NodeNews)> {
        let Some(cells) = &self.cells else {
            return Vec::new();
        };
        let layer = cells.layer();
        let mut news: BTreeMap<BusId, Vec<SharedNode>> = BTreeMap::new();
        for node in self.nodes.take_untold() {
            let near = cells.sims_near(node.position, self.settings.shared_radius_m());
            if near.is_empty() {
                continue;
            }
            let shared = self.shared_node(&node);
            for sim in near {
                news.entry(sim.id.clone()).or_default().push(shared);
            }
        }
        news.into_iter()
            .flat_map(|(to, nodes)| {
                nodes
                    .chunks(NODES_PER_NEWS)
                    .map(|part| {
                        let news = NodeNews {
                            from: self.me.id.clone(),
                            layer,
                            nodes: part.to_vec(),
                        };
                        (to.clone(), news)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The nodes at the places `inside` that are not as they grew, for the sim that takes over
    /// the block there.
    pub(in crate::world) fn nodes_of_block(
        &self,
        inside: impl Fn(Position) -> bool,
    ) -> Vec<SharedNode> {
        self.nodes
            .off_default_in(inside)
            .iter()
            .map(|node| self.shared_node(node))
            .collect()
    }

    /// Takes what a neighbour tells of its nodes, at sim ms `now_ms` and Unix ms `now_unix_ms`.
    pub(crate) fn node_news_arrived(&mut self, news: &NodeNews, now_ms: u64, now_unix_ms: u64) {
        if self
            .cells
            .as_ref()
            .is_none_or(|cells| cells.layer() != news.layer)
        {
            tracing::warn!(from = %news.from, "node news of another layer");
            return;
        }
        self.hold_shared_nodes(&news.from, &news.nodes, now_ms, now_unix_ms);
    }

    /// Holds `nodes` as sim `from` has them. The solids follow at once, so a player that comes
    /// over the line right after finds the same wall open.
    pub(in crate::world) fn hold_shared_nodes(
        &mut self,
        from: &BusId,
        nodes: &[SharedNode],
        now_ms: u64,
        now_unix_ms: u64,
    ) {
        for shared in nodes {
            let layout = usize::try_from(shared.point)
                .ok()
                .and_then(|point| self.node_layout(point));
            match shared.state {
                SharedNodeState::Empty {
                    harvested_at_unix_ms,
                    respawn_at_unix_ms,
                } => {
                    let left_ms = respawn_at_unix_ms.saturating_sub(now_unix_ms);
                    let news = left_ms > 0
                        && self.nodes.emptied_elsewhere(
                            shared,
                            harvested_at_unix_ms,
                            harvested_at_unix_ms.map(|at_ms| now_unix_ms.saturating_sub(at_ms)),
                            now_ms,
                            now_ms.saturating_add(left_ms),
                            layout,
                        );
                    if news {
                        self.gathers_ended_elsewhere(&shared.gde_ref, now_ms);
                    }
                }
                SharedNodeState::Grown {
                    gatherers,
                    since_unix_ms,
                    work_left_ms,
                } => {
                    if gatherers > 0 {
                        self.yield_gather(&shared.gde_ref, (since_unix_ms, from), now_ms);
                    }
                    self.kept_gathers
                        .hold(shared.gde_ref, work_left_ms.filter(|_| gatherers == 0));
                    self.nodes
                        .gathered_elsewhere(shared, from, gatherers, layout);
                }
            }
        }
        self.nodes_turned(now_ms);
    }

    /// The running gathers of node `target` end at `now_ms`, as another sim harvested it: a group
    /// node's with that harvest, the others without one.
    fn gathers_ended_elsewhere(&mut self, target: &[u8; RAW_ID_LEN], now_ms: u64) {
        for gather in &mut self.open_gathers {
            if gather.group && gather.of_node(target) {
                gather.end_ms = now_ms;
            }
        }
        self.stop_gathers(target, now_ms);
        self.kept_gathers.hold(*target, None);
    }

    /// The running gather of node `target` stops at `now_ms` when the one of another sim's player
    /// (`theirs`) started sooner; a group node takes both.
    fn yield_gather(&mut self, target: &[u8; RAW_ID_LEN], theirs: GatherStart<'_>, now_ms: u64) {
        let unix_of = self.unix_clock();
        let sooner = self
            .gathered_since(target)
            .is_some_and(|since_ms| theirs < (unix_of(since_ms), &self.me.id));
        if sooner {
            self.stop_gathers(target, now_ms);
        }
    }

    /// The gathers of node `target` that are no group work stop at `now_ms` without a harvest.
    fn stop_gathers(&mut self, target: &[u8; RAW_ID_LEN], now_ms: u64) {
        let stopped: Vec<(u64, u64)> = self
            .open_gathers
            .iter()
            .filter(|gather| !gather.group && gather.of_node(target))
            .map(|gather| (gather.number, gather.request.interaction))
            .collect();
        for (number, interaction) in stopped {
            if let Some(entity) = self.player_by_number(number) {
                self.stop_gather(entity, number, interaction, now_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests;
