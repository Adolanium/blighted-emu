//! Key arenas: the open world encounters a group starts with a key (the two
//! `enc_arena_angryearth_spriggan_00_c` of the build).
//!
//! What the client and the slice say (no retail capture has a key arena):
//! - Interaction 66 `OpenArenaMenu` opens the client's `arenaentermenu`. Its button needs the key
//!   and every group member near and alive, and sends interaction 68 `UseArenaItem`.
//! - `OnArenaActivateResult` (2392) answers the 68; a false one shows `@ui_arena_activate_failure`.
//! - The slice: `Wave_00` waits until the key wait entity goes off, `Wave_01` (10 s) sends the
//!   contributors to `TeleportEnter`, `Wave_02` is the boss with a limit of 900 s and the failure
//!   condition `01_TeamWipe`.
//! - `isInArena` makes the client's `escapemenu` offer to leave: a 926 `ForfeitArena`.
//!
//! **Inferred**: the group of the player with the key is the fight; the players still inside after
//! a fight leave to the slice's exit; the key goes when the fight starts. **Unknown**: when retail
//! moved the players out after a win, and its wait before the next key.

use bevy_ecs::entity::Entity;
use nw_messages::FacetHeader;
use nw_messages::ServerMessage;
use nw_messages::arena::{ArenaServerMsg, KeyArenaState};
use nw_messages::client_input::{InteractionRequest, OPEN_ARENA_MENU_KIND, USE_ARENA_ITEM_KIND};
use nw_messages::time_synch::NS_PER_MS;
use nw_sim_core::Position;
use nw_world::dungeon_scripts::{Arena, Detector, ObjectiveSpec};

use super::{
    BODY_MIDDLE_M, DungeonRun, EVENT_DEACTIVATE, EncounterRun, EncounterStatus, StageStatus,
    position,
};
use crate::world::gear::ItemReason;
use crate::world::travel::INTERACTION_REFUSED;
use crate::world::{
    Body, INTERACTION_ACCEPTED, Placement, Player, SimWorld, Vitals, gather_answer,
};

/// The key of the arenas of the build: the interact option `UseSprigganItem` of their slice, and
/// the only craftable arena key of the item tables.
const ARENA_KEY: &str = "SprigganKey";
/// The reach of the arena's interact, m (`m_interactRangeSq` 10,000 of the slice).
const INTERACT_REACH_M: f32 = 100.0;

/// Whether a player at `at` is in `volume`: with its feet or the middle of its body, as for an
/// encounter's own volume ([`super::detects`]).
pub(in crate::world) fn holds(volume: &Detector, at: Position) -> bool {
    volume.contains([at.x, at.y, at.z]) || volume.contains([at.x, at.y, at.z + BODY_MIDDLE_M])
}

/// Where a player leaves an arena to: the place and the way it faces, radians.
fn exit_of(arena: &Arena) -> (Position, f32) {
    (position(arena.exit), arena.exit_yaw_deg.to_radians())
}

impl DungeonRun {
    /// Each key arena: its encounter, its run and its part.
    fn arenas(&self) -> impl Iterator<Item = (usize, &EncounterRun, &Arena)> {
        self.script
            .encounters
            .iter()
            .zip(&self.encounters)
            .enumerate()
            .filter_map(|(index, (encounter, run))| Some((index, run, encounter.arena.as_ref()?)))
    }

    /// The arena of capital `capital`.
    fn arena_at(&self, capital: u64) -> Option<(usize, &EncounterRun, &Arena)> {
        self.arenas().find(|(_, _, arena)| arena.capital == capital)
    }

    /// Whether arena encounter `index` waits for its key: a stage that waits for the key wait
    /// entity to go off runs.
    fn waits_for_key(&self, index: usize) -> bool {
        let Some((encounter, run)) = self
            .script
            .encounters
            .get(index)
            .zip(self.encounters.get(index))
        else {
            return false;
        };
        let Some(arena) = &encounter.arena else {
            return false;
        };
        run.status == EncounterStatus::Running
            && encounter
                .stages
                .iter()
                .zip(&run.stages)
                .any(|(stage, state)| {
                    state.status == StageStatus::Running
                        && stage.objectives.iter().any(|objective| {
                            matches!(
                                objective.kind,
                                ObjectiveSpec::EntityActiveState { entity, .. }
                                    if entity == arena.key_wait
                            )
                        })
                })
    }

