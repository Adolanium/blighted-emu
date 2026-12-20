// SPDX-License-Identifier: AGPL-3.0-or-later
//! The I/O of the instances in the director's loop: the requests of the sims, the group queries
//! to the social service, the openings and closings on the instance sims, the instance sim
//! processes the director starts and stops ([`crate::instances`] decides), and the matchmaking
//! queue of the arena ([`crate::matchmaking`] decides): its news to the players' sims and the
//! instance of each accepted match.
//!
//! The loop owns the instances, so two requests never take the same free sim; every bus call
//! runs in its own task and reports back to the loop ([`InstanceEvent`]).
//!
//! It also opens the instance of each territory war ([`crate::war_instances`] decides): it reads
//! the wars every [`WAR_READ_INTERVAL`], opens a due war's instance on a free instance sim of the
//! open world level, and tells every sim ([`WarInstanceNews`]) so they move the roster in. After
//! each read it steps the territories' darkness and fills the invasions' rosters
//! ([`crate::invasions`]).

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nw_bus::{
    Bus, BusId, EntranceRunNews, GroupAnswer, GroupQuery, Incoming, InstanceCommand,
    InstanceOpened, InstanceRefusal, InstanceReply, InstanceRequest, QueueCall, QueueNews,
    QueueNewsKind, SimSlot, WAR_GAME_MODE, WarInstance, WarInstanceNews, subject,
};
use nw_content::war_forts::WarForts;
use nw_db::{DbError, PgPool, TerritoryWar, territory_wars};
use nw_world::dungeon_scripts::OPEN_WORLD_LEVEL;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::instances::{
    Decision, InstanceSettings, InstanceTable, Instances, Launch, LaunchSettings, Launches,
    OpenInstance, granted,
};
use crate::matchmaking::{MatchOpening, Matchmaker, OpenedMatch, Outcome};
use crate::sims::SimRegistry;
use crate::war_instances::{WarInstances, WarOpening};

/// Instance events that may wait for the loop.
pub const INSTANCE_QUEUE: usize = 256;
/// Metric: instance requests by `result`.
pub const METRIC_INSTANCE_REQUESTS: &str = "director_instance_requests_total";
/// Metric: open instances.
pub const METRIC_INSTANCES: &str = "director_instances";
/// Metric: instance sims the director started and runs.
pub const METRIC_LAUNCHED_SIMS: &str = "director_launched_sims";
/// Metric: players in the matchmaking queue.
pub const METRIC_QUEUED: &str = "director_queued_players";
/// Metric: arena matches opened, by `result`.
pub const METRIC_MATCHES: &str = "director_matches_total";
const OPENED: &str = "opened";
const NOT_OPENED: &str = "not_opened";
const RESULT_LABEL: &str = "result";
const GRANTED: &str = "granted";
/// The environment variables of a started instance sim (`NW_SIM_` overrides of
/// `config/sim.toml`).
const SIM_ID_ENV: &str = "NW_SIM_SIM_ID";
const SIM_LEVEL_ENV: &str = "NW_SIM_LEVEL";
const SIM_ROLE_ENV: &str = "NW_SIM_ROLE";
const SIM_METRICS_ENV: &str = "NW_SIM_METRICS_LISTEN";
/// The sim's `admin.snapshot_interval_ms`.
const SIM_SNAPSHOT_ENV: &str = "NW_SIM_ADMIN__SNAPSHOT_INTERVAL_MS";
/// The role value of an instance sim.
const INSTANCE_ROLE: &str = "instance";
/// A started sim's metrics on a port the system picks, so many sims share one host.
const ANY_LOCAL_PORT: &str = "127.0.0.1:0";
/// The smallest phase id: a phase id must not be 0 (the client drops a 0-phase entry).
const MIN_PHASE: u64 = 1;
/// How often the director reads the wars for their instances (an operator value: a war's
/// instance opens at most this late).
pub const WAR_READ_INTERVAL: Duration = Duration::from_secs(10);
/// Metric: war instances opened, by `result`.
pub const METRIC_WAR_INSTANCES: &str = "director_war_instances_total";

/// A result of a bus call of the instances, for the loop.
#[derive(Debug)]
pub enum InstanceEvent {
    /// The social service answered the group query of `request`.
    Grouped {
        /// The request.
        request: Incoming<InstanceRequest>,
        /// The group, or why there is none.
        group: Result<GroupAnswer, InstanceRefusal>,
    },
    /// The instance sim answered the opening of `instance`.
    Opened {
        /// The instance.
        instance: Uuid,
        /// Whether it opened.
        ok: bool,
    },
    /// The instance sim answered the opening of the arena match `match_id`.
    MatchOpened {
        /// The match.
        match_id: Uuid,
        /// Its instance.
        instance: OpenInstance,
        /// Whether it opened.
        ok: bool,
    },
    /// The wars were read ([`WAR_READ_INTERVAL`]).
    WarsRead(Result<Vec<TerritoryWar>, DbError>),
    /// The instance sim answered the opening of the instance of war `war`.
    WarOpened {
        /// The war.
        war: WarInstance,
        /// Its instance.
        instance: OpenInstance,
        /// Whether it opened.
        ok: bool,
    },
    /// The admission of `character` to `instance` did not reach its sim.
    AdmitFailed {
        /// The instance.
        instance: Uuid,
        /// The character.
        character: Uuid,
    },
}

