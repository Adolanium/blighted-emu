// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instances of the world (expeditions, raids, trials; architecture spec sections 4.4, 4.5
//! and 8), with no I/O: which group has which instance on which instance sim, the decision of a
//! request, the end of an instance, and how many instance sims each level needs.
//!
//! A sim with the instance role runs one instance at a time (spec 4.4). The director gives a
//! group a free instance sim of the level, keeps the group's instance for re-entry (members who
//! come later, players who come back after a disconnect), and ends it when its game mode's time
//! (`OverrideDungeonTimeout`) is over or it stayed empty for the configured time. An instance
//! whose sim goes silent ends with it (spec 8: its players go back to the open map at their next
//! join). With a launch command, the director starts instance sim processes when a level has
//! fewer free ones than its spare count, and stops the ones it started that stayed free beyond
//! the spare count: 10 players need none, 10,000 players start what the requests ask for, on any
//! host that runs the command (no cloud service).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use nw_bus::{
    BusId, GroupAnswer, InstanceRefusal, InstanceReply, InstanceRequest, RunningInstance, SimSlot,
    WarInstance,
};
use uuid::Uuid;

/// The rules of the instances from the configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSettings {
    /// An instance with no player for this long ends.
    pub empty_timeout: Duration,
    /// Longest wait for an instance sim to open an instance.
    pub open_timeout: Duration,
    /// Longest wait for the social service's group answer.
    pub group_timeout: Duration,
    /// How to start instance sims; `None` when the operator starts them.
    pub launch: Option<LaunchSettings>,
    /// The matchmaking queue of the arena and of Outpost Rush.
    pub queues: crate::matchmaking::QueueRules,
    /// The forts of the territory wars ([`crate::war_instances`]): a war of a fort without an
    /// entry gets no instance.
    pub war_forts: nw_content::war_forts::WarForts,
    /// The territories whose fort has an invasion ([`nw_content::invasion_forts`]): only they
    /// get darkness and invasions ([`crate::invasions`]).
    pub invasion_territories: std::collections::BTreeSet<u16>,
}

/// How the director starts instance sim processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSettings {
    /// The program (the `sim` binary).
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Free instance sims each level keeps ready once a player asked for it.
    pub spare_per_level: u32,
    /// Most instance sims the director starts in all.
    pub max_sims: u32,
    /// Prefix of the sim ids it gives the started sims.
    pub id_prefix: String,
    /// A level nobody asked for in this long keeps no spare sim.
    pub forget_after: Duration,
    /// Longest wait of a request for a sim started for it.
    pub start_wait: Duration,
}

/// One open instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenInstance {
    /// The instance.
    pub id: Uuid,
    /// The game mode.
    pub game_mode: String,
    /// The level folder.
    pub level: String,
    /// The instance sim.
    pub sim: SimSlot,
    /// The phase id.
    pub phase: u64,
    /// The characters that may enter.
    pub members: Vec<Uuid>,
    /// Most players.
    pub capacity: u32,
    /// The group (or the solo player) it belongs to.
    pub owner: Uuid,
    /// Unix milliseconds when it ends, when its game mode limits it.
    pub ends_at_ms: Option<u64>,
    /// The beat count of its sim when the sim confirmed the opening
    /// ([`crate::sims::SimRegistry::beats`]); `None` until then. A beat of that count or older
    /// was sent before the sim opened the instance.
    pub confirmed_at_beat: Option<u64>,
    /// The territory war it runs ([`crate::war_instances`]); `None` for every other instance.
    pub war: Option<WarInstance>,
}

impl OpenInstance {
    /// Whether its sim confirmed the opening.
    pub const fn is_confirmed(&self) -> bool {
        self.confirmed_at_beat.is_some()
    }
}

/// The confirmation beat of an instance adopted from a sim's beat that shows it running.
const ADOPTED_BEAT: u64 = 0;

/// What to do with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Answer at once.
    Reply(InstanceReply),
    /// Give the existing instance to a member who joined the group later: tell its sim, then
    /// answer.
    AddMember {
        /// The instance.
        instance: OpenInstance,
        /// The new member.
        character: Uuid,
    },
    /// Open `instance` on its sim, then answer.
    Open(OpenInstance),
    /// The group's instance is still opening: decide again when its sim answers the opening
    /// (a grant before then names an instance the join cannot find yet).
    Wait {
        /// The instance.
        instance: Uuid,
    },
}

/// An instance to end: its sim and id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    /// The instance sim.
    pub sim: SimSlot,
    /// The instance.
    pub instance: Uuid,
}

/// The open instances.
#[derive(Debug, Default)]
pub struct Instances {
    open: BTreeMap<Uuid, OpenInstance>,
    /// The instance of each owner (group or solo player).
    by_owner: HashMap<Uuid, Uuid>,
    /// The instances that ended since the last [`Instances::take_ended`].
    ended: Vec<Uuid>,
    /// The open instances that no player is in, by their sims' newest beats
    /// ([`Instances::review`]).
    empty: HashSet<Uuid>,
    /// The open instances whose run ended, by their sims' newest beats ([`Instances::review`]).
    run_ended: HashSet<Uuid>,
    /// The empty instances that their group left for another game mode, to close
    /// ([`Instances::take_left`]).
    left: Vec<Closing>,
}

impl Instances {
    /// The open instances, for the joins.
    pub fn table(&self) -> InstanceTable {
        InstanceTable {
            open: self.open.clone(),
        }
    }

    /// The instance `id`.
    pub fn get(&self, id: &Uuid) -> Option<&OpenInstance> {
        self.open.get(id)
    }

    /// Number of open instances.
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// Whether no instance is open.
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Whether an open instance holds `sim`. A sim that just got an instance holds it before
    /// its heartbeat shows the instance as running.
    pub fn holds(&self, sim: &SimSlot) -> bool {
        self.open.values().any(|open| open.sim == *sim)
    }