    /// The key is in arena encounter `index`: `fighters` fight, and its key wait entity goes off.
    fn start_fight(&mut self, index: usize, fighters: Vec<u64>, now_ms: u64) {
        let key_wait = self
            .script
            .encounters
            .get(index)
            .and_then(|encounter| encounter.arena.as_ref())
            .map(|arena| arena.key_wait);
        if let (Some(key_wait), Some(run)) = (key_wait, self.encounters.get_mut(index)) {
            run.fighters = fighters.into_iter().collect();
            run.entity_events.push((key_wait, EVENT_DEACTIVATE, now_ms));
        }
    }

    /// Player `number` fights in an arena no longer: where it leaves to; `None` for a player in
    /// no fight.
    fn leave_fight(&mut self, number: u64) -> Option<(Position, f32)> {
        let (index, exit) = self
            .arenas()
            .find(|(_, run, _)| run.fighters.contains(&number))
            .map(|(index, _, arena)| (index, exit_of(arena)))?;
        self.encounters[index].fighters.remove(&number);
        Some(exit)
    }

    /// Whether player `number` fights in an arena.
    fn fights(&self, number: u64) -> bool {
        self.arenas()
            .any(|(_, run, _)| run.fighters.contains(&number))
    }

    /// The state of arena encounter `index` with run `run`, whose running stage started `elapsed`
    /// ago gives its start with `started_ns`.
    fn arena_state(
        &self,
        (index, run, arena): (usize, &EncounterRun, &Arena),
        started_ns: impl Fn(u64) -> u64,
    ) -> KeyArenaState {
        let encounter = &self.script.encounters[index];
        (run.status == EncounterStatus::Running && !run.fighters.is_empty())
            .then(|| encounter.top_stages.get(run.top))
            .flatten()
            .and_then(|&top| encounter.stages.get(top).zip(run.stages.get(top)))
            .map_or_else(KeyArenaState::default, |(stage, state)| KeyArenaState {
                active: true,
                stage: arena.entity_id(stage.entity),
                stage_started_ns: started_ns(state.started_ms),
            })
    }
}

impl SimWorld {
    /// The key arena interactions; `false` for another kind.
    pub(in crate::world) fn key_arena_interaction(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
        name: &[u8],
        now_ms: u64,
    ) -> bool {
        if !matches!(request.kind, OPEN_ARENA_MENU_KIND | USE_ARENA_ITEM_KIND) {
            return false;
        }
        let open = self.open_arena(entity, request.target_entity);
        let fighters = open
            .as_ref()
            .filter(|_| request.kind == USE_ARENA_ITEM_KIND)
            .and_then(|(_, arena)| self.ready_group(entity, &arena.activation))
            .filter(|_| self.spend_arena_key(entity));
        let taken = open.is_some() && (request.kind == OPEN_ARENA_MENU_KIND || fighters.is_some());
        let status = if taken {
            INTERACTION_ACCEPTED
        } else {
            INTERACTION_REFUSED
        };
        let mut answers = vec![gather_answer(number, request, status, name)];
        if request.kind == USE_ARENA_ITEM_KIND
            && let Some((_, _, arena)) = self
                .world_events
                .as_ref()
                .and_then(|run| run.arena_at(request.target_entity))
        {
            answers.push(ServerMessage::Arena(
                ArenaServerMsg::KeyArenaActivateResult {
                    header: FacetHeader {
                        target: arena.facet_target(),
                        entity: arena.capital,
                    },
                    activated: fighters.is_some(),
                },
            ));
        }
        self.send_to(entity, &answers);
        if let (Some((index, _)), Some(fighters)) = (open, fighters) {
            for fighter in &fighters {
                self.set_fights(*fighter, true);
            }
            if let Some(run) = &mut self.world_events {
                run.start_fight(index, fighters, now_ms);
            }
        }
        true
    }

    /// The arena of capital `capital` that waits for a key with living player `entity` at its
    /// interact.
    fn open_arena(&self, entity: Entity, capital: u64) -> Option<(usize, Arena)> {
        let run = self.world_events.as_ref()?;
        let (index, _, arena) = run.arena_at(capital)?;
        let at = self.living_place(entity)?;
        (run.waits_for_key(index) && at.distance(position(arena.interact)) <= INTERACT_REACH_M)
            .then(|| (index, arena.clone()))
    }