/// A request that waits for the opening of its group's instance, with its group.
type Waiting = (Incoming<InstanceRequest>, GroupAnswer);

/// A request that found no free instance sim and waits for one the director started, with its
/// group, until its deadline.
struct Held {
    request: Incoming<InstanceRequest>,
    group: GroupAnswer,
    until: Instant,
}

/// An accepted match that found no free instance sim and waits for one the director started,
/// until its deadline.
struct HeldMatch {
    opening: MatchOpening,
    until: Instant,
}

/// The instances of the loop with their bus and processes.
pub struct InstanceLoop {
    settings: Option<InstanceSettings>,
    world_id: Uuid,
    bus: Bus,
    instances: Instances,
    launches: Launches,
    children: HashMap<BusId, Child>,
    /// The instance sims it stopped that the registry still holds: a stopped sim stays in the
    /// registry until its silence time, and gets no instance in that time.
    stopped: HashSet<BusId>,
    events: mpsc::Sender<InstanceEvent>,
    /// The requests that wait for an instance's opening, by instance.
    waiting: HashMap<Uuid, Vec<Waiting>>,
    /// The requests that wait for a starting instance sim.
    held: Vec<Held>,
    /// The accepted matches that wait for a starting instance sim.
    held_matches: Vec<HeldMatch>,
    /// The matchmaking queue of the arena.
    matchmaker: Matchmaker,
    /// The territory wars' instances; `None` when the loop reads no war.
    wars: Option<WarLink>,
}

/// What the loop needs for the wars' instances.
struct WarLink {
    /// The world database the wars are read from.
    db: PgPool,
    /// The forts a capture shows: a war of another fort gets no instance.
    forts: WarForts,
    /// The territories whose fort has an invasion.
    invadable: std::collections::BTreeSet<u16>,
    /// The wars that have an instance or wait for one.
    instances: WarInstances,
    /// When the next read is due.
    next_read: Instant,
    /// A read runs.
    reading: bool,
}

impl InstanceLoop {
    /// The instances of world `world_id`; `settings` is `None` for a world without instances.
    pub fn new(
        settings: Option<InstanceSettings>,
        world_id: Uuid,
        bus: Bus,
        events: mpsc::Sender<InstanceEvent>,
    ) -> Self {
        Self {
            settings,
            world_id,
            bus,
            instances: Instances::default(),
            launches: Launches::default(),
            children: HashMap::new(),
            stopped: HashSet::new(),
            events,
            waiting: HashMap::new(),
            held: Vec::new(),
            held_matches: Vec::new(),
            matchmaker: Matchmaker::default(),
            wars: None,
        }
    }

    /// The loop that also opens the instances of the territory wars of `db`, for the forts of
    /// its settings (none in a world without instances).
    #[must_use]
    pub fn with_wars(mut self, db: PgPool) -> Self {
        let Some((forts, invadable)) = self.settings.as_ref().map(|settings| {
            (
                settings.war_forts.clone(),
                settings.invasion_territories.clone(),
            )
        }) else {
            return self;
        };
        self.wars = Some(WarLink {
            db,
            forts,
            invadable,
            instances: WarInstances::default(),
            next_read: Instant::now(),
            reading: false,
        });
        self
    }

    /// The open instances, for a join.
    pub fn table(&self) -> InstanceTable {
        self.instances.table()
    }