    /// The decision for `request` with the requester's group `group` and the free instance sims
    /// of the level `free` (by id), at Unix millisecond `now_ms`. `phase` and `id` are the new
    /// instance's when one opens.
    pub fn decide(
        &mut self,
        request: &InstanceRequest,
        group: &GroupAnswer,
        free: &[SimSlot],
        ids: (Uuid, u64),
        now_ms: u64,
    ) -> Decision {
        let (owner, members) = match group {
            GroupAnswer::Group { group, members, .. } => (*group, members.clone()),
            GroupAnswer::Alone => (request.requester, vec![request.requester]),
        };
        let count = u32::try_from(members.len()).unwrap_or(u32::MAX);
        // The owner's instance, or one the requester is a member of, or an adopted one whose
        // owner is in the group (an instance adopted after a restart knows its members, not its
        // group: its owner is its first member).
        let existing = self
            .by_owner
            .get(&owner)
            .and_then(|instance| self.open.get(instance))
            .or_else(|| {
                self.open.values().find(|open| {
                    open.members.contains(&request.requester) || members.contains(&open.owner)
                })
            })
            .map(|open| open.id);
        // An instance of another game mode, or one whose run ended, that no player is in any
        // more is left: it closes, and the request opens its own. Live 2026-11-25 19:20Z: a
        // player left the mammoth trial (`QuestMammoth`), walked to the next trial of the story
        // (`QuestMedusa`, `09A_M12_FightMedusa`) and was refused three times, as the empty
        // instance stays open for its empty timeout (300 s). Live 2026-12-20 01:14Z: a player
        // whose Lost Legacy run had ended (`QuestGawain`, every encounter done) entered again
        // and stood in the ended run, with no boss and no intro. **Inferred**: no retail
        // capture of two entries within that time was read.
        let left = existing
            .and_then(|id| self.open.get(&id))
            .filter(|open| {
                (open.game_mode != request.game_mode || self.run_ended.contains(&open.id))
                    && self.empty.contains(&open.id)
            })
            .map(|open| Closing {
                sim: open.sim.clone(),
                instance: open.id,
            });
        // The sim of a left instance still runs it until its close arrives: it is not free yet.
        let free: Vec<SimSlot> = free
            .iter()
            .filter(|sim| left.as_ref().is_none_or(|closing| closing.sim != **sim))
            .cloned()
            .collect();
        let free = free.as_slice();
        let existing = match left {
            Some(closing) => {
                self.remove(closing.instance);
                self.left.push(closing);
                None
            }
            None => existing.and_then(|id| self.open.get(&id)),
        };
        if let Some(open) = existing {
            if open.game_mode != request.game_mode {
                return refuse(InstanceRefusal::GroupInOtherInstance);
            }
            if !open.is_confirmed() {
                return Decision::Wait { instance: open.id };
            }
            if open.members.contains(&request.requester) {
                return Decision::Reply(granted(open, false));
            }
            if u32::try_from(open.members.len()).unwrap_or(u32::MAX) >= open.capacity {
                return refuse(InstanceRefusal::TooManyMembers);
            }
            return Decision::AddMember {
                instance: open.clone(),
                character: request.requester,
            };
        }
        if count < request.min_group {
            return refuse(InstanceRefusal::NotEnoughMembers);
        }
        if count > request.capacity {
            return refuse(InstanceRefusal::TooManyMembers);
        }
        match self.take_free_sim(request, owner, members, free, ids, now_ms) {
            Ok(instance) => Decision::Open(instance),
            Err(reason) => refuse(reason),
        }
    }

    /// A new instance of `request` for `owner` with `members` on a free sim of `free` that no
    /// open instance holds; `ids` are its id and phase.
    fn take_free_sim(
        &mut self,
        request: &InstanceRequest,
        owner: Uuid,
        members: Vec<Uuid>,
        free: &[SimSlot],
        ids: (Uuid, u64),
        now_ms: u64,
    ) -> Result<OpenInstance, InstanceRefusal> {
        let sim = free
            .iter()
            .find(|sim| !self.holds(sim))
            .ok_or(InstanceRefusal::NoInstanceSim)?;
        let (id, phase) = ids;
        let instance = OpenInstance {
            id,
            game_mode: request.game_mode.clone(),
            level: request.level.clone(),
            sim: sim.clone(),
            phase,
            members,
            capacity: request.capacity,
            owner,
            ends_at_ms: request
                .timeout_seconds
                .map(|seconds| now_ms.saturating_add(seconds.saturating_mul(MS_PER_SECOND))),
            confirmed_at_beat: None,
            war: None,
        };
        self.by_owner.insert(owner, id);
        self.open.insert(id, instance.clone());
        Ok(instance)
    }

    /// A new instance for the accepted arena match `match_id` (its owner) with its players
    /// `members`, on a free sim of `free`: an arena match always gets its own instance, whatever
    /// instance its players were in before.
    pub fn open_match(
        &mut self,
        match_id: Uuid,
        request: &InstanceRequest,
        members: Vec<Uuid>,
        free: &[SimSlot],
        ids: (Uuid, u64),
        now_ms: u64,
    ) -> Result<OpenInstance, InstanceRefusal> {
        // An earlier instance that still names a player gives it up: the player goes to the match.
        for open in self.open.values_mut() {
            open.members.retain(|member| !members.contains(member));
        }
        self.take_free_sim(request, match_id, members, free, ids, now_ms)
    }

    /// A new instance for the territory war `war` (its owner) with its roster `members` until
    /// Unix ms `ends_at_ms`, on a free sim of `free`: like an arena match, a war always gets its
    /// own instance.
    pub fn open_war(
        &mut self,
        war: WarInstance,
        request: &InstanceRequest,
        (members, ends_at_ms): (Vec<Uuid>, u64),
        free: &[SimSlot],
        ids: (Uuid, u64),
        now_ms: u64,
    ) -> Result<OpenInstance, InstanceRefusal> {
        let mut instance = self.open_match(war.war, request, members, free, ids, now_ms)?;
        instance.war = Some(war);
        instance.ends_at_ms = Some(ends_at_ms);
        self.open.insert(instance.id, instance.clone());
        Ok(instance)
    }