    /// The place of living player `entity`.
    fn living_place(&self, entity: Entity) -> Option<Position> {
        let alive = !self.world.get::<Vitals>(entity)?.health.is_dead();
        alive.then_some(self.world.get::<Body>(entity)?.motion.position())
    }

    /// The group of player `entity`, or the player alone: `None` unless every member lives and is
    /// in `volume` (the client's `arenaentermenu` asks for the same).
    fn ready_group(&mut self, entity: Entity, volume: &Detector) -> Option<Vec<u64>> {
        let size = self
            .world
            .get::<Player>(entity)?
            .social
            .group_size()
            .unwrap_or(1);
        let players: Vec<(Entity, u64)> = self
            .world
            .query::<(Entity, &Player)>()
            .iter(&self.world)
            .map(|(other, player)| (other, player.number))
            .collect();
        let ready: Vec<u64> = players
            .into_iter()
            .filter(|(other, _)| {
                self.group_mates(entity, *other)
                    && self
                        .living_place(*other)
                        .is_some_and(|at| holds(volume, at))
            })
            .map(|(_, number)| number)
            .collect();
        (ready.len() >= size).then_some(ready)
    }

    /// Takes one arena key from the bag of player `entity`; whether it held one.
    fn spend_arena_key(&mut self, entity: Entity) -> bool {
        self.world
            .get_mut::<Player>(entity)
            .and_then(|mut player| {
                let gear = player.gear.as_mut()?;
                Some(gear.take(ARENA_KEY, 1, ItemReason::Instance))
            })
            .unwrap_or(false)
    }

    /// Player `number` starts or ends an arena's fight: its client hears it.
    fn set_fights(&mut self, number: u64, fights: bool) {
        let Some(entity) = self.player_by_number(number) else {
            return;
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.arena.set_fights(fights);
        }
        self.push_arena_change(entity);
    }

    /// Player `entity` leaves its arena's fight: where it goes and faces (radians); `None` for a
    /// player in no fight.
    pub(in crate::world) fn leave_key_arena(&mut self, entity: Entity) -> Option<(Position, f32)> {
        let number = self.world.get::<Player>(entity)?.number;
        let exit = self.world_events.as_mut()?.leave_fight(number)?;
        self.set_fights(number, false);
        Some(exit)
    }

    /// A 926 of player `entity`: whether it was in an arena's fight. A living player goes to the
    /// exit, a dead one comes back to life there.
    pub(in crate::world) fn forfeit_key_arena(&mut self, entity: Entity, now_ms: u64) -> bool {
        let Some(player) = self.world.get::<Player>(entity) else {
            return false;
        };
        let (number, connection) = (player.number, player.connection.clone());
        if !self
            .world_events
            .as_ref()
            .is_some_and(|run| run.fights(number))
        {
            return false;
        }
        if self.living_place(entity).is_none() {
            if let Err(refusal) = self.request_respawn(&connection, None, now_ms) {
                tracing::debug!(player = number, ?refusal, "arena left while dead");
            }
        } else if let Some((at, facing)) = self.leave_key_arena(entity) {
            self.place_player(entity, at, Some(facing), Placement::Drop, now_ms);
        }
        true
    }

    /// The living players of `fighters` go to `at` and face `yaw_deg`.
    pub(super) fn place_fighters(
        &mut self,
        fighters: &[u64],
        (at, yaw_deg): ([f32; 3], f32),
        now_ms: u64,
    ) {
        for number in fighters {
            if let Some(entity) = self.player_by_number(*number)
                && self.living_place(entity).is_some()
            {
                let facing = Some(yaw_deg.to_radians());
                self.place_player(entity, position(at), facing, Placement::Drop, now_ms);
            }
        }
    }

    /// Every fighter of the won arena encounter `index` gets its reward event (the slice's
    /// contribution tracker asks for no contribution).
    pub(super) fn reward_fighters(&mut self, run: &DungeonRun, index: usize, now_ms: u64) {
        let Some(encounter) = run.script.encounters.get(index) else {
            return;
        };
        let event = encounter
            .arena
            .as_ref()
            .and(encounter.rewards.as_ref())
            .and_then(|rewards| rewards.events.first())
            .filter(|event| !event.is_empty());
        if let Some(event) = event {
            for number in run.encounters[index].fighters.clone() {
                self.fire_game_event(number, event, now_ms);
            }
        }
    }

