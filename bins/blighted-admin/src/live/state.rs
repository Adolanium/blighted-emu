// SPDX-License-Identifier: AGPL-3.0-or-later
//! The live state of the running servers (admin tools spec section 5.2): sims from their
//! heartbeats, the cell table, the newest complete snapshot of each sim, the metrics of every
//! metrics page, CPU per program, the bot total and the event log. [`LiveState::view`] is what
//! the page gets.

use std::collections::{BTreeMap, VecDeque};

use nw_bus::{
    BlockLoad, BusId, CellTable, LayerId, MOB_STATES, Point, RunningInstance, SimHeartbeat,
    SimSnapshot, SnapMob, SnapPlayer,
};
use nw_common::prometheus::Scrape;
use nw_common::sim_metrics::{METRIC_TICK_SECONDS, ONE_TICK_SECONDS};
use rep_gateway::server::{
    METRIC_BYTES_IN, METRIC_BYTES_OUT, METRIC_DATAGRAMS_IN, METRIC_DATAGRAMS_OUT,
};
use serde::Serialize;
use sim::server::METRIC_BUNDLE_MEMBERS;
use sim::wire_counts::{METRIC_WIRE_COUNTS_SINCE, METRIC_WIRE_MESSAGES, TYPE_LABEL, WAY_LABEL};
use uuid::Uuid;

use crate::config::SimSilence;

/// Events the log keeps.
pub const EVENTS_KEPT: usize = 200;
/// The tick quantile of the p99 tile.
const P99: f64 = 0.99;
const MS_PER_SECOND: f64 = 1_000.0;
/// The position of the asleep state in the mob counts.
const ASLEEP: usize = 0;
const SUM_SUFFIX: &str = "_sum";
const COUNT_SUFFIX: &str = "_count";

/// The tiles row (each `None` is shown as "Unknown").
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tiles {
    /// Sims with a recent heartbeat.
    pub sims: u32,
    /// Players of those sims, from their heartbeats.
    pub players: u32,
    /// Bots of the running batches.
    pub bots: u32,
    /// CPU per program, in % of one core.
    pub cpu: Vec<(String, Option<f64>)>,
    /// Average tick time over the last scrape interval, every page together.
    pub tick_avg_ms: Option<f64>,
    /// 99th percentile tick time (a bucket bound) over the last scrape interval.
    pub tick_p99_ms: Option<f64>,
    /// Gateway datagrams received per second.
    pub datagrams_in_s: Option<f64>,
    /// Gateway datagrams sent per second.
    pub datagrams_out_s: Option<f64>,
    /// Gateway bytes received per second.
    pub bytes_in_s: Option<f64>,
    /// Gateway bytes sent per second.
    pub bytes_out_s: Option<f64>,
    /// Bundle members per second, every sim together.
    pub members_s: Option<f64>,
    /// Awake mobs of the shown snapshots.
    pub mobs_awake: Option<u64>,
    /// Asleep mobs of the shown snapshots.
    pub mobs_asleep: Option<u64>,
}

/// One sim with a recent heartbeat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SimView {
    /// The sim.
    pub id: String,
    /// Its players.
    pub players: u32,
    /// Players it takes at most.
    pub max_players: u32,
    /// The level it runs (its world-file folder name).
    pub level: String,
    /// The layer it runs; `None` for a sim that all layers share.
    pub layer: Option<LayerId>,
    /// The players in each block it runs.
    pub blocks: Vec<BlockLoad>,
    /// It takes new players: its ticks are on time.
    pub takes_players: bool,
    /// Its late ticks of the last seconds, in thousandths.
    pub late_permille: u32,
    /// It has the instance role (an expedition, trial or other instance sim).
    pub instance_role: bool,
    /// The instance it runs, when it runs one.
    pub instance: Option<Uuid>,
    /// The game mode of that instance (for example `QuestGawain`).
    pub game_mode: Option<String>,
    /// A complete snapshot of it is shown: without one, its players are not in the lists and
    /// GM commands cannot find them (its `admin.snapshot_interval_ms` is 0).
    pub snapshots: bool,
}

/// One metrics page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricsView {
    /// The page.
    pub url: String,
    /// The last scrape worked.
    pub up: bool,
    /// Its average tick time over the last interval.
    pub tick_avg_ms: Option<f64>,
    /// Its 99th percentile tick time over the last interval.
    pub tick_p99_ms: Option<f64>,
}

/// One player of a shown snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlayerView {
    /// The entity number.
    pub entity: u64,
    /// The character's name.
    pub name: String,
    /// The name starts with a bot prefix.
    pub bot: bool,
    /// Its sim.
    pub sim: String,
    /// The layer it plays on; `None` on a sim that all layers share.
    pub layer: Option<LayerId>,
    /// The game mode of the instance its sim runs (for example `QuestGawain`); `None` on an
    /// open-map or tutorial sim.
    pub game_mode: Option<String>,
    /// East.
    pub x: f32,
    /// North.
    pub y: f32,
    /// Height.
    pub z: f32,
    /// Dead.
    pub dead: bool,
    /// Frozen for a handoff.
    pub frozen: bool,
    /// Current health.
    pub health: u32,
    /// Max health.
    pub max_health: u32,
    /// The entity number the player is attacking, when in a fight.
    pub target_entity: Option<u64>,
}