    /// The territory wars the open instances run: war and instance.
    pub fn wars(&self) -> impl Iterator<Item = (Uuid, Uuid)> + '_ {
        self.open
            .values()
            .filter_map(|open| open.war.map(|war| (war.war, open.id)))
    }

    /// The answer of the sim to the opening of `instance`: kept when it opened, else dropped.
    /// `beats` gives the beat count of a sim now.
    pub fn opened(
        &mut self,
        instance: Uuid,
        ok: bool,
        beats: impl Fn(&SimSlot) -> u64,
    ) -> Option<OpenInstance> {
        if ok {
            let open = self.open.get_mut(&instance)?;
            open.confirmed_at_beat = Some(beats(&open.sim));
            return Some(open.clone());
        }
        self.remove(instance);
        None
    }

    /// `character` may enter `instance` now.
    pub fn add_member(&mut self, instance: Uuid, character: Uuid) -> Option<OpenInstance> {
        let open = self.open.get_mut(&instance)?;
        if !open.members.contains(&character) {
            open.members.push(character);
        }
        Some(open.clone())
    }

    /// `character` may no longer enter `instance` (its sim did not get the admission).
    pub fn remove_member(&mut self, instance: Uuid, character: Uuid) {
        if let Some(open) = self.open.get_mut(&instance) {
            open.members.retain(|member| *member != character);
        }
    }

    /// The instances to end from the instance sims' reports `running` (each live instance sim
    /// with what it runs, from its newest beat; `beats` gives a sim's beat count) at Unix
    /// millisecond `now_ms`; an instance whose sim is gone, or that its sim no longer runs, is
    /// forgotten. A sim's report of no instance from a beat that came before its confirmation of
    /// an opening was sent before that opening: it ends nothing (live 2026-11-23 03:30:22Z: an
    /// Outpost Rush instance ended 0.14 s after its sim opened it, on the beat of 03:30:21).
    pub fn review(
        &mut self,
        running: &[(SimSlot, Option<RunningInstance>)],
        settings: &InstanceSettings,
        now_ms: u64,
        beats: impl Fn(&SimSlot) -> u64,
    ) -> Vec<Closing> {
        let empty_ms = u64::try_from(settings.empty_timeout.as_millis()).unwrap_or(u64::MAX);
        let mut closing = Vec::new();
        let mut gone = Vec::new();
        let mut now_empty = Vec::new();
        let mut now_ended = Vec::new();
        for open in self.open.values() {
            let report = running
                .iter()
                .find(|(sim, _)| *sim == open.sim)
                .map(|(_, running)| running.as_ref());
            match report {
                // The sim went silent: the instance ended with it.
                None => gone.push(open.id),
                // The sim runs no instance in a beat after it confirmed this one: it ended there.
                Some(None)
                    if open
                        .confirmed_at_beat
                        .is_some_and(|confirmed| beats(&open.sim) > confirmed) =>
                {
                    gone.push(open.id);
                }
                Some(Some(running)) if running.instance != open.id => gone.push(open.id),
                Some(Some(running)) => {
                    if running.empty_for_ms.is_some() {
                        now_empty.push(open.id);
                    }
                    if running.run_ended {
                        now_ended.push(open.id);
                    }
                    let timed_out = open.ends_at_ms.is_some_and(|end| now_ms >= end);
                    let empty = running.empty_for_ms.is_some_and(|ms| ms >= empty_ms);
                    if timed_out || empty {
                        closing.push(Closing {
                            sim: open.sim.clone(),
                            instance: open.id,
                        });
                    }
                }
                Some(None) => {}
            }
        }
        for id in gone {
            self.remove(id);
        }
        self.empty = now_empty.into_iter().collect();
        self.run_ended = now_ended.into_iter().collect();
        closing
    }

    /// Adopts the instances that live sims run but this director does not know (a restarted
    /// director), so their groups keep them: with the phase, capacity and end time the sims
    /// report.
    pub fn adopt(
        &mut self,
        running: &[(SimSlot, Option<RunningInstance>)],
        level_of: impl Fn(&SimSlot) -> Option<String>,
    ) {
        for (sim, report) in running {
            let Some(report) = report else {
                continue;
            };
            if self.open.contains_key(&report.instance) {
                continue;
            }
            let Some(level) = level_of(sim) else {
                continue;
            };
            let owner = report.members.first().copied().unwrap_or(report.instance);
            let capacity = if report.capacity == UNKNOWN_CAPACITY {
                // Inferred (safe choice): a sim that does not know the capacity takes no player
                // beyond the members it reports, so the instance never goes above its real one.
                u32::try_from(report.members.len()).unwrap_or(u32::MAX)
            } else {
                report.capacity
            };
            self.by_owner.insert(owner, report.instance);
            self.open.insert(
                report.instance,
                OpenInstance {
                    id: report.instance,
                    game_mode: report.game_mode.clone(),
                    level,
                    sim: sim.clone(),
                    phase: report.phase,
                    members: report.members.clone(),
                    capacity,
                    owner,
                    ends_at_ms: report.ends_at_ms,
                    // Adopted from a beat that shows it running: any later beat is newer.
                    confirmed_at_beat: Some(ADOPTED_BEAT),
                    war: report.war,
                },
            );
        }
    }

    fn remove(&mut self, id: Uuid) {
        if let Some(open) = self.open.remove(&id) {
            self.by_owner.retain(|_, instance| *instance != id);
            self.ended.push(id);
            tracing::info!(
                instance = %id,
                game_mode = %open.game_mode,
                sim = %open.sim.id,
                "instance ended"
            );
        }
    }

    /// The instance `id` ends now (its close went out).
    pub fn closed(&mut self, id: Uuid) {
        self.remove(id);
    }

    /// The empty instances that their groups left for another game mode since the last call:
    /// their sims get the close.
    pub fn take_left(&mut self) -> Vec<Closing> {
        std::mem::take(&mut self.left)
    }

    /// The instances that ended since the last call, for the sims' entrances
    /// ([`nw_bus::EntranceRunNews::Ended`]).
    pub fn take_ended(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.ended)
    }
}

/// The capacity a sim reports when it does not know its game mode's `TeamCapacity`.
const UNKNOWN_CAPACITY: u32 = 0;
/// Milliseconds in a second.
const MS_PER_SECOND: u64 = 1000;

fn refuse(reason: InstanceRefusal) -> Decision {
    Decision::Reply(InstanceReply::Refused { reason })
}

/// The grant of `open`.
pub fn granted(open: &OpenInstance, opened: bool) -> InstanceReply {
    InstanceReply::Granted {
        instance: open.id,
        sim: open.sim.clone(),
        phase: open.phase,
        members: open.members.clone(),
        opened,
    }
}

/// A copy of the open instances for the join tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceTable {
    open: BTreeMap<Uuid, OpenInstance>,
}

impl InstanceTable {
    /// The sim of instance `instance` when it is open and `character` may enter it.
    pub fn sim_for(&self, instance: &Uuid, character: &Uuid) -> Option<&OpenInstance> {
        self.open
            .get(instance)
            .filter(|open| open.is_confirmed() && open.members.contains(character))
    }
}

/// The first wait before a level whose instance sim exited before it beat starts another (our
/// choice: two launch rounds of the director's loop).
const FIRST_START_RETRY: Duration = Duration::from_secs(2);
/// The longest such wait (our choice). Each failed start doubles the wait up to it. Live
/// 2026-11-21: an expedition level with no collision file started a sim every second for ten
/// minutes, each of which stopped at once.
const MAX_START_RETRY: Duration = Duration::from_secs(300);

/// The most instance sims that start at the same time, over all levels. A sim loads its whole
/// level as it starts, and two or three starting at once froze the PC for up to 11 s and
/// dropped every player (2026-11-22, sim-1 `ticks ran late` at 07:20, 15:07 and 15:37 UTC). A
/// start takes about 5 s, so the next one waits that long.
pub const MAX_STARTING_SIMS: usize = 1;

/// The instance sims to start and to stop for each level.
#[derive(Debug, Default)]
pub struct Launches {
    /// The sims this director started: id and level.
    started: BTreeMap<BusId, String>,
    /// The levels players asked for, with the time of the last ask.
    wanted: BTreeMap<String, Instant>,
    /// The levels whose last started sim exited before it beat: when the next may start, and
    /// the wait that started.
    held_back: BTreeMap<String, (Instant, Duration)>,
    next: u64,
}

/// One instance sim to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Its id.
    pub id: BusId,
    /// Its level.
    pub level: String,
}

impl Launches {
    /// A player asked for an instance of `level` at `now`.
    pub fn wanted(&mut self, level: &str, now: Instant) {
        self.wanted.insert(level.to_owned(), now);
    }

    /// Whether a sim this director started for `level` does not beat yet (`live`: whether a sim
    /// beats).
    pub fn starting(&self, level: &str, live: impl Fn(&BusId) -> bool) -> bool {
        self.started
            .iter()
            .any(|(id, started)| started == level && !live(id))
    }