    /// A sim's request: a solo game mode goes on at once, a group one after the group query.
    pub fn request(&mut self, request: Incoming<InstanceRequest>, sims: &SimRegistry) {
        let Some(timeout) = self
            .settings
            .as_ref()
            .map(|settings| settings.group_timeout)
        else {
            self.reply(
                request,
                InstanceReply::Refused {
                    reason: InstanceRefusal::NoInstanceSim,
                },
            );
            return;
        };
        self.launches.wanted(&request.message.level, Instant::now());
        if request.message.capacity <= 1 {
            self.decide(request, Ok(GroupAnswer::Alone), sims, None);
            return;
        }
        let (bus, events) = (self.bus.clone(), self.events.clone());
        let query = GroupQuery {
            character: request.message.requester,
        };
        let subject = subject::social_group(self.world_id);
        tokio::spawn(async move {
            let group = bus
                .request::<GroupQuery, GroupAnswer>(subject, &query, timeout)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "group query failed");
                    InstanceRefusal::GroupTimeout
                });
            // The loop may have stopped; then the answer no longer matters.
            let _ = events.send(InstanceEvent::Grouped { request, group }).await;
        });
    }

    /// A result of a bus call.
    pub fn event(&mut self, event: InstanceEvent, sims: &SimRegistry) {
        match event {
            InstanceEvent::Grouped { request, group } => self.decide(request, group, sims, None),
            InstanceEvent::Opened { instance, ok } => {
                self.instances.opened(instance, ok, |slot| sims.beats(slot));
                metrics::gauge!(METRIC_INSTANCES).set(self.instances.len() as f64);
                // The requests that waited get what the first one got: a decision on the
                // confirmed instance, or the same refusal.
                for (request, group) in self.waiting.remove(&instance).unwrap_or_default() {
                    if ok {
                        self.decide(request, Ok(group), sims, None);
                    } else {
                        self.reply(
                            request,
                            InstanceReply::Refused {
                                reason: InstanceRefusal::OpenFailed,
                            },
                        );
                    }
                }
            }
            InstanceEvent::MatchOpened {
                match_id,
                instance,
                ok,
            } => {
                self.instances
                    .opened(instance.id, ok, |slot| sims.beats(slot));
                metrics::gauge!(METRIC_INSTANCES).set(self.instances.len() as f64);
                let result = if ok { OPENED } else { NOT_OPENED };
                metrics::counter!(METRIC_MATCHES, RESULT_LABEL => result).increment(1);
                let opened = ok.then(|| OpenedMatch {
                    instance: instance.id,
                    sim: instance.sim.clone(),
                    phase: instance.phase,
                });
                let outcomes = self.matchmaker.opened(match_id, opened);
                self.carry_out(outcomes, sims);
            }
            InstanceEvent::AdmitFailed {
                instance,
                character,
            } => self.instances.remove_member(instance, character),
            InstanceEvent::WarsRead(read) => self.wars_read(read, sims),
            InstanceEvent::WarOpened { war, instance, ok } => {
                self.instances
                    .opened(instance.id, ok, |slot| sims.beats(slot));
                metrics::gauge!(METRIC_INSTANCES).set(self.instances.len() as f64);
                let result = if ok { OPENED } else { NOT_OPENED };
                metrics::counter!(METRIC_WAR_INSTANCES, RESULT_LABEL => result).increment(1);
                if let Some(link) = self.wars.as_mut() {
                    link.instances.opened(war.war, ok.then_some(instance.id));
                }
                if ok {
                    tracing::info!(war = %war.war, territory = war.territory, instance = %instance.id, sim = %instance.sim.id, "war instance opened");
                    self.publish_war_news(WarInstanceNews {
                        war,
                        instance: instance.id,
                        sim: instance.sim.clone(),
                        phase: instance.phase,
                    });
                }
            }
        }
    }

    /// Starts a read of the wars when one is due and none runs.
    fn read_wars(&mut self) {
        let Some(link) = self.wars.as_mut() else {
            return;
        };
        let now = Instant::now();
        if link.reading || now < link.next_read {
            return;
        }
        link.reading = true;
        link.next_read = now + WAR_READ_INTERVAL;
        let (db, events) = (link.db.clone(), self.events.clone());
        let invadable = link.invadable.clone();
        tokio::spawn(async move {
            let now_ms = unix_ms();
            let mut read = territory_wars(&db, now_ms).await;
            if let Ok(wars) = &read {
                match crate::invasions::step(&db, wars, &invadable, now_ms).await {
                    Ok(true) => read = territory_wars(&db, now_ms).await,
                    Ok(false) => {}
                    Err(error) => tracing::warn!(%error, "darkness not stepped"),
                }
            }
            // The loop may have stopped; then the wars no longer matter.
            let _ = events.send(InstanceEvent::WarsRead(read)).await;
        });
    }

    /// The wars that a read found: the instance of each due war opens.
    fn wars_read(&mut self, read: Result<Vec<TerritoryWar>, DbError>, sims: &SimRegistry) {
        let running: Vec<(Uuid, Uuid)> = self.instances.wars().collect();
        let Some(link) = self.wars.as_mut() else {
            return;
        };
        link.reading = false;
        let wars = match read {
            Ok(wars) => wars,
            Err(error) => {
                tracing::warn!(%error, "territory wars not read");
                return;
            }
        };
        link.instances.sync(running.into_iter());
        let late = link.instances.late_members(&wars, |instance| {
            self.instances
                .get(&instance)
                .map(|open| open.members.clone())
        });
        let openings = link.instances.due(&wars, &link.forts, unix_ms());
        for (instance, character) in late {
            self.admit_late_member(instance, character);
        }
        for opening in openings {
            self.open_war(opening, sims);
        }
    }

    /// Opens the instance of the war of `opening` on a free instance sim of the open world level.
    fn open_war(&mut self, opening: WarOpening, sims: &SimRegistry) {
        let Some(timeout) = self.settings.as_ref().map(|settings| settings.open_timeout) else {
            return;
        };
        let request = InstanceRequest {
            game_mode: WAR_GAME_MODE.to_owned(),
            level: OPEN_WORLD_LEVEL.to_owned(),
            requester: opening.war.war,
            capacity: u32::try_from(opening.members.len()).unwrap_or(u32::MAX),
            min_group: 0,
            timeout_seconds: None,
        };
        self.launches.wanted(OPEN_WORLD_LEVEL, Instant::now());
        let free = self.free_sims(sims, OPEN_WORLD_LEVEL);
        let war = opening.war;
        let opened = self.instances.open_war(
            war,
            &request,
            (opening.members, opening.ends_at_ms),
            &free,
            (Uuid::new_v4(), random_phase()),
            unix_ms(),
        );
        let open = match opened {
            Ok(open) => open,
            Err(reason) => {
                tracing::warn!(war = %war.war, territory = war.territory, ?reason, "war instance not opened");
                metrics::counter!(METRIC_WAR_INSTANCES, RESULT_LABEL => NOT_OPENED).increment(1);
                if let Some(link) = self.wars.as_mut() {
                    link.instances.opened(war.war, None);
                }
                return;
            }
        };
        let (bus, world_id, events) = (self.bus.clone(), self.world_id, self.events.clone());
        tokio::spawn(async move {
            let ok = open_on_sim(&bus, world_id, timeout, &open).await;
            let _ = events
                .send(InstanceEvent::WarOpened {
                    war,
                    instance: open,
                    ok,
                })
                .await;
        });
    }

    /// `character` came onto the roster of the war that `instance` runs after its opening: the
    /// instance takes it too, as the open-world sim invites every player of the roster.
    fn admit_late_member(&mut self, instance: Uuid, character: Uuid) {
        let Some(open) = self.instances.add_member(instance, character) else {
            return;
        };
        tracing::info!(%instance, %character, "war roster member admitted after the opening");
        let (bus, world_id, events) = (self.bus.clone(), self.world_id, self.events.clone());
        tokio::spawn(async move {
            admit_on_sim(&bus, world_id, &events, &open, character).await;
        });
    }

    fn publish_war_news(&self, news: WarInstanceNews) {
        let (bus, world_id) = (self.bus.clone(), self.world_id);
        tokio::spawn(async move {
            if let Err(error) = bus.publish(subject::sims_war(world_id), &news).await {
                tracing::warn!(%error, war = %news.war.war, "war instance news not sent");
            }
        });
    }

    /// A queue call of a sim's player. In a world without instances no match can open: a join
    /// is dropped at once (Inferred: the closest retail end of a queue).
    pub fn queue_call(&mut self, call: QueueCall, sims: &SimRegistry) {
        let Some(settings) = self.settings.clone() else {
            if let QueueCall::Join(join) = call {
                let news = QueueNews {
                    character: join.character,
                    game_mode: join.game_mode,
                    kind: QueueNewsKind::Dropped,
                };
                self.publish_news(join.sim, news);
            }
            return;
        };
        let outcomes = match call {
            QueueCall::Join(join) => {
                self.launches.wanted(&join.level, Instant::now());
                self.matchmaker.join(join);
                self.matchmaker
                    .tick(&settings.queues, unix_ms(), Uuid::new_v4)
            }
            QueueCall::Leave { character } => self.matchmaker.leave(character),
            QueueCall::Accept {
                character,
                match_id,
            } => self.matchmaker.accept(character, match_id),
        };
        metrics::gauge!(METRIC_QUEUED).set(self.matchmaker.queued() as f64);
        self.carry_out(outcomes, sims);
    }

    /// Sends the news and opens the matches of `outcomes`.
    fn carry_out(&mut self, outcomes: Vec<Outcome>, sims: &SimRegistry) {
        for outcome in outcomes {
            match outcome {
                Outcome::News { sim, news } => self.publish_news(sim, news),
                Outcome::Open(opening) => self.open_match(opening, sims, None),
            }
        }
    }

    fn publish_news(&self, sim: BusId, news: QueueNews) {
        let (bus, world_id) = (self.bus.clone(), self.world_id);
        tokio::spawn(async move {
            if let Err(error) = bus.publish(subject::sim_queue(world_id, &sim), &news).await {
                tracing::warn!(%error, character = %news.character, "queue news not sent");
            }
        });
    }

    /// Opens the instance of the accepted match `opening` on a free instance sim of its level; a
    /// match that finds none waits for one the director starts until `held_until` (a new one
    /// from the launch settings when `None`), as an instance request does
    /// ([`InstanceLoop::hold`]), and is cancelled after it.
    ///
    /// Bug, PC 2026-12-13 05:43:51 to 05:43:55: with no free instance sim, each match was
    /// cancelled at once and its players queued again; the queue formed a new match each second
    /// (five "match found" pops) until the started sim beat.
    fn open_match(
        &mut self,
        opening: MatchOpening,
        sims: &SimRegistry,
        held_until: Option<Instant>,
    ) {
        let Some(timeout) = self.settings.as_ref().map(|settings| settings.open_timeout) else {
            return;
        };
        let request = InstanceRequest {
            game_mode: opening.game_mode.clone(),
            level: opening.level.clone(),
            requester: opening.members.first().copied().unwrap_or(opening.match_id),
            capacity: u32::try_from(opening.members.len()).unwrap_or(u32::MAX),
            min_group: 0,
            timeout_seconds: None,
        };
        self.launches.wanted(&opening.level, Instant::now());
        let free = self.free_sims(sims, &opening.level);
        let opened = self.instances.open_match(
            opening.match_id,
            &request,
            opening.members.clone(),
            &free,
            (Uuid::new_v4(), random_phase()),
            unix_ms(),
        );
        let open = match opened {
            Ok(open) => open,
            Err(InstanceRefusal::NoInstanceSim)
                if let Some(until) = self.start_wait_until(&opening.level, sims, held_until) =>
            {
                if held_until.is_none() {
                    tracing::info!(match_id = %opening.match_id, level = %opening.level, "match waits for a starting sim");
                }
                self.held_matches.push(HeldMatch { opening, until });
                return;
            }
            Err(reason) => {
                tracing::warn!(match_id = %opening.match_id, level = %opening.level, ?reason, "match not opened");
                metrics::counter!(METRIC_MATCHES, RESULT_LABEL => NOT_OPENED).increment(1);
                let outcomes = self.matchmaker.opened(opening.match_id, None);
                self.carry_out(outcomes, sims);
                return;
            }
        };
        let (bus, world_id, events) = (self.bus.clone(), self.world_id, self.events.clone());
        let match_id = opening.match_id;
        tokio::spawn(async move {
            let ok = open_on_sim(&bus, world_id, timeout, &open).await;
            let _ = events
                .send(InstanceEvent::MatchOpened {
                    match_id,
                    instance: open,
                    ok,
                })
                .await;
        });
    }

    /// Decides `request` with its group `group`; a request that finds no free instance sim
    /// waits for one the director starts until `held_until` (a new one from the launch
    /// settings when `None`).
    fn decide(
        &mut self,
        request: Incoming<InstanceRequest>,
        group: Result<GroupAnswer, InstanceRefusal>,
        sims: &SimRegistry,
        held_until: Option<Instant>,
    ) {
        let group = match group {
            Ok(group) => group,
            Err(reason) => {
                self.reply(request, InstanceReply::Refused { reason });
                return;
            }
        };
        let free = self.free_sims(sims, &request.message.level);
        let ids = (Uuid::new_v4(), random_phase());
        let decision = self
            .instances
            .decide(&request.message, &group, &free, ids, unix_ms());
        for left in self.instances.take_left() {
            self.close(left.sim, left.instance);
        }
        match decision {
            Decision::Reply(InstanceReply::Refused {
                reason: InstanceRefusal::NoInstanceSim,
            }) => self.hold(request, group, sims, held_until),
            Decision::Reply(reply) => self.reply(request, reply),
            Decision::Wait { instance } => self
                .waiting
                .entry(instance)
                .or_default()
                .push((request, group)),
            Decision::AddMember {
                instance,
                character,
            } => {
                let open = self
                    .instances
                    .add_member(instance.id, character)
                    .unwrap_or(instance);
                let (bus, world_id, events) =
                    (self.bus.clone(), self.world_id, self.events.clone());
                tokio::spawn(async move {
                    let reply = if admit_on_sim(&bus, world_id, &events, &open, character).await {
                        granted(&open, false)
                    } else {
                        // Inferred: the sim never heard of the member, so the entrance answers
                        // as for a failed opening (`EntranceActivationFailure`).
                        InstanceReply::Refused {
                            reason: InstanceRefusal::OpenFailed,
                        }
                    };
                    answer(&bus, &request, &reply).await;
                });
            }
            Decision::Open(open) => {
                let Some(timeout) = self.settings.as_ref().map(|settings| settings.open_timeout)
                else {
                    self.instances
                        .opened(open.id, false, |slot| sims.beats(slot));
                    self.reply(
                        request,
                        InstanceReply::Refused {
                            reason: InstanceRefusal::NoInstanceSim,
                        },
                    );
                    return;
                };
                let (bus, world_id, events) =
                    (self.bus.clone(), self.world_id, self.events.clone());
                tokio::spawn(async move {
                    let ok = open_on_sim(&bus, world_id, timeout, &open).await;
                    let _ = events
                        .send(InstanceEvent::Opened {
                            instance: open.id,
                            ok,
                        })
                        .await;
                    let reply = if ok {
                        tracing::info!(
                            instance = %open.id,
                            game_mode = %open.game_mode,
                            sim = %open.sim.id,
                            "instance opened"
                        );
                        granted(&open, true)
                    } else {
                        InstanceReply::Refused {
                            reason: InstanceRefusal::OpenFailed,
                        }
                    };
                    answer(&bus, &request, &reply).await;
                });
            }
        }
    }

    /// `request` (group `group`) found no free instance sim: the director starts the sims its
    /// level lacks at once, and the request waits while one of them starts
    /// ([`InstanceLoop::start_wait_until`]); else it is refused.
    fn hold(
        &mut self,
        request: Incoming<InstanceRequest>,
        group: GroupAnswer,
        sims: &SimRegistry,
        held_until: Option<Instant>,
    ) {
        let level = request.message.level.clone();
        match self.start_wait_until(&level, sims, held_until) {
            Some(until) => {
                if held_until.is_none() {
                    tracing::info!(%level, game_mode = %request.message.game_mode, "instance request waits for a starting sim");
                }
                self.held.push(Held {
                    request,
                    group,
                    until,
                });
            }
            None => self.reply(
                request,
                InstanceReply::Refused {
                    reason: InstanceRefusal::NoInstanceSim,
                },
            ),
        }
    }

    /// Until when something of `level` that found no free instance sim waits: the director
    /// starts the sims the level lacks at once, and it waits until `held_until` (or the launch
    /// settings' start wait from now) while one of them starts; `None` when no sim of the level
    /// starts or the wait is over.
    fn start_wait_until(
        &mut self,
        level: &str,
        sims: &SimRegistry,
        held_until: Option<Instant>,
    ) -> Option<Instant> {
        let now = Instant::now();
        let launch = self
            .settings
            .as_ref()
            .and_then(|settings| settings.launch.clone())?;
        self.launch(&launch, sims);
        let until = held_until.or_else(|| now.checked_add(launch.start_wait))?;
        let starting = self
            .launches
            .starting(level, |id| sims.level_of(id).is_some());
        (starting && now < until).then_some(until)
    }

    /// Opens again the held matches whose level has a free instance sim now, or whose sim did
    /// not come in time (they are cancelled); a match its queue gave up meanwhile (an accept
    /// window that ended) is dropped.
    fn release_held_matches(&mut self, sims: &SimRegistry) {
        for held in std::mem::take(&mut self.held_matches) {
            if !self.matchmaker.holds(held.opening.match_id) {
                tracing::info!(match_id = %held.opening.match_id, "held match left its queue");
                continue;
            }
            if self.free_sims(sims, &held.opening.level).is_empty() && Instant::now() < held.until {
                self.held_matches.push(held);
                continue;
            }
            self.open_match(held.opening, sims, Some(held.until));
        }
    }

    /// Decides again the held requests whose level has a free instance sim now; the ones whose
    /// sim did not come in time are refused.
    fn release_held(&mut self, sims: &SimRegistry) {
        for held in std::mem::take(&mut self.held) {
            if self.free_sims(sims, &held.request.message.level).is_empty()
                && Instant::now() < held.until
            {
                self.held.push(held);
                continue;
            }
            self.decide(held.request, Ok(held.group), sims, Some(held.until));
        }
    }

    fn reply(&self, request: Incoming<InstanceRequest>, reply: InstanceReply) {
        let bus = self.bus.clone();
        tokio::spawn(async move { answer(&bus, &request, &reply).await });
    }

    /// Each heartbeat interval: ends the instances that ran out of time or stayed empty, adopts
    /// the ones a restarted director does not know, tells the sims' dungeon entrances which
    /// instances ended, starts and stops instance sims, and runs the matchmaking queue (the
    /// accept windows that ended, the matches it can form).
    pub fn timer(&mut self, sims: &SimRegistry) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let outcomes = self
            .matchmaker
            .tick(&settings.queues, unix_ms(), Uuid::new_v4);
        metrics::gauge!(METRIC_QUEUED).set(self.matchmaker.queued() as f64);
        self.carry_out(outcomes, sims);
        self.read_wars();
        let running = sims.running_instances();
        self.instances
            .adopt(&running, |slot| sims.level_of(&slot.id));
        for closing in self
            .instances
            .review(&running, &settings, unix_ms(), |slot| sims.beats(slot))
        {
            self.close(closing.sim, closing.instance);
            self.instances.closed(closing.instance);
        }
        for instance in self.instances.take_ended() {
            self.publish_run_end(instance);
        }
        metrics::gauge!(METRIC_INSTANCES).set(self.instances.len() as f64);
        if let Some(launch) = &settings.launch {
            self.launch(launch, sims);
        }
        self.release_held(sims);
        self.release_held_matches(sims);
    }

    /// Tells every sim that the run of `instance` ended: its entrance drops it.
    fn publish_run_end(&self, instance: Uuid) {
        let (bus, world_id) = (self.bus.clone(), self.world_id);
        tokio::spawn(async move {
            let news = EntranceRunNews::Ended { instance };
            if let Err(error) = bus
                .publish(subject::sims_entrance_runs(world_id), &news)
                .await
            {
                tracing::warn!(%error, %instance, "entrance run end not sent");
            }
        });
    }

    fn close(&self, sim: SimSlot, instance: Uuid) {
        let (bus, world_id) = (self.bus.clone(), self.world_id);
        tokio::spawn(async move {
            let command = InstanceCommand::Close { instance };
            if let Err(error) = bus
                .publish(subject::sim_instance(world_id, &sim.id), &command)
                .await
            {
                tracing::warn!(%error, %instance, "instance close not sent");
            }
        });
    }

    /// The free instance sims of `level` that can take an instance ([`running`]).
    fn free_sims(&self, sims: &SimRegistry, level: &str) -> Vec<SimSlot> {
        running(sims.free_instance_sims(level), &self.stopped)
    }

    fn launch(&mut self, settings: &LaunchSettings, sims: &SimRegistry) {
        self.children.retain(|id, child| match child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                tracing::warn!(sim = %id, %status, "started instance sim exited");
                false
            }
            Err(error) => {
                tracing::warn!(sim = %id, %error, "started instance sim cannot be checked");
                false
            }
        });
        let exited: Vec<BusId> = self
            .launches
            .started()
            .filter(|id| !self.children.contains_key(*id))
            .cloned()
            .collect();
        let now = Instant::now();
        for id in &exited {
            // A sim that exits before its first beat is not in the registry.
            self.launches.exited(id, sims.level_of(id).is_some(), now);
        }
        // A sim that just got an instance is not free, though its heartbeat does not show the
        // instance yet: stopping it would end that instance.
        self.stopped.retain(|id| sims.level_of(id).is_some());
        let idle = |level: &str| -> Vec<SimSlot> {
            running(sims.free_instance_sims(level), &self.stopped)
                .into_iter()
                .filter(|slot| !self.instances.holds(slot))
                .collect()
        };
        let free = |level: &str| u32::try_from(idle(level).len()).unwrap_or(u32::MAX);
        let live = |id: &BusId| sims.level_of(id).is_some();
        let snapshot_interval_ms = sims.admin_snapshot_interval_ms();
        for Launch { id, level } in self.launches.to_start(settings, free, live, now) {
            match start_sim(settings, &id, &level, snapshot_interval_ms) {
                Ok(child) => {
                    tracing::info!(sim = %id, %level, "instance sim started");
                    self.children.insert(id, child);
                }
                Err(error) => {
                    tracing::warn!(sim = %id, %level, %error, "instance sim not started");
                    self.launches.exited(&id, false, now);
                }
            }
        }
        for id in self.launches.to_stop(settings, idle, now) {
            if let Some(mut child) = self.children.remove(&id) {
                tracing::info!(sim = %id, "free instance sim stopped");
                if let Err(error) = child.start_kill() {
                    tracing::warn!(sim = %id, %error, "instance sim not stopped");
                }
                self.stopped.insert(id);
            }
        }
        metrics::gauge!(METRIC_LAUNCHED_SIMS).set(self.children.len() as f64);
    }
}