/// One awake mob of a shown snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MobView {
    /// The entity number.
    pub entity: u64,
    /// Its sim.
    pub sim: String,
    /// East.
    pub x: f32,
    /// North.
    pub y: f32,
    /// Up.
    pub z: f32,
    /// State, in mob state order.
    pub state: u8,
    /// Current health.
    pub health: u32,
    /// Max health.
    pub max_health: u32,
    /// The entity number the mob is attacking, when in a fight.
    pub target_entity: Option<u64>,
}

/// One event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventView {
    /// Unix milliseconds.
    pub time_ms: u64,
    /// What happened.
    pub text: String,
}

/// What the page gets.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LiveView {
    /// The tiles row.
    pub tiles: Tiles,
    /// The sims.
    pub sims: Vec<SimView>,
    /// The metrics pages.
    pub metrics: Vec<MetricsView>,
    /// The newest cell table.
    pub table: Option<CellTable>,
    /// Players of the shown snapshots.
    pub players: Vec<PlayerView>,
    /// Awake mobs of the shown snapshots.
    pub mobs: Vec<MobView>,
    /// The newest events, oldest first.
    pub events: Vec<EventView>,
    /// One sim tick at 30 Hz: a tick p99 above it is a slow tick.
    pub tick_budget_ms: f64,
}

#[derive(Debug, Clone)]
struct SimEntry {
    started_at_ms: u64,
    players: u32,
    max_players: u32,
    last_seen_ms: u64,
    level: String,
    layer: Option<LayerId>,
    blocks: Vec<BlockLoad>,
    takes_players: bool,
    late_permille: u32,
    instance_role: bool,
    running: Option<RunningInstance>,
}

impl SimEntry {
    fn game_mode(&self) -> Option<String> {
        self.running
            .as_ref()
            .map(|running| running.game_mode.clone())
    }
}

/// The newest complete snapshot of one sim, and the parts of a newer one.
#[derive(Debug, Clone, Default)]
struct Snapshots {
    shown_ms: Option<u64>,
    layer: Option<LayerId>,
    players: Vec<SnapPlayer>,
    mobs: Vec<SnapMob>,
    counts: Option<[u32; MOB_STATES]>,
    pending_ms: Option<u64>,
    pending: Vec<Option<SimSnapshot>>,
}

/// The last scrape of one page and its change from the scrape before.
#[derive(Debug, Clone, Default)]
struct Page {
    up: bool,
    last: Option<(u64, Scrape)>,
    /// Seconds between the two scrapes, and the change.
    delta: Option<(f64, Scrape)>,
}

/// The wire message counts of the sims, from their metrics pages (`sim::wire_counts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireTotals {
    /// The metrics pages that show counts.
    pub pages: Vec<String>,
    /// The earliest sim start the counts run from.
    pub since_unix_ms: Option<u64>,
    /// The sum of every page, by `way` and `type` label.
    pub counts: BTreeMap<(String, String), u64>,
}

/// The live state.
#[derive(Debug, Default)]
pub struct LiveState {
    sims: BTreeMap<BusId, SimEntry>,
    table: Option<CellTable>,
    snapshots: BTreeMap<BusId, Snapshots>,
    pages: BTreeMap<String, Page>,
    cpu: Vec<(String, Option<f64>)>,
    bots: u32,
    events: VecDeque<EventView>,
    bot_prefixes: Vec<String>,
    /// A sim silent for longer than this has left.
    silence: SimSilence,
}

impl LiveState {
    /// An empty state that marks players whose names start with one of `bot_prefixes` as bots,
    /// and drops a sim after `silence` without a heartbeat.
    pub fn new(bot_prefixes: Vec<String>, silence: SimSilence) -> Self {
        Self {
            bot_prefixes,
            silence,
            ..Self::default()
        }
    }

    fn is_bot(&self, name: &str) -> bool {
        self.bot_prefixes
            .iter()
            .any(|prefix| name.starts_with(prefix.as_str()))
    }

    /// A sim heartbeat at `now_ms`; a new sim or a new start time is an event.
    pub fn heartbeat(&mut self, beat: SimHeartbeat, now_ms: u64) {
        let entry = SimEntry {
            started_at_ms: beat.started_at_ms,
            players: beat.players,
            max_players: beat.max_players,
            last_seen_ms: now_ms,
            level: beat.level,
            layer: beat.layer,
            blocks: beat.blocks,
            takes_players: beat.takes_players,
            late_permille: beat.late_permille,
            instance_role: beat.instance.is_some(),
            running: beat.instance.and_then(|instance| instance.running),
        };
        match self.sims.insert(beat.id.clone(), entry) {
            None => self.event(format!("sim {} joined", beat.id), now_ms),
            Some(old) if old.started_at_ms != beat.started_at_ms => {
                self.snapshots.remove(&beat.id);
                self.event(format!("sim {} restarted", beat.id), now_ms);
            }
            Some(_) => {}
        }
    }

    /// The ids of the sims with a recent heartbeat, sorted.
    pub fn sim_ids(&self) -> Vec<String> {
        self.sims.keys().map(ToString::to_string).collect()
    }