    /// The sims to start: for each wanted level, as many as it lacks of its spare count, within
    /// the total limit and [`MAX_STARTING_SIMS`] at a time; a level with no ready sim goes
    /// first, then the one asked for last. `free` gives the number of a level's free instance
    /// sims, and `live` whether a sim beats: a started sim that does not beat yet counts as
    /// free.
    pub fn to_start(
        &mut self,
        settings: &LaunchSettings,
        free: impl Fn(&str) -> u32,
        live: impl Fn(&BusId) -> bool,
        now: Instant,
    ) -> Vec<Launch> {
        let mut launches = Vec::new();
        let mut starting_now = self.started.keys().filter(|id| !live(id)).count();
        let mut levels: Vec<(String, Instant)> = self
            .wanted
            .iter()
            .map(|(level, asked)| (level.clone(), *asked))
            .collect();
        levels.sort_by_key(|(level, asked)| (free(level) > 0, std::cmp::Reverse(*asked)));
        for (level, _) in levels {
            if self
                .started
                .iter()
                .any(|(id, started)| *started == level && live(id))
            {
                self.held_back.remove(&level);
            }
            if self
                .held_back
                .get(&level)
                .is_some_and(|(retry_at, _)| now < *retry_at)
            {
                continue;
            }
            let starting = self
                .started
                .iter()
                .filter(|(id, started)| **started == level && !live(id))
                .count();
            let ready = free(&level).saturating_add(u32::try_from(starting).unwrap_or(u32::MAX));
            for _ in ready..settings.spare_per_level {
                if u32::try_from(self.started.len()).unwrap_or(u32::MAX) >= settings.max_sims
                    || starting_now >= MAX_STARTING_SIMS
                {
                    return launches;
                }
                starting_now += 1;
                self.next += 1;
                let name = format!("{}-{}", settings.id_prefix, self.next);
                let Ok(id) = BusId::try_from(name) else {
                    return launches;
                };
                self.started.insert(id.clone(), level.clone());
                launches.push(Launch {
                    id,
                    level: level.clone(),
                });
            }
        }
        launches
    }

    /// The started sims to stop: free ones of a level beyond its spare count, every free one
    /// of a level nobody asked for in the settings' `forget_after`, and, while the total limit
    /// is reached, one free sim for each wanted level that has no sim at all: the spare of the
    /// level asked for longest ago, when that ask came before the wanted level's last one (a
    /// level asked for again takes its place back only by a newer ask), so that the next start
    /// serves the wanted level.
    ///
    /// Bug, game VM 2026-11-30 08:51-09:00Z: eight spare dungeon and open world sims held all
    /// eight places; an `Arena3v3` match of `nw_arena02` was found and "not opened"
    /// (`NoInstanceSim`) 407 times until two spares were forgotten 9 min later, and the six
    /// arena bots waited for their move after the accept in vain.
    pub fn to_stop(
        &mut self,
        settings: &LaunchSettings,
        free_sims: impl Fn(&str) -> Vec<SimSlot>,
        now: Instant,
    ) -> Vec<BusId> {
        let forget_after = settings.forget_after;
        self.wanted
            .retain(|_, asked| now.saturating_duration_since(*asked) < forget_after);
        let mut stop = Vec::new();
        let levels: Vec<String> = self.started.values().cloned().collect();
        for level in dedup(levels) {
            let keep = if self.wanted.contains_key(&level) {
                settings.spare_per_level
            } else {
                0
            };
            let mine: Vec<BusId> = free_sims(&level)
                .into_iter()
                .map(|slot| slot.id)
                .filter(|id| self.started.contains_key(id))
                .collect();
            let keep = usize::try_from(keep).unwrap_or(usize::MAX);
            let surplus = mine.len().saturating_sub(keep);
            stop.extend(mine.into_iter().take(surplus));
        }
        for id in &stop {
            self.started.remove(id);
        }
        if u32::try_from(self.started.len()).unwrap_or(u32::MAX) < settings.max_sims {
            return stop;
        }
        let mut unserved: Vec<Instant> = self
            .wanted
            .iter()
            .filter(|(level, _)| {
                free_sims(level).is_empty() && !self.started.values().any(|own| own == *level)
            })
            .map(|(_, asked)| *asked)
            .collect();
        unserved.sort_unstable_by(|left, right| right.cmp(left));
        let mut spares: Vec<(Option<Instant>, BusId)> =
            dedup(self.started.values().cloned().collect())
                .into_iter()
                .flat_map(|level| {
                    let asked = self.wanted.get(&level).copied();
                    free_sims(&level)
                        .into_iter()
                        .filter(|slot| self.started.contains_key(&slot.id))
                        .map(move |slot| (asked, slot.id))
                })
                .collect();
        spares.sort();
        for asked in unserved {
            let Some((spare_asked, _)) = spares.first() else {
                break;
            };
            if spare_asked.is_some_and(|spare| spare >= asked) {
                break;
            }
            let (_, id) = spares.remove(0);
            self.started.remove(&id);
            stop.push(id);
        }
        stop
    }

    /// A started sim exited at `now`; `beat`: whether it beat before. A level whose sim exits
    /// before it beat (a level the sim cannot load) starts its next one only after a wait that
    /// doubles from [`FIRST_START_RETRY`] to [`MAX_START_RETRY`]; a sim of the level that beats
    /// ends the wait ([`Self::to_start`]).
    pub fn exited(&mut self, id: &BusId, beat: bool, now: Instant) {
        let Some(level) = self.started.remove(id) else {
            return;
        };
        if beat {
            self.held_back.remove(&level);
            return;
        }
        let wait = self
            .held_back
            .get(&level)
            .map_or(FIRST_START_RETRY, |(_, wait)| {
                wait.saturating_mul(2).min(MAX_START_RETRY)
            });
        self.held_back.insert(level, (now + wait, wait));
    }

    /// The sims this director started that did not exit.
    pub fn started(&self) -> impl Iterator<Item = &BusId> {
        self.started.keys()
    }
}