/// The sims of `free` that the loop did not stop.
///
/// Bug, game VM 2026-11-28: the loop stopped a free instance sim and in the next second gave
/// a new arena match to that same sim (12 times). The sim's last beats held it in the list of
/// free sims for about 3 s; the open got `NoResponders` and the match ended at once.
fn running(free: Vec<SimSlot>, stopped: &HashSet<BusId>) -> Vec<SimSlot> {
    free.into_iter()
        .filter(|slot| !stopped.contains(&slot.id))
        .collect()
}

/// Asks the sim of `open` to run it (within `timeout`); whether it does.
/// Tells the sim of `open` that `character` may enter it; whether the command went out. A command
/// that did not go out takes the member off the instance again ([`InstanceEvent::AdmitFailed`]).
async fn admit_on_sim(
    bus: &Bus,
    world_id: Uuid,
    events: &mpsc::Sender<InstanceEvent>,
    open: &OpenInstance,
    character: Uuid,
) -> bool {
    let command = InstanceCommand::Admit {
        instance: open.id,
        character,
    };
    match bus
        .publish(subject::sim_instance(world_id, &open.sim.id), &command)
        .await
    {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, instance = %open.id, %character, "instance member not sent");
            // The loop may have stopped; then the member no longer matters.
            let _ = events
                .send(InstanceEvent::AdmitFailed {
                    instance: open.id,
                    character,
                })
                .await;
            false
        }
    }
}