    /// How many sims of `ids` have a heartbeat that says they started after `after_ms`.
    pub fn started_after(&self, ids: &[String], after_ms: u64) -> usize {
        self.sims
            .iter()
            .filter(|(id, sim)| sim.started_at_ms > after_ms && ids.contains(&id.to_string()))
            .count()
    }

    /// How many sims have a heartbeat that says they started after `after_ms`.
    pub fn started_since(&self, after_ms: u64) -> usize {
        self.sims
            .values()
            .filter(|sim| sim.started_at_ms > after_ms)
            .count()
    }

    /// The sim whose newest snapshot holds the player with entity number `entity`.
    pub fn sim_of_player(&self, entity: u64) -> Option<BusId> {
        self.snapshots
            .iter()
            .find(|(_, snapshots)| {
                snapshots
                    .players
                    .iter()
                    .any(|player| player.entity == entity)
            })
            .map(|(sim, _)| sim.clone())
    }

    /// The entity of the player named `name` in a sim's newest snapshot (any letter case: a
    /// world's character names differ in more than case).
    pub fn player_named(&self, name: &str) -> Option<u64> {
        self.snapshots
            .values()
            .flat_map(|snapshots| &snapshots.players)
            .find(|player| player.name.eq_ignore_ascii_case(name))
            .map(|player| player.entity)
    }

    /// The sim whose newest snapshot holds the awake mob `entity`.
    pub fn sim_of_mob(&self, entity: u64) -> Option<BusId> {
        self.snapshots
            .iter()
            .find(|(_, snapshots)| snapshots.mobs.iter().any(|mob| mob.entity == entity))
            .map(|(sim, _)| sim.clone())
    }

    /// Where the player `entity` is in its sim's newest snapshot, and on which layer (`None` on a
    /// sim that all layers share).
    pub fn player_place(&self, entity: u64) -> Option<(Point, Option<LayerId>)> {
        self.snapshots.values().find_map(|snapshots| {
            let player = snapshots
                .players
                .iter()
                .find(|player| player.entity == entity)?;
            let at = Point {
                x: player.x,
                y: player.y,
                z: player.z,
            };
            Some((at, snapshots.layer))
        })
    }

    /// The sim that runs `point` on `layer` in the newest cell table.
    pub fn sim_at(&self, layer: LayerId, point: Point) -> Option<BusId> {
        self.table
            .as_ref()?
            .sim_at(layer, point)
            .map(|sim| sim.id.clone())
    }

    /// The director's cell table; a new version is an event.
    pub fn table(&mut self, table: CellTable, now_ms: u64) {
        let version = table.version;
        let changed = self.table.as_ref().is_none_or(|old| old.version != version);
        self.table = Some(table);
        if changed {
            self.event(format!("cell table version {version}"), now_ms);
        }
    }

    /// One part of a sim snapshot. A snapshot is shown when all its parts arrived; a part older
    /// than the shown snapshot or than the parts waiting is dropped.
    pub fn snapshot_part(&mut self, part: SimSnapshot) {
        let entry = self.snapshots.entry(part.sim.clone()).or_default();
        let time_ms = part.time_ms;
        if entry.shown_ms.is_some_and(|shown| time_ms <= shown)
            || entry.pending_ms.is_some_and(|pending| time_ms < pending)
        {
            return;
        }
        if entry.pending_ms != Some(time_ms) {
            entry.pending_ms = Some(time_ms);
            entry.pending = vec![None; usize::from(part.parts.max(1))];
        }
        let index = usize::from(part.part);
        let Some(slot) = entry.pending.get_mut(index) else {
            return;
        };
        *slot = Some(part);
        if entry.pending.iter().all(Option::is_some) {
            let parts: Vec<SimSnapshot> = entry.pending.drain(..).flatten().collect();
            entry.pending_ms = None;
            entry.shown_ms = Some(time_ms);
            entry.layer = parts.first().and_then(|part| part.layer);
            entry.counts = parts.iter().find_map(|part| part.mob_counts);
            entry.players = parts.iter().flat_map(|part| part.players.clone()).collect();
            entry.mobs = parts.into_iter().flat_map(|part| part.awake_mobs).collect();
        }
    }

    /// One scrape of `url` at `now_ms`, or why it failed.
    pub fn scrape(&mut self, url: &str, result: Result<Scrape, String>, now_ms: u64) {
        let page = self.pages.entry(url.to_owned()).or_default();
        match result {
            Ok(scrape) => {
                page.delta = page.last.as_ref().and_then(|(at, last)| {
                    let seconds = now_ms.saturating_sub(*at) as f64 / MS_PER_SECOND;
                    (seconds > 0.0).then(|| (seconds, scrape.delta(last)))
                });
                page.last = Some((now_ms, scrape));
                page.up = true;
            }
            Err(_) => {
                page.up = false;
                page.delta = None;
            }
        }
    }

    /// CPU per program from the newest sample.
    pub fn cpu(&mut self, per_name: Vec<(String, Option<f64>)>) {
        self.cpu = per_name;
    }

    /// Adds an event; the log keeps the newest [`EVENTS_KEPT`].
    pub fn event(&mut self, text: String, now_ms: u64) {
        if self.events.len() == EVENTS_KEPT {
            self.events.pop_front();
        }
        self.events.push_back(EventView {
            time_ms: now_ms,
            text,
        });
    }

