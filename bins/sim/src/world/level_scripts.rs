// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level scripts of the running instance ([`nw_sim_core::slayer_script::levels`]): what the
//! sim shows them of the run, and what it tells them. What they do to the level's objects goes
//! to the gates ([`super::gates`]).
//!
//! The scripts also ask for things the sim has code of its own for: the tasks of an expedition
//! ([`super::expedition_mode`]), the encounters' starts ([`super::dungeon_script`]), the respawn
//! points, the music. The runner does nothing for those entries.

use std::collections::{BTreeMap, BTreeSet};

use nw_content::dungeon_gates::{GateLevel, ScriptOwner};
use nw_content::level_scripts::LevelScripts;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::encounter_state::{STATUS_IN_PROGRESS, STATUS_NOT_STARTED, STATUS_SUCCEEDED};
use nw_messages::{BundleMember, InteractState, MemberState};
use nw_sim_core::Position;
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::levels::{
    ENCOUNTER_COMPLETED, LevelAction, LevelEvent, LevelRunner, LevelView, Name, Participant, Status,
};

use super::dungeon_script::DungeonRun;
use super::level_doors::SLAYER_SCRIPT_TYPE_INDEX;
use super::{Body, Player, SimWorld, Vitals};

/// The longest step a script takes, seconds: a sim that stood still does not run it in one jump.
const LONGEST_STEP_S: f32 = 1.0;
/// Milliseconds per second.
const MS_PER_S: f32 = 1_000.0;

