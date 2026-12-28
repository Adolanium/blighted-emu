// SPDX-License-Identifier: AGPL-3.0-or-later
//! The input messages of the players: a batch holds one input of each of its players, and their
//! scripts and bodies run on the tick threads side by side. What the players share is read before
//! they run and written after, one player after the other in the order of the batch, so a batch
//! does what its inputs do one by one. A hit, a push or a block of a player changes what its foe
//! reads: of two foes of a batch near each other, the later one takes a later turn
//! ([`SimWorld::turns`]).

use std::sync::Arc;
use std::time::Instant;

use bevy_ecs::entity::Entity;
use bevy_ecs::world::Mut;
use nw_bus::ConnectionRef;
use nw_content::combat::CombatData;
use nw_messages::client_input::{ClientInputMsg, InteractionRequest};
use nw_messages::{InputRecord, SERVER_EPOCH_UNIX_MS};
use nw_sim_core::among::AmongCharacters;
use nw_sim_core::character::PLAYER_RADIUS_M;
use nw_sim_core::movement::{Ground, Position};
use nw_sim_core::{CharacterBody, GroundCheck, LevelGround};
use nw_world::collision_index::CollisionIndex;

use super::attack::Vitals;
use super::gear::{Gear, HandMove};
use super::hit_reaction::ReactionCount;
use super::script_events::ScriptBatch;
use super::script_step::{self, BodyRun, RecordFacts, WorldFacts};
use super::{
    Body, HandWeapon, INPUT_TIME_KEPT_S, InputOutcome, MAX_INPUT_FRAME_S, MoveError,
    OWN_STATE_LEAD_RETAIL, Placement, Player, SimWorld, WorldSettings, anti_cheat, attack, facing,
    may_hold_camera, opens_before_its_records, own_state_counter, passives, record_time,
    server_time_of, sim_time_of, stick_strafes,
};
use crate::camera::{RecordView, RightClick, record_views};
use crate::player_content::PlayerContent;
use crate::player_scripts::PlayerScripts;
use crate::tail_trace::{InputPart, JoinSite, PartClock, input_part};
use crate::tick_pool::map_parts;

/// The inputs of a batch for each tick thread: with more than one, a thread that got a short one
/// takes the next, and the batch still ends in a part of a tick.
const INPUTS_PER_THREAD: usize = 2;
const ONE_THREAD: usize = 1;
/// How near two foes are that may meet in one input of each, m (our choice with room to spare: the
/// longest reach of a homing is 20 m, the fastest goes 30 m/s, and the loop runs at most two
/// records of an input at once, 0.1 s).
pub(super) const FOES_MEET_M: f32 = 28.0;
/// How near the side of a mob's body is to the player for the debug line of its place, m.
const LOGGED_BODY_GAP_M: f32 = 1.0;
/// slack past a body side for an attack place, m: retail places fit the client's rule to 2.5 cm
const TARGET_SIDE_M: f32 = 0.025;

/// false for an old copy of a record already read
fn is_new_record(read: Option<u16>, counter: u16) -> bool {
    read.is_none_or(|last| attack::counter_is_newer(counter, last))
}

/// The result of a move and the place checked.
type Moved = (Result<GroundCheck, MoveError>, Position);

/// An input that did what comes before its move.
struct Opened {
    /// Its records, each with the fields it left out.
    records: Vec<InputRecord>,
    /// The interaction that starts after the move.
    request: Option<InteractionRequest>,
    /// An interaction ended with it.
    ended: bool,
}

/// What a move reads of the world before its player runs.
struct BeforeMove<'a> {
    /// Its place in the batch.
    turn: usize,
    entity: Entity,
    records: &'a [InputRecord],
    views: Vec<RecordView>,
    /// Where the server has the body.
    server_at: Position,
    /// The bodies that stop it.
    characters: Vec<CharacterBody>,
    around: WorldFacts,
    vitals: Vitals,
    encumbered: bool,
    right_click: RightClick,
}

/// What every player of a batch reads while they run.
struct Shared<'a> {
    combat: &'a CombatData,
    scripts: &'a PlayerScripts,
    content: &'a PlayerContent,
    settings: &'a WorldSettings,
    ground: &'a Arc<dyn Ground + Send + Sync>,
    /// The solids of the encounter objects.
    object_solids: Option<Arc<CollisionIndex>>,
    /// The solids of the loot locks.
    lock_solids: Option<Arc<CollisionIndex>>,
    /// The sim time and the server time of the last tick, ms.
    server_clock_ms: (u64, u64),
}

/// What a move leaves for the world.
struct AfterMove {
    /// The inventory camera held the client's camera.
    held: bool,
    /// A record was new.
    read_any: bool,
    /// Where the body went; `None` when no record moved it.
    next: Option<Position>,
    /// The floors it stood on.
    walked: Vec<Position>,
    /// Where it came to rest.
    came_to_rest: Option<Position>,
    /// The newest record past the server's time: its counter and frame time.
    clock_ahead: Option<(u16, f32)>,
    /// How often it swapped one drawn weapon for another.
    swaps: usize,
    reaction_count: ReactionCount,
    /// What its script asks of the world.
    batches: Vec<ScriptBatch>,
    /// The ability keys its new records pressed, oldest first.
    pressed: Vec<usize>,
}

impl SimWorld {
    /// The most inputs of one batch ([`Self::client_inputs`]): with one tick thread the inputs run
    /// one by one.
    pub fn inputs_at_once(&self) -> usize {
        match self.settings.tick_threads {
            0 | ONE_THREAD => ONE_THREAD,
            threads => threads * INPUTS_PER_THREAD,
        }
    }