    /// The bots of the running batches.
    pub fn bots(&mut self, running: u32) {
        self.bots = running;
    }

    /// Sims silent for longer than the heartbeat silence leave, with one event each.
    pub fn expire(&mut self, now_ms: u64) {
        let silent_ms = self.silence.ms;
        let silent: Vec<BusId> = self
            .sims
            .iter()
            .filter(|(_, sim)| now_ms.saturating_sub(sim.last_seen_ms) > silent_ms)
            .map(|(id, _)| id.clone())
            .collect();
        for id in silent {
            self.sims.remove(&id);
            self.snapshots.remove(&id);
            self.event(format!("sim {id} left"), now_ms);
        }
    }

    /// The wire message counts of the newest scrape of every page that is up and shows them.
    pub fn wire_totals(&self) -> WireTotals {
        let mut totals = WireTotals::default();
        for (url, page) in &self.pages {
            let Some((_, scrape)) = page.last.as_ref().filter(|_| page.up) else {
                continue;
            };
            let Some(since) = scrape.max(METRIC_WIRE_COUNTS_SINCE) else {
                continue;
            };
            totals.pages.push(url.clone());
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a Unix time in milliseconds and message counts are whole and positive"
            )]
            let since = since as u64;
            totals.since_unix_ms = Some(totals.since_unix_ms.map_or(since, |at| at.min(since)));
            for ([way, kind], count) in
                scrape.by_labels(METRIC_WIRE_MESSAGES, [WAY_LABEL, TYPE_LABEL])
            {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "message counts are whole and positive"
                )]
                let count = count as u64;
                *totals
                    .counts
                    .entry((way.to_owned(), kind.to_owned()))
                    .or_default() += count;
            }
        }
        totals
    }

    /// The view for the page.
    pub fn view(&self) -> LiveView {
        let deltas: Vec<&(f64, Scrape)> = self
            .pages
            .values()
            .filter(|page| page.up)
            .filter_map(|page| page.delta.as_ref())
            .collect();
        let rate = |metric: &str| {
            (!deltas.is_empty()).then(|| {
                deltas
                    .iter()
                    .map(|(seconds, delta)| delta.total(metric, None) / seconds)
                    .sum()
            })
        };
        let mut merged = Scrape::default();
        for (_, delta) in &deltas {
            merged.add(delta);
        }
        let (tick_avg_ms, tick_p99_ms) = ticks(&merged);
        let counts = self
            .snapshots
            .values()
            .filter_map(|snapshots| snapshots.counts)
            .fold(None, |sum: Option<[u64; MOB_STATES]>, counts| {
                let mut sum = sum.unwrap_or_default();
                for (total, count) in sum.iter_mut().zip(counts) {
                    *total += u64::from(count);
                }
                Some(sum)
            });
        let tiles = Tiles {
            sims: u32::try_from(self.sims.len()).unwrap_or(u32::MAX),
            players: self.sims.values().map(|sim| sim.players).sum(),
            bots: self.bots,
            cpu: self.cpu.clone(),
            tick_avg_ms,
            tick_p99_ms,
            datagrams_in_s: rate(METRIC_DATAGRAMS_IN),
            datagrams_out_s: rate(METRIC_DATAGRAMS_OUT),
            bytes_in_s: rate(METRIC_BYTES_IN),
            bytes_out_s: rate(METRIC_BYTES_OUT),
            members_s: rate(METRIC_BUNDLE_MEMBERS),
            mobs_awake: counts.map(|counts| counts.iter().skip(ASLEEP + 1).sum()),
            mobs_asleep: counts.map(|counts| counts[ASLEEP]),
        };
        LiveView {
            tiles,
            sims: self
                .sims
                .iter()
                .map(|(id, sim)| SimView {
                    id: id.to_string(),
                    players: sim.players,
                    max_players: sim.max_players,
                    level: sim.level.clone(),
                    layer: sim.layer,
                    blocks: sim.blocks.clone(),
                    takes_players: sim.takes_players,
                    late_permille: sim.late_permille,
                    instance_role: sim.instance_role,
                    instance: sim.running.as_ref().map(|running| running.instance),
                    game_mode: sim.game_mode(),
                    snapshots: self
                        .snapshots
                        .get(id)
                        .is_some_and(|snapshots| snapshots.shown_ms.is_some()),
                })
                .collect(),
            metrics: self
                .pages
                .iter()
                .map(|(url, page)| {
                    let (tick_avg_ms, tick_p99_ms) = page
                        .delta
                        .as_ref()
                        .filter(|_| page.up)
                        .map_or((None, None), |(_, delta)| ticks(delta));
                    MetricsView {
                        url: url.clone(),
                        up: page.up,
                        tick_avg_ms,
                        tick_p99_ms,
                    }
                })
                .collect(),
            table: self.table.clone(),
            players: self
                .snapshots
                .iter()
                .flat_map(|(sim, snapshots)| {
                    let game_mode = self.sims.get(sim).and_then(SimEntry::game_mode);
                    snapshots.players.iter().map(move |player| PlayerView {
                        entity: player.entity,
                        name: player.name.clone(),
                        bot: self.is_bot(&player.name),
                        sim: sim.to_string(),
                        layer: snapshots.layer,
                        game_mode: game_mode.clone(),
                        x: player.x,
                        y: player.y,
                        z: player.z,
                        dead: player.dead,
                        frozen: player.frozen,
                        health: player.health,
                        max_health: player.max_health,
                        target_entity: player.target_entity,
                    })
                })
                .collect(),
            mobs: self
                .snapshots
                .iter()
                .flat_map(|(sim, snapshots)| {
                    snapshots.mobs.iter().map(move |mob| MobView {
                        entity: mob.entity,
                        sim: sim.to_string(),
                        x: mob.x,
                        y: mob.y,
                        z: mob.z,
                        state: mob.state,
                        health: mob.health,
                        max_health: mob.max_health,
                        target_entity: mob.target_entity,
                    })
                })
                .collect(),
            events: self.events.iter().cloned().collect(),
            tick_budget_ms: ONE_TICK_SECONDS * MS_PER_SECOND,
        }
    }
}

