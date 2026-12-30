// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level scripts of the running instance ([`nw_sim_core::slayer_script::levels`]): what the
//! sim shows them of the run, and what it tells them. What they do to the level's objects goes
//! to the gates ([`super::gates`]).
//!
//! The level's main script also runs the objective of an expedition or a trial: its tasks, the
//! task that waits (its state), the flags and the effects of the players, the clock of a scored
//! run and the run's end go to the game mode entity ([`super::expedition_mode`]).
//!
//! The scripts also ask for things the sim has code of its own for: the start of a fight's stages
//! ([`super::dungeon_script`]), the respawn points, the music. The runner does nothing for those
//! entries.

use std::collections::{BTreeMap, BTreeSet};

use nw_content::dungeon_gates::{GateLevel, ObjectArea, ScriptOwner};
use nw_content::level_scripts::LevelScripts;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::encounter_state::{STATUS_IN_PROGRESS, STATUS_NOT_STARTED, STATUS_SUCCEEDED};
use nw_messages::wire::Writer;
use nw_messages::{BundleMember, FullList, InteractState, MemberState};
use nw_sim_core::Position;
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::levels::{
    ENCOUNTER_COMPLETED, LevelAction, LevelEvent, LevelObjective, LevelRunner, LevelView, Name,
    Participant, Status,
};

use super::dungeon_script::DungeonRun;
use super::level_doors::SLAYER_SCRIPT_TYPE_INDEX;
use super::level_objects::LevelObjects;
use super::script_facts::held_status_effects;
use super::{Body, Player, SimWorld, Vitals};

/// The longest step a script takes, seconds: a sim that stood still does not run it in one jump.
const LONGEST_STEP_S: f32 = 1.0;
/// Milliseconds per second.
const MS_PER_S: f32 = 1_000.0;

/// The players of a level's run by their participant numbers, in arrival order: a player keeps
/// its number while it is away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Roster(Vec<u64>);

impl Roster {
    /// The participant number of player `player`.
    pub(super) fn participant(&self, player: u64) -> Option<u32> {
        let place = self.0.iter().position(|held| *held == player)?;
        u32::try_from(place).ok()
    }

    /// The player with participant number `participant`.
    pub(super) fn player(&self, participant: u32) -> Option<u64> {
        self.0.get(usize::try_from(participant).ok()?).copied()
    }
}

/// A player of the run, as its script and its gates see it.
#[derive(Debug, Clone)]
pub(super) struct LevelPerson {
    /// Its number.
    pub(super) number: u64,
    /// Its participant number.
    participant: u32,
    /// Where it is.
    pub(super) at: [f32; 3],
    /// It is dead.
    pub(super) dead: bool,
    statuses: BTreeSet<Status>,
    effects: BTreeSet<Name>,
}

/// What one script of the level hears: the script by its place in [`GateLevel::scripts`], or
/// `None` for every script.
pub(super) type ScriptEvent = (Option<usize>, LevelEvent);

/// One script of the level.
#[derive(Clone)]
struct Run {
    runner: LevelRunner<'static>,
    owner: ScriptOwner,
    name: Name,
    /// The number and the name of its state after the last step.
    state: Option<(u32, Name)>,
    /// The players may use its entity.
    usable: bool,
    /// The member states the clients have of it.
    shown: Vec<BundleMember>,
}

impl Run {
    /// Its replicated states on the level's own object that the clients do not have yet.
    fn changed_members(&mut self) -> Vec<BundleMember> {
        let Some(component) = self.owner.component else {
            return Vec::new();
        };
        let state = self.state.map_or(NO_STATE, |(number, _)| number);
        let first = self.shown.is_empty();
        let mut now = vec![script_member(component, state)];
        now.extend(self.owner.interact_component.map(|component| BundleMember {
            component,
            state: MemberState::Interact(InteractState {
                enabled: Some(self.usable),
                has_interactors: None,
            }),
        }));
        let mut changed: Vec<BundleMember> = now
            .iter()
            .filter(|member| !self.shown.contains(member))
            .cloned()
            .collect();
        self.shown = now;
        if first {
            // A player may use an entity unless the server says no.
            let usable = self.usable;
            changed.retain(|member| !usable || !matches!(member.state, MemberState::Interact(_)));
        }
        changed
    }
}

/// The number of a script that has no state yet.
const NO_STATE: u32 = 0;
/// The first slot of a script's replicated state, and its child `curScriptStateId`.
const STATE_SLOT: u8 = 1;
const STATE_CHILD: u8 = 1;
const SPAWNED_CHILD: u8 = 0x04;
/// The version of a spawned list (Observed: 3 with the door in it on the locked plots, both
/// worlds).
const SPAWNED_VERSION: u64 = 3;

/// The server-spawned children of a placed Slayer script. Retail locked
/// plots use a full map at version 3, keyed by the spawner's name CRC.
/// Values are facet entities, the low halves of the dynamic GDE references.
pub(super) fn spawned_member(component: u64, children: Vec<(u32, u64)>) -> Option<BundleMember> {
    let spawned = FullList {
        version: Some(SPAWNED_VERSION),
        elements: children,
    };
    let mut writer = Writer::new();
    writer.u8(STATE_SLOT).u8(SPAWNED_CHILD);
    spawned
        .write(&mut writer, |writer, (spawner, entity)| {
            writer.u32(*spawner).u64(*entity);
            Ok(())
        })
        .ok()?;
    Some(BundleMember {
        component,
        state: MemberState::Recorded {
            class: SLAYER_SCRIPT_TYPE_INDEX,
            body: writer.finish(),
        },
    })
}

/// The replicated state of a script in state `state` (Observed: a turn of a piece of the Empyrean
/// Forge's dial puzzle sends the slot, the child and the state's number, one byte each).
fn script_state_body(state: u32) -> Vec<u8> {
    vec![
        STATE_SLOT,
        STATE_CHILD,
        u8::try_from(state).unwrap_or(u8::MAX),
    ]
}

/// The game modes that go without their scripts, with every gate open, until the players can
/// throw things: only thrown water takes the infection off the door and out of the room before the
/// last boss of the Cutlass Keys raid (Observed: the one thing that ends a
/// `raid_cutlasskeys00_mushroominfection_door` is its volume of filter `AIBossSpellCast`, the
/// water's projectile is an `AIBossSpell`, and `FUN_140fa1be0` and `FUN_140f9fce0` wait until the
/// mushrooms are gone).
pub(super) const NEED_THROWN_ITEMS: [&str; 1] = ["RaidCutlassKeys00"];

/// A fight of a level that goes without its script ([`NEED_THROWN_ITEMS`]), lost as the script
/// says.
#[derive(Debug)]
struct AreaFight {
    encounter: &'static str,
    /// a living player in it starts the fight
    start: &'static str,
    /// the last body that leaves it loses the fight
    area: &'static str,
    /// a fight lost this soon after its start is no team wipe; none is with `None`
    counts_after_ms: Option<u64>,
    /// the encounter starts over this long after the fight is lost
    reset_after_ms: u64,
}

/// The boss fights of the Cutlass Keys raid (Observed: `FUN_140f9aa80` with the timers of
/// `FUN_140f9a070`, `FUN_140f9c1f0`, `FUN_140f9fce0`, `FUN_140f9eb20`).
const AREA_FIGHTS: [AreaFight; 4] = [
    AreaFight {
        encounter: "EncounterCh01Boss",
        start: "AreaCh01BossStart",
        area: "AreaCh01Boss",
        counts_after_ms: Some(5_000),
        reset_after_ms: 2_000,
    },
    AreaFight {
        encounter: "EncounterCh02Typhon",
        start: "AreaCh02BossStartCombat",
        area: "AreaCh02BossTeamwipe",
        counts_after_ms: Some(5_000),
        reset_after_ms: 0,
    },
    AreaFight {
        encounter: "EncounterCh03Infection",
        start: "AreaCh03InfectionStart",
        area: "AreaCh03Infection",
        counts_after_ms: None,
        reset_after_ms: 0,
    },
    AreaFight {
        encounter: "EncounterCh03Boss",
        start: "AreaCh03BossStart",
        area: "AreaCh03Boss",
        counts_after_ms: Some(3_000),
        reset_after_ms: 0,
    },
];

/// Where one of [`AREA_FIGHTS`] is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FightStep {
    /// nobody started it
    #[default]
    Waits,
    /// it goes on since then
    Runs(u64),
    /// it is lost, and its encounter starts over at that time
    Lost(u64),
}