async fn open_on_sim(
    bus: &Bus,
    world_id: Uuid,
    timeout: std::time::Duration,
    open: &OpenInstance,
) -> bool {
    let command = match open.war {
        Some(war) => InstanceCommand::OpenWar {
            instance: open.id,
            phase: open.phase,
            members: open.members.clone(),
            ends_at_ms: open.ends_at_ms,
            war,
        },
        None => InstanceCommand::Open {
            instance: open.id,
            game_mode: open.game_mode.clone(),
            phase: open.phase,
            members: open.members.clone(),
            ends_at_ms: open.ends_at_ms,
        },
    };
    let opened = bus
        .request::<InstanceCommand, InstanceOpened>(
            subject::sim_instance(world_id, &open.sim.id),
            &command,
            timeout,
        )
        .await;
    let ok = matches!(opened, Ok(InstanceOpened::Opened));
    if !ok {
        tracing::warn!(instance = %open.id, sim = %open.sim.id, ?opened, "instance not opened");
    }
    ok
}

/// Starts one instance sim process of `level` with id `id`, with the admin snapshot interval of
/// the open-map sims when they send snapshots
/// ([`SimRegistry::admin_snapshot_interval_ms`]).
fn start_sim(
    settings: &LaunchSettings,
    id: &BusId,
    level: &str,
    snapshot_interval_ms: Option<u64>,
) -> std::io::Result<Child> {
    let mut command = Command::new(&settings.program);
    command.args(&settings.args);
    for (name, value) in sim_env(id, level, snapshot_interval_ms) {
        command.env(name, value);
    }
    command.stdin(Stdio::null()).kill_on_drop(true).spawn()
}