/// The average and the 99th percentile tick time of a scrape change, in milliseconds; `None`
/// without ticks (an infinite bucket bound has no value either).
fn ticks(delta: &Scrape) -> (Option<f64>, Option<f64>) {
    let count = delta.total(&format!("{METRIC_TICK_SECONDS}{COUNT_SUFFIX}"), None);
    if count <= 0.0 {
        return (None, None);
    }
    let sum = delta.total(&format!("{METRIC_TICK_SECONDS}{SUM_SUFFIX}"), None);
    let p99 = delta
        .quantile(METRIC_TICK_SECONDS, P99)
        .filter(|bound| bound.is_finite())
        .map(|bound| bound * MS_PER_SECOND);
    (Some(sum / count * MS_PER_SECOND), p99)
}

#[cfg(test)]
mod tests {
    use nw_bus::{InstanceBeat, LayerTable, SimSlot};

    use super::*;

    const NOW: u64 = 1_000_000;

    const URL: &str = "http://127.0.0.1:9102/metrics";
    const OTHER_URL: &str = "http://127.0.0.1:9104/metrics";
    const SECOND_MS: u64 = 1_000;

    fn sim(name: &str) -> BusId {
        BusId::try_from(name.to_owned()).expect("id")
    }

    fn beat(name: &str, started_at_ms: u64, players: u32) -> SimHeartbeat {
        SimHeartbeat {
            id: sim(name),
            started_at_ms,
            players,
            max_players: 1000,
            level: "newworld_vitaeeterna".to_owned(),
            instance: None,
            layer: Some(LayerId::FIRST),
            blocks: Vec::new(),
            takes_players: true,
            late_permille: 0,
            mob_id_block: 1,
            snapshot_interval_ms: 0,
        }
    }

    fn player(entity: u64) -> SnapPlayer {
        SnapPlayer {
            entity,
            name: format!("Player{entity}"),
            x: 1.0,
            y: 2.0,
            z: 3.0,
            dead: false,
            frozen: false,
            health: 0,
            max_health: 0,
            target_entity: None,
        }
    }

    fn mob(entity: u64) -> SnapMob {
        SnapMob {
            entity,
            x: 1.0,
            y: 2.0,
            z: 3.0,
            state: 2,
            health: 10,
            max_health: 20,
            target_entity: None,
        }
    }

    fn part(time_ms: u64, part: u16, parts: u16, players: &[u64]) -> SimSnapshot {
        SimSnapshot {
            sim: sim("sim-a"),
            layer: Some(LayerId::FIRST),
            time_ms,
            part,
            parts,
            players: players.iter().copied().map(player).collect(),
            awake_mobs: vec![mob(100 + u64::from(part))],
            mob_counts: (part == 0).then_some([7, 1, 1, 0, 0, 0]),
        }
    }

    fn texts(view: &LiveView) -> Vec<&str> {
        view.events
            .iter()
            .map(|event| event.text.as_str())
            .collect()
    }

    #[test]
    fn the_sim_of_a_player_comes_from_its_snapshot() {
        let mut state = LiveState::default();
        state.snapshot_part(part(NOW, 0, 1, &[5, 6]));
        assert_eq!(
            state.sim_of_player(6).map(|sim| sim.to_string()),
            Some("sim-a".to_owned())
        );
        assert_eq!(state.sim_of_player(7), None);
    }