    /// Notes when the gateway got the input message of `connection` that runs next
    /// (`received_unix_ms`, ms since the Unix epoch): its records take that time
    /// ([`super::record_time`]).
    pub fn input_arrived(&mut self, connection: &ConnectionRef, received_unix_ms: u64) {
        let Some(entity) = self.by_connection.get(connection).copied() else {
            return;
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.input_arrived_ms = Some(received_unix_ms.saturating_sub(SERVER_EPOCH_UNIX_MS));
        }
    }

    /// Reads one input message of the player of `connection`, received at `now_ms`
    /// ([`Self::client_inputs`]).
    pub fn client_input(
        &mut self,
        connection: &ConnectionRef,
        input: &ClientInputMsg,
        now_ms: u64,
    ) -> InputOutcome {
        self.client_inputs(&[(connection, input)], now_ms)
            .pop()
            .unwrap_or(InputOutcome { moved: None })
    }

    /// The turns of the inputs of `connections`, each a batch that may run side by side: the
    /// places of its inputs in `connections`. An input takes the first turn with no foe that it may
    /// meet ([`FOES_MEET_M`]), so all does what the inputs do one by one in the order of the turns.
    pub(super) fn turns(&self, connections: &[&ConnectionRef]) -> Vec<Vec<usize>> {
        let entities: Vec<Option<Entity>> = connections
            .iter()
            .map(|connection| self.by_connection.get(*connection).copied())
            .collect();
        let mut turns: Vec<Vec<usize>> = Vec::new();
        for (place, entity) in entities.iter().enumerate() {
            let waits = |turn: &Vec<usize>| {
                turn.iter().any(|other| {
                    entity
                        .zip(entities[*other])
                        .is_some_and(|(entity, other)| self.may_meet(entity, other))
                })
            };
            match turns.iter_mut().find(|turn| !waits(turn)) {
                Some(turn) => turn.push(place),
                None => turns.push(vec![place]),
            }
        }
        turns
    }

    /// Whether the players `first` and `second` are foes that may meet in their next inputs.
    fn may_meet(&self, first: Entity, second: Entity) -> bool {
        let at = |entity: Entity| Some(self.world.get::<Body>(entity)?.motion.position());
        let near = at(first)
            .zip(at(second))
            .is_some_and(|(first, second)| first.horizontal_distance(second) <= FOES_MEET_M);
        near && (self.pvp_foes(first, second) || self.pvp_foes(second, first))
    }

    /// Reads one input message of each player of `inputs`, received at `now_ms`; each input is of
    /// another player. For each: the travel keys, the mount keys (a dash or a ride changes the
    /// speeds the move takes), the move ([`Self::move_players`]), the interaction, the swings at
    /// quest objects, the fishing pole, and the attacks once per rising edge of the attack bits
    /// (M6-B spec section 6). The player's script swings no weapon with the fishing pole out or in
    /// a performance. Each record holds the fields it leaves out as the record before it in the
    /// input ([`ClientInputMsg::filled_records`]): an older record that is new to the server (a
    /// lost input before) reads the newer one's flags, view and camera, as the client's own record
    /// held them. A player frozen for its handoff reads no input: its offer carries its last
    /// record, and the taker runs the newer ones (live 2026-12-19 04:19:15: a teleport's giver ran
    /// record 16022 after its offer, and the taker ran it again).
    pub fn client_inputs(
        &mut self,
        inputs: &[(&ConnectionRef, &ClientInputMsg)],
        now_ms: u64,
    ) -> Vec<InputOutcome> {
        let connections: Vec<&ConnectionRef> =
            inputs.iter().map(|(connection, _)| *connection).collect();
        let mut outcomes = vec![InputOutcome { moved: None }; inputs.len()];
        for turn in self.turns(&connections) {
            let batch: Vec<_> = turn.iter().map(|place| inputs[*place]).collect();
            for (place, outcome) in turn.into_iter().zip(self.input_turn(&batch, now_ms)) {
                outcomes[place] = outcome;
            }
        }
        outcomes
    }

    /// Reads the inputs of one turn ([`Self::turns`], [`Self::client_inputs`]).
    fn input_turn(
        &mut self,
        inputs: &[(&ConnectionRef, &ClientInputMsg)],
        now_ms: u64,
    ) -> Vec<InputOutcome> {
        let mut parts = PartClock::new();
        let opened: Vec<Result<Opened, Position>> = inputs
            .iter()
            .map(|(connection, input)| self.open_input(connection, input, now_ms, &mut parts))
            .collect();
        let moves: Vec<(&ConnectionRef, &[InputRecord])> = inputs
            .iter()
            .zip(&opened)
            .filter_map(|((connection, _), opened)| {
                Some((*connection, opened.as_ref().ok()?.records.as_slice()))
            })
            .collect();
        let mut moved = self.move_players(&moves, now_ms).into_iter();
        parts.input(InputPart::Move);
        inputs
            .iter()
            .zip(opened)
            .map(|((connection, input), opened)| match opened {
                Err(frozen_at) => InputOutcome {
                    moved: Some((Err(MoveError::Frozen), frozen_at)),
                },
                Ok(opened) => {
                    self.close_input(connection, (input, opened), now_ms, &mut parts);
                    InputOutcome {
                        moved: moved.next().flatten(),
                    }
                }
            })
            .collect()
    }