/// The environment the director gives an instance sim it starts: its id, level, role and a free
/// metrics port, and the admin snapshot interval when one is known.
fn sim_env(
    id: &BusId,
    level: &str,
    snapshot_interval_ms: Option<u64>,
) -> Vec<(&'static str, String)> {
    let mut env = vec![
        (SIM_ID_ENV, id.to_string()),
        (SIM_LEVEL_ENV, level.to_owned()),
        (SIM_ROLE_ENV, INSTANCE_ROLE.to_owned()),
        (SIM_METRICS_ENV, ANY_LOCAL_PORT.to_owned()),
    ];
    if let Some(interval_ms) = snapshot_interval_ms {
        env.push((SIM_SNAPSHOT_ENV, interval_ms.to_string()));
    }
    env
}

async fn answer(bus: &Bus, request: &Incoming<InstanceRequest>, reply: &InstanceReply) {
    let result = match reply {
        InstanceReply::Granted { .. } => GRANTED,
        InstanceReply::Refused { reason } => refusal_label(*reason),
    };
    metrics::counter!(METRIC_INSTANCE_REQUESTS, RESULT_LABEL => result).increment(1);
    if let Err(error) = bus.reply(request, reply).await {
        tracing::warn!(%error, "instance reply failed");
    }
}

/// The metric label of a refusal.
const fn refusal_label(reason: InstanceRefusal) -> &'static str {
    match reason {
        InstanceRefusal::NotEnoughMembers => "not_enough_members",
        InstanceRefusal::TooManyMembers => "too_many_members",
        InstanceRefusal::GroupInOtherInstance => "group_in_other_instance",
        InstanceRefusal::NoInstanceSim => "no_instance_sim",
        InstanceRefusal::GroupTimeout => "group_timeout",
        InstanceRefusal::OpenFailed => "open_failed",
    }
}