    /// Owner report 2026-12-19: a player dead in the quest trial on `inst-3` was not listed.
    /// Every player of every sim's snapshot is listed, the dead too, with its sim and the game
    /// mode of the instance that sim runs; a sim without a snapshot says so.
    #[test]
    fn players_of_an_instance_sim_are_listed_with_their_game_mode_and_dead_ones_too() {
        const INSTANCE: Uuid = Uuid::from_u128(0x7da1);
        const GAME_MODE: &str = "QuestGawain";
        const DEAD: u64 = 3039;
        const ALIVE: u64 = 5;
        let mut state = LiveState::default();
        state.heartbeat(beat("sim-a", 1, 1), NOW);
        state.heartbeat(
            SimHeartbeat {
                layer: None,
                instance: Some(InstanceBeat {
                    running: Some(RunningInstance {
                        instance: INSTANCE,
                        game_mode: GAME_MODE.to_owned(),
                        members: Vec::new(),
                        players: 1,
                        empty_for_ms: None,
                        open_for_ms: 0,
                        phase: 0,
                        capacity: 1,
                        ends_at_ms: None,
                        war: None,
                        run_ended: false,
                    }),
                }),
                ..beat("inst-3", 1, 1)
            },
            NOW,
        );
        state.heartbeat(
            SimHeartbeat {
                layer: None,
                instance: Some(InstanceBeat { running: None }),
                ..beat("inst-4", 1, 0)
            },
            NOW,
        );
        state.snapshot_part(part(NOW, 0, 1, &[ALIVE]));
        let view = state.view();
        assert!(
            !sim_of_view(&view, "inst-3").snapshots,
            "no snapshot of inst-3 yet"
        );
        let free = sim_of_view(&view, "inst-4");
        assert!(free.instance_role);
        assert_eq!(free.game_mode, None, "a free instance sim");
        state.snapshot_part(SimSnapshot {
            sim: sim("inst-3"),
            layer: None,
            players: vec![SnapPlayer {
                dead: true,
                ..player(DEAD)
            }],
            ..part(NOW, 0, 1, &[])
        });
        let view = state.view();
        let trial = sim_of_view(&view, "inst-3");
        assert!(trial.snapshots && trial.instance_role);
        assert_eq!(
            (trial.instance, trial.game_mode.as_deref()),
            (Some(INSTANCE), Some(GAME_MODE))
        );
        let dead = view
            .players
            .iter()
            .find(|player| player.entity == DEAD)
            .expect("the dead player is listed");
        assert!(dead.dead);
        assert_eq!(
            (dead.sim.as_str(), dead.game_mode.as_deref()),
            ("inst-3", Some(GAME_MODE))
        );
        let open = view
            .players
            .iter()
            .find(|player| player.entity == ALIVE)
            .expect("the open-world player");
        assert_eq!(
            (open.sim.as_str(), open.game_mode.as_deref()),
            ("sim-a", None)
        );
        assert_eq!(
            state.sim_of_player(DEAD).map(|sim| sim.to_string()),
            Some("inst-3".to_owned()),
            "GM commands find the dead player's instance sim"
        );
        assert!(state.player_named(&format!("Player{DEAD}")).is_some());
    }