/// A player of the run, as its script and its gates see it.
#[derive(Debug, Clone)]
pub(super) struct LevelPerson {
    /// Its number.
    pub(super) number: u64,
    /// Where it is.
    pub(super) at: [f32; 3],
    /// It is dead.
    pub(super) dead: bool,
    statuses: BTreeSet<Status>,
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
        let mut now = vec![BundleMember {
            component,
            state: MemberState::Recorded {
                class: SLAYER_SCRIPT_TYPE_INDEX,
                body: script_state_body(state),
            },
        }];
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

/// The replicated state of a script in state `state` (Observed: a turn of a piece of the Empyrean
/// Forge's dial puzzle sends the slot, the child and the state's number, one byte each).
fn script_state_body(state: u32) -> Vec<u8> {
    vec![
        STATE_SLOT,
        STATE_CHILD,
        u8::try_from(state).unwrap_or(u8::MAX),
    ]
}

/// The scripts of one instance: the level's main script, and those that run under it (a puzzle
/// and its pieces). A script sees the objects and the volumes under its own entity, and the
/// states of the scripts right under it.
#[derive(Clone)]
pub(super) struct ScriptRun {
    runs: Vec<Run>,
    watch: EncounterWatch,
    /// Whether each entity a script switched is on: one script asks what another switched
    /// (Observed: the dial puzzle of the Empyrean Forge asks whether the plate the main script
    /// switches off is `Entity_Disabled`).
    switched: BTreeMap<Name, bool>,
    last_ms: Option<u64>,
}

impl ScriptRun {
    /// The scripts of `level`; `None` when it has none, or one does not build (logged).
    pub(super) fn new(
        scripts: &'static LevelScripts,
        level: &GateLevel,
        seed: u64,
    ) -> Option<Self> {
        let mut runs = Vec::new();
        for owner in &level.scripts {
            let name = &owner.script;
            let Some(module) = scripts.module(lowercase_crc32(name)) else {
                tracing::warn!(script = %name, "the level script table has no such script");
                return None;
            };
            match LevelRunner::new(scripts, module, &owner.name, level, seed) {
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
        (!runs.is_empty()).then(|| Self {
            runs,
            watch: EncounterWatch::default(),
            switched: BTreeMap::new(),
            last_ms: None,
        })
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
        for script in 0..self.runs.len() {
            let mut view = sight.view_of(script);
            view.switched.clone_from(&self.switched);
            view.scripts = self
                .under(script)
                .filter_map(|run| Some((run.name, run.state?.1)))
                .collect();
            let heard: Vec<LevelEvent> = events
                .iter()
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
        Ok(actions)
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
}

impl EncounterWatch {
    /// What changed in `run` since the last call. An encounter's boss counts as spawned with
    /// the encounter's first mob (Inferred: the scripts ask it only of the encounters named
    /// after their boss).
    pub(super) fn events(&mut self, run: &DungeonRun) -> Vec<LevelEvent> {
        let encounters = &run.script().encounters;
        self.managers.resize(encounters.len(), STATUS_NOT_STARTED);
        self.stages.resize(encounters.len(), Vec::new());
        self.spawned.resize(encounters.len(), false);
        let mut events = Vec::new();
        for (index, encounter) in encounters.iter().enumerate() {
            let Some((manager, stages)) = run.client_status(index) else {
                continue;
            };
            let name = lowercase_crc32(&encounter.name);
            let spawned = !run.living_mobs_of(index).is_empty();
            if spawned && !self.spawned[index] {
                events.push(LevelEvent::BossSpawned(name));
            }
            self.spawned[index] = manager == STATUS_IN_PROGRESS && (spawned || self.spawned[index]);
            if self.managers[index] == STATUS_IN_PROGRESS && manager == STATUS_NOT_STARTED {
                events.push(LevelEvent::Destroyed(name));
            }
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
    /// The players of the run, by number: a player's place in the list is its participant
    /// number.
    pub(super) fn level_people(&mut self) -> Vec<LevelPerson> {
        let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
        let mut people: Vec<LevelPerson> = query
            .iter(&self.world)
            .map(|(player, body, vitals)| {
                let at = body.motion.position();
                let dead = vitals.fallen() && !vitals.downed();
                let statuses = [
                    (Status::Active, true),
                    (Status::Connected, true),
                    (Status::Dead, dead),
                    (Status::DeathsDoor, vitals.downed()),
                    (Status::InCombat, player.combat.in_combat()),
                ];
                LevelPerson {
                    number: player.number,
                    at: [at.x, at.y, at.z],
                    dead,
                    statuses: statuses
                        .into_iter()
                        .filter(|(_, has)| *has)
                        .map(|(status, _)| status)
                        .collect(),
                }
            })
            .collect();
        people.sort_unstable_by_key(|person| person.number);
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
                    inside: (0_u32..)
                        .zip(people)
                        .filter(|(_, person)| meets(person))
                        .map(|(participant, _)| participant)
                        .collect(),
                }
            })
            .collect();
        LevelSight {
            common: LevelView {
                participants: people
                    .iter()
                    .map(|person| Participant {
                        character: person.number,
                        statuses: person.statuses.clone(),
                    })
                    .collect(),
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

#[cfg(test)]
mod tests {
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

    #[test]
    fn a_script_state_is_one_byte_on_the_wire() {
        assert_eq!(script_state_body(3), [1, 1, 3]);
    }
}

/// The scripts of the client's own build, on the tables made from the install.
#[cfg(all(test, feature = "local-data"))]
mod local_tests {
    use std::sync::OnceLock;

    use nw_content::dungeon_gates::DungeonGates;
    use nw_content::layout::repo_layout;
    use nw_content::player_script::PlayerScript;
    use nw_sim_core::slayer_script::levels::{DEPLETED, HEALTHY, WHOLE};
    use nw_world::dungeon_scripts::DungeonScripts;

    use super::*;

    const STEP_MS: u64 = 500;
    const PLAYER: u64 = 7;
    /// The steps a test player waits before it tries the next thing.
    const PATIENCE: u32 = 6;
    /// The places of a puzzle's piece.
    const PLACES: u32 = 4;
    /// How often it tries everything in one state before it gives up.
    const ROUNDS: u32 = 3;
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
                let locked = locked.then_some(nw_sim_core::slayer_script::levels::LOCKED)?;
                Some((gate.script, lowercase_crc32(&gate.name), locked))
            });
            Some(Self {
                run: ScriptRun::new(scripts, level, 1)?,
                sight: LevelSight {
                    common: LevelView {
                        participants: vec![Participant {
                            character: PLAYER,
                            statuses: [Status::Active, Status::Connected].into(),
                        }],
                        ..LevelView::default()
                    },
                    areas: areas.collect(),
                    first_states: first.collect(),
                },
                now_ms: 0,
                done: Vec::new(),
            })
        }

        fn step(&mut self, events: &[ScriptEvent]) {
            self.now_ms += STEP_MS;
            let done = self.run.step(&self.sight, events, self.now_ms);
            self.done.extend(done.expect("a script fails"));
        }

        fn state(&self, script: usize) -> u32 {
            self.run.runs[script].state.map_or(0, |(number, _)| number)
        }

        /// A use of `object` of script `script`, which is depleted by it.
        fn use_it(&mut self, script: usize, object: Name) {
            let of = |event| (Some(script), event);
            self.step(&[
                of(LevelEvent::Interact {
                    object,
                    participant: 0,
                }),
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
            let Some(mut walk) = Walk::new(level) else {
                panic!("{}: no scripts", level.script_slice);
            };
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
        let pieces: Vec<usize> = (0..level.scripts.len())
            .filter(|script| level.scripts[*script].parent == Some(puzzle))
            .collect();
        assert_eq!(pieces.len(), 3);
        for _ in 0..PATIENCE {
            walk.step(&[]);
        }
        (walk, puzzle, pieces)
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
        let turn = |walk: &mut Walk, piece: usize| {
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
        };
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