/// The state of [`AREA_FIGHTS`] in a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AreaFights([FightStep; AREA_FIGHTS.len()]);

impl AreaFights {
    /// The fights to `now_ms` in the level as `sight` shows it: what their script would do.
    pub(super) fn step(&mut self, sight: &LevelSight, now_ms: u64) -> Vec<(usize, LevelAction)> {
        let mut actions = Vec::new();
        for (fight, step) in AREA_FIGHTS.iter().zip(&mut self.0) {
            let encounter = lowercase_crc32(fight.encounter);
            if sight.common.encounters.get(&encounter) == Some(&ENCOUNTER_COMPLETED) {
                *step = FightStep::Waits;
                continue;
            }
            match *step {
                FightStep::Waits if sight.living_in(fight.start) => {
                    *step = FightStep::Runs(now_ms);
                }
                FightStep::Runs(since) if !sight.entered(lowercase_crc32(fight.area)) => {
                    let lasted_ms = now_ms.saturating_sub(since);
                    if fight.counts_after_ms.is_some_and(|ms| lasted_ms >= ms) {
                        actions.push((MAIN_SCRIPT, LevelAction::FightLost));
                    }
                    *step = FightStep::Lost(now_ms.saturating_add(fight.reset_after_ms));
                }
                _ => {}
            }
            if let FightStep::Lost(at) = *step
                && now_ms >= at
            {
                actions.push((MAIN_SCRIPT, LevelAction::ResetEncounter(encounter)));
                *step = FightStep::Waits;
            }
        }
        actions
    }
}

/// The place of a level's main script among its scripts.
const MAIN_SCRIPT: usize = 0;

/// The replicated state of component `component`, a script in state `state`.
pub(super) fn script_member(component: u64, state: u32) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::Recorded {
            class: SLAYER_SCRIPT_TYPE_INDEX,
            body: script_state_body(state),
        },
    }
}

/// The scripts of one instance: the level's main script, and those that run under it (a puzzle
/// and its pieces). A script sees the objects and the volumes under its own entity, and the
/// states of the scripts right under it.
#[derive(Clone)]
pub(super) struct ScriptRun {
    runs: Vec<Run>,
    /// The objects of the level that run scripts of their own.
    objects: LevelObjects,
    /// What the objects did in the last step, for the scripts above them.
    told: Vec<ScriptEvent>,
    watch: EncounterWatch,
    /// The places of the level, by the script they stand under and their name.
    places: BTreeMap<(usize, Name), [f32; 3]>,
    /// Whether each entity a script switched is on: one script asks what another switched
    /// (Observed: the dial puzzle of the Empyrean Forge asks whether the plate the main script
    /// switches off is `Entity_Disabled`).
    switched: BTreeMap<Name, bool>,
    last_ms: Option<u64>,
}

impl ScriptRun {
    /// The scripts of `level` and of its objects; `None` when it has none or one does not build
    /// (logged).
    pub(super) fn new(
        scripts: &'static LevelScripts,
        level: &GateLevel,
        seed: u64,
    ) -> Option<Self> {
        let mut runs = Vec::new();
        for (script, owner) in level.scripts.iter().enumerate() {
            let name = &owner.script;
            let Some(module) = scripts.module(lowercase_crc32(name)) else {
                tracing::warn!(script = %name, "the level script table has no such script");
                return None;
            };
            match LevelRunner::new(scripts, module, level, script, seed) {
                Ok(runner) => runs.push(Run {
                    runner,
                    name: lowercase_crc32(&owner.name),
                    owner: owner.clone(),
                    state: None,
                    usable: true,
                    shown: Vec::new(),
                }),
                Err(error) => {
                    tracing::error!(script = %name, %error, "a level script does not build");
                    return None;
                }
            }
        }
        let objects = LevelObjects::new(scripts, level, seed)?;
        let places = level.places.iter();
        let places = places
            .map(|place| ((place.script, lowercase_crc32(&place.name)), place.position))
            .collect();
        (!runs.is_empty()).then(|| Self {
            runs,
            objects,
            told: Vec::new(),
            places,
            watch: EncounterWatch::default(),
            switched: BTreeMap::new(),
            last_ms: None,
        })
    }

    /// whether each entity that a script switched is on
    pub(super) fn switches(&self) -> &BTreeMap<Name, bool> {
        &self.switched
    }

    /// What happened to the encounters of `run` since the last call.
    pub(super) fn encounter_events(&mut self, run: &DungeonRun) -> Vec<LevelEvent> {
        self.watch.events(run)
    }

    /// The scripts right under script `script`.
    fn under(&self, script: usize) -> impl Iterator<Item = &Run> {
        let under = move |run: &&Run| run.owner.parent == Some(script);
        self.runs.iter().filter(under)
    }

    /// Runs the scripts to `now_ms` with `events` in the level as `sight` shows it. Gives what
    /// each did, with its place.
    pub(super) fn step(
        &mut self,
        sight: &LevelSight,
        events: &[ScriptEvent],
        now_ms: u64,
    ) -> Result<Vec<(usize, LevelAction)>, MachineError> {
        let passed_ms = now_ms.saturating_sub(self.last_ms.replace(now_ms).unwrap_or(now_ms));
        #[allow(clippy::cast_precision_loss, reason = "a tick's length")]
        let seconds = (passed_ms as f32 / MS_PER_S).min(LONGEST_STEP_S);
        let mut actions = Vec::new();
        self.objects.heard(events);
        let told = std::mem::take(&mut self.told);
        for script in 0..self.runs.len() {
            let mut view = sight.view_of(script);
            view.switched.clone_from(&self.switched);
            view.scripts = self
                .under(script)
                .filter_map(|run| Some((run.name, run.state?.1)))
                .collect();
            let heard: Vec<LevelEvent> = told
                .iter()
                .chain(events)
                .filter(|(of, _)| of.is_none_or(|of| of == script))
                .map(|(_, event)| *event)
                .collect();
            let run = &mut self.runs[script];
            let done = run.runner.step(view, &heard, seconds)?;
            run.state = run.runner.state()?;
            for action in done {
                match action {
                    LevelAction::Switch { object, on } => {
                        self.switched.insert(object, on);
                    }
                    LevelAction::SetUsable { object, on } => {
                        for run in &mut self.runs {
                            if run.owner.parent == Some(script) && run.name == object {
                                run.usable = on;
                            }
                        }
                        actions.push((script, action));
                    }
                    _ => actions.push((script, action)),
                }
            }
        }
        let mut gone = Vec::new();
        for (script, action) in &actions {
            let done = self.objects.follow(*script, action, now_ms);
            gone.extend(done.into_iter().map(|action| (*script, action)));
        }
        actions.extend(gone);
        let step = self.objects.step(&sight.common, seconds, now_ms)?;
        actions.extend(step.actions);
        self.told = step.events;
        Ok(actions)
    }

    /// The balls of the level's objects that take the players' hits now, each with its number.
    pub(super) fn balls(&self) -> impl Iterator<Item = (usize, &ObjectArea)> {
        self.objects.balls()
    }

    /// A player's hit meets ball `number` at `now_ms`; whether it takes hits now.
    pub(super) fn hit_ball(&mut self, number: usize, now_ms: u64) -> bool {
        self.objects.hit(number, now_ms)
    }

    /// The states of the objects' scripts that changed since the last call, each with its gate.
    pub(super) fn changed_objects(&mut self) -> Vec<(usize, BundleMember)> {
        self.objects.changed_members()
    }

    /// The players of `roster` that `actions` move, each with its new place.
    pub(super) fn moves(
        &self,
        actions: &[(usize, LevelAction)],
        roster: &Roster,
    ) -> Vec<(u64, Position)> {
        let moved = |(script, action): &(usize, LevelAction)| {
            let LevelAction::MoveTo { participant, place } = *action else {
                return None;
            };
            let Some([x, y, z]) = self.places.get(&(*script, place)).copied() else {
                tracing::warn!(place, "the level script moves a player to an unknown place");
                return None;
            };
            Some((roster.player(participant)?, Position { x, y, z }))
        };
        actions.iter().filter_map(moved).collect()
    }

    /// The states of the scripts that changed since the last call, for the level's own object.
    pub(super) fn changed_members(&mut self) -> Vec<BundleMember> {
        self.runs
            .iter_mut()
            .flat_map(Run::changed_members)
            .collect()
    }