    fn sim_of_view<'a>(view: &'a LiveView, id: &str) -> &'a SimView {
        view.sims.iter().find(|sim| sim.id == id).expect("sim")
    }

    #[test]
    fn started_after_counts_only_newer_starts() {
        let mut state = LiveState::default();
        state.heartbeat(beat("sim-a", 5, 0), NOW);
        state.heartbeat(beat("sim-b", 20, 0), NOW);
        assert_eq!(state.sim_ids(), ["sim-a", "sim-b"]);
        let ids = state.sim_ids();
        assert_eq!(state.started_after(&ids, 10), 1);
        state.heartbeat(beat("sim-a", 30, 0), NOW);
        assert_eq!(state.started_after(&ids, 10), 2);
        assert_eq!(state.started_after(&["sim-gone".to_owned()], 10), 0);
    }

    #[test]
    fn a_snapshot_shows_when_all_parts_arrived() {
        let mut state = LiveState::default();
        state.snapshot_part(part(NOW, 0, 2, &[1]));
        assert!(state.view().players.is_empty(), "one part of two");
        state.snapshot_part(part(NOW, 1, 2, &[2]));
        let view = state.view();
        assert_eq!(view.players.len(), 2);
        assert_eq!(view.mobs.len(), 2);
        assert_eq!(view.tiles.mobs_asleep, Some(7));
        assert_eq!(view.tiles.mobs_awake, Some(2));
    }

    #[test]
    fn an_old_part_after_a_new_snapshot_is_dropped() {
        let mut state = LiveState::default();
        state.snapshot_part(part(NOW, 0, 1, &[1]));
        state.snapshot_part(part(NOW + 100, 0, 2, &[2]));
        state.snapshot_part(part(NOW, 1, 2, &[3]));
        let shown: Vec<u64> = state.view().players.iter().map(|p| p.entity).collect();
        assert_eq!(
            shown,
            vec![1],
            "the older part did not complete the newer one"
        );
        state.snapshot_part(part(NOW - 100, 0, 1, &[4]));
        let shown: Vec<u64> = state.view().players.iter().map(|p| p.entity).collect();
        assert_eq!(
            shown,
            vec![1],
            "an older snapshot never replaces a newer one"
        );
    }

    #[test]
    fn the_view_gives_the_tick_budget() {
        const BUDGET_MS: f64 = 33.0;
        const TOLERANCE_MS: f64 = 1e-9;
        assert!((LiveState::default().view().tick_budget_ms - BUDGET_MS).abs() < TOLERANCE_MS);
    }

    #[test]
    fn players_with_a_bot_prefix_are_bots() {
        let mut state = LiveState::new(
            vec!["Adminbot".to_owned(), "Swarm".to_owned()],
            SimSilence::default(),
        );
        let mut snapshot = part(NOW, 0, 1, &[1, 2, 3]);
        snapshot.players[0].name = "Adminbotab".to_owned();
        snapshot.players[1].name = "Swarmxyz".to_owned();
        snapshot.players[2].name = "Ada".to_owned();
        state.snapshot_part(snapshot);
        let view = state.view();
        let marks: Vec<(&str, bool)> = view
            .players
            .iter()
            .map(|player| (player.name.as_str(), player.bot))
            .collect();
        assert_eq!(
            marks,
            vec![("Adminbotab", true), ("Swarmxyz", true), ("Ada", false)]
        );
    }

    #[test]
    fn a_silent_sim_leaves_with_one_event() {
        const INTERVAL_MS: u64 = 500;
        const MISSES: u32 = 4;
        let silence = SimSilence::of(INTERVAL_MS, MISSES);
        let mut state = LiveState::new(Vec::new(), silence);
        state.heartbeat(beat("sim-a", 1, 5), NOW);
        state.snapshot_part(part(NOW, 0, 1, &[1]));
        state.expire(NOW + silence.ms);
        assert_eq!(state.view().sims.len(), 1, "four misses are not yet silent");
        state.expire(NOW + silence.ms + 1);
        state.expire(NOW + silence.ms + 2);
        let view = state.view();
        assert!(view.sims.is_empty() && view.players.is_empty());
        let left = texts(&view)
            .iter()
            .filter(|text| text.contains("left"))
            .count();
        assert_eq!(left, 1);
    }

    #[test]
    fn a_restarted_sim_is_one_sim() {
        let mut state = LiveState::default();
        state.heartbeat(beat("sim-a", 1, 5), NOW);
        state.heartbeat(beat("sim-a", 2, 0), NOW + SECOND_MS);
        let view = state.view();
        assert_eq!(view.sims.len(), 1);
        assert_eq!(view.tiles.sims, 1);
        assert_eq!(view.tiles.players, 0);
        assert!(texts(&view).iter().any(|text| text.contains("restarted")));
    }

    fn tick_text(sum: f64, count: u64, fast: u64) -> String {
        format!(
            "sim_tick_seconds_bucket{{le=\"0.005\"}} {fast}\n\
             sim_tick_seconds_bucket{{le=\"0.033\"}} {count}\n\
             sim_tick_seconds_bucket{{le=\"+Inf\"}} {count}\n\
             sim_tick_seconds_sum {sum}\n\
             sim_tick_seconds_count {count}\n"
        )
    }

    #[test]
    fn tick_tiles_come_from_histogram_deltas() {
        let mut state = LiveState::default();
        state.scrape(URL, Ok(Scrape::parse(&tick_text(10.0, 1000, 990))), NOW);
        assert_eq!(
            state.view().tiles.tick_avg_ms,
            None,
            "one scrape has no change"
        );
        state.scrape(
            URL,
            Ok(Scrape::parse(&tick_text(10.2, 1100, 1000))),
            NOW + SECOND_MS,
        );
        let tiles = state.view().tiles;
        let avg = tiles.tick_avg_ms.expect("avg");
        assert!((avg - 2.0).abs() < 1e-6, "0.2 s over 100 ticks: {avg}");
        assert_eq!(tiles.tick_p99_ms, Some(33.0));
    }

    #[test]
    fn wire_totals_add_the_pages_that_show_them() {
        let page = |since: u64, handled: u64| {
            format!(
                "sim_wire_counts_since_unix_ms {since}\n\
                 sim_wire_messages_total{{way=\"handled\",type=\"1589\"}} {handled}\n\
                 sim_wire_messages_total{{way=\"sent\",type=\"2071\"}} 3\n"
            )
        };
        let mut state = LiveState::default();
        assert_eq!(state.wire_totals(), WireTotals::default());
        state.scrape(URL, Ok(Scrape::parse(&page(2_000, 5))), NOW);
        state.scrape(OTHER_URL, Ok(Scrape::parse(&page(1_000, 7))), NOW);
        state.scrape(
            "http://127.0.0.1:9100/metrics",
            Ok(Scrape::parse(&tick_text(1.0, 1, 1))),
            NOW,
        );
        let totals = state.wire_totals();
        assert_eq!(totals.pages, vec![URL.to_owned(), OTHER_URL.to_owned()]);
        assert_eq!(totals.since_unix_ms, Some(1_000));
        assert_eq!(
            totals.counts[&("handled".to_owned(), "1589".to_owned())],
            12
        );
        assert_eq!(totals.counts[&("sent".to_owned(), "2071".to_owned())], 6);
        state.scrape(URL, Err("connection refused".to_owned()), NOW + SECOND_MS);
        assert_eq!(state.wire_totals().pages, vec![OTHER_URL.to_owned()]);
    }

    #[test]
    fn rates_come_from_counter_deltas() {
        let counters = |packets: u64, bytes: u64, members: u64| {
            format!(
                "rep_gateway_datagrams_in_total {packets}\nrep_gateway_datagrams_out_total {packets}\n\
                 rep_gateway_bytes_in_total {bytes}\nrep_gateway_bytes_out_total {bytes}\n\
                 sim_bundle_members_total {members}\n"
            )
        };
        let mut state = LiveState::default();
        state.scrape(URL, Ok(Scrape::parse(&counters(100, 1000, 10))), NOW);
        state.scrape(
            URL,
            Ok(Scrape::parse(&counters(300, 5000, 70))),
            NOW + 2 * SECOND_MS,
        );
        let tiles = state.view().tiles;
        assert_eq!(tiles.datagrams_in_s, Some(100.0));
        assert_eq!(tiles.datagrams_out_s, Some(100.0));
        assert_eq!(tiles.bytes_in_s, Some(2000.0));
        assert_eq!(tiles.bytes_out_s, Some(2000.0));
        assert_eq!(tiles.members_s, Some(30.0));
    }

    #[test]
    fn a_down_metrics_port_gives_unknown_tiles() {
        let mut state = LiveState::default();
        let text = tick_text(10.0, 1000, 990);
        state.scrape(URL, Ok(Scrape::parse(&text)), NOW);
        state.scrape(OTHER_URL, Ok(Scrape::parse(&text)), NOW);
        state.scrape(URL, Err("connection refused".to_owned()), NOW + SECOND_MS);
        state.scrape(
            OTHER_URL,
            Ok(Scrape::parse(&tick_text(10.2, 1100, 1000))),
            NOW + SECOND_MS,
        );
        let view = state.view();
        let down = view.metrics.iter().find(|m| m.url == URL).expect("down");
        assert!(!down.up);
        assert_eq!((down.tick_avg_ms, down.tick_p99_ms), (None, None));
        let up = view
            .metrics
            .iter()
            .find(|m| m.url == OTHER_URL)
            .expect("up");
        assert!(up.up && up.tick_avg_ms.is_some());
        assert!(
            view.tiles.tick_avg_ms.is_some(),
            "the other page still counts"
        );
        let mut all_down = LiveState::default();
        all_down.scrape(URL, Err("refused".to_owned()), NOW);
        assert_eq!(all_down.view().tiles.tick_avg_ms, None);
        assert_eq!(all_down.view().tiles.bytes_in_s, None);
    }

    #[test]
    fn the_bot_tile_is_the_running_batch_total() {
        let mut state = LiveState::default();
        assert_eq!(state.view().tiles.bots, 0);
        state.bots(110);
        assert_eq!(state.view().tiles.bots, 110);
    }

    #[test]
    fn the_sim_of_a_point_comes_from_the_cell_table() {
        let mut state = LiveState::default();
        let second = LayerId::try_from(2).expect("layer");
        let at = |state: &LiveState, layer, x| state.sim_at(layer, Point { x, y: 10.0, z: 0.0 });
        assert_eq!(at(&state, LayerId::FIRST, 10.0), None, "no table yet");
        let slot = |name: &str| SimSlot {
            id: sim(name),
            generation: 1,
        };
        let layer = |layer, owners| LayerTable {
            layer,
            owners,
            closed: Vec::new(),
            full: false,
            players: 0,
        };
        state.table(
            CellTable {
                sims: vec![slot("sim-a"), slot("sim-b"), slot("sim-c")],
                blocks: vec![0, 1],
                layers: vec![
                    layer(LayerId::FIRST, vec![Some(0), Some(1)]),
                    layer(second, vec![Some(2), Some(2)]),
                ],
                ..CellTable::one_sim(slot("sim-a"), (2, 1), 1024.0)
            },
            NOW,
        );
        assert_eq!(at(&state, LayerId::FIRST, 10.0), Some(sim("sim-a")));
        assert_eq!(at(&state, LayerId::FIRST, 1500.0), Some(sim("sim-b")));
        assert_eq!(at(&state, second, 1500.0), Some(sim("sim-c")));
        assert_eq!(at(&state, second, 3000.0), None, "off the grid");
    }

    #[test]
    fn mobs_and_player_positions_come_from_snapshots() {
        let mut state = LiveState::default();
        state.snapshot_part(part(NOW, 0, 1, &[5]));
        assert_eq!(state.sim_of_mob(100), Some(sim("sim-a")));
        assert_eq!(state.sim_of_mob(9), None);
        let at = Point {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        };
        assert_eq!(state.player_place(5), Some((at, Some(LayerId::FIRST))));
        assert_eq!(state.player_place(6), None);
    }

    #[test]
    fn a_table_change_is_an_event_and_is_shown() {
        let mut state = LiveState::default();
        let slot = SimSlot {
            id: sim("sim-a"),
            generation: 1,
        };
        let table = CellTable {
            version: 3,
            ..CellTable::one_sim(slot, (2, 1), 1024.0)
        };
        state.table(table.clone(), NOW);
        state.table(table, NOW);
        let view = state.view();
        assert_eq!(view.table.as_ref().map(|t| t.version), Some(3));
        let changes = texts(&view)
            .iter()
            .filter(|text| text.contains("cell table"))
            .count();
        assert_eq!(changes, 1, "the same version again is not an event");
    }

    #[test]
    fn the_event_log_keeps_the_newest() {
        let mut state = LiveState::default();
        for n in 0..EVENTS_KEPT + 5 {
            state.event(format!("event {n}"), NOW);
        }
        let view = state.view();
        assert_eq!(view.events.len(), EVENTS_KEPT);
        assert_eq!(
            view.events.last().map(|e| e.text.as_str()),
            Some(format!("event {}", EVENTS_KEPT + 4).as_str())
        );
    }
}