    /// What `input` does before its move.
    ///
    /// # Errors
    ///
    /// Returns the body's place of a player that is frozen for its handoff.
    fn open_input(
        &mut self,
        connection: &ConnectionRef,
        input: &ClientInputMsg,
        now_ms: u64,
        parts: &mut PartClock,
    ) -> Result<Opened, Position> {
        if let Some(frozen_at) = self.frozen_position(connection) {
            return Err(frozen_at);
        }
        let records = input.filled_records();
        // The records of the input read its interaction request as they run the lists.
        let request = input.interaction();
        let ended = self.ask_interaction(connection, request.as_ref().map(|request| request.kind));
        let (gather, request) = match request {
            Some(request) if opens_before_its_records(request.kind) => (Some(request), None),
            other => (None, other),
        };
        if let Some(gather) = gather {
            self.interact_from_input(connection, gather, input, now_ms);
        }
        parts.input(InputPart::Interaction);
        self.travel_input(connection, &records);
        parts.input(InputPart::Travel);
        self.mount_input(connection, &records);
        parts.input(InputPart::Mount);
        if let Some(entity) = self.by_connection.get(connection)
            && let Some(mut player) = self.world.get_mut::<Player>(*entity)
        {
            player.script.round_trip.said = input.head.round_trip();
            if let Some(newest) = records.first() {
                player
                    .script
                    .spell_place
                    .note_input(newest.u16_after_mask, input.head.newest_bundle());
            }
        }
        Ok(Opened {
            records,
            request,
            ended,
        })
    }

    /// What `input` does after its move.
    fn close_input(
        &mut self,
        connection: &ConnectionRef,
        (input, opened): (&ClientInputMsg, Opened),
        now_ms: u64,
        parts: &mut PartClock,
    ) {
        match opened.request {
            Some(request) => self.interact_from_input(connection, request, input, now_ms),
            None if opened.ended => self.interaction_over(connection, now_ms),
            None => {}
        }
        parts.input(InputPart::Interaction);
        self.fishing_input(connection, &opened.records, now_ms);
        parts.input(InputPart::Fishing);
        self.attack_input(connection, &opened.records);
        parts.input(InputPart::Attack);
    }

    /// The body's place of the player of `connection` while it is frozen for its handoff.
    fn frozen_position(&self, connection: &ConnectionRef) -> Option<Position> {
        let entity = *self.by_connection.get(connection)?;
        if !self.world.get::<Player>(entity)?.frozen {
            return None;
        }
        Some(self.world.get::<Body>(entity)?.motion.position())
    }

    /// Moves the player of `connection` by the new records of its input `records`
    /// ([`Self::move_players`]).
    pub fn move_from_input(
        &mut self,
        connection: &ConnectionRef,
        records: &[InputRecord],
        now_ms: u64,
    ) -> Option<Moved> {
        self.move_players(&[(connection, records)], now_ms)
            .pop()
            .flatten()
    }

    /// Moves each player of `moves` by the new records of its input (newest first, as the client
    /// sends them), received at `now_ms`: the server moves the body by each record's keys, its
    /// actions' motion and the level's physics ([`nw_sim_core::TrackedBody`]; the record's camera
    /// gives only the look direction, [`crate::camera`]), then checks the place
    /// ([`Self::move_to`]). A record not newer than the last one read is an old copy. While the
    /// inventory camera holds the client's camera, the records move nothing (retail held the
    /// player still). A record with no view angles moves nothing: the server never takes a body's
    /// place from the client. Only a test build moves a body to the camera point of a point-only
    /// input. The places the bodies stand on are walked floors (where a push may go).
    ///
    /// Gives the result and the place checked of each; `None` when no record was new or there is
    /// no such player. Each move is of another player.
    fn move_players(
        &mut self,
        moves: &[(&ConnectionRef, &[InputRecord])],
        now_ms: u64,
    ) -> Vec<Option<Moved>> {
        let bodies_started = Instant::now();
        let before: Vec<BeforeMove> = moves
            .iter()
            .enumerate()
            .filter_map(|(turn, (connection, records))| {
                self.before_move(turn, connection, records, now_ms)
            })
            .collect();
        input_part(InputPart::Bodies, bodies_started);
        let after = self.run_moves(before, now_ms);
        let mut moved = vec![None; moves.len()];
        for (turn, after) in after {
            let (connection, records) = moves[turn];
            moved[turn] = self.after_move(connection, records, after, now_ms);
        }
        moved
    }