    /// After a step of `run`: the players in an arena whose fight ended with a reset go to its
    /// exit, a fighter that walks out after a win is free, and the clients of the free players hear
    /// it.
    pub(super) fn end_arena_fights(&mut self, run: &mut DungeonRun, now_ms: u64) {
        if run.arenas().next().is_none() {
            return;
        }
        let players: Vec<(u64, bool, Option<Position>)> = self
            .world
            .query::<(&Player, &Body, &Vitals)>()
            .iter(&self.world)
            .map(|(player, body, vitals)| {
                let living = !vitals.health.is_dead();
                (
                    player.number,
                    player.arena.fights(),
                    living.then(|| body.motion.position()),
                )
            })
            .collect();
        for (encounter, state) in run.script.encounters.iter().zip(&mut run.encounters) {
            let Some(arena) = &encounter.arena else {
                continue;
            };
            let inside = |number: u64| {
                players.iter().any(|(player, _, at)| {
                    *player == number && at.is_some_and(|at| holds(&arena.bounds, at))
                })
            };
            if state.status == EncounterStatus::Done {
                state.fighters.retain(|number| inside(*number));
            }
            if std::mem::take(&mut state.arena_ended) {
                let left: Vec<u64> = players
                    .iter()
                    .map(|(number, ..)| *number)
                    .filter(|number| inside(*number))
                    .collect();
                self.place_fighters(&left, (arena.exit, arena.exit_yaw_deg), now_ms);
            }
        }
        for (number, fights, _) in players {
            if fights && !run.fights(number) {
                self.set_fights(number, false);
            }
        }
    }