    /// The script whose entity a player at `at` can use: the nearest within `reach_m`.
    pub(super) fn usable_at(&self, at: Position, reach_m: f32) -> Option<usize> {
        let distance = |run: &Run| {
            let [x, y, z] = run.owner.position;
            Position { x, y, z }.horizontal_distance(at)
        };
        self.runs
            .iter()
            .enumerate()
            .filter(|(_, run)| run.owner.interact_component.is_some() && run.usable)
            .map(|(script, run)| (script, distance(run)))
            .filter(|(_, away)| *away <= reach_m)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(script, _)| script)
    }

    /// The state number of the level's main script: how many tasks of its objective are done.
    pub(super) fn main_state(&self) -> Option<u32> {
        self.runs.first()?.state.map(|(number, _)| number)
    }

    /// Whether the level's main script is in the last state this run has.
    pub(super) fn at_last_state(&self) -> bool {
        self.runs.first().is_some_and(|run| {
            run.state
                .is_some_and(|(number, _)| run.runner.is_last(number))
        })
    }

    /// The objective of the level's main script.
    pub(super) fn objective(&self) -> Option<&LevelObjective> {
        self.runs.first().map(|run| run.runner.objective())
    }

    /// The name of the entity that runs script `script`.
    pub(super) fn name_of(&self, script: usize) -> Name {
        self.runs.get(script).map_or(0, |run| run.name)
    }
}

/// A volume of the level, as the scripts ask for it.
#[derive(Debug, Clone)]
struct SeenArea {
    script: usize,
    name: Name,
    off: bool,
    inside: BTreeSet<u32>,
}

/// What the scripts can see of the level at one step.
#[derive(Debug, Clone, Default)]
pub(super) struct LevelSight {
    /// What every script sees.
    common: LevelView,
    areas: Vec<SeenArea>,
    /// The first state of each gate, with the script it stands under.
    pub(super) first_states: Vec<(usize, Name, Name)>,
}

impl LevelSight {
    /// A player stands in volume `name` of the level, which is on.
    pub(super) fn entered(&self, name: Name) -> bool {
        self.areas
            .iter()
            .any(|area| area.name == name && !area.off && !area.inside.is_empty())
    }

    /// A living player, not at death's door, stands in volume `name` of the level, which is on.
    fn living_in(&self, name: &str) -> bool {
        let name = lowercase_crc32(name);
        let lives = |participant: &u32| {
            let held = self.common.participants.get(*participant as usize);
            held.is_some_and(|held| {
                let has = |status| held.statuses.contains(&status);
                has(Status::Active) && !has(Status::Dead) && !has(Status::DeathsDoor)
            })
        };
        let mut areas = self.areas.iter();
        areas.any(|area| area.name == name && !area.off && area.inside.iter().any(lives))
    }

    /// What script `script` sees.
    fn view_of(&self, script: usize) -> LevelView {
        let areas = || self.areas.iter().filter(move |area| area.script == script);
        let first = self.first_states.iter().filter(|(of, ..)| *of == script);
        LevelView {
            volumes: areas()
                .map(|area| (area.name, area.inside.clone()))
                .collect(),
            off: self
                .areas
                .iter()
                .filter(|area| area.off)
                .map(|area| area.name)
                .collect(),
            first_states: first.map(|(_, name, state)| (*name, *state)).collect(),
            ..self.common.clone()
        }
    }
}

/// The encounter statuses a script saw at the last step, to tell what changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct EncounterWatch {
    managers: Vec<u32>,
    stages: Vec<Vec<u32>>,
    /// The encounters whose first mob the script heard of.
    spawned: Vec<bool>,
    /// the encounters that stood in the level
    stood: Vec<bool>,
}

impl EncounterWatch {
    /// What changed in `run` since the last call. An encounter's boss counts as spawned with
    /// the encounter's first mob (Inferred: the scripts ask it only of the encounters named
    /// after their boss). One is destroyed when the script takes it away, not when it starts over
    /// (Observed: `FUN_141168260` despawns the first boss of the Monarch's Bluffs raid at a wipe,
    /// and `FUN_1411639c0` spawns it again when it is destroyed; every other script resets the
    /// encounter and spawns none).
    pub(super) fn events(&mut self, run: &DungeonRun) -> Vec<LevelEvent> {
        let encounters = &run.script().encounters;
        self.managers.resize(encounters.len(), STATUS_NOT_STARTED);
        self.stages.resize(encounters.len(), Vec::new());
        self.spawned.resize(encounters.len(), false);
        self.stood.resize(encounters.len(), false);
        let mut events = Vec::new();
        for (index, encounter) in encounters.iter().enumerate() {
            let name = lowercase_crc32(&encounter.name);
            let stands = run.stands(index);
            if std::mem::replace(&mut self.stood[index], stands) && !stands {
                events.push(LevelEvent::Destroyed(name));
            }
            let Some((manager, stages)) = run.client_status(index) else {
                continue;
            };
            let spawned = !run.living_mobs_of(index).is_empty();
            if spawned && !self.spawned[index] {
                events.push(LevelEvent::BossSpawned(name));
            }
            self.spawned[index] = manager == STATUS_IN_PROGRESS && (spawned || self.spawned[index]);
            let known = &self.stages[index];
            let waves = encounter.user_waves();
            for (stage, status) in stages.iter().enumerate() {
                let was = known.get(stage).copied().unwrap_or(STATUS_NOT_STARTED);
                if *status == STATUS_IN_PROGRESS
                    && was != STATUS_IN_PROGRESS
                    && let Some(def) = encounter.stages.get(stage)
                {
                    events.push(LevelEvent::StageStart {
                        encounter: name,
                        stage: lowercase_crc32(&def.name),
                    });
                    let wave = waves.iter().position(|wave| *wave == stage);
                    events.extend(wave.and_then(|wave| {
                        Some(LevelEvent::WaveStart {
                            encounter: name,
                            wave: u32::try_from(wave).ok()?,
                        })
                    }));
                }
            }
            if manager == STATUS_SUCCEEDED && self.managers[index] != STATUS_SUCCEEDED {
                events.push(LevelEvent::EncounterComplete(name));
            }
            self.managers[index] = manager;
            self.stages[index] = stages;
        }
        events
    }
}

impl SimWorld {
    /// The players here now; a new one goes into `roster`.
    pub(super) fn level_people(&mut self, roster: &mut Roster) -> Vec<LevelPerson> {
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
        let mut people: Vec<LevelPerson> = query
            .iter(&self.world)
            .map(|(player, body, vitals)| {
                let at = body.motion.position();
                let dead = vitals.fallen() && !vitals.downed();
                let statuses = [
                    (Status::Active, vitals.spawned),
                    (Status::Connected, true),
                    (Status::Dead, dead),
                    (Status::DeathsDoor, vitals.downed()),
                    (Status::InCombat, player.combat.in_combat()),
                ];
                LevelPerson {
                    number: player.number,
                    participant: 0,
                    at: [at.x, at.y, at.z],
                    dead,
                    statuses: statuses
                        .into_iter()
                        .filter(|(_, has)| *has)
                        .map(|(status, _)| status)
                        .collect(),
                    effects: held_status_effects(&player.status_effects, rules, None)
                        .into_iter()
                        .map(|held| held.id)
                        .collect(),
                }
            })
            .collect();
        people.sort_unstable_by_key(|person| person.number);
        for person in &mut people {
            person.participant = roster.participant(person.number).unwrap_or_else(|| {
                roster.0.push(person.number);
                // A run holds a handful of players.
                u32::try_from(roster.0.len() - 1).unwrap_or(u32::MAX)
            });
        }
        people
    }