/// A new random phase id, never 0.
fn random_phase() -> u64 {
    Uuid::new_v4().as_u64_pair().0.max(MIN_PHASE)
}

/// Unix milliseconds now.
fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_are_never_zero_and_refusals_have_labels() {
        assert!((0..64).all(|_| random_phase() >= MIN_PHASE));
        assert_eq!(
            refusal_label(InstanceRefusal::GroupTimeout),
            "group_timeout"
        );
        assert!(unix_ms() > 0);
    }

    #[test]
    fn a_started_instance_sim_gets_the_snapshot_interval_when_one_is_known() {
        const INTERVAL_MS: u64 = 250;
        const LEVEL: &str = "newworld_vitaeeterna";
        let id = BusId::try_from("inst-3".to_owned()).expect("a bus id");
        let with = sim_env(&id, LEVEL, Some(INTERVAL_MS));
        assert!(with.contains(&(SIM_SNAPSHOT_ENV, INTERVAL_MS.to_string())));
        assert!(with.contains(&(SIM_ID_ENV, id.to_string())));
        assert!(with.contains(&(SIM_ROLE_ENV, INSTANCE_ROLE.to_owned())));
        let without = sim_env(&id, LEVEL, None);
        assert!(without.iter().all(|(name, _)| *name != SIM_SNAPSHOT_ENV));
        assert_eq!(without.len() + 1, with.len());
    }

    #[test]
    fn a_stopped_sim_is_not_free() {
        let slot = |id: &str| SimSlot {
            id: BusId::try_from(id.to_owned()).expect("a bus id"),
            generation: 1,
        };
        let stopped = HashSet::from([slot("inst-10").id]);
        assert_eq!(
            running(vec![slot("inst-9"), slot("inst-10")], &stopped),
            [slot("inst-9")]
        );
    }
}