    /// The roots of the arenas show whether a fight runs, its stage, and whether they wait for a
    /// key.
    pub(super) fn show_key_arenas(&mut self, run: &DungeonRun, now_ms: u64) {
        let server_ms = self.server_ms;
        let started_ns = |started_ms: u64| {
            server_ms
                .saturating_sub(now_ms.saturating_sub(started_ms))
                .saturating_mul(NS_PER_MS)
        };
        for arena in run.arenas() {
            let state = run.arena_state(arena, started_ns);
            let waits = run.waits_for_key(arena.0);
            self.encounter_roots.set_arena(arena.0, state, waits);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_messages::arena::ArenaClientMsg;
    use nw_world::collision::{Geometry, place_of};
    use nw_world::dungeon_scripts::{
        DungeonScripts, Encounter, LevelScript, OPEN_WORLD_LEVEL, Spawn, Stage, StageAction,
        StageObjective, Target, TargetMob, TargetSlice,
    };
    use nw_world::level_script::DifficultyRewards;

    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
    use crate::player_content::PlayerContent;
    use crate::world::dungeon_script::OpenWorldRules;
    use crate::world::tests::{
        NOW, SERVER_TIME, admit_at, connection, messages_to, table, world_with_spawns,
    };
    use crate::world::turrets::tests::{bag_count, dress, give};

    const PLAYER: u64 = 1;
    const STEP_MS: u64 = 500;
    // The ids, the places and the times of the slice `enc_arena_angryearth_spriggan_00_c`.
    const MAIN: u64 = 0xbf39_3936_282a_28bc;
    const KEY_WAIT: u64 = 0xbf39_393d_282a_28bc;
    const WAVE_00: u64 = 0xbf39_3931_282a_28bc;
    const WAVE_01: u64 = 0xbf39_3943_282a_28bc;
    const WAVE_02: u64 = 0xbf39_3934_282a_28bc;
    const COMPONENT_ID: u64 = 0xef94_20f1_646e_92c5;
    const CAPITAL: u64 = 0x0102_0304_0506_0703;
    const ENTER: [f32; 3] = [0.0, -20.0, 0.0];
    const EXIT: [f32; 3] = [0.0, -45.0, 0.0];
    const INTERACT: [f32; 3] = [-0.62, -34.4, 0.29];
    const BOUNDS_M: f32 = 30.0;
    const ACTIVATION_M: f32 = 75.0;
    const ACTIVATION_UP_M: f32 = 38.0;
    const PREPARE_S: u32 = 10;
    const LIMIT_S: u32 = 900;
    const REWARD: &str = "Arena_Spriggan_AngryEarth_T1";

    fn objective(kind: ObjectiveSpec, time_limit_s: u32) -> StageObjective {
        StageObjective {
            kind,
            time_limit_s,
            succeed_on_timeout: false,
            failure: false,
        }
    }

    /// The arena at the player's place: the stages of the slice with a test mob as the boss.
    fn arena(centre: Position) -> Encounter {
        let at = |[x, y, z]: [f32; 3]| [centre.x + x, centre.y + y, centre.z + z];
        let sphere = |radius: f32, up: f32| Detector {
            shape: Geometry::Sphere { radius },
            place: place_of([0.0, 0.0, 0.0, 1.0], 1.0, at([0.0, 0.0, up])),
        };
        let stage = |name: &str, entity: u64, objectives: Vec<StageObjective>| Stage {
            name: name.to_owned(),
            entity,
            objectives,
            ..Stage::default()
        };
        let boss = ObjectiveSpec::SliceDestroyed {
            target: Some(0),
            required: 1,
        };
        Encounter {
            name: "Enc_Arena_AngryEarth_Spriggan_00_C".to_owned(),
            position: at([0.0; 3]),
            auto_activate: true,
            grace_period_s: 10,
            top_stages: vec![0, 1, 2],
            stages: vec![
                stage(
                    "Wave_00 - Waiting for Key",
                    WAVE_00,
                    vec![objective(
                        ObjectiveSpec::EntityActiveState {
                            entity: KEY_WAIT,
                            on_activated: false,
                            on_deactivated: true,
                        },
                        0,
                    )],
                ),
                Stage {
                    start_actions: vec![StageAction::Teleport {
                        at: at(ENTER),
                        yaw_deg: 0.0,
                    }],
                    ..stage(
                        "Wave_01 - Prepare to Fight",
                        WAVE_01,
                        vec![StageObjective {
                            succeed_on_timeout: true,
                            ..objective(ObjectiveSpec::InvasionWave, PREPARE_S)
                        }],
                    )
                },
                Stage {
                    child_stages_optional: true,
                    children: vec![3],
                    spawns: vec![Spawn {
                        target: 0,
                        count: 1,
                        ..Spawn::default()
                    }],
                    ..stage(
                        "Wave_02 - Kill (Creature)",
                        WAVE_02,
                        vec![objective(boss, LIMIT_S)],
                    )
                },
                stage(
                    "01_TeamWipe",
                    0,
                    vec![
                        objective(ObjectiveSpec::WaitForParent, 0),
                        StageObjective {
                            failure: true,
                            ..objective(ObjectiveSpec::TeamWipe, 0)
                        },
                    ],
                ),
            ],
            targets: vec![Target {
                name: "boss".to_owned(),
                slices: vec![TargetSlice {
                    path: "slices/characters/test_boss.dynamicslice".to_owned(),
                    percent: 100,
                    mob: Some(TargetMob {
                        vitals_id: TEST_MOB.to_owned(),
                        category_id: String::new(),
                        level: TEST_LEVEL,
                        buckets: None,
                    }),
                    ..TargetSlice::default()
                }],
            }],
            rewards: Some(DifficultyRewards {
                events: vec![REWARD.to_owned()],
                ..DifficultyRewards::default()
            }),
            arena: Some(Arena {
                capital: CAPITAL,
                main_entity: MAIN,
                component_id: COMPONENT_ID,
                component: 4,
                manager: 2,
                stages: vec![6, 5, 7, 10],
                key_wait: KEY_WAIT,
                interact: at(INTERACT),
                interact_component: 9,
                bounds: sphere(BOUNDS_M, 0.0),
                activation: sphere(ACTIVATION_M, ACTIVATION_UP_M),
                exit: at(EXIT),
                exit_yaw_deg: 180.0,
            }),
            ..Encounter::default()
        }
    }

    struct Fight {
        world: SimWorld,
        entity: Entity,
        centre: Position,
        now: u64,
    }

    impl Fight {
        /// A player at the arena's interact, with `keys` keys, after the arena woke.
        fn new(keys: u32) -> Self {
            let mut world = world_with_spawns(Vec::new());
            world.set_table(&table(&["sim-a"])).expect("table");
            world
                .admit(&admit_at(PLAYER, 100.0, true), NOW, SERVER_TIME)
                .expect("admit");
            let entity = world.player_by_number(PLAYER).expect("player");
            let centre = world
                .world
                .get::<Body>(entity)
                .expect("body")
                .motion
                .position();
            let script = LevelScript {
                encounters: vec![arena(centre)],
                ..LevelScript::default()
            };
            world.settings.world_events = true;
            world.content = Arc::new(PlayerContent {
                dungeon_scripts: DungeonScripts {
                    game_modes: [(OPEN_WORLD_LEVEL.to_owned(), script.clone())]
                        .into_iter()
                        .collect(),
                },
                kits: crate::world::gear::tests::kits_with(&[(ARENA_KEY, "Resource")]),
                ..(*world.content).clone()
            });
            world.encounter_roots = crate::world::encounter_roots::EncounterRoots::build(
                &nw_content::town_props::TownProps::default(),
                &script.encounters,
            );
            let rules = OpenWorldRules {
                near_m: ACTIVATION_M,
                respawn_ms: 60_000,
            };
            world.world_events = Some(DungeonRun::of_open_world(script, rules, &|_| false));
            dress(&mut world, entity);
            if keys > 0 {
                give(&mut world, entity, ARENA_KEY, keys);
            }
            let mut fight = Self {
                world,
                entity,
                centre,
                now: NOW,
            };
            fight.stand(INTERACT);
            fight.run_for(2 * STEP_MS);
            fight.world.take_messages();
            fight
        }

        fn stand(&mut self, [x, y, z]: [f32; 3]) {
            let to = Position {
                x: self.centre.x + x,
                y: self.centre.y + y,
                z: self.centre.z + z,
            };
            self.world
                .place_player(self.entity, to, None, Placement::Stand, self.now);
        }

        fn run_for(&mut self, ms: u64) {
            for _ in 0..ms / STEP_MS {
                self.now += STEP_MS;
                self.world
                    .tick(self.now, SERVER_TIME + self.now)
                    .expect("tick");
            }
        }

        /// Interaction `kind`: its 3743 status, and the flag of its 2392.
        fn press(&mut self, kind: u8) -> (Option<u8>, Option<bool>) {
            let request = InteractionRequest {
                kind,
                target_entity: CAPITAL,
                ..crate::world::turrets::tests::use_request([0; 16])
            };
            assert!(
                self.world
                    .key_arena_interaction(self.entity, PLAYER, request, &[], self.now)
            );
            let sent = self.world.take_messages();
            let sent = messages_to(&sent, PLAYER);
            let status = sent.iter().find_map(|message| match message {
                ServerMessage::InteractionValidated(answer) => Some(answer.status),
                _ => None,
            });
            let activated = sent.iter().find_map(|message| match message {
                ServerMessage::Arena(ArenaServerMsg::KeyArenaActivateResult {
                    header,
                    activated,
                }) => {
                    assert_eq!(header.target, CAPITAL.wrapping_add(COMPONENT_ID));
                    Some(*activated)
                }
                _ => None,
            });
            (status, activated)
        }

        fn run(&self) -> &DungeonRun {
            self.world.world_events.as_ref().expect("run")
        }

        fn in_arena(&self) -> bool {
            let player = self.world.world.get::<Player>(self.entity);
            player.expect("player").arena.in_arena()
        }

        /// The player's distance from `offset` of the arena, in the ground plane.
        fn away_from(&self, offset: [f32; 3]) -> f32 {
            let body = self.world.world.get::<Body>(self.entity).expect("body");
            body.motion.position().horizontal_distance(Position {
                x: self.centre.x + offset[0],
                y: self.centre.y + offset[1],
                z: self.centre.z,
            })
        }

        fn state(&self) -> KeyArenaState {
            let run = self.run();
            let arena = run.arenas().next().expect("arena");
            run.arena_state(arena, |started_ms| started_ms)
        }

        fn boss(&self) -> Option<u64> {
            let mobs = self.run().living_mobs_of(0);
            mobs.first().map(|(mob, _)| *mob)
        }

        fn keys(&self) -> u32 {
            bag_count(&self.world, self.entity, ARENA_KEY)
        }
    }

    const REFUSED: Option<u8> = Some(INTERACTION_REFUSED);
    const TAKEN: Option<u8> = Some(INTERACTION_ACCEPTED);

    /// The stages, ids and times are those of the slice. A player near does not end `Wave_00`; the
    /// key does. The state names each stage by the capital, the main entity and the stage's id.
    #[test]
    fn a_key_starts_the_arena_fight_and_the_win_rewards_the_fighters() {
        let mut fight = Fight::new(2);
        assert_eq!(fight.state(), KeyArenaState::default());
        assert_eq!(fight.press(OPEN_ARENA_MENU_KIND), (TAKEN, None));
        assert_eq!(fight.keys(), 2, "the menu costs nothing");
        assert_eq!(fight.press(USE_ARENA_ITEM_KIND), (TAKEN, Some(true)));
        assert_eq!(fight.keys(), 1);
        assert!(fight.in_arena());
        fight.run_for(STEP_MS);
        let prepare = fight.state();
        assert!(prepare.active);
        assert_eq!(prepare.stage, CAPITAL ^ MAIN ^ WAVE_01);
        assert!(fight.away_from(ENTER) < 1.0, "{}", fight.away_from(ENTER));
        assert_eq!(
            fight.press(USE_ARENA_ITEM_KIND),
            (REFUSED, Some(false)),
            "a fight runs"
        );
        assert_eq!(fight.keys(), 1);
        assert_eq!(fight.boss(), None, "10 s to prepare");
        fight.run_for(u64::from(PREPARE_S) * 1_000 + STEP_MS);
        assert_eq!(fight.state().stage, CAPITAL ^ MAIN ^ WAVE_02);
        let boss = fight.boss().expect("boss");
        let mob = fight.world.mobs.get_mut(boss).expect("mob");
        mob.health.take(u32::MAX);
        fight.world.mobs.died(boss, fight.now);
        fight.run_for(2 * STEP_MS);
        assert!(fight.run().encounter_done(0));
        assert!(fight.in_arena(), "until it leaves");
        let header = FacetHeader::of(0, PLAYER);
        let leave = ArenaClientMsg::ForfeitArena { header, flag: 1 };
        fight
            .world
            .arena_call(&connection(PLAYER), leave, fight.now);
        assert!(!fight.in_arena());
        assert!(fight.away_from(EXIT) < 1.0, "{}", fight.away_from(EXIT));
    }

    #[test]
    fn an_arena_takes_no_key_from_an_empty_bag_or_from_far_away() {
        let mut empty = Fight::new(0);
        assert_eq!(empty.press(USE_ARENA_ITEM_KIND), (REFUSED, Some(false)));
        assert!(!empty.in_arena());
        let mut far = Fight::new(1);
        far.stand([0.0, INTERACT[1] - INTERACT_REACH_M, 0.0]);
        assert_eq!(far.press(OPEN_ARENA_MENU_KIND), (REFUSED, None));
        assert_eq!(far.press(USE_ARENA_ITEM_KIND), (REFUSED, Some(false)));
        assert_eq!(far.keys(), 1);
    }

    /// `01_TeamWipe` of the slice: the failure condition of the boss's stage.
    #[test]
    fn a_team_wipe_ends_the_fight_and_the_dead_leave_to_the_exit() {
        let mut fight = Fight::new(1);
        assert_eq!(fight.press(USE_ARENA_ITEM_KIND), (TAKEN, Some(true)));
        fight.run_for(u64::from(PREPARE_S) * 1_000 + 2 * STEP_MS);
        assert!(fight.boss().is_some());
        let mut vitals = fight
            .world
            .world
            .get_mut::<Vitals>(fight.entity)
            .expect("vitals");
        vitals.health.take(u32::MAX);
        vitals.dead_since_ms = Some(NOW);
        let header = FacetHeader::of(0, PLAYER);
        let leave = ArenaClientMsg::ForfeitArena { header, flag: 0 };
        fight
            .world
            .arena_call(&connection(PLAYER), leave, fight.now);
        assert!(!fight.in_arena());
        assert!(fight.away_from(EXIT) < 1.0, "{}", fight.away_from(EXIT));
        assert!(fight.world.living_place(fight.entity).is_some());
    }

    #[test]
    fn a_fight_with_every_fighter_dead_starts_again_at_the_key() {
        let mut fight = Fight::new(1);
        assert_eq!(fight.press(USE_ARENA_ITEM_KIND), (TAKEN, Some(true)));
        fight.run_for(u64::from(PREPARE_S) * 1_000 + 2 * STEP_MS);
        let boss = fight.boss().expect("boss");
        let mut vitals = fight
            .world
            .world
            .get_mut::<Vitals>(fight.entity)
            .expect("vitals");
        vitals.health.take(u32::MAX);
        vitals.dead_since_ms = Some(fight.now);
        fight.run_for(4 * STEP_MS);
        assert_eq!(fight.world.mobs.health(boss), None, "the boss went");
        assert_eq!(fight.state(), KeyArenaState::default());
        assert!(!fight.in_arena());
    }
}