fn dedup(mut levels: Vec<String>) -> Vec<String> {
    levels.sort();
    levels.dedup();
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: &str = "nw_dungeon_windsward_00";
    const MODE: &str = "DungeonAmrine";
    const NOW_MS: u64 = 1_000_000;
    const PHASE: u64 = 0xbd6e_b5a2_6a1f_2b2f;
    const TRIAL_SECONDS: u64 = 1800;
    /// The beat count of the instance sim when it confirms an opening in these tests, and a
    /// beat count after it.
    const CONFIRM_BEAT: u64 = 5;
    const LATER_BEAT: u64 = CONFIRM_BEAT + 1;

    fn slot(name: &str) -> SimSlot {
        SimSlot {
            id: BusId::try_from(name.to_owned()).expect("id"),
            generation: 1,
        }
    }

    fn character(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn request(requester: u128) -> InstanceRequest {
        InstanceRequest {
            game_mode: MODE.to_owned(),
            level: LEVEL.to_owned(),
            requester: character(requester),
            capacity: 5,
            min_group: 3,
            timeout_seconds: None,
        }
    }

    fn group(members: &[u128]) -> GroupAnswer {
        GroupAnswer::Group {
            group: Uuid::from_u128(100),
            leader: character(members[0]),
            members: members.iter().map(|n| character(*n)).collect(),
        }
    }

    fn settings() -> InstanceSettings {
        InstanceSettings {
            empty_timeout: Duration::from_secs(60),
            open_timeout: Duration::from_millis(500),
            group_timeout: Duration::from_millis(300),
            launch: None,
            queues: crate::matchmaking::QueueRules {
                arena: crate::matchmaking::MatchSettings::arena(6, Duration::from_secs(45)),
                outpost_rush: crate::matchmaking::MatchSettings::outpost_rush(
                    40,
                    Duration::from_secs(90),
                ),
                capture_the_flag: crate::matchmaking::MatchSettings::capture_the_flag(
                    20,
                    Duration::from_secs(90),
                ),
                catacombs: crate::matchmaking::MatchSettings::catacombs(
                    Duration::from_secs(90),
                    Duration::from_secs(60),
                ),
                random_dungeon: crate::matchmaking::MatchSettings::random_dungeon(
                    5,
                    Duration::from_secs(45),
                ),
            },
            war_forts: nw_content::war_forts::WarForts::default(),
            invasion_territories: std::collections::BTreeSet::new(),
        }
    }

    #[test]
    fn an_arena_match_gets_its_own_instance_even_for_players_of_an_open_one() {
        let mut instances = Instances::default();
        let free = [slot("inst-1"), slot("inst-2")];
        let Decision::Open(old) = instances.decide(
            &request(1),
            &group(&[1, 2, 3]),
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        let opened = instances
            .open_match(
                Uuid::from_u128(40),
                &request(1),
                vec![character(1), character(5)],
                &free,
                (Uuid::from_u128(8), PHASE),
                NOW_MS,
            )
            .expect("a free sim");
        assert_ne!(opened.sim, old.sim);
        assert_eq!(opened.owner, Uuid::from_u128(40));
        assert_eq!(
            instances.get(&old.id).map(|open| open.members.clone()),
            Some(vec![character(2), character(3)]),
            "the old instance gives the player up"
        );
        assert_eq!(
            instances.open_match(
                Uuid::from_u128(41),
                &request(1),
                vec![character(6)],
                &free,
                (Uuid::from_u128(9), PHASE),
                NOW_MS,
            ),
            Err(InstanceRefusal::NoInstanceSim)
        );
    }

    #[test]
    fn a_sim_holds_its_new_match_before_its_beat_shows_it() {
        let mut instances = Instances::default();
        let free = [slot("inst-1"), slot("inst-2")];
        assert!(!instances.holds(&slot("inst-1")));
        let opened = instances
            .open_match(
                Uuid::from_u128(40),
                &request(1),
                vec![character(1), character(2)],
                &free,
                (Uuid::from_u128(8), PHASE),
                NOW_MS,
            )
            .expect("a free sim");
        // The beats of `opened.sim` still show no instance; the director must not stop it.
        assert!(instances.holds(&opened.sim));
        assert!(!instances.holds(&slot("inst-2")));
        instances.closed(opened.id);
        assert!(!instances.holds(&opened.sim));
    }

    #[test]
    fn a_war_gets_its_own_instance_until_its_end_and_is_listed() {
        let mut instances = Instances::default();
        let war = WarInstance {
            war: Uuid::from_u128(77),
            territory: 8,
        };
        let end_ms = NOW_MS + TRIAL_SECONDS * MS_PER_SECOND;
        let open = instances
            .open_war(
                war,
                &request(1),
                (vec![character(1), character(2)], end_ms),
                &[slot("inst-1")],
                (Uuid::from_u128(7), PHASE),
                NOW_MS,
            )
            .expect("a free sim");
        assert_eq!(open.war, Some(war));
        assert_eq!(open.ends_at_ms, Some(end_ms));
        assert_eq!(open.owner, war.war);
        assert_eq!(
            instances.get(&open.id).and_then(|open| open.war),
            Some(war),
            "kept with its war"
        );
        assert_eq!(instances.wars().collect::<Vec<_>>(), [(war.war, open.id)]);
    }

    #[test]
    fn a_group_gets_a_free_sim_and_keeps_its_instance_for_re_entry() {
        let mut instances = Instances::default();
        let free = [slot("inst-1"), slot("inst-2")];
        let Decision::Open(open) = instances.decide(
            &request(1),
            &group(&[1, 2, 3]),
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        assert_eq!(open.sim, slot("inst-1"));
        assert_eq!(open.members.len(), 3);
        assert!(instances.table().sim_for(&open.id, &character(1)).is_none());
        assert!(instances.opened(open.id, true, |_| CONFIRM_BEAT).is_some());
        assert!(instances.table().sim_for(&open.id, &character(2)).is_some());
        // Another member asks: the same instance, no new one.
        let again = instances.decide(
            &request(2),
            &group(&[1, 2, 3]),
            &free,
            (Uuid::from_u128(8), 1),
            NOW_MS,
        );
        assert_eq!(
            again,
            Decision::Reply(granted(&open_confirmed(&open), false))
        );
        // A member who joined the group later is added.
        let Decision::AddMember {
            character: added, ..
        } = instances.decide(
            &request(4),
            &group(&[1, 2, 3, 4]),
            &free,
            (Uuid::from_u128(9), 1),
            NOW_MS,
        )
        else {
            panic!("adds");
        };
        assert_eq!(added, character(4));
        let members = instances.add_member(open.id, added).expect("open").members;
        assert_eq!(members.len(), 4);
        // Another game mode for the same group is refused.
        let other = InstanceRequest {
            game_mode: "DungeonShatteredObelisk".to_owned(),
            ..request(1)
        };
        let other_mode = instances.decide(
            &other,
            &group(&[1, 2, 3]),
            &free,
            (Uuid::from_u128(10), 1),
            NOW_MS,
        );
        assert_eq!(other_mode, refuse(InstanceRefusal::GroupInOtherInstance));
    }

    fn open_confirmed(open: &OpenInstance) -> OpenInstance {
        OpenInstance {
            confirmed_at_beat: Some(ADOPTED_BEAT),
            ..open.clone()
        }
    }

    #[test]
    fn group_size_and_free_sims_are_checked() {
        let mut instances = Instances::default();
        let free = [slot("inst-1")];
        let ids = (Uuid::from_u128(7), PHASE);
        assert_eq!(
            instances.decide(&request(1), &group(&[1, 2]), &free, ids, NOW_MS),
            refuse(InstanceRefusal::NotEnoughMembers)
        );
        let six = group(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            instances.decide(&request(1), &six, &free, ids, NOW_MS),
            refuse(InstanceRefusal::TooManyMembers)
        );
        assert_eq!(
            instances.decide(&request(1), &GroupAnswer::Alone, &free, ids, NOW_MS),
            refuse(InstanceRefusal::NotEnoughMembers)
        );
        assert_eq!(
            instances.decide(&request(1), &group(&[1, 2, 3]), &[], ids, NOW_MS),
            refuse(InstanceRefusal::NoInstanceSim)
        );
        // The one free sim goes to one group only.
        assert!(matches!(
            instances.decide(&request(1), &group(&[1, 2, 3]), &free, ids, NOW_MS),
            Decision::Open(_)
        ));
        let other_group = GroupAnswer::Group {
            group: Uuid::from_u128(200),
            leader: character(11),
            members: vec![character(11), character(12), character(13)],
        };
        let second = (Uuid::from_u128(8), 1);
        assert_eq!(
            instances.decide(&request(11), &other_group, &free, second, NOW_MS),
            refuse(InstanceRefusal::NoInstanceSim)
        );
        // A failed opening frees the sim.
        assert_eq!(
            instances.opened(Uuid::from_u128(7), false, |_| CONFIRM_BEAT),
            None
        );
        assert!(instances.is_empty());
    }

    /// `[solo_dungeons]` on: the sim asks with no least group size, and one player gets in alone
    /// or in its raid of one.
    #[test]
    fn a_request_without_a_least_group_size_opens_for_one_player() {
        for alone in [GroupAnswer::Alone, group(&[1])] {
            let solo = InstanceRequest {
                min_group: 0,
                ..request(1)
            };
            let ids = (Uuid::from_u128(7), PHASE);
            let decision =
                Instances::default().decide(&solo, &alone, &[slot("inst-1")], ids, NOW_MS);
            let Decision::Open(open) = decision else {
                panic!("opens: {decision:?}");
            };
            assert_eq!(open.members, [character(1)]);
        }
    }

    /// `09A_M11` then `09A_M12`: a player leaves one story trial and asks for the next. While
    /// the player is in the first, the second is refused; once the first is empty it closes and
    /// the second opens.
    #[test]
    fn a_player_who_left_a_trial_gets_the_next_trial_and_the_empty_one_closes() {
        const NEXT_ID: u128 = 8;
        let mut instances = Instances::default();
        let trial = |game_mode: &str| InstanceRequest {
            game_mode: game_mode.to_owned(),
            capacity: 1,
            min_group: 0,
            ..request(1)
        };
        let free = [slot("inst-1"), slot("inst-2")];
        let Decision::Open(first) = instances.decide(
            &trial("QuestMammoth"),
            &GroupAnswer::Alone,
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        instances.opened(first.id, true, |_| CONFIRM_BEAT);
        let report = |empty_for_ms: Option<u64>| {
            vec![(
                first.sim.clone(),
                Some(RunningInstance {
                    instance: first.id,
                    game_mode: first.game_mode.clone(),
                    members: first.members.clone(),
                    players: 1,
                    empty_for_ms,
                    open_for_ms: 0,
                    phase: first.phase,
                    capacity: first.capacity,
                    ends_at_ms: first.ends_at_ms,
                    war: None,
                    run_ended: false,
                }),
            )]
        };
        let next = |instances: &mut Instances| {
            instances.decide(
                &trial("QuestMedusa"),
                &GroupAnswer::Alone,
                &free,
                (Uuid::from_u128(NEXT_ID), PHASE),
                NOW_MS,
            )
        };
        assert!(
            instances
                .review(&report(None), &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty()
        );
        assert_eq!(
            next(&mut instances),
            refuse(InstanceRefusal::GroupInOtherInstance),
            "the player is in the first trial"
        );
        assert!(
            instances
                .review(&report(Some(1)), &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty(),
            "empty for less than its timeout"
        );
        let Decision::Open(second) = next(&mut instances) else {
            panic!("the next trial opens");
        };
        assert_eq!(second.game_mode, "QuestMedusa");
        assert_ne!(second.sim, first.sim);
        assert_eq!(
            instances.take_left(),
            vec![Closing {
                sim: first.sim.clone(),
                instance: first.id,
            }]
        );
        assert_eq!(instances.take_ended(), vec![first.id]);
    }

    #[test]
    fn a_new_entry_after_the_run_ended_gets_a_new_instance_and_a_running_run_takes_it_back() {
        const NEXT_ID: u128 = 8;
        const EMPTY_FOR_MS: u64 = 1;
        let mut instances = Instances::default();
        let trial = InstanceRequest {
            game_mode: "QuestGawain".to_owned(),
            capacity: 1,
            min_group: 0,
            ..request(1)
        };
        let free = [slot("inst-1"), slot("inst-2")];
        let Decision::Open(first) = instances.decide(
            &trial,
            &GroupAnswer::Alone,
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        instances.opened(first.id, true, |_| CONFIRM_BEAT);
        let report = |run_ended: bool| {
            vec![(
                first.sim.clone(),
                Some(RunningInstance {
                    instance: first.id,
                    game_mode: first.game_mode.clone(),
                    members: first.members.clone(),
                    players: 0,
                    empty_for_ms: Some(EMPTY_FOR_MS),
                    open_for_ms: 0,
                    phase: first.phase,
                    capacity: first.capacity,
                    ends_at_ms: first.ends_at_ms,
                    war: None,
                    run_ended,
                }),
            )]
        };
        let enter = |instances: &mut Instances| {
            instances.decide(
                &trial,
                &GroupAnswer::Alone,
                &free,
                (Uuid::from_u128(NEXT_ID), PHASE),
                NOW_MS,
            )
        };
        assert!(
            instances
                .review(&report(false), &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty()
        );
        assert_eq!(
            enter(&mut instances),
            Decision::Reply(granted(&first, false)),
            "an empty run that did not end takes its player back"
        );
        assert!(instances.take_left().is_empty());
        assert!(
            instances
                .review(&report(true), &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty(),
            "an ended run stays open until its timeout or a new entry"
        );
        let Decision::Open(second) = enter(&mut instances) else {
            panic!("a new run opens");
        };
        assert_eq!(second.id, Uuid::from_u128(NEXT_ID));
        assert_eq!(second.game_mode, first.game_mode);
        assert_ne!(second.sim, first.sim, "the ended run's sim is not free yet");
        assert_eq!(
            instances.take_left(),
            vec![Closing {
                sim: first.sim.clone(),
                instance: first.id,
            }]
        );
        assert_eq!(instances.take_ended(), vec![first.id]);
    }

    #[test]
    fn a_solo_trial_ends_on_time_or_when_empty_and_a_lost_sim_ends_it() {
        let mut instances = Instances::default();
        let solo = InstanceRequest {
            game_mode: "TrialSeason04Q06".to_owned(),
            capacity: 1,
            min_group: 0,
            timeout_seconds: Some(TRIAL_SECONDS),
            ..request(1)
        };
        let Decision::Open(open) = instances.decide(
            &solo,
            &GroupAnswer::Alone,
            &[slot("inst-1")],
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        assert_eq!(
            open.ends_at_ms,
            Some(NOW_MS + TRIAL_SECONDS * MS_PER_SECOND)
        );
        instances.opened(open.id, true, |_| CONFIRM_BEAT);
        let report = |empty_for_ms: Option<u64>| {
            vec![(
                slot("inst-1"),
                Some(RunningInstance {
                    instance: open.id,
                    game_mode: open.game_mode.clone(),
                    members: open.members.clone(),
                    players: 1,
                    empty_for_ms,
                    open_for_ms: 0,
                    phase: open.phase,
                    capacity: open.capacity,
                    ends_at_ms: open.ends_at_ms,
                    war: None,
                    run_ended: false,
                }),
            )]
        };
        assert!(
            instances
                .review(&report(None), &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty()
        );
        let close = Closing {
            sim: slot("inst-1"),
            instance: open.id,
        };
        assert_eq!(
            instances.review(&report(Some(60_000)), &settings(), NOW_MS, |_| LATER_BEAT),
            vec![close.clone()]
        );
        let end_ms = NOW_MS + TRIAL_SECONDS * MS_PER_SECOND;
        assert_eq!(
            instances.review(&report(None), &settings(), end_ms, |_| LATER_BEAT),
            vec![close]
        );
        assert!(
            instances.take_ended().is_empty(),
            "a close to send ends nothing yet"
        );
        // The sim went silent: forgotten.
        assert!(
            instances
                .review(&[], &settings(), NOW_MS, |_| LATER_BEAT)
                .is_empty()
        );
        assert!(instances.is_empty());
        assert_eq!(
            instances.take_ended(),
            vec![open.id],
            "the end goes to the entrances once"
        );
        assert!(instances.take_ended().is_empty());
    }

    #[test]
    fn a_beat_of_no_instance_from_before_the_confirmation_ends_nothing() {
        let mut instances = Instances::default();
        let solo = InstanceRequest {
            min_group: 0,
            ..request(1)
        };
        let Decision::Open(open) = instances.decide(
            &solo,
            &GroupAnswer::Alone,
            &[slot("inst-1")],
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        instances.opened(open.id, true, |_| CONFIRM_BEAT);
        let free = vec![(slot("inst-1"), None)];
        assert!(
            instances
                .review(&free, &settings(), NOW_MS, |_| CONFIRM_BEAT)
                .is_empty()
        );
        assert!(
            instances.table().sim_for(&open.id, &character(1)).is_some(),
            "the beat before the opening keeps it"
        );
        assert!(instances.take_ended().is_empty());
        instances.review(&free, &settings(), NOW_MS, |_| LATER_BEAT);
        assert_eq!(
            instances.take_ended(),
            vec![open.id],
            "a later beat of no instance ends it"
        );
    }

    #[test]
    fn a_closed_instance_and_a_failed_opening_end_for_the_entrances() {
        let solo = |requester| InstanceRequest {
            min_group: 0,
            ..request(requester)
        };
        let mut instances = Instances::default();
        let free = [slot("inst-1"), slot("inst-2")];
        let Decision::Open(first) = instances.decide(
            &solo(1),
            &GroupAnswer::Alone,
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        let Decision::Open(second) = instances.decide(
            &solo(2),
            &GroupAnswer::Alone,
            &free,
            (Uuid::from_u128(8), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        instances.closed(first.id);
        assert_eq!(instances.opened(second.id, false, |_| CONFIRM_BEAT), None);
        assert_eq!(instances.take_ended(), vec![first.id, second.id]);
        instances.closed(first.id);
        assert!(
            instances.take_ended().is_empty(),
            "an unknown instance ends once only"
        );
    }

    fn adopted_report(capacity: u32) -> Vec<(SimSlot, Option<RunningInstance>)> {
        vec![(
            slot("inst-1"),
            Some(RunningInstance {
                instance: Uuid::from_u128(7),
                game_mode: MODE.to_owned(),
                members: vec![character(1), character(2), character(3)],
                players: 3,
                empty_for_ms: None,
                open_for_ms: 5,
                phase: PHASE,
                capacity,
                ends_at_ms: Some(NOW_MS + TRIAL_SECONDS * MS_PER_SECOND),
                war: None,
                run_ended: false,
            }),
        )]
    }

    #[test]
    fn a_restarted_director_adopts_what_the_sims_run() {
        let mut instances = Instances::default();
        instances.adopt(&adopted_report(5), |_| Some(LEVEL.to_owned()));
        assert_eq!(instances.len(), 1);
        let table = instances.table();
        assert!(table.sim_for(&Uuid::from_u128(7), &character(2)).is_some());
        let adopted = instances.get(&Uuid::from_u128(7)).expect("adopted");
        assert_eq!(adopted.phase, PHASE);
        assert_eq!(adopted.capacity, 5);
        assert_eq!(
            adopted.ends_at_ms,
            Some(NOW_MS + TRIAL_SECONDS * MS_PER_SECOND)
        );
        // A member who joined the group later still gets in (the capacity is the real one).
        assert!(matches!(
            instances.decide(
                &request(4),
                &group(&[1, 2, 3, 4]),
                &[],
                (Uuid::from_u128(8), 1),
                NOW_MS,
            ),
            Decision::AddMember { .. }
        ));
        // The end time ends it.
        let end_ms = NOW_MS + TRIAL_SECONDS * MS_PER_SECOND;
        assert_eq!(
            instances.review(&adopted_report(5), &settings(), end_ms, |_| LATER_BEAT),
            vec![Closing {
                sim: slot("inst-1"),
                instance: Uuid::from_u128(7),
            }]
        );
    }

    #[test]
    fn an_adopted_instance_of_unknown_capacity_takes_no_new_member() {
        let mut instances = Instances::default();
        instances.adopt(&adopted_report(UNKNOWN_CAPACITY), |_| {
            Some(LEVEL.to_owned())
        });
        assert_eq!(
            instances.decide(
                &request(4),
                &group(&[1, 2, 3, 4]),
                &[],
                (Uuid::from_u128(8), 1),
                NOW_MS,
            ),
            refuse(InstanceRefusal::TooManyMembers)
        );
    }

    #[test]
    fn a_repeat_ask_waits_for_the_opening_and_a_failed_admission_takes_the_member_back() {
        let mut instances = Instances::default();
        let free = [slot("inst-1")];
        let Decision::Open(open) = instances.decide(
            &request(1),
            &group(&[1, 2, 3]),
            &free,
            (Uuid::from_u128(7), PHASE),
            NOW_MS,
        ) else {
            panic!("opens");
        };
        // Not confirmed yet: a member and a later member both wait.
        let ids = (Uuid::from_u128(8), 1);
        assert_eq!(
            instances.decide(&request(2), &group(&[1, 2, 3]), &free, ids, NOW_MS),
            Decision::Wait { instance: open.id }
        );
        assert_eq!(
            instances.decide(&request(4), &group(&[1, 2, 3, 4]), &free, ids, NOW_MS),
            Decision::Wait { instance: open.id }
        );
        instances.opened(open.id, true, |_| CONFIRM_BEAT);
        assert!(matches!(
            instances.decide(&request(2), &group(&[1, 2, 3]), &free, ids, NOW_MS),
            Decision::Reply(InstanceReply::Granted { .. })
        ));
        instances.add_member(open.id, character(4));
        instances.remove_member(open.id, character(4));
        assert!(instances.table().sim_for(&open.id, &character(4)).is_none());
    }

    fn launch_settings() -> LaunchSettings {
        LaunchSettings {
            program: "target/release/sim".to_owned(),
            args: Vec::new(),
            spare_per_level: 2,
            max_sims: 3,
            id_prefix: "inst".to_owned(),
            forget_after: FORGET_AFTER,
            start_wait: Duration::from_secs(60),
        }
    }

    /// The forget time of the launch tests.
    const FORGET_AFTER: Duration = Duration::from_secs(600);

    #[test]
    fn wanted_levels_get_their_spare_sims_within_the_limit_and_lose_the_rest() {
        let mut launches = Launches::default();
        let start = Instant::now();
        assert!(
            launches
                .to_start(&launch_settings(), |_| 0, |_| false, start)
                .is_empty()
        );
        launches.wanted(LEVEL, start);
        assert!(!launches.starting(LEVEL, |_| false), "nothing started yet");
        let mut started = launches.to_start(&launch_settings(), |_| 0, |_| false, start);
        assert_eq!(started.len(), MAX_STARTING_SIMS, "one start at a time");
        assert!(
            launches.starting(LEVEL, |_| false),
            "started, not beating yet"
        );
        assert!(!launches.starting(LEVEL, |_| true), "beating");
        assert!(!launches.starting("nw_dungeon_everfall_00", |_| false));
        // Not beating yet: it counts as ready and starts, so nothing more starts.
        assert!(
            launches
                .to_start(&launch_settings(), |_| 0, |_| false, start)
                .is_empty()
        );
        // The first beats: the level's second spare starts.
        started.extend(launches.to_start(&launch_settings(), |_| 1, |_| true, start));
        assert_eq!(started.len(), 2);
        assert!(started.iter().all(|launch| launch.level == LEVEL));
        launches.wanted("nw_dungeon_everfall_00", start);
        assert!(
            launches
                .to_start(&launch_settings(), |_| 0, |_| false, start)
                .is_empty(),
            "the second still starts"
        );
        assert_eq!(
            launches
                .to_start(
                    &launch_settings(),
                    |level| if level == LEVEL { 2 } else { 0 },
                    |_| true,
                    start
                )
                .len(),
            1,
            "the total limit"
        );
        // Nobody asks any more: the free started sims stop.
        let free = |level: &str| {
            if level == LEVEL {
                started
                    .iter()
                    .map(|launch| SimSlot {
                        id: launch.id.clone(),
                        generation: 1,
                    })
                    .collect()
            } else {
                Vec::new()
            }
        };
        assert!(launches.to_stop(&launch_settings(), free, start).is_empty());
        let stop = launches.to_stop(&launch_settings(), free, start + FORGET_AFTER);
        assert_eq!(stop.len(), 2);
    }

    /// A level with no sim while every place holds a free spare of other levels gets one place:
    /// the spare of the level asked for longest ago stops, and the next start is the new
    /// level's (game VM 2026-11-30: arena matches waited 9 min behind eight spares).
    #[test]
    fn a_wanted_level_with_no_sim_takes_the_place_of_the_oldest_spare() {
        const ARENA: &str = "nw_arena02";
        const EVERFALL: &str = "nw_dungeon_everfall_00";
        let settings = LaunchSettings {
            spare_per_level: 1,
            max_sims: 2,
            ..launch_settings()
        };
        let mut launches = Launches::default();
        let start = Instant::now();
        launches.wanted(LEVEL, start);
        let first = launches.to_start(&settings, |_| 0, |_| true, start);
        launches.wanted(EVERFALL, start + Duration::from_secs(1));
        let second = launches.to_start(
            &settings,
            |level| u32::from(level == LEVEL),
            |_| true,
            start + Duration::from_secs(1),
        );
        assert_eq!((first.len(), second.len()), (1, 1));
        let slot = |launch: &Launch| SimSlot {
            id: launch.id.clone(),
            generation: 1,
        };
        let free = |level: &str| -> Vec<SimSlot> {
            first
                .iter()
                .chain(&second)
                .filter(|launch| launch.level == level)
                .map(slot)
                .collect()
        };
        let now = start + Duration::from_secs(2);
        launches.wanted(ARENA, now);
        assert!(
            launches
                .to_start(&settings, |level| free(level).len() as u32, |_| true, now)
                .is_empty(),
            "every place is held"
        );
        let stopped = launches.to_stop(&settings, free, now);
        assert_eq!(
            stopped,
            vec![first[0].id.clone()],
            "the spare asked for longest ago"
        );
        let left = |level: &str| -> u32 { u32::from(level == EVERFALL) };
        let next = launches.to_start(&settings, left, |_| true, now);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].level, ARENA, "the level with no sim starts first");
        let busy_free = |level: &str| -> Vec<SimSlot> {
            if level == EVERFALL {
                second.iter().map(slot).collect()
            } else {
                Vec::new()
            }
        };
        assert!(
            launches.to_stop(&settings, busy_free, now).is_empty(),
            "the arena sim is starting: no further spare stops"
        );
    }

    #[test]
    fn a_level_whose_sim_exits_before_it_beats_waits_longer_each_time_until_one_beats() {
        let settings = LaunchSettings {
            spare_per_level: 1,
            ..launch_settings()
        };
        let mut launches = Launches::default();
        let start = Instant::now();
        launches.wanted(LEVEL, start);
        let mut now = start;
        let mut waits = Vec::new();
        for _ in 0..10 {
            let started = launches.to_start(&settings, |_| 0, |_| false, now);
            assert_eq!(started.len(), 1, "one start after each wait");
            launches.exited(&started[0].id, false, now);
            let (retry_at, wait) = launches.held_back[LEVEL];
            assert!(
                launches
                    .to_start(
                        &settings,
                        |_| 0,
                        |_| false,
                        retry_at - Duration::from_millis(1)
                    )
                    .is_empty(),
                "no start before the wait ends"
            );
            waits.push(wait);
            now = retry_at;
        }
        assert_eq!(waits[0], FIRST_START_RETRY);
        assert_eq!(waits[1], FIRST_START_RETRY * 2);
        assert_eq!(
            waits.last(),
            Some(&MAX_START_RETRY),
            "the wait stops growing"
        );
        // A sim of the level that beats ends the wait; one that exits after it beat starts no
        // new wait.
        let started = launches.to_start(&settings, |_| 0, |_| false, now);
        let beating = started[0].id.clone();
        assert!(
            launches
                .to_start(&settings, |_| 1, |id| *id == beating, now)
                .is_empty(),
            "the beating sim is the level's free sim"
        );
        assert!(!launches.held_back.contains_key(LEVEL));
        launches.exited(&beating, true, now);
        assert_eq!(
            launches.to_start(&settings, |_| 0, |_| false, now).len(),
            1,
            "a crash after the start is started again at once"
        );
    }
}