    /// Reads what the move of the player of `connection` by `records` needs of the world. `None`
    /// for no such player.
    fn before_move<'a>(
        &mut self,
        turn: usize,
        connection: &ConnectionRef,
        records: &'a [InputRecord],
        now_ms: u64,
    ) -> Option<BeforeMove<'a>> {
        let entity = *self.by_connection.get(connection)?;
        let server_at = self.world.get::<Body>(entity)?.motion.position();
        let player = self.world.get::<Player>(entity)?;
        let round_trip = player.script.round_trip.held();
        let read = player.input_counter;
        // The other players it fights stop no body. In a sanctuary no mob does: the client skips
        // each touch of a body whose `hasSanctuary` is set (Observed: `FUN_141682ec0`, flag 2,
        // which `FUN_14484ccd0` sets from the `FactionComponent`).
        let characters = if player.pvp_wait.in_sanctuary() {
            Vec::new()
        } else {
            self.character_bodies_near(server_at, now_ms, round_trip)
        };
        // A pull beside a mob is read against these bodies (live 2026-12-26: the newest place of a
        // mob in the log was up to 1.5 s old).
        if tracing::enabled!(tracing::Level::DEBUG) {
            let close: Vec<&CharacterBody> = characters
                .iter()
                .filter(|body| {
                    (body.x - server_at.x).hypot(body.y - server_at.y) - body.radius_m
                        < LOGGED_BODY_GAP_M
                })
                .collect();
            if !close.is_empty() {
                tracing::debug!(
                    connection = connection.connection,
                    counter = records.first().map(|record| record.u16_after_mask),
                    ?round_trip,
                    ?close,
                    "mob bodies as the client shows them"
                );
            }
        }
        // new records only, an old copy meets the mobs where they are later
        for record in records
            .iter()
            .rev()
            .filter(|record| is_new_record(read, record.u16_after_mask))
        {
            self.note_attack_target(entity, record);
        }
        Some(BeforeMove {
            turn,
            entity,
            records,
            views: record_views(records),
            server_at,
            characters,
            around: self.script_world(entity)?,
            vitals: *self.world.get::<Vitals>(entity)?,
            encumbered: self.encumbered(entity),
            // The key whose input holds the block or aim pace ([`RightClick::of`]).
            right_click: RightClick::of(self.hand_stance(entity)),
        })
    }

    /// Notes where the place that the attack of the player `entity` goes to in `record` lies
    /// ([`Self::nearest_body`]): one info line for each attack with a place on no body, the rest at
    /// debug. The records of an attack name the place while its homing runs. It refuses nothing: the
    /// place is an aim, and the server moves the body.
    fn note_attack_target(&mut self, entity: Entity, record: &InputRecord) {
        let target = record.homing_target().filter(|target| !target.along_keys);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let told = player.script.off_body_told;
        let Some(target) = target else {
            if told {
                player.script.off_body_told = false;
            }
            return;
        };
        if told && !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let at = Position {
            x: target.at.x,
            y: target.at.y,
            z: target.at.z(),
        };
        let nearest = self.nearest_body(entity, at);
        let counter = record.u16_after_mask;
        if nearest.is_some_and(|(_, on_body)| on_body) {
            tracing::debug!(?entity, counter, ?at, ?nearest, "attack target on a body");
        } else if told {
            tracing::debug!(
                ?entity,
                counter,
                ?at,
                ?nearest,
                "attack target still on no body"
            );
        } else {
            tracing::info!(?entity, counter, ?at, ?nearest, "attack target on no body");
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.script.off_body_told = true;
            }
        }
    }

    /// How far `at` is on the map from the middle of the nearest body but the one of the player
    /// `own`, m, and whether it lies in that body: of a mob in its places of the last moments
    /// ([`super::mob_trail::MobTrails::recent`]), since a client sees it late, or of a player.
    fn nearest_body(&mut self, own: Entity, at: Position) -> Option<(f32, bool)> {
        let mut nearest: Option<(f32, bool)> = None;
        let mut meet = |middle_m: f32, radius_m: f32| {
            if nearest.is_none_or(|(least_m, _)| middle_m < least_m) {
                nearest = Some((middle_m, middle_m <= radius_m + TARGET_SIDE_M));
            }
        };
        for (mob, place, _) in self.mobs.awake_near(at) {
            let yaw = self.mobs.facing(mob);
            let capsule = self.mobs.capsule_facing(mob, yaw);
            for stood in self.mob_trails.recent(mob).chain([place]) {
                let body = capsule.body_at(self.mobs.centre_facing(mob, stood, yaw));
                meet(body.middle_distance_m(at.x, at.y), body.radius_m);
            }
        }
        for other in self.by_connection.values().filter(|other| **other != own) {
            if let Some(body) = self.world.get::<Body>(*other) {
                let middle_m = body.motion.position().horizontal_distance(at);
                meet(middle_m, PLAYER_RADIUS_M);
            }
        }
        nearest
    }

    /// Runs the moves `before` on their players, on the tick threads side by side when there is
    /// more than one, and gives what each leaves with its place in the batch.
    fn run_moves(&mut self, before: Vec<BeforeMove>, now_ms: u64) -> Vec<(usize, AfterMove)> {
        let entities: Vec<Entity> = before.iter().map(|before| before.entity).collect();
        let shared = Shared {
            combat: &self.combat.data,
            scripts: &self.combat.scripts,
            content: &self.content,
            settings: &self.settings,
            ground: &self.ground,
            object_solids: self.encounter_objects.solids(),
            lock_solids: self.loot_locks.solids(),
            server_clock_ms: (self.server_ms_at, self.server_ms),
        };
        let players = match self.world.get_entity_mut(entities.as_slice()) {
            Ok(players) => players,
            Err(error) => {
                tracing::error!(%error, "a batch of inputs with one player twice did not run");
                return Vec::new();
            }
        };
        let mut moves: Vec<(BeforeMove, Mut<Player>)> = before
            .into_iter()
            .zip(players)
            .filter_map(|(before, player)| Some((before, player.into_mut::<Player>()?)))
            .collect();
        // A part for each player: the threads take them one by one.
        let parts = match self.settings.threads_for(moves.len(), 1) {
            ONE_THREAD => ONE_THREAD,
            _ => moves.len(),
        };
        map_parts(&mut moves, parts, JoinSite::Inputs, |part| {
            part.iter_mut()
                .map(|(before, player)| (before.turn, run_move(&shared, before, player, now_ms)))
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect()
    }

    /// Puts what the move of the player of `connection` by `records` left into the world.
    fn after_move(
        &mut self,
        connection: &ConnectionRef,
        records: &[InputRecord],
        after: AfterMove,
        now_ms: u64,
    ) -> Option<Moved> {
        let AfterMove {
            held,
            read_any,
            next,
            walked,
            came_to_rest,
            clock_ahead,
            swaps,
            reaction_count,
            batches,
            pressed,
        } = after;
        let entity = *self.by_connection.get(connection)?;
        self.script_batches.extend(batches);
        // A press of the ability key that threw a bouncing shot sets it off.
        for key in pressed {
            self.ability_key_pressed(entity, key, now_ms);
        }
        if let Some((counter, frame_s)) = clock_ahead {
            self.note_suspect(
                entity,
                anti_cheat::Suspect::ClockAhead,
                || serde_json::json!({ "counter": counter, "frame_s": frame_s }),
                now_ms,
            );
        }
        // A swap from one drawn weapon to another fires the player's `OnWeaponSwap` passives.
        for _ in 0..swaps {
            self.run_own_passives(
                entity,
                (
                    nw_content::passive_abilities::Trigger::WeaponSwap,
                    passives::EventCause::default(),
                ),
                now_ms,
            );
        }
        // The inventory camera's point-only records move no body; a record with keys moved it.
        if held && read_any && next.is_none() {
            let at = self.world.get::<Body>(entity)?.motion.position();
            return Some((Ok(GroundCheck::Checked), at));
        }
        let next = next?;
        for at in walked {
            self.walked_floor.walked(at);
        }
        if let Some(to) =
            came_to_rest.filter(|_| self.settings.own_state_lead != OWN_STATE_LEAD_RETAIL)
        {
            self.place_player(entity, to, None, Placement::Stand, now_ms);
        }
        if let Some(mut own) = self.world.get_mut::<Vitals>(entity) {
            own.reaction_count = reaction_count;
            // Retail sends the lock id on row 3 of the newest input while the lock is held,
            // including movement records that are not an attack.
            if let Some(target) = records.first().and_then(InputRecord::lock_target) {
                own.set_lock_target(Some(target));
            }
        }
        let place_started = Instant::now();
        let result = self.move_to(connection, next, now_ms);
        if let Some(footing) = self.footing_of(entity)
            && let Some(mut player) = self.world.get_mut::<Player>(entity)
        {
            player.footing = footing;
        }
        input_part(InputPart::MovePlace, place_started);
        Some((result, next))
    }
}

/// Runs the new records of the move `before` on its player: its script and its body. It touches
/// only the player, so the players of a batch run side by side.
fn run_move(
    shared: &Shared<'_>,
    before: &BeforeMove<'_>,
    player: &mut Player,
    now_ms: u64,
) -> AfterMove {
    let mut vitals = before.vitals;
    let mut batches = Vec::new();
    player.encumbered = before.encumbered;
    let level_ground = player.level_ground(shared.ground);
    let with_solids = player
        .solids
        .clone()
        .map(|solids| LevelGround::new(&*level_ground, solids));
    let level: &dyn Ground = match &with_solids {
        Some(ground) => ground,
        None => &*level_ground,
    };
    let with_objects = shared
        .object_solids
        .clone()
        .map(|solids| LevelGround::new(level, solids));
    let level: &dyn Ground = match &with_objects {
        Some(ground) => ground,
        None => level,
    };
    let with_locks = shared
        .lock_solids
        .clone()
        .map(|solids| LevelGround::new(level, solids));
    let level: &dyn Ground = match &with_locks {
        Some(ground) => ground,
        None => level,
    };
    // The mobs' capsules stop the body as the client's ([`SimWorld::character_bodies_near`]).
    let ground = AmongCharacters {
        ground: level,
        characters: &before.characters,
        player_height_m: player.tracked.capsule_shape().height_m(),
    };
    let held = player.camera_held(now_ms);
    // The weapon in the hand and whether it is out ([`HandWeapon`]): the runner's tags and
    // the body read them.
    let mut weapon = player
        .gear
        .as_ref()
        .and_then(|gear| HandWeapon::of(shared.combat, gear));
    let mut swaps = 0_usize;
    if let Some(load) = player
        .gear
        .as_ref()
        .and_then(|gear| shared.content.equip_load(gear.equip_load_items()))
    {
        player.tracked.set_equip_load(load);
    }
    if player.tracked.position() != before.server_at {
        // The server kept the player at its last good place (a refused move; a placement
        // puts the tracked body there too). A body in the air goes on in its jump or fall
        // from there: stood on a floor, it ended its fall in each refused record, and the
        // client took `Fall` and the landing over again and again (fall helper 2026-12-12:
        // a run off a ledge flipped `Fall` and `Sprint_Start` in each record; retail falls
        // never flip, seqmine `attackseq3`).
        if player.tracked.is_lifted() {
            let carried = player.tracked.carried();
            player.tracked.go_on_as(carried, before.server_at);
        } else {
            player.tracked.stand_at(before.server_at);
        }
    }
    let mut next = None;
    let mut walked = Vec::new();
    let mut came_to_rest = None;
    let mut read_any = false;
    // The records of the player's first input on this sim are its history ([`InputTime`]).
    let first_input = player.input_time.at_ms.is_none();
    // The newest record past the server's time: its counter and frame time.
    let mut clock_ahead = None;
    let mut pressed = Vec::new();
    for (record, seen) in before
        .records
        .iter()
        .zip(before.views.iter().copied())
        .rev()
    {
        // A drawn weapon with the pad's strafe camera on strafes the stick as the keys
        // strafe (Inferred from the setting, `g_PlayerSetting_StrafeCamera_Alternate`);
        // with the setting off, the unchanged client's, the stick runs where it points.
        let strafes =
            weapon.is_some_and(|weapon| weapon.drawn) && stick_strafes(player.slayer.settings());
        let Some(mut input) = crate::camera::track_input(record, seen, strafes, before.right_click)
        else {
            // Test builds only: a point-only input (`ClientInputMsg::position`) puts the body
            // at its camera point in one step (a test's handoff, border crossing or resume).
            #[cfg(any(test, feature = "test-util"))]
            if let Some(camera) = seen.camera {
                read_any = true;
                if !held {
                    player.tracked.stand_at(camera);
                    walked.push(camera);
                    next = Some(camera);
                }
            }
            continue;
        };
        let counter = record.u16_after_mask;
        if !is_new_record(player.input_counter, counter) {
            continue;
        }
        player.input_counter = Some(counter);
        if let Some(key) = record.ability_key() {
            player.ability_key = Some(key);
            pressed.push(key);
        }
        // The frame time a record names is the client's word: it is cut to the longest
        // frame of the input, and a record whose frame is past the server time that passed
        // is written down. The record still moves the body: the movement comes first, and
        // the checks that act on this line follow it (the project owner's order).
        input.dt_s = input.dt_s.clamp(0.0, MAX_INPUT_FRAME_S);
        if !player
            .input_time
            .spend(input.dt_s, now_ms, INPUT_TIME_KEPT_S)
        {
            tracing::info!(
                player = player.number,
                counter,
                frame_s = input.dt_s,
                "input record past the server's time"
            );
            let of_first_input = player
                .first_input_to
                .is_some_and(|newest| !attack::counter_is_newer(counter, newest));
            if !first_input && !of_first_input {
                clock_ahead = Some((counter, input.dt_s));
            }
        }
        read_any = true;
        // The player's script reads the record and moves the body, the inventory open or not.
        // Observed (local live 2026-12-10 15:26:29.159 to 15:26:31.199 UTC, client trace
        // counters 15057 to 15117): with the inventory open the client kept its forward key,
        // played `Sprint` and moved.
        crate::tail_trace::input_record();
        let body_started = Instant::now();
        let server_now_ms = server_time_of(now_ms, shared.server_clock_ms);
        let record_server_ms = record_time(
            player.input_arrived_ms,
            player.record_server_ms,
            server_now_ms,
        );
        player.record_server_ms = Some(record_server_ms);
        let clock_ms = sim_time_of(record_server_ms, (now_ms, server_now_ms));
        let BodyRun {
            tracked,
            hand_move,
            dodged,
            batch,
        } = script_step::run_body(
            (shared.scripts, shared.combat, shared.content),
            (before.entity, player),
            &ground,
            RecordFacts {
                record,
                counter: own_state_counter(shared.settings.own_state_lead, counter),
                frame_s: input.dt_s,
                clock_ms: (clock_ms, record_server_ms),
                at_ms: (now_ms, shared.server_clock_ms.1),
                vitals: &vitals,
                world: &before.around,
                sea_level_m: shared.settings.ocean_level_m,
            },
            input,
        );
        batches.extend(batch);
        // The dodge's `ResetReactionCount`.
        if dodged {
            vitals.reaction_count = ReactionCount::NONE;
        }
        if hand_move != HandMove::Kept {
            weapon = player
                .gear
                .as_ref()
                .and_then(|gear| HandWeapon::of(shared.combat, gear));
            tracing::debug!(player = player.number, counter, ?hand_move, "hand moved");
        }
        if hand_move == HandMove::Swapped {
            swaps += 1;
        }
        // One line per record: the layers the script plays and the weapon state, so a live
        // try's log sets them against the client's own plays.
        tracing::debug!(
            player = player.number,
            counter,
            weapon_drawn = weapon.is_some_and(|w| w.drawn),
            layers = ?player.slayer.layers(),
            "script layers"
        );
        input_part(InputPart::MoveBody, body_started);
        // The inventory camera swings round to the front of the body: its view is not the
        // player's look. Its look in the next own state turned the player at once, and the
        // client closed the inventory or the loot 40 to 60 ms after it opened (run 17).
        // Retail's first own states after an open kept the rotation; it turned only from
        // 200 ms on, in small steps (newchar 2026-09-18, the open at 1792695864606:
        // `rotation` 46e4, 46de, 46d5, ... 4603 over 450 ms). The hold keeps the view, the
        // facing and the camera.
        if !held {
            player.view = seen.view;
            player.facing =
                facing::Facing::after(seen.view.map(|view| view.yaw), player.script.homing_yaw());
            player.camera = seen
                .camera
                .filter(|camera| may_hold_camera(player.tracked.position(), *camera));
        }
        if let Some(aim) = record.row_3_position {
            let at = Position {
                x: aim.x,
                y: aim.y,
                z: aim.z(),
            };
            player.aim = Some((at, now_ms));
        }
        let intent = input.intent;
        // One line per record: the client's keys and actions against the server's body
        // (live 2026-11-17: other players saw each other at the wrong place and with the
        // wrong animations), the record's camera and view (the aim's ray), and the
        // record's input words, so a test can replay a live run's inputs as they came (live
        // 2026-11-19: the bow abilities' replay had to rebuild most input bits from the
        // other fields), its mask and its scaled stick bytes (live 2026-11-22: a game pad
        // player's records read no stick and no move keys while the player walked), and the
        // record's frame time and the weapon in hand, so a replay of the player's script
        // runner knows them (design note `2026-12-01-server-led-movement-rules.md`, section 35),
        // and its record flags (the runner's game pad and camera lock tests read them).
        // The camera and the view are the record's own: a log without the view in aimed
        // records holds no aim (2026-12-03: 906 aimed records of a live play with a bow).
        // The server body's velocity and its ground gap to the record's camera go next to
        // its place: the record holds no place of the client's own body (its fields), so a
        // rubber band is read against the client trace's body at the same counter (live
        // 2026-12-12: three rollbacks whose size the log could not tell).
        // The place an attack goes to shows where the client had its target.
        let body_velocity = player.tracked.velocity();
        tracing::debug!(
            player = player.number,
            counter,
            frame_s = input.dt_s,
            weapon_item = player
                .gear
                .as_ref()
                .and_then(Gear::main_weapon)
                .map(|(item, _)| item),
            weapon_drawn = weapon.is_some_and(|weapon| weapon.drawn),
            weapon_shield = player.gear.as_ref().is_some_and(Gear::held_shield),
            forward = intent.forward,
            right = intent.right,
            stick = ?intent.stick,
            jump = intent.jump,
            dodge = record.dodging(),
            block = intent.block,
            attack = ?record.attack_key(),
            action = ?record.slayer_input(),
            body = ?tracked.position,
            body_velocity = ?body_velocity,
            body_speed_mps = body_velocity[0].hypot(body_velocity[1]),
            camera = ?seen.camera,
            camera_gap_m = seen
                .camera
                .map(|camera| camera.horizontal_distance(tracked.position)),
            view_yaw = seen.view.map(|view| view.yaw),
            view_pitch = seen.view.map(|view| view.pitch),
            inputs = ?record.slots.values,
            mask = record.mask,
            flags = record.bit_0,
            stick_bytes = ?record.slots.bytes,
            homing = ?record.homing_target(),
            "input record"
        );
        // The server's place wins. A client whose own states are not numbered with its input
        // counter never takes the server's place by itself, so the server gives it the
        // body's place each time the body comes to rest after a move. The rule reads the
        // server's own body only, no client data.
        if tracked.on_floor && player.stop_sync.came_to_rest(tracked.position) {
            came_to_rest = Some(tracked.position);
        }
        // The body stands where the server put it: its floor is a walked one.
        if tracked.on_floor {
            walked.push(tracked.position);
        }
        next = Some(tracked.position);
    }
    AfterMove {
        held,
        read_any,
        next,
        walked,
        came_to_rest,
        clock_ahead,
        swaps,
        reaction_count: vitals.reaction_count,
        batches,
        pressed,
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::alc::LookDir;
    use nw_messages::{ClientControls, ClientKey, InputDevice, InputPosition};

    use super::super::tests::{
        CELL_M, MANY, NOW, camera_record, connection, join, settings, table, test_spawn, tick,
        world_of, world_with_spawns,
    };
    use super::*;
    use crate::trading_post::{Settlement, Settlements};

    const THREADS: usize = 4;
    const VIEW: LookDir = LookDir {
        yaw: 0.0,
        pitch: 0.2,
    };

    fn crowd(players: u32, threads: usize) -> SimWorld {
        let mut world = world_of(
            "sim-a",
            WorldSettings {
                tick_threads: threads,
                ..settings(MANY, players)
            },
        );
        for number in 1..=u64::from(players) {
            join(&mut world, number, number as f32);
        }
        world
    }

    fn place(world: &SimWorld, number: u64) -> Position {
        let entity = world.by_connection[&connection(number)];
        world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position()
    }

    fn input(world: &SimWorld, number: u64, counter: u16) -> ClientInputMsg {
        let still = ClientControls::new(InputDevice::Keys);
        let forward = still.clone().with_keys(&[ClientKey::Forward]);
        let at = place(world, number);
        ClientInputMsg {
            records: vec![camera_record(counter, at, VIEW, [0.0; 2], &forward, &still)],
            ..ClientInputMsg::default()
        }
    }

    /// A mob stops the player's body in the open world and not in a sanctuary, as on the client.
    #[test]
    fn no_mob_stops_a_body_in_a_sanctuary() {
        const MOB_X: f32 = CELL_M / 2.0;
        const SETTLEMENT: u64 = 1;
        let bodies = |settlements: Vec<Settlement>| {
            let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
            world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
            join(&mut world, 1, MOB_X + 2.0);
            Arc::make_mut(&mut world.content).settlements = Settlements::of(settlements);
            tick(&mut world, NOW);
            world.tick_pvp_flags(NOW);
            let input = input(&world, 1, 1);
            let before = world.before_move(0, &connection(1), &input.records, NOW);
            before.expect("the player").characters.len()
        };
        let town = Settlement {
            id: SETTLEMENT,
            x: MOB_X,
            y: 0.0,
        };
        assert_eq!(bodies(Vec::new()), 1, "in the open world");
        assert_eq!(bodies(vec![town]), 0, "in a sanctuary");
    }

    /// Each input of a batch gets its own answer, in the order of the batch: a frozen player, a
    /// client with no player, an old record and players that move.
    #[test]
    fn each_input_of_a_batch_gets_its_own_answer() {
        const FROZEN: u64 = 2;
        const NOBODY: u64 = 99;
        const LATE: u64 = 3;
        let mut world = crowd(4, THREADS);
        let entity = world.player_by_number(FROZEN).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .frozen = true;
        let first = input(&world, LATE, 5);
        assert!(
            world
                .client_input(&connection(LATE), &first, NOW)
                .moved
                .is_some()
        );

        let who = [1, FROZEN, NOBODY, LATE, 4].map(connection);
        let sent = [1, FROZEN, 1, LATE, 4].map(|number| input(&world, number, 5));
        let batch: Vec<_> = who.iter().zip(&sent).collect();
        let frozen_at = place(&world, FROZEN);
        let moved: Vec<Option<Moved>> = world
            .client_inputs(&batch, NOW + 1)
            .into_iter()
            .map(|outcome| outcome.moved)
            .collect();
        assert_eq!(moved.len(), batch.len());
        assert_eq!(moved[1], Some((Err(MoveError::Frozen), frozen_at)));
        assert_eq!(moved[2], None, "no player");
        assert_eq!(moved[3], None, "an old record");
        for (at, number) in [(0, 1), (4, 4)] {
            let (result, to) = moved[at].expect("moved");
            assert!(result.is_ok());
            assert_eq!(to, place(&world, number), "player {number}");
        }
    }

    /// live 2026-12-28: one record was checked again and again while its mob hopped back
    #[test]
    fn an_old_copy_of_an_attack_record_is_not_checked_again() {
        const FOUND_BY_CLIENT: u8 = 2;
        const AHEAD_M: f32 = 5.0;
        let mut world = crowd(2, THREADS);
        let mut sent = input(&world, 1, 1);
        let at = place(&world, 1);
        sent.records[0].row_4 = Some(FOUND_BY_CLIENT);
        sent.records[0].row_5_position = InputPosition::from_metres(at.x, at.y + AHEAD_M, at.z);
        let lines = Arc::new(crate::log_lines::Lines::default());
        tracing::subscriber::with_default(Arc::clone(&lines), || {
            for now_ms in [NOW, NOW + 1] {
                world.client_input(&connection(1), &sent, now_ms);
            }
        });
        let checked = lines
            .taken()
            .iter()
            .filter(|line| line.contains("message=attack target"))
            .count();
        assert_eq!(checked, 1);
    }

    /// The place an attack goes to is on the body of a player there, and on none beside it; the
    /// own body does not count.
    #[test]
    fn an_attack_target_is_checked_against_the_other_bodies() {
        const OTHER: u64 = 3;
        const STEP_M: f32 = 0.1;
        let mut world = crowd(4, THREADS);
        let own = world.by_connection[&connection(1)];
        let at = place(&world, OTHER);
        let aside = |off_m: f32| Position {
            y: at.y + off_m,
            ..at
        };
        assert_eq!(world.nearest_body(own, at), Some((0.0, true)));
        for (off_m, on_body) in [
            (PLAYER_RADIUS_M - STEP_M, true),
            (PLAYER_RADIUS_M + TARGET_SIDE_M / 2.0, true),
            (PLAYER_RADIUS_M + STEP_M, false),
        ] {
            let (middle_m, on) = world.nearest_body(own, aside(off_m)).expect("a body");
            assert!((middle_m - off_m).abs() < 1e-3, "{middle_m}");
            assert_eq!(on, on_body, "{off_m} m");
        }
        let own_at = place(&world, 1);
        assert!(!world.nearest_body(own, own_at).expect("a body").1);
    }

    #[test]
    fn an_attack_on_no_body_writes_one_info_line() {
        const FOUND_BY_CLIENT: u8 = 2;
        const NO_BODY: &str = "message=attack target on no body";
        let mut world = crowd(2, THREADS);
        let own = world.by_connection[&connection(1)];
        let at = place(&world, 1);
        let aimed = InputRecord {
            row_4: Some(FOUND_BY_CLIENT),
            row_5_position: InputPosition::from_metres(at.x, at.y + 5.0, at.z),
            ..InputRecord::default()
        };
        let lines = Arc::new(crate::log_lines::Lines::default());
        tracing::subscriber::with_default(Arc::clone(&lines), || {
            for record in [&aimed, &aimed, &InputRecord::default(), &aimed] {
                world.note_attack_target(own, record);
            }
        });
        let taken = lines.taken();
        let told = taken.iter().filter(|line| line.contains(NO_BODY)).count();
        assert_eq!(told, 2, "one for each attack: {taken:?}");
        assert_eq!(taken.len(), 3, "the other record at debug");
    }

    /// A world with a player of each faction of `crowd` at its x, each with the PvP flag, and
    /// the turns of one input of each.
    fn turns_of(crowd: &[(u8, f32)]) -> Vec<Vec<usize>> {
        let mut world = world_of("sim-a", settings(MANY, crowd.len() as u32));
        let numbers = 1..=crowd.len() as u64;
        for (number, (faction, x)) in numbers.clone().zip(crowd) {
            join(&mut world, number, *x);
            let entity = world.player_by_number(number).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.pvp_flagged = true;
            player.faction.faction = *faction;
        }
        let connections: Vec<ConnectionRef> = numbers.map(connection).collect();
        world.turns(&connections.iter().collect::<Vec<_>>())
    }

    /// The later of two foes that may meet waits for the other's input; a friend and a foe out of
    /// reach do not.
    #[test]
    fn foes_that_may_meet_take_turns() {
        const X: f32 = 10.0;
        const STEP_M: f32 = 0.5;
        let (one, other) = (1, 2);
        let foes = |apart_m: f32| turns_of(&[(one, X), (other, X + apart_m)]);
        assert_eq!(
            foes(FOES_MEET_M - STEP_M),
            [vec![0], vec![1]],
            "just in reach"
        );
        assert_eq!(
            foes(FOES_MEET_M + STEP_M),
            [vec![0, 1]],
            "just out of reach"
        );
        assert_eq!(turns_of(&[(one, X), (one, X + STEP_M)]), [vec![0, 1]]);
        // A reaches B and B reaches C, but A does not reach C.
        let chain = [
            (one, X),
            (other, X + FOES_MEET_M - STEP_M),
            (one, X + 2.0 * (FOES_MEET_M - STEP_M)),
        ];
        assert_eq!(turns_of(&chain), [vec![0, 2], vec![1]]);
        // Two sides in one place need two turns, whatever their order.
        let sides = [one, other, other, one, one, other].map(|side| (side, X));
        assert_eq!(turns_of(&sides), [vec![0, 3, 4], vec![1, 2, 5]]);
        // The side of the first in the queue goes first.
        let sides = [other, one, one, other].map(|side| (side, X));
        assert_eq!(turns_of(&sides), [vec![0, 3], vec![1, 2]]);
        // Three foes of each other go one by one.
        let all_foes = [one, other, 3].map(|side| (side, X));
        assert_eq!(turns_of(&all_foes), [vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn a_batch_has_work_for_every_thread_and_one_thread_runs_the_inputs_one_by_one() {
        assert_eq!(
            crowd(1, THREADS).inputs_at_once(),
            THREADS * INPUTS_PER_THREAD
        );
        assert_eq!(crowd(1, ONE_THREAD).inputs_at_once(), ONE_THREAD);
    }
}