    /// What the scripts read of `run` with its players `people`; `strikes` are the volumes
    /// ([`nw_world::dungeon_scripts::LevelScript::trigger_areas`], by index) a player's attack met,
    /// with that player.
    pub(super) fn level_sight(
        &self,
        run: &DungeonRun,
        people: &[LevelPerson],
        strikes: &[(usize, u64)],
    ) -> LevelSight {
        let encounters: BTreeMap<Name, Name> = run
            .script()
            .encounters
            .iter()
            .enumerate()
            .filter(|(index, _)| run.encounter_done(*index))
            .map(|(_, encounter)| (lowercase_crc32(&encounter.name), ENCOUNTER_COMPLETED))
            .collect();
        let areas = run
            .script()
            .trigger_areas
            .iter()
            .enumerate()
            .map(|(index, area)| {
                let meets = |person: &LevelPerson| {
                    if area.struck {
                        strikes.contains(&(index, person.number))
                    } else {
                        area.volume.contains(person.at)
                    }
                };
                SeenArea {
                    script: area.script,
                    name: lowercase_crc32(&area.name),
                    off: area.off,
                    inside: people
                        .iter()
                        .filter(|person| meets(person))
                        .map(|person| person.participant)
                        .collect(),
                }
            })
            .collect();
        LevelSight {
            common: LevelView {
                participants: participants_of(people),
                encounters,
                mutation: self
                    .instance_run
                    .as_ref()
                    .and_then(super::instances::InstanceRun::mutation)
                    .map(|mutation| lowercase_crc32(&mutation.context.set.elemental)),
                daily: run.is_daily(),
                ..LevelView::default()
            },
            areas,
            first_states: Vec::new(),
        }
    }
}

/// `people` by their participant numbers, with an empty place for each player that is away.
fn participants_of(people: &[LevelPerson]) -> Vec<Participant> {
    let mut participants = Vec::new();
    for person in people {
        let place = person.participant as usize;
        if participants.len() <= place {
            participants.resize(place + 1, Participant::default());
        }
        participants[place] = Participant {
            character: person.number,
            statuses: person.statuses.clone(),
            effects: person.effects.clone(),
        };
    }
    participants
}

#[cfg(test)]
mod tests {
    use nw_sim_core::slayer_script::levels::GONE;

    use super::*;

    const DOOR_AREA: Name = 7;
    const PIECE: usize = 2;

    #[test]
    fn a_script_sees_the_volumes_and_the_gates_under_its_own_entity() {
        let area = |script, off, inside: &[u32]| SeenArea {
            script,
            name: DOOR_AREA,
            off,
            inside: inside.iter().copied().collect(),
        };
        let sight = LevelSight {
            areas: vec![area(0, false, &[0]), area(PIECE, false, &[1])],
            first_states: vec![(PIECE, DOOR_AREA, ENCOUNTER_COMPLETED)],
            ..LevelSight::default()
        };
        let main = sight.view_of(0);
        assert_eq!(main.volumes, BTreeMap::from([(DOOR_AREA, [0].into())]));
        assert!(main.first_states.is_empty());
        let piece = sight.view_of(PIECE);
        assert_eq!(piece.volumes, BTreeMap::from([(DOOR_AREA, [1].into())]));
        assert_eq!(
            piece.first_states.get(&DOOR_AREA),
            Some(&ENCOUNTER_COMPLETED)
        );
    }

    /// The first player left and the second one plays on: it keeps its participant number.
    #[test]
    fn a_volume_that_is_off_is_not_entered() {
        let mut area = SeenArea {
            script: 0,
            name: DOOR_AREA,
            off: false,
            inside: [0].into(),
        };
        let entered = |area: &SeenArea| {
            let sight = LevelSight {
                areas: vec![area.clone()],
                ..LevelSight::default()
            };
            sight.entered(DOOR_AREA)
        };
        assert!(entered(&area));
        area.off = true;
        assert!(!entered(&area));
        area.off = false;
        area.inside.clear();
        assert!(!entered(&area), "nobody is there");
    }

    /// A script moves a player to a place under its own entity.
    #[test]
    fn a_script_moves_a_player_to_a_place_of_its_own() {
        const PLAYER: u64 = 8;
        const AT: [f32; 3] = [1.0, 2.0, 3.0];
        let run = ScriptRun {
            runs: Vec::new(),
            objects: LevelObjects::default(),
            told: Vec::new(),
            watch: EncounterWatch::default(),
            places: [((PIECE, DOOR_AREA), AT)].into(),
            switched: BTreeMap::new(),
            last_ms: None,
        };
        let to = LevelAction::MoveTo {
            participant: 0,
            place: DOOR_AREA,
        };
        let roster = Roster(vec![PLAYER]);
        let [x, y, z] = AT;
        let moves = run.moves(&[(PIECE, to), (0, to), (PIECE, LevelAction::Won)], &roster);
        assert_eq!(moves, [(PLAYER, Position { x, y, z })]);
    }

    #[test]
    fn a_player_keeps_its_participant_number() {
        const LEFT: u64 = 5;
        const STAYS: u64 = 3;
        const STRANGER: u64 = 9;
        let roster = Roster(vec![LEFT, STAYS]);
        assert_eq!(roster.participant(STAYS), Some(1));
        assert_eq!(roster.player(1), Some(STAYS));
        assert_eq!(roster.participant(STRANGER), None);
        let person = LevelPerson {
            number: STAYS,
            participant: 1,
            at: [0.0; 3],
            dead: false,
            statuses: BTreeSet::new(),
            effects: BTreeSet::new(),
        };
        let participants = participants_of(&[person]);
        let characters = participants.iter().map(|participant| participant.character);
        assert_eq!(characters.collect::<Vec<_>>(), [GONE, STAYS]);
    }

    #[test]
    fn a_script_state_is_one_byte_on_the_wire() {
        assert_eq!(script_state_body(3), [1, 1, 3]);
    }
}

/// The scripts of the client's own build, on the tables made from the install.
#[cfg(all(test, feature = "local-data"))]
mod local_tests {
    use std::sync::OnceLock;

    use nw_content::dungeon_gates::{DungeonGates, Gate};
    use nw_content::layout::repo_layout;
    use nw_content::player_script::PlayerScript;
    use nw_sim_core::slayer_script::levels::{DEPLETED, HEALTHY, LOCKED, WHOLE};
    use nw_world::dungeon_scripts::{DungeonScripts, Encounter, LevelScript};

    use super::super::expedition_mode::slice_stem;
    use nw_content::bundle::ContentBundle;
    use nw_content::gathering::{GatherEffects, GatherRules};
    use nw_sim_core::slayer_script::levels::SliceId;

    use super::super::expedition_scripts::EXPEDITION_SCRIPTS;
    use super::*;

    const STEP_MS: u64 = 500;
    const PLAYER: u64 = 7;
    /// The steps a test player waits before it tries the next thing.
    const PATIENCE: u32 = 6;
    /// The start of the vitals ids of what the players defend.
    const DEFENDED: &str = "DefendAlly_";
    /// The steps it stays in an area when nothing else is left: some fill a bar.
    const LONG_STAY: u32 = 240;
    /// The pieces of a dial puzzle.
    const PIECES: usize = 3;
    /// The places of a puzzle's piece.
    const PLACES: u32 = 4;
    /// How often it tries everything in one state before it gives up.
    const ROUNDS: u32 = 2;
    /// The state of an object the script took away.
    const GONE: Name = 0;
    const FORGE: &str = "DungeonGreatCleave01";

    fn tables() -> &'static (LevelScripts, DungeonGates, DungeonScripts) {
        static TABLES: OnceLock<(LevelScripts, DungeonGates, DungeonScripts)> = OnceLock::new();
        TABLES.get_or_init(|| {
            let layout = repo_layout();
            let player = PlayerScript::load(&layout).expect("the player script");
            (
                LevelScripts::load(&layout, &player).expect("the level scripts"),
                DungeonGates::load(&layout).expect("the gates"),
                DungeonScripts::load(&layout).expect("the dungeon scripts"),
            )
        })
    }

    /// The gather rules of the install, and the effects that a gather takes: a player carries
    /// what gives one of them.
    fn gather_rules() -> &'static (GatherRules, BTreeSet<Name>) {
        static RULES: OnceLock<(GatherRules, BTreeSet<Name>)> = OnceLock::new();
        RULES.get_or_init(|| {
            let bundle = ContentBundle::load(&repo_layout()).expect("the content tables");
            let rules = GatherRules::from_tables(&bundle.tables);
            let rows = bundle.tables.gatherable_data.iter();
            let carried = rows
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    rules
                        .of(lowercase_crc32(&row.gatherable_id))
                        .effects
                        .consumed
                })
                .collect();
            (rules, carried)
        })
    }

    /// The column of a volume's place that holds its middle.
    const PLACE: usize = 3;

    fn distance(from: [f32; 3], to: [f32; 3]) -> f32 {
        let [x, y, z] = [0, 1, 2].map(|axis| from[axis] - to[axis]);
        x.hypot(y).hypot(z)
    }

    /// What a test player does to a level.
    #[derive(Debug, Clone, Copy)]
    enum Try {
        Area(usize),
        Encounter(Name),
        Object(usize, Name),
    }

    /// A run of `level`'s scripts with one player.
    struct Walk {
        run: ScriptRun,
        sight: LevelSight,
        now_ms: u64,
        done: Vec<(usize, LevelAction)>,
        /// The objects the scripts spawned, by the last state each took.
        states: BTreeMap<(usize, Name), Name>,
        /// The slices the scripts gave objects.
        given: BTreeMap<(usize, Name), SliceId>,
        /// The encounters the script spawned that wait for a fight.
        waiting: BTreeSet<Name>,
        /// Where the player is, and where it was when the main script last went on.
        at: [f32; 3],
        reached: [f32; 3],
        /// The slice of the encounter the player leaves alone.
        spared: String,
        /// The objects the player used and that did not come back yet.
        used: BTreeSet<(usize, Name)>,
    }

    impl Walk {
        fn new(level: &GateLevel) -> Option<Self> {
            let (scripts, _, dungeons) = tables();
            let script = level
                .game_modes
                .iter()
                .find_map(|mode| dungeons.game_mode(mode))?;
            let areas = script.trigger_areas.iter().map(|area| SeenArea {
                script: area.script,
                name: lowercase_crc32(&area.name),
                off: area.off,
                inside: BTreeSet::new(),
            });
            let first = level.gates.iter().filter_map(|gate| {
                let locked = gate.parts.first()?.first == nw_messages::LOCKED_GATHERABLE;
                let locked = locked.then_some(LOCKED)?;
                Some((gate.script, lowercase_crc32(&gate.name), locked))
            });
            let first: Vec<_> = first.collect();
            Some(Self {
                states: BTreeMap::new(),
                given: BTreeMap::new(),
                waiting: BTreeSet::new(),
                at: [0.0; 3],
                reached: [0.0; 3],
                spared: String::new(),
                run: ScriptRun::new(scripts, level, 1)?,
                sight: LevelSight {
                    common: LevelView {
                        participants: vec![Participant {
                            character: PLAYER,
                            statuses: [Status::Active, Status::Connected].into(),
                            effects: BTreeSet::new(),
                        }],
                        ..LevelView::default()
                    },
                    areas: areas.collect(),
                    first_states: first,
                },
                now_ms: 0,
                done: Vec::new(),
                used: BTreeSet::new(),
            })
        }

        fn step(&mut self, events: &[ScriptEvent]) {
            self.now_ms += STEP_MS;
            let was = self.state(0);
            let done = self.run.step(&self.sight, events, self.now_ms);
            if self.state(0) != was {
                self.reached = self.at;
            }
            let done = done.expect("a script fails");
            // The player shoots every ball that takes its hits.
            let balls: Vec<usize> = self.run.balls().map(|(ball, _)| ball).collect();
            for ball in balls {
                self.run.hit_ball(ball, self.now_ms);
            }
            for (script, action) in &done {
                match *action {
                    LevelAction::Effect { effect, on, .. } => {
                        let effects = &mut self.sight.common.participants[0].effects;
                        if on {
                            effects.insert(effect);
                        } else {
                            effects.remove(&effect);
                        }
                    }
                    LevelAction::Spawn {
                        object,
                        state,
                        slice,
                    } => {
                        self.states.insert((*script, object), state);
                        self.given
                            .extend(slice.map(|slice| ((*script, object), slice)));
                        self.waiting.insert(object);
                    }
                    LevelAction::Despawn(object) => {
                        self.states.insert((*script, object), GONE);
                        self.waiting.remove(&object);
                        self.sight.common.encounters.remove(&object);
                    }
                    LevelAction::SetState { object, state, .. } => {
                        self.states.insert((*script, object), state);
                    }
                    _ => {}
                }
            }
            self.done.extend(done);
        }

        /// The player goes to area `area` of `script` and stays there for `steps`. It fights what
        /// comes meanwhile.
        fn stand(&mut self, script: &LevelScript, area: usize, steps: u32) {
            self.at = script.trigger_areas[area]
                .volume
                .place
                .map(|row| row[PLACE]);
            let areas = self.sight.areas.iter_mut().zip(&script.trigger_areas);
            for (index, (seen, own)) in areas.enumerate() {
                let inside = index == area || (!own.struck && own.volume.contains(self.at));
                seen.inside = inside.then_some(0).into_iter().collect();
            }
            let before = self.waiting.clone();
            for _ in 0..steps {
                self.step(&[]);
                for encounter in &script.encounters {
                    let name = lowercase_crc32(&encounter.name);
                    let last = slice_stem(&encounter.slice) == self.spared;
                    if steps == LONG_STAY && !last && !before.contains(&name) {
                        self.fight(encounter);
                    }
                }
            }
        }

        /// The player brings what gave it effect `carried` to the nearest object of `level` that
        /// takes it, else to the areas, the nearest one first, until a script takes it. Whether an
        /// object took it.
        fn carry(&mut self, (level, script): (&GateLevel, &LevelScript), carried: Name) -> bool {
            let (rules, _) = gather_rules();
            let takes = |gate: &&Gate| {
                let gatherable = gate.parts.first().and_then(|part| part.gatherable.as_ref());
                let consumed =
                    gatherable.and_then(|own| rules.of(lowercase_crc32(own)).effects.consumed);
                let object = (gate.script, lowercase_crc32(&gate.name));
                consumed == Some(carried) && self.states.get(&object) == Some(&HEALTHY)
            };
            let away = |gate: &&Gate| distance(gate.position, self.at);
            let near = level.gates.iter().filter(takes);
            if let Some(taker) = near.min_by(|a, b| away(a).total_cmp(&away(b))) {
                self.go(script, taker.position);
                let taker = (taker.script, lowercase_crc32(&taker.name));
                self.use_it(taker.0, taker.1);
                // It holds what it took.
                self.used.remove(&taker);
                return true;
            }
            let mut areas: Vec<usize> = (0..script.trigger_areas.len()).collect();
            areas.sort_by(|a, b| {
                let away = |area: &usize| {
                    let volume = &script.trigger_areas[*area].volume;
                    distance(volume.place.map(|row| row[PLACE]), self.at)
                };
                away(a).total_cmp(&away(b))
            });
            for area in areas {
                if !self.sight.common.participants[0].effects.contains(&carried) {
                    break;
                }
                self.stand(script, area, PATIENCE);
            }
            false
        }

        /// The player goes to `at`: into every area of `script` around it.
        fn go(&mut self, script: &LevelScript, at: [f32; 3]) {
            for (seen, area) in self.sight.areas.iter_mut().zip(&script.trigger_areas) {
                let inside = !area.struck && area.volume.contains(at);
                seen.inside = inside.then_some(0).into_iter().collect();
            }
            self.at = at;
            self.step(&[]);
        }

        /// The player goes to `encounter` of `script` and fights it, when it waits; whether it
        /// did.
        fn meet(&mut self, script: &LevelScript, encounter: &Encounter) -> bool {
            let waits = self.waits(encounter);
            if waits {
                self.go(script, encounter.position);
                self.fight(encounter);
            }
            waits
        }

        /// Whether `encounter` waits for the player: a script spawned it, and it is more than a
        /// thing the players defend, which ends when that falls.
        fn waits(&self, encounter: &Encounter) -> bool {
            let name = lowercase_crc32(&encounter.name);
            let slices = encounter.targets.iter().flat_map(|target| &target.slices);
            let mut mobs = slices.filter_map(|slice| slice.mob.as_ref()).peekable();
            let defended =
                mobs.peek().is_some() && mobs.all(|mob| mob.vitals_id.starts_with(DEFENDED));
            let main = (0, name);
            let there =
                encounter.given.is_none() || self.given.get(&main).copied() == encounter.given;
            there && !defended && self.waiting.contains(&name)
        }

        /// The fight of `encounter`, stage by stage, to its end.
        fn fight(&mut self, encounter: &Encounter) {
            let name = lowercase_crc32(&encounter.name);
            if !self.waits(encounter) {
                return;
            }
            self.waiting.remove(&name);
            self.step(&[(None, LevelEvent::BossSpawned(name))]);
            let waves = encounter.user_waves();
            for (stage, def) in encounter.stages.iter().enumerate() {
                let mut events = vec![LevelEvent::StageStart {
                    encounter: name,
                    stage: lowercase_crc32(&def.name),
                }];
                let wave = waves.iter().position(|wave| *wave == stage);
                events.extend(wave.map(|wave| LevelEvent::WaveStart {
                    encounter: name,
                    wave: u32::try_from(wave).expect("a wave"),
                }));
                let events: Vec<ScriptEvent> =
                    events.into_iter().map(|event| (None, event)).collect();
                self.step(&events);
            }
            self.act(Try::Encounter(name));
        }

        /// The player goes through the level until `done` or nothing changes any more: it goes to
        /// each area and uses each object, and when that leads nowhere it fights the nearest
        /// fight that waits, but not encounter `but`.
        fn play(
            &mut self,
            (level, script): (&GateLevel, &LevelScript),
            but: &str,
            done: impl Fn(&mut Self) -> bool,
        ) {
            let puzzles: Vec<(usize, Vec<usize>)> = (0..level.scripts.len())
                .map(|script| (script, pieces_of(level, script)))
                .filter(|(_, pieces)| {
                    let used = |piece: &usize| level.scripts[*piece].interact_component.is_some();
                    pieces.len() == PIECES && pieces.iter().all(used)
                })
                .collect();
            let (rules, carried) = gather_rules();
            but.clone_into(&mut self.spared);
            let mut idle = 0;
            while idle < ROUNDS && !done(self) {
                let was = self.state(0);
                let stay = if idle == 0 { PATIENCE } else { LONG_STAY };
                for area in 0..script.trigger_areas.len() {
                    self.stand(script, area, stay);
                }
                for gate in &level.gates {
                    let name = lowercase_crc32(&gate.name);
                    let given = self.given.get(&(gate.script, name)).and_then(|asset| {
                        let mut slices = level.script_slices.values().flatten();
                        slices.find(|slice| slice.asset == *asset)
                    });
                    let look = given.unwrap_or(gate);
                    if self.states.get(&(gate.script, name)) != Some(&HEALTHY) {
                        continue;
                    }
                    let gatherable = look.parts.first().and_then(|part| part.gatherable.as_ref());
                    let effects = gatherable.map_or_else(GatherEffects::default, |gatherable| {
                        rules.of(lowercase_crc32(gatherable)).effects
                    });
                    let held = &self.sight.common.participants[0].effects;
                    let lacks = effects.required.is_some_and(|own| !held.contains(&own));
                    let carried = effects.added.filter(|own| carried.contains(own));
                    if lacks {
                        continue;
                    }
                    let plate = look.parts.iter().any(|part| part.plate_radius_m.is_some());
                    if plate || look.interact_component.is_some() {
                        self.go(script, gate.position);
                        let before = self.waiting.clone();
                        self.use_it(gate.script, name);
                        let held = &mut self.sight.common.participants[0].effects;
                        held.retain(|own| effects.consumed != Some(*own));
                        held.extend(effects.added);
                        if let Some(carried) = carried {
                            let given = self.carry((level, script), carried);
                            // What nobody took is gone before the player picks up the next one.
                            let held = &mut self.sight.common.participants[0].effects;
                            if !held.remove(&carried) && !given {
                                // The script brings back a thing it took.
                                self.used.remove(&(gate.script, name));
                            }
                        }
                        // What a use brings comes at the player at once, and the player holds
                        // the place until it is over.
                        let new = |own: &&Encounter| !before.contains(&lowercase_crc32(&own.name));
                        let mut held = false;
                        for own in script.encounters.iter().filter(new) {
                            if slice_stem(&own.slice) != but {
                                held |= self.meet(script, own);
                            }
                        }
                        for _ in 0..if held { LONG_STAY } else { 0 } {
                            self.step(&[]);
                        }
                    } else if gate.breaks.is_some() || gate.creature.is_some() {
                        self.go(script, gate.position);
                        self.step(&[(Some(gate.script), LevelEvent::Killed(name))]);
                    }
                }
                for (puzzle, pieces) in &puzzles {
                    if pieces.iter().all(|piece| self.run.runs[*piece].usable) {
                        solve(self, *puzzle, pieces, &turn);
                    }
                }
                self.come_back();
                if self.state(0) != was {
                    idle = 0;
                    continue;
                }
                let away = |own: &&Encounter| distance(own.position, self.reached);
                let waits = script
                    .encounters
                    .iter()
                    .filter(|own| slice_stem(&own.slice) != but && self.waits(own));
                match waits.min_by(|a, b| away(a).total_cmp(&away(b))) {
                    Some(nearest) => {
                        self.meet(script, nearest);
                    }
                    None => idle += 1,
                }
            }
        }

        fn won(&self) -> bool {
            let won = (0, LevelAction::Won);
            self.done.contains(&won)
        }

        fn state(&self, script: usize) -> u32 {
            self.run.runs[script].state.map_or(0, |(number, _)| number)
        }

        /// The objects the player used are whole again, but the ones a script changed since: a
        /// real player finds each one only when the way to it is open.
        fn come_back(&mut self) {
            for (script, object) in std::mem::take(&mut self.used) {
                if self.states.get(&(script, object)) != Some(&DEPLETED) {
                    continue;
                }
                self.states.insert((script, object), HEALTHY);
                self.step(&[(
                    Some(script),
                    LevelEvent::StateChanged {
                        object,
                        child: WHOLE,
                        state: HEALTHY,
                    },
                )]);
            }
        }

        /// The player uses `object`, for longer than any teleporter of a level takes. Only a
        /// healthy one can be used, as in the sim.
        fn use_it(&mut self, script: usize, object: Name) {
            let state = self.states.get(&(script, object));
            if state != Some(&HEALTHY) {
                return;
            }
            let of = |event| (Some(script), event);
            self.step(&[of(LevelEvent::Interact {
                object,
                participant: 0,
            })]);
            for _ in 0..PATIENCE {
                self.step(&[]);
            }
            self.states.insert((script, object), DEPLETED);
            self.used.insert((script, object));
            self.step(&[
                of(LevelEvent::StateChanged {
                    object,
                    child: WHOLE,
                    state: DEPLETED,
                }),
                of(LevelEvent::InteractEnd {
                    object,
                    participant: 0,
                }),
                of(LevelEvent::Killed(object)),
            ]);
            // A state sees the use one step later, and the next state begins in the step after.
            self.step(&[]);
            self.step(&[]);
        }

        fn act(&mut self, what: Try) {
            match what {
                Try::Area(area) => {
                    self.sight.areas[area].inside = [0].into();
                    self.step(&[]);
                }
                Try::Encounter(name) => {
                    self.sight
                        .common
                        .encounters
                        .insert(name, ENCOUNTER_COMPLETED);
                    self.step(&[
                        (None, LevelEvent::BossSpawned(name)),
                        (None, LevelEvent::EncounterComplete(name)),
                    ]);
                }
                Try::Object(script, name) => self.use_it(script, name),
            }
            for _ in 0..PATIENCE {
                self.step(&[]);
            }
            if let Try::Area(area) = what {
                self.sight.areas[area].inside.clear();
                self.step(&[]);
            }
        }
    }

    /// The main script of each expedition goes through its states to the last one, in a normal run
    /// and in a mutated one, and its last boss alone wins the run.
    #[test]
    fn every_expedition_runs_to_its_end() {
        const MUTATED: Name = 1;
        let (_, gates, dungeons) = tables();
        let ends = &|mode: &str, last_boss: &str, mutation| {
            let level = gates.of_mode(mode).expect(mode);
            let script = dungeons.game_mode(mode).expect(mode);
            let mut walk = Walk::new(level).expect(mode);
            walk.sight.common.mutation = mutation;
            walk.step(&[]);
            let tasks = walk.run.objective().map_or(0, |own| own.tasks.len());
            let last = u32::try_from(tasks).expect("a count").saturating_sub(1);
            walk.play((level, script), last_boss, |walk| walk.won());
            let before = (walk.state(0), walk.won());
            walk.play((level, script), "", |walk| {
                walk.won() && walk.state(0) >= last
            });
            println!(
                "{mode} {mutation:?}: state {before:?} without its last boss, then {} of {last}, \
                 won {}",
                walk.state(0),
                walk.won()
            );
            last > 0 && !before.1 && walk.won() && walk.state(0) >= last
        };
        let faults: Vec<_> = std::thread::scope(|scope| {
            let runs: Vec<_> = EXPEDITION_SCRIPTS
                .iter()
                .flat_map(|own| [(own, None), (own, Some(MUTATED))])
                .map(|(own, mutation)| {
                    let run = scope.spawn(move || ends(own.game_mode, own.last_boss, mutation));
                    ((own.game_mode, mutation), run)
                })
                .collect();
            let ended = runs.into_iter().filter_map(|(name, run)| {
                let ended = run.join().unwrap_or_default();
                (!ended).then_some(name)
            });
            ended.collect()
        });
        assert!(faults.is_empty(), "{faults:?}");
    }

    /// The script of a solo trial with the game's own code: a dead body holds the fight, and the
    /// last body that leaves the area loses it once. A walk through the start area later starts
    /// the next one.
    #[test]
    fn a_level_script_calls_a_fight_lost_when_the_last_body_leaves() {
        const TRIAL: &str = "QuestCaerDun";
        const START: &str = "AreaBossStart";
        const FAR: [f32; 3] = [0.0; 3];
        /// two gems open the way to it (Observed: `FUN_1407b8a90`, `FUN_1407b8be0`, then the fight
        /// `FUN_1407b97e0`); the boss stands there from the start
        const FIGHT_STATE: u32 = 3;
        let (_, gates, dungeons) = tables();
        let level = gates.of_mode(TRIAL).expect(TRIAL);
        let script = dungeons.game_mode(TRIAL).expect(TRIAL);
        let boss = &script.encounters[0];
        let name = lowercase_crc32(&boss.name);
        let mut walk = Walk::new(level).expect(TRIAL);
        walk.step(&[]);
        walk.play((level, script), slice_stem(&boss.slice), |walk| {
            walk.state(0) == FIGHT_STATE
        });
        assert_eq!(walk.state(0), FIGHT_STATE);
        let mut areas = script.trigger_areas.iter();
        let start = areas.find(|area| area.name == START).expect(START);
        let start = start.volume.place.map(|row| row[PLACE]);
        let lost = [LevelAction::ResetEncounter(name), LevelAction::FightLost];
        let heard = |walk: &Walk| {
            let done = walk.done.iter().map(|(_, action)| *action);
            done.filter(|action| lost.contains(action))
                .collect::<Vec<_>>()
        };
        for _ in 0..2 {
            walk.done.clear();
            walk.go(script, start);
            let statuses =
                |walk: &mut Walk| std::mem::take(&mut walk.sight.common.participants[0].statuses);
            let alive = statuses(&mut walk);
            walk.sight.common.participants[0].statuses =
                alive.iter().copied().chain([Status::Dead]).collect();
            walk.go(script, start);
            assert_eq!(heard(&walk), [], "his body holds the fight");
            walk.sight.common.participants[0].statuses = alive;
            walk.go(script, FAR);
            walk.go(script, FAR);
            assert_eq!(heard(&walk), lost, "lost once");
        }
    }

    /// The fights of the Cutlass Keys raid, which goes without its script.
    #[test]
    fn the_area_fights_are_lost_as_the_script_says() {
        const RAID: &str = "RaidCutlassKeys00";
        let (_, _, dungeons) = tables();
        let script = dungeons.game_mode(RAID).expect(RAID);
        for fight in &AREA_FIGHTS {
            for name in [fight.start, fight.area] {
                let mut areas = script.trigger_areas.iter();
                assert!(areas.any(|area| area.name == name && !area.off), "{name}");
            }
            let mut encounters = script.encounters.iter();
            assert!(
                encounters.any(|own| own.name == fight.encounter),
                "{fight:?}"
            );
        }
        let [first, _, infection, _] = &AREA_FIGHTS;
        let sight = |fight: &AreaFight, inside: bool, status: Status| LevelSight {
            common: LevelView {
                participants: vec![Participant {
                    character: 1,
                    statuses: [Status::Active, status].into(),
                    effects: BTreeSet::new(),
                }],
                ..LevelView::default()
            },
            areas: [fight.start, fight.area]
                .map(|name| SeenArea {
                    script: MAIN_SCRIPT,
                    name: lowercase_crc32(name),
                    off: false,
                    inside: inside.then_some(0).into_iter().collect(),
                })
                .into(),
            first_states: Vec::new(),
        };
        let own = |action| (MAIN_SCRIPT, action);
        let reset = |fight: &AreaFight| {
            own(LevelAction::ResetEncounter(lowercase_crc32(
                fight.encounter,
            )))
        };
        let counts_ms = first.counts_after_ms.expect("it counts");
        let mut fights = AreaFights::default();
        let mut at =
            |fight, inside, status, now_ms| fights.step(&sight(fight, inside, status), now_ms);
        assert_eq!(at(first, true, Status::Dead, 0), [], "a body starts none");
        assert_eq!(at(first, false, Status::Connected, 1), []);
        assert_eq!(at(first, true, Status::Connected, 2), []);
        assert_eq!(at(first, true, Status::Dead, 2 + counts_ms), []);
        assert_eq!(
            at(first, false, Status::Connected, 2 + counts_ms),
            [own(LevelAction::FightLost)]
        );
        let over_ms = 2 + counts_ms + first.reset_after_ms;
        assert_eq!(at(first, false, Status::Connected, over_ms - 1), []);
        assert_eq!(
            at(first, false, Status::Connected, over_ms),
            [reset(first)],
            "its reset comes later"
        );
        assert_eq!(at(first, false, Status::Connected, over_ms + 1), []);
        assert_eq!(at(first, true, Status::Connected, over_ms + 2), []);
        let soon = at(first, false, Status::Connected, over_ms + 3);
        assert_eq!(soon, [], "too soon to count");
        let mut fights = AreaFights::default();
        fights.step(&sight(infection, true, Status::Connected), 0);
        let lost = fights.step(&sight(infection, false, Status::Connected), counts_ms);
        assert_eq!(lost, [reset(infection)], "it never counts");
    }

    /// The main script of the Monarch's Bluffs raid goes to its last state: the relics that four
    /// drops hold at once, and the fights the script puts at two of eight statues.
    #[test]
    fn the_monarchs_bluffs_raid_runs_to_its_end() {
        const RAID: &str = "RaidMonarchsBluffs00";
        let (_, gates, dungeons) = tables();
        let level = gates.of_mode(RAID).expect(RAID);
        let script = dungeons.game_mode(RAID).expect(RAID);
        let mut walk = Walk::new(level).expect(RAID);
        walk.step(&[]);
        walk.play((level, script), "", |walk| walk.run.at_last_state());
        assert!(walk.run.at_last_state(), "state {}", walk.state(0));
    }

    /// The main script of the Cutlass Keys raid goes to its last state with the scripts of its
    /// pillars, fountains and maze pieces. The players shoot the balls of the pillars, throw water
    /// at the infection ([`NEED_THROWN_ITEMS`]) and stand on both plates behind it, three on each.
    #[test]
    fn the_cutlass_keys_raid_runs_to_its_end() {
        const RAID: &str = "RaidCutlassKeys00";
        const INFECTION: &str = "MushroomInfection";
        const PLATES: [&str; 2] = ["AreaCh03SwitchInfection01", "AreaCh03SwitchInfection02"];
        const GROUPS: [[u32; 3]; 2] = [[0, 1, 2], [3, 4, 5]];
        const TURNS: usize = 4;
        let (_, gates, dungeons) = tables();
        let level = gates.of_mode(RAID).expect(RAID);
        let script = dungeons.game_mode(RAID).expect(RAID);
        let mut walk = Walk::new(level).expect(RAID);
        let player = walk.sight.common.participants[0].clone();
        walk.sight.common.participants = vec![player; GROUPS.as_flattened().len()];
        walk.step(&[]);
        for _ in 0..TURNS {
            walk.play((level, script), "", |walk| walk.run.at_last_state());
            let infected = level.gates.iter().map(|gate| gate.name.as_str());
            let infected = infected.filter(|name| name.starts_with(INFECTION));
            let watered = infected.map(|name| LevelEvent::Destroyed(lowercase_crc32(name)));
            let watered: Vec<ScriptEvent> = watered.map(|event| (Some(0), event)).collect();
            walk.step(&watered);
            for (plate, group) in PLATES.iter().zip(GROUPS) {
                let plate = lowercase_crc32(plate);
                let mut areas = walk.sight.areas.iter_mut();
                let area = areas.find(|area| area.name == plate).expect("a plate");
                area.inside = group.into();
            }
            for _ in 0..PATIENCE {
                walk.step(&[]);
            }
            if walk.run.at_last_state() {
                return;
            }
        }
        panic!("the raid stays in state {}", walk.state(0));
    }

    /// The main script of each solo trial goes to its last state or wins, in a quest run and in a
    /// daily one, with every encounter it spawned done: the run ends. Not in this test: the trials
    /// with an opening puzzle (`the_opening_puzzle_starts_the_trial`) and the daily run of the
    /// two trials that have no daily encounter.
    #[test]
    fn every_solo_trial_runs_to_its_end() {
        const PUZZLES: [&str; 2] = ["TrialSeason04", "TrialSeason04Q05"];
        const NO_DAILY: [&str; 2] = ["QuestDracula", "QuestWolf"];
        const GROUP_MODES: [&str; 2] = ["Dungeon", "Raid"];
        let (_, gates, dungeons) = tables();
        let (mut ended, mut faults) = (0, Vec::new());
        for level in gates.levels.iter().filter(|own| !own.scripts.is_empty()) {
            let mut modes = level.game_modes.iter();
            let found = modes.find_map(|mode| Some((mode.as_str(), dungeons.game_mode(mode)?)));
            let Some((mode, script)) = found.filter(|(_, own)| !own.encounters.is_empty()) else {
                continue;
            };
            if GROUP_MODES.iter().any(|group| mode.starts_with(group)) || PUZZLES.contains(&mode) {
                continue;
            }
            for daily in [false, true] {
                if daily && NO_DAILY.contains(&mode) {
                    continue;
                }
                let mut walk = Walk::new(level).expect(mode);
                walk.sight.common.daily = daily;
                walk.step(&[]);
                walk.play((level, script), "", |walk| walk.won());
                let fought = script
                    .encounters
                    .iter()
                    .all(|own| !walk.waiting.contains(&lowercase_crc32(&own.name)));
                if fought && (walk.won() || walk.run.at_last_state()) {
                    ended += 1;
                } else {
                    faults.push((mode, daily, walk.state(0)));
                }
            }
        }
        assert!(faults.is_empty() && ended > 0, "{ended} ended, {faults:?}");
    }

    /// Every script of every level runs with a player that tries each volume, encounter and
    /// object: none fails, and each main script leaves its first state. The first state of the
    /// two trials with an opening puzzle ends with the puzzle; the script of the Dunwood dungeon
    /// of this build never leaves its first state (none of its functions goes to another one).
    #[test]
    fn every_level_script_runs() {
        const STAY: [&str; 3] = ["DungeonDunwood02", "TrialSeason04", "TrialSeason04Q05"];
        let (_, gates, dungeons) = tables();
        let mut stuck = Vec::new();
        for level in gates.levels.iter().filter(|level| !level.gates.is_empty()) {
            if level.scripts.is_empty() {
                continue;
            }
            let mut walk = Walk::new(level).expect("the scripts");
            let script = level
                .game_modes
                .iter()
                .find_map(|mode| dungeons.game_mode(mode));
            let script = script.expect("a dungeon script");
            let areas = (0..script.trigger_areas.len()).map(Try::Area);
            let encounters = script.encounters.iter();
            let encounters = encounters.map(|own| Try::Encounter(lowercase_crc32(&own.name)));
            let objects = level.gates.iter();
            let objects = objects.map(|gate| Try::Object(gate.script, lowercase_crc32(&gate.name)));
            let all: Vec<Try> = areas.chain(encounters).chain(objects).collect();
            let mut states = BTreeSet::new();
            let mut idle = 0;
            while idle < ROUNDS {
                idle += 1;
                for what in &all {
                    walk.act(*what);
                    if states.insert(walk.state(0)) {
                        idle = 0;
                    }
                }
            }
            let last = walk.run.runs[0].state.map_or(0, |(_, name)| name);
            println!("{} states {states:?}, last {last:08x}", level.script_slice);
            let stays = STAY.contains(&level.scripts[0].script.as_str());
            if stays == (states.len() > 1) {
                stuck.push(level.script_slice.clone());
            }
        }
        assert!(stuck.is_empty(), "{stuck:?}");
    }

    /// A walk on the level of game mode `mode` with the place of its script `puzzle` and those
    /// of the puzzle's pieces.
    fn puzzle(mode: &str, puzzle: &str) -> (Walk, usize, Vec<usize>) {
        let (_, gates, _) = tables();
        let level = gates.of_mode(mode).expect("the level");
        let mut walk = Walk::new(level).expect("scripts");
        let mut scripts = level.scripts.iter();
        let puzzle = scripts
            .position(|own| own.name == puzzle)
            .expect("the puzzle");
        let pieces = pieces_of(level, puzzle);
        assert_eq!(pieces.len(), PIECES);
        for _ in 0..PATIENCE {
            walk.step(&[]);
        }
        (walk, puzzle, pieces)
    }

    /// The scripts under script `puzzle`.
    fn pieces_of(level: &GateLevel, puzzle: usize) -> Vec<usize> {
        let owners = level.scripts.iter().enumerate();
        owners
            .filter(|(_, own)| own.parent == Some(puzzle))
            .map(|(script, _)| script)
            .collect()
    }

    /// The player turns piece `piece` once.
    fn turn(walk: &mut Walk, piece: usize) {
        let object = walk.run.name_of(piece);
        walk.step(&[(
            Some(piece),
            LevelEvent::Interact {
                object,
                participant: 0,
            },
        )]);
        for _ in 0..PATIENCE {
            walk.step(&[]);
        }
    }

    /// Whether script `script` is in the state named `Complete`.
    fn is_complete(walk: &Walk, script: usize) -> bool {
        let complete = lowercase_crc32("Complete");
        walk.run.runs[script]
            .state
            .is_some_and(|(_, name)| name == complete)
    }

    /// `turn` goes through the 64 places of the three `pieces` until `puzzle` is complete.
    fn solve(walk: &mut Walk, puzzle: usize, pieces: &[usize], turn: &dyn Fn(&mut Walk, usize)) {
        for step in 1..=PLACES * PLACES * PLACES {
            if is_complete(walk, puzzle) {
                return;
            }
            turn(walk, pieces[0]);
            if step % PLACES == 0 {
                turn(walk, pieces[1]);
            }
            if step % (PLACES * PLACES) == 0 {
                turn(walk, pieces[2]);
            }
        }
    }

    /// The dial puzzle of the Empyrean Forge: the pieces turn 3, 1, 0, 2, 3, and once a pressed
    /// plate shows the goals, one of the 64 places of the three pieces completes it, which closes
    /// the pieces to the players.
    #[test]
    fn the_dial_puzzle_completes() {
        let (mut walk, puzzle, pieces) = puzzle(FORGE, "DialPuzzleEntrance");
        let mut order = vec![walk.state(pieces[0])];
        for _ in 0..PLACES {
            turn(&mut walk, pieces[0]);
            order.push(walk.state(pieces[0]));
        }
        assert_eq!(order, [3, 1, 0, 2, 3]);
        // The main script lets the plate be used once its own state is reached.
        walk.run
            .switched
            .insert(lowercase_crc32("PressurePlateUnlock01"), false);
        walk.step(&[]);
        let plate = lowercase_crc32("PressurePlate");
        let press = |walk: &mut Walk, state| {
            let child = WHOLE;
            let object = plate;
            walk.step(&[(
                Some(puzzle),
                LevelEvent::StateChanged {
                    object,
                    child,
                    state,
                },
            )]);
        };
        press(&mut walk, HEALTHY);
        press(&mut walk, DEPLETED);
        solve(&mut walk, puzzle, &pieces, &turn);
        assert!(is_complete(&walk, puzzle));
        assert!(pieces.iter().all(|piece| !walk.run.runs[*piece].usable));
    }

    /// The opening puzzle of the season 4 trial: a hit on a piece's target turns it, one of the
    /// 64 places completes the puzzle, and the main script goes on.
    #[test]
    fn the_opening_puzzle_starts_the_trial() {
        let (mut walk, puzzle, pieces) = puzzle("TrialSeason04", "OpeningPuzzle");
        let target = lowercase_crc32("Target1");
        let first = walk.state(0);
        solve(&mut walk, puzzle, &pieces, &|walk, piece| {
            let areas = walk.sight.areas.iter();
            let mut found = areas.enumerate();
            let (area, _) = found
                .find(|(_, area)| area.script == piece && area.name == target)
                .expect("a target");
            walk.act(Try::Area(area));
        });
        assert!(is_complete(&walk, puzzle));
        for _ in 0..PATIENCE {
            walk.step(&[]);
        }
        assert_ne!(walk.state(0), first);
    }
}
