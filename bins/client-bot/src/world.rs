// SPDX-License-Identifier: AGPL-3.0-or-later
//! What one light bot reads from the server's messages, as the client reads them (plan hard rule
//! 3): its own entity (`ClientAddEntryMsg`), its own states (place, state number, throttle flag:
//! `nw_rep_client::own_state`), its own life (its vitals), the level and phasing messages it
//! answers, the entities in view with their last place, the answers to its interactions, the
//! invites to it (its own groups and generic invite states), the system chat lines it gets
//! (the answers to its game master lines), what its build step reads: its bag, the unspent
//! and spent points of its weapon pools, its ability tables and its unspent attribute points,
//! and what its dungeon run reads: its group, its arena state, the arena answers and the end
//! of a run (a game mode state in view sets `endTimeSeconds`).
//! Everything is read with `nw-messages`; nothing is computed by a server rule.

use std::collections::{BTreeMap, BTreeSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::arena::{
    ArenaServerMsg, PLAYER_ARENA_COMPONENT, PLAYER_ARENA_TYPE_INDEX, PlayerArenaState,
};
use nw_messages::entity_ids::IdHolder;
use nw_messages::game_mode_participant::NO_TEAM;
use nw_messages::game_mode_state::{GAME_MODE_TYPE_INDEX, GameModeState};
use nw_messages::keyed_list::IndexedList;
use nw_messages::loot::{LOOT_ROLLED, LootTrackerState, TrackedLoot};
use nw_messages::objectives::{ObjectiveRecord, TaskEntry};
use nw_messages::social::SocialPush;
use nw_messages::social::chat::{
    ChatMessage, ChatPush, RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX,
    RECEIVE_CHAT_MESSAGE_TYPE_INDEX,
};
use nw_messages::social::states::GroupsState;
use nw_messages::{
    AbilityState, AttributeState, BAG_COMPONENT, ItemRecord, MappedTable, PointEntry,
    ProgressionPointState,
};
use nw_messages::{
    EntitySlots, HEALTHY_GATHERABLE, InputPosition, LOCAL_PLAYER_INTEREST, MemberState,
    MessageError, PLAYER_VITALS_ID, RAW_ID_LEN, Reader, ServerMessage, SlotRead, SlotUpdate,
    VitalsData, WorldPosition, facet_of_raw_id, number_of_seen_raw_id, release_raw_id,
};
use nw_rep_client::own_state::{KeptState, OwnStateReader};
use nw_rep_client::rep::Received;
use thiserror::Error;

/// The game mode value the client's progress screen reads as the run's end time
/// (`endTimeSeconds`, `mprogress.luac`): set once the run ended.
const END_TIME_VALUE: &str = "endTimeSeconds";

/// A server message that does not read.
#[derive(Debug, Error)]
pub enum WorldError {
    /// A message of a known type does not decode.
    #[error("message type {type_index} does not decode: {source}")]
    Message {
        /// Its type.
        type_index: u64,
        /// Why.
        #[source]
        source: MessageError,
    },
    /// An own state does not read.
    #[error("own state: {0}")]
    OwnState(String),
}

/// A message the client answers, read from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A level info change (1635): the client acknowledges its client context (5181).
    LevelInfo {
        /// The client context.
        client_context: u8,
    },
    /// A phasing update (6310): the client acknowledges its sequence (6745).
    Phasing {
        /// The sequence.
        sequence: u8,
    },
    /// The own spawn card came after the entry: the client is in the game and asks for the
    /// time (4248), once per level entry.
    InGame,
    /// The server's throttle flag of the own state changed: the client tells it its new input
    /// rate (998).
    Throttle {
        /// Whether the input is throttled.
        throttled: bool,
    },
}

/// The server's answer to an interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionAnswer {
    /// 3743: the interaction was taken (`status` 1) or refused.
    Validated {
        /// The interaction id.
        interaction: u64,
        /// The result.
        status: u8,
    },
    /// 3746: the interaction is over.
    Ended,
}

/// An entity in view.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Seen {
    /// Its last place, once one came.
    pub place: Option<WorldPosition>,
    /// Whether its card is a mob's ([`is_mob_card`]).
    pub mob: bool,
    /// Whether its vitals said it died.
    pub dead: bool,
    /// The id of its card (`GdeRef`): the object an interaction names.
    pub id: Option<[u8; RAW_ID_LEN]>,
    /// The facet entity of its card (`facet_of_raw_id` of the card's id): the id by which the
    /// own objectives name a quest POI.
    pub facet: Option<u64>,
    /// The `gatherableState` of its gatherable controller (a mob's remains have one too).
    pub gatherable: Option<u8>,
    /// A player's `lastTeamIndex` (its game mode participant state): only players have one
    /// (retail sends no character id in another player's card).
    pub team: Option<u8>,
}

impl Seen {
    /// Reads what `update` (of this entity) tells of it.
    fn read(&mut self, update: &SlotUpdate) {
        self.mob |= is_mob_card(update);
        if let Some(card) = update.card {
            self.id = card.gde_ref.or(self.id);
            self.facet = card.gde_ref.map(|id| facet_of_raw_id(&id)).or(self.facet);
        }
        if let Some(place) = update.position {
            self.place = Some(place);
        }
        if let Some(dead) = vitals_dead(update) {
            self.dead = dead;
        }
        for member in &update.members {
            match &member.state {
                MemberState::GameModeParticipant(state) => {
                    self.team = state.last_team.or(self.team);
                }
                MemberState::GatherableController(state) => {
                    self.gatherable = state.gatherable_state.or(self.gatherable);
                }
                _ => {}
            }
        }
    }
}

/// What one bot knows of the world.
#[derive(Debug, Default)]
pub struct World {
    holder: IdHolder,
    slots: EntitySlots,
    /// The own entity of the facet headers (`facet_of_raw_id` of the entry id).
    own_entity: Option<u64>,
    /// Whether the own spawn card came since the last entry.
    own_card_seen: bool,
    /// Whether the time ask of this entry was given.
    in_game_given: bool,
    /// What the own vitals said last: dead or alive.
    own_dead: Option<bool>,
    own_states: OwnStateReader,
    /// The own player's last state, by the kept-value rule.
    own_state: Option<KeptState>,
    throttled: Option<bool>,
    entities: BTreeMap<u64, Seen>,
    entries: u32,
    interactions: Vec<InteractionAnswer>,
    /// The invites to the own player's group, from the last full list of the own groups state.
    group_invites: Vec<[u8; RAW_ID_LEN]>,
    /// Whether the own generic invite state names an invite (its id is not all zero).
    generic_invite: bool,
    /// The facet entities of the own objectives' POIs, by list index.
    quest_pois: BTreeMap<u64, u64>,
    /// The own active objectives.
    own_objectives: Vec<ObjectiveRecord>,
    /// The states of the own objectives' tasks.
    own_tasks: Vec<TaskEntry>,
    /// The own `lastTeamIndex`.
    own_team: Option<u8>,
    /// The bodies of the system chat lines (lines with no sender) not taken yet.
    system_lines: Vec<String>,
    /// The own bag, by bag slot.
    bag: Vec<ItemRecord>,
    /// The bags of the own loot tracker: the loot of the own kills.
    own_loot: Vec<TrackedLoot>,
    /// The own worn items: the visible items and the items of the other paperdoll slots (the
    /// paperdoll's owner children 1 and 2).
    worn_visible: Vec<ItemRecord>,
    worn_hidden: Vec<ItemRecord>,
    /// The own point pools and their unspent points (parallel lists).
    pool_ids: Vec<u32>,
    pool_counts: Vec<u16>,
    /// The own spent points.
    points: Vec<PointEntry>,
    /// The own ability tables with their mapped slots, in the order of the own ability state.
    ability_tables: Vec<MappedTable>,
    /// The own unspent attribute points.
    unspent_attributes: Option<u32>,
    /// The own group (`groupId` of the own groups state), while the bot is in one.
    own_group: Option<[u8; RAW_ID_LEN]>,
    /// The own arena state: in an instance, and its instance waits for the teleport.
    in_arena: bool,
    queued: bool,
    /// The arena answers (5038, 6776) not taken yet.
    arena_answers: Vec<ArenaServerMsg>,
    /// A game mode state in view set its run's end time since the last take.
    run_ended: bool,
    received: u64,
}

impl World {
    /// Reads one server message: what it tells, and the answers the client owes for it.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError`] for a message of a known type that does not decode.
    pub fn read(&mut self, received: &Received) -> Result<Vec<Answer>, WorldError> {
        self.received += 1;
        let envelope = &received.envelope;
        let type_index = envelope.type_index().unwrap_or_default();
        if let RECEIVE_CHAT_MESSAGE_TYPE_INDEX | RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX =
            type_index
            && let Some(push) = SocialPush::decode(type_index, &envelope.body)
        {
            let lines = match push.map_err(|source| WorldError::Message { type_index, source })? {
                (_, SocialPush::Chat(ChatPush::Batch(lines))) => lines,
                (_, SocialPush::Chat(ChatPush::Message(line))) => vec![line],
                _ => Vec::new(),
            };
            self.system_lines.extend(
                lines
                    .into_iter()
                    .filter(|line| line.sender_id.is_empty())
                    .map(|line: ChatMessage| line.body),
            );
            return Ok(Vec::new());
        }
        let Some(decoded) = ServerMessage::from_envelope(envelope) else {
            return Ok(Vec::new());
        };
        let failed = |source| WorldError::Message { type_index, source };
        let mut answers = Vec::new();
        match decoded.map_err(failed)? {
            ServerMessage::Bundle(bundle) => {
                let mut read = SlotRead::of(&bundle).map_err(failed)?;
                self.read_bundle(&mut read)?;
                if let Some(throttled) = self.own_state().and_then(KeptState::throttled)
                    && self.throttled != Some(throttled)
                {
                    // The client tells a change only: the first flag it reads is its start rate.
                    if self.throttled.is_some() {
                        answers.push(Answer::Throttle { throttled });
                    }
                    self.throttled = Some(throttled);
                }
                if self.own_card_seen && !self.in_game_given {
                    self.in_game_given = true;
                    answers.push(Answer::InGame);
                }
            }
            ServerMessage::ClientAddEntry(entry) => {
                self.own_entity = Some(facet_of_raw_id(&entry.entry_id));
                self.entries += 1;
                self.own_card_seen = false;
                self.in_game_given = false;
                // A new level: the client unloads the old level's entities and their slots.
                for gone in std::mem::take(&mut self.entities).into_keys() {
                    release_raw_id(self.holder, gone);
                }
                self.slots = EntitySlots::default();
            }
            ServerMessage::LevelInfoChanged(level) => answers.push(Answer::LevelInfo {
                client_context: level.client_context,
            }),
            ServerMessage::UpdatePhasing(phasing) => answers.push(Answer::Phasing {
                sequence: phasing.sequence,
            }),
            ServerMessage::InteractionValidated(answer) => {
                self.interactions.push(InteractionAnswer::Validated {
                    interaction: answer.interaction,
                    status: answer.status,
                });
            }
            ServerMessage::InteractionEnded(_) => self.interactions.push(InteractionAnswer::Ended),
            ServerMessage::Arena(answer) => self.arena_answers.push(answer),
            _ => {}
        }
        Ok(answers)
    }

    fn read_bundle(&mut self, read: &mut SlotRead) -> Result<(), WorldError> {
        for update in read.updates.iter_mut() {
            if let Some(gde_ref) = update.card.and_then(|card| card.gde_ref) {
                update.entity = Some(number_of_seen_raw_id(self.holder, &gde_ref));
            }
        }
        for gone in self.slots.resolve(read) {
            self.entities.remove(&gone);
            release_raw_id(self.holder, gone);
        }
        for update in &read.updates {
            self.run_ended |= sets_end_time(update);
            if update.interest == LOCAL_PLAYER_INTEREST {
                self.own_card_seen |= update.card.is_some();
                if let Some(dead) = vitals_dead(update) {
                    self.own_dead = Some(dead);
                }
                self.read_own_invites(update);
                self.read_own_goals(update);
                self.read_own_build(update);
                self.read_own_arena(update)?;
                self.own_states
                    .add_members(0, self.received, &update.members)
                    .map_err(WorldError::OwnState)?;
                if let Some(state) = self.own_states.take_states().pop() {
                    self.own_state = Some(state.kept);
                }
                continue;
            }
            let Some(entity) = update.entity else {
                continue;
            };
            self.entities.entry(entity).or_default().read(update);
        }
        Ok(())
    }

    /// Keeps the own objectives, their task states and their POIs (a full list replaces them;
    /// a change sets or removes one index) and the own team of `update`.
    fn read_own_goals(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Objectives(state) => {
                    if let Some(active) = &state.active {
                        self.own_objectives.clone_from(&active.elements);
                    }
                    if let Some(tasks) = &state.tasks {
                        self.own_tasks.clone_from(&tasks.elements);
                    }
                    self.read_quest_pois(state.poi_entities.as_ref());
                }
                MemberState::GameModeParticipant(state) => {
                    self.own_team = state.last_team.or(self.own_team);
                }
                _ => {}
            }
        }
    }

    /// Keeps the own objectives' POIs of `pois`.
    fn read_quest_pois(&mut self, pois: Option<&IndexedList<u64>>) {
        match pois {
            Some(IndexedList::Full(list)) => {
                self.quest_pois = (0..).zip(list.elements.iter().copied()).collect();
            }
            Some(IndexedList::Changes(changes)) => {
                for change in changes {
                    match change.value {
                        Some(poi) => self.quest_pois.insert(change.key.0, poi),
                        None => self.quest_pois.remove(&change.key.0),
                    };
                }
            }
            None => {}
        }
    }

    /// The own active objectives.
    pub fn own_objectives(&self) -> &[ObjectiveRecord] {
        &self.own_objectives
    }

    /// The states of the own objectives' tasks.
    pub fn own_tasks(&self) -> &[TaskEntry] {
        &self.own_tasks
    }

    /// This world with `seen` in view as entity `entity`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_seen(mut self, entity: u64, seen: Seen) -> Self {
        self.entities.insert(entity, seen);
        self
    }

    /// A world whose own objectives are `objectives`, with the task states `tasks`.
    #[cfg(test)]
    pub(crate) fn with_objectives(objectives: Vec<ObjectiveRecord>, tasks: Vec<TaskEntry>) -> Self {
        Self {
            own_objectives: objectives,
            own_tasks: tasks,
            ..Self::default()
        }
    }

    /// Keeps what the build step reads of `update`: the bag, the point pools and spent points,
    /// the ability tables and the unspent attribute points.
    fn read_own_build(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Container(container) if member.component == BAG_COMPONENT => {
                    if let Some(items) = &container.items {
                        items.apply_to(&mut self.bag);
                    }
                }
                MemberState::LootTracker(LootTrackerState {
                    loot: Some(loot), ..
                }) => self.own_loot.clone_from(&loot.elements),
                MemberState::ProgressionPoints(ProgressionPointState {
                    pool_ids,
                    pool_counts,
                    point_entries,
                    ..
                }) => {
                    if let Some(ids) = pool_ids {
                        ids.apply_to(&mut self.pool_ids);
                    }
                    if let Some(counts) = pool_counts {
                        counts.apply_to(&mut self.pool_counts);
                    }
                    if let Some(points) = point_entries {
                        points.apply_to(&mut self.points);
                    }
                }
                MemberState::Abilities(AbilityState {
                    persistent: Some(abilities),
                }) => {
                    self.ability_tables.clone_from(&abilities.tables);
                }
                MemberState::Attributes(AttributeState {
                    persistent: Some(points),
                    ..
                }) => self.unspent_attributes = Some(points.unspent),
                MemberState::Paperdoll(paperdoll) => {
                    if let Some(owner) = &paperdoll.owner {
                        if let Some(items) = &owner.visible_items {
                            items.apply_to(&mut self.worn_visible);
                        }
                        if let Some(items) = &owner.hidden_items {
                            items.apply_to(&mut self.worn_hidden);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// A world whose own loot tracker lists `loot` and whose bag holds `bag`.
    #[cfg(test)]
    pub(crate) fn with_loot(loot: Vec<TrackedLoot>, bag: Vec<ItemRecord>) -> Self {
        Self {
            own_loot: loot,
            bag,
            ..Self::default()
        }
    }

    /// Whether the own bag is known and has no empty slot.
    pub fn bag_full(&self) -> bool {
        !self.bag.is_empty() && self.bag.iter().all(|item| item.quantity > 0)
    }

    /// The bags of the own loot tracker that hold loot not taken yet.
    pub fn loot_bags(&self) -> impl Iterator<Item = &TrackedLoot> {
        self.own_loot.iter().filter(|bag| bag.state == LOOT_ROLLED)
    }

    /// The own bag, by bag slot (an empty slot has quantity 0).
    pub fn bag(&self) -> &[ItemRecord] {
        &self.bag
    }

    /// Whether the bot wears an item of client item index `index`.
    pub fn wears(&self, index: u32) -> bool {
        self.worn_visible
            .iter()
            .chain(&self.worn_hidden)
            .any(|record| record.quantity > 0 && record.item_index == index)
    }

    /// Whether the bot owns an item of client item index `index`: in its bag or worn.
    pub fn owns(&self, index: u32) -> bool {
        self.wears(index)
            || self
                .bag
                .iter()
                .any(|record| record.quantity > 0 && record.item_index == index)
    }

    /// The unspent points of the own pool `pool`, once its pool came.
    pub fn pool_points(&self, pool: u32) -> Option<u16> {
        let index = self.pool_ids.iter().position(|id| *id == pool)?;
        self.pool_counts.get(index).copied()
    }

    /// How many points of the own pool `pool` hold a point.
    pub fn spent_points(&self, pool: u32) -> usize {
        self.points
            .iter()
            .filter(|entry| entry.pool == pool && entry.level > 0)
            .count()
    }

    /// The place of the ability table `table` in the own ability state: the table of a 2701.
    pub fn ability_table(&self, table: u32) -> Option<u16> {
        let index = self
            .ability_tables
            .iter()
            .position(|known| known.table == table)?;
        u16::try_from(index).ok()
    }

    /// The abilities mapped in the slots of the own ability table `table` (0: an empty slot).
    pub fn mapped(&self, table: u32) -> Vec<u32> {
        self.ability_tables
            .iter()
            .find(|known| known.table == table)
            .map(|known| known.slots.iter().map(|slot| slot.ability).collect())
            .unwrap_or_default()
    }

    /// The own unspent attribute points, once the attribute state came.
    pub const fn unspent_attributes(&self) -> Option<u32> {
        self.unspent_attributes
    }

    /// The living players in view, with a place, of another team of the own game mode than
    /// the own team (none while the bot is in no team): the duel opponent, the match enemies
    /// (retail duel: the own player team 0 and the opponent team 1, then the other way round).
    pub fn opponents(&self) -> impl Iterator<Item = (u64, &Seen)> {
        let own_team = self.own_team.filter(|team| *team != NO_TEAM);
        self.entities
            .iter()
            .filter(move |(_, seen)| {
                let other_team = seen
                    .team
                    .zip(own_team)
                    .is_some_and(|(team, own)| team != NO_TEAM && team != own);
                other_team && !seen.dead && seen.place.is_some()
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The other living players in view, with a place, that are no opponents
    /// ([`World::opponents`]): in an expedition, the own group.
    pub fn fellow_players(&self) -> impl Iterator<Item = (u64, &Seen)> {
        let own_entity = self.own_entity;
        let opponents: BTreeSet<u64> = self.opponents().map(|(entity, _)| entity).collect();
        self.entities
            .iter()
            .filter(move |(entity, seen)| {
                seen.team.is_some()
                    && !seen.dead
                    && seen.place.is_some()
                    && Some(**entity) != own_entity
                    && !opponents.contains(entity)
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The nearest object in view within `within_m` of `at` (east and north, m) that is no mob,
    /// no player and not the bot, and that an interaction can name: its card id and its place.
    pub fn object_near(&self, at: [f32; 2], within_m: f32) -> Option<([u8; RAW_ID_LEN], [f32; 2])> {
        self.entities
            .iter()
            .filter(|(entity, seen)| {
                !seen.mob && seen.team.is_none() && Some(**entity) != self.own_entity
            })
            .filter_map(|(_, seen)| {
                let place = seen.place?;
                let flat = [place.x, place.y];
                Some((seen.id?, flat, (flat[0] - at[0]).hypot(flat[1] - at[1])))
            })
            .filter(|(_, _, away)| *away <= within_m)
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(id, place, _)| (id, place))
    }

    /// The entities and places of the own objectives' POIs that are in view.
    pub fn quest_places(&self) -> Vec<(u64, WorldPosition)> {
        self.quest_pois
            .values()
            .filter_map(|poi| {
                self.entities
                    .iter()
                    .find(|(_, seen)| seen.facet == Some(*poi))
                    .and_then(|(entity, seen)| seen.place.map(|place| (*entity, place)))
            })
            .collect()
    }

    /// The gatherables in view that can be gathered and have a place: the spawned nodes (retail
    /// sends a node of the level's own plants as its id alone, with no place and no controller;
    /// the client takes those from its level data).
    pub fn gatherables(&self) -> impl Iterator<Item = (u64, &Seen)> {
        self.entities
            .iter()
            .filter(|(_, seen)| {
                !seen.mob && seen.gatherable == Some(HEALTHY_GATHERABLE) && seen.place.is_some()
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The living enemies in view that have a place: the mobs and the [`Self::opponents`].
    pub fn enemies(&self) -> impl Iterator<Item = (u64, &Seen)> {
        self.entities
            .iter()
            .filter(|(_, seen)| seen.mob && !seen.dead && seen.place.is_some())
            .map(|(entity, seen)| (*entity, seen))
            .chain(self.opponents())
    }

    /// Keeps the invites of the own groups state (a full list replaces the last one) and of the
    /// own generic invite state (all zero: none) of `update`.
    fn read_own_invites(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Groups(GroupsState {
                    group_id,
                    inbound_invites,
                    ..
                }) => {
                    if let Some(invites) = inbound_invites {
                        self.group_invites =
                            invites.elements.iter().map(|data| data.invite).collect();
                    }
                    if let Some(group) = group_id {
                        self.own_group = (*group != [0; RAW_ID_LEN]).then_some(*group);
                    }
                }
                MemberState::GenericInvite(state) => {
                    if let Some(id) = state.invite_id {
                        self.generic_invite = id != [0; RAW_ID_LEN];
                    }
                }
                _ => {}
            }
        }
    }

    /// Keeps the flags of the own arena state of `update`.
    fn read_own_arena(&mut self, update: &SlotUpdate) -> Result<(), WorldError> {
        for member in &update.members {
            let MemberState::Recorded {
                class: PLAYER_ARENA_TYPE_INDEX,
                body,
            } = &member.state
            else {
                continue;
            };
            if member.component != PLAYER_ARENA_COMPONENT {
                continue;
            }
            let state = PlayerArenaState::decode(body).map_err(|source| WorldError::Message {
                type_index: PLAYER_ARENA_TYPE_INDEX,
                source,
            })?;
            self.in_arena = state.in_arena.unwrap_or(self.in_arena);
            self.queued = state.queued.unwrap_or(self.queued);
        }
        Ok(())
    }

    /// The own group, while the bot is in one.
    pub const fn own_group(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.own_group
    }

    /// Whether the own arena state says the bot is in an instance.
    pub const fn in_arena(&self) -> bool {
        self.in_arena
    }

    /// Whether the own arena state says the bot's instance waits for its teleport.
    pub const fn queued(&self) -> bool {
        self.queued
    }

    /// The arena answers since the last take.
    pub fn take_arena_answers(&mut self) -> Vec<ArenaServerMsg> {
        std::mem::take(&mut self.arena_answers)
    }

    /// Whether a game mode state in view set its run's end time since the last take.
    pub fn take_run_end(&mut self) -> bool {
        std::mem::take(&mut self.run_ended)
    }

    /// The first invite to the own player's group, from the own groups state.
    pub fn group_invite(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.group_invites.first().copied()
    }

    /// Whether the own generic invite state names an invite (a duel challenge to the bot).
    pub const fn generic_invite(&self) -> bool {
        self.generic_invite
    }

    /// The own entity of the facet headers, once the entry named it.
    pub const fn own_entity(&self) -> Option<u64> {
        self.own_entity
    }

    /// The system chat lines that came since the last take, oldest first.
    pub fn take_system_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.system_lines)
    }

    /// Whether the own spawn card came since the last entry: the client is in the game.
    pub const fn in_game(&self) -> bool {
        self.own_card_seen
    }

    /// How many entries (`ClientAddEntryMsg`) came: one per level.
    pub const fn entries(&self) -> u32 {
        self.entries
    }

    /// The own player's last state, by the kept-value rule.
    pub const fn own_state(&self) -> Option<&KeptState> {
        self.own_state.as_ref()
    }

    /// The own player's place, as the server told it last.
    pub fn own_place(&self) -> Option<InputPosition> {
        self.own_state().and_then(|state| state.place)
    }

    /// The newest own state number the client received.
    pub fn own_state_number(&self) -> Option<u16> {
        self.own_state().and_then(|state| state.number)
    }

    /// Whether the server throttles the client's input.
    pub fn throttled(&self) -> bool {
        self.throttled == Some(true)
    }

    /// What the own vitals said last: `Some(true)` dead.
    pub const fn own_dead(&self) -> Option<bool> {
        self.own_dead
    }

    /// The entities in view, by entity number.
    pub const fn entities(&self) -> &BTreeMap<u64, Seen> {
        &self.entities
    }

    /// The interaction answers since the last take.
    pub fn take_interactions(&mut self) -> Vec<InteractionAnswer> {
        std::mem::take(&mut self.interactions)
    }
}

/// Whether `update` holds a game mode state whose values set the run's end time
/// ([`END_TIME_VALUE`]). The bundle reader keeps a game mode state as its bytes (it has no
/// reader of the class); a body the game mode reader does not read whole (a change of its
/// replicated lists) names no end time.
fn sets_end_time(update: &SlotUpdate) -> bool {
    let end_time = lowercase_crc32(END_TIME_VALUE);
    update.members.iter().any(|member| {
        let MemberState::Recorded {
            class: GAME_MODE_TYPE_INDEX,
            body,
        } = &member.state
        else {
            return false;
        };
        game_mode_state(body)
            .and_then(|state| state.values)
            .is_some_and(|values| {
                values
                    .elements
                    .iter()
                    .any(|(key, value)| *key == end_time && *value != 0)
            })
    })
}

/// The game mode state of the whole body `body`.
fn game_mode_state(body: &[u8]) -> Option<GameModeState> {
    let mut reader = Reader::new(body);
    let state = GameModeState::read(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(state)
}

/// The vitals id of the creature vitals of `update` (not the player's).
pub fn creature_vitals_id(update: &SlotUpdate) -> Option<u32> {
    update
        .members
        .iter()
        .find_map(|member| match &member.state {
            MemberState::Vitals(vitals) => vitals
                .slot_0
                .as_ref()
                .and_then(|slot| slot.vitals_id)
                .filter(|id| *id != PLAYER_VITALS_ID),
            _ => None,
        })
}

/// Whether `update` is the card of a mob: one with creature vitals, or one whose asset is its own
/// id (a mob with no slice: the client finds no asset for it).
pub fn is_mob_card(update: &SlotUpdate) -> bool {
    let Some(card) = update.card else {
        return false;
    };
    let self_named = card
        .asset
        .zip(card.gde_ref)
        .is_some_and(|(asset, raw_id)| asset.id == raw_id);
    creature_vitals_id(update).is_some() || self_named
}

/// What the vitals of `update` say of its entity's life: dead with no health left or the dead
/// block, alive with health left; `None` when its vitals name neither.
pub fn vitals_dead(update: &SlotUpdate) -> Option<bool> {
    update
        .members
        .iter()
        .filter_map(|member| match &member.state {
            MemberState::Vitals(vitals) => {
                let slot = vitals.slot_0.as_ref()?;
                let dead_block = slot.vitals_data.as_ref().is_some_and(VitalsData::is_dead);
                match slot.health_amount {
                    Some(health) => Some(health <= 0.0 || dead_block),
                    None => dead_block.then_some(true),
                }
            }
            _ => None,
        })
        .reduce(|dead, also| dead || also)
}

#[cfg(test)]
mod tests {
    use nw_messages::game_mode_participant::GameModeParticipantState;
    use nw_messages::generic_invite::GenericInviteState;
    use nw_messages::keyed_list::{ListIndex, MapChange};
    use nw_messages::objectives::ObjectivesState;
    use nw_messages::social::CharacterRef;
    use nw_messages::social::states::GroupInviteData;
    use nw_messages::{BundleMember, FullList};

    use super::*;

    const INVITE: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];

    fn own_update(states: Vec<MemberState>) -> SlotUpdate {
        SlotUpdate {
            interest: LOCAL_PLAYER_INTEREST,
            entity: None,
            card: None,
            position: None,
            members: states
                .into_iter()
                .map(|state| BundleMember {
                    component: 0,
                    state,
                })
                .collect(),
        }
    }

    #[test]
    fn only_the_system_chat_lines_are_kept_and_each_is_taken_once() {
        use nw_messages::social::{SocialFacet, chat::ChatChannel, push_envelope};
        use nw_reflect::Envelope;

        const OWN: u64 = 3;
        let system = ChatMessage::system(ChatChannel::Area, "Done.".to_owned());
        let said = ChatMessage {
            sender_id: "a player".to_owned(),
            body: "hello".to_owned(),
            ..system.clone()
        };
        let push = SocialPush::Chat(ChatPush::Batch(vec![said, system]));
        let bytes = push_envelope(
            push.type_index(),
            SocialFacet::Chat.header(OWN),
            &push.encode_args().expect("the push encodes"),
        )
        .expect("the envelope encodes");
        let mut world = World::default();
        let answers = world
            .read(&Received {
                channel: 0,
                envelope: Envelope::decode(&bytes).expect("the envelope reads"),
            })
            .expect("the push reads");
        assert!(answers.is_empty());
        assert_eq!(world.take_system_lines(), ["Done."]);
        assert!(world.take_system_lines().is_empty());
    }

    #[test]
    fn the_dungeon_run_reads_the_own_group_the_arena_state_and_the_run_end() {
        const GROUP: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
        const END_S: u64 = 1_790_000_000;
        let mut world = World::default();
        let groups = |group_id| {
            own_update(vec![MemberState::Groups(GroupsState {
                group_id: Some(group_id),
                ..GroupsState::default()
            })])
        };
        world.read_own_invites(&groups(GROUP));
        assert_eq!(world.own_group(), Some(GROUP));
        world.read_own_invites(&groups([0; RAW_ID_LEN]));
        assert_eq!(world.own_group(), None, "an all-zero group is none");
        let arena = |state: PlayerArenaState| SlotUpdate {
            members: vec![state.member().expect("the state encodes")],
            ..own_update(Vec::new())
        };
        world
            .read_own_arena(&arena(PlayerArenaState {
                queued: Some(true),
                ..PlayerArenaState::default()
            }))
            .expect("the state reads");
        assert!(world.queued() && !world.in_arena());
        world
            .read_own_arena(&arena(PlayerArenaState {
                in_arena: Some(true),
                ..PlayerArenaState::default()
            }))
            .expect("the state reads");
        assert!(
            world.queued() && world.in_arena(),
            "a child left out keeps its value"
        );
        let values = |end_s| {
            let state = GameModeState {
                values: Some(FullList::first(vec![(
                    lowercase_crc32(END_TIME_VALUE),
                    end_s,
                )])),
                ..GameModeState::default()
            };
            let mut writer = nw_messages::Writer::new();
            state.write(&mut writer).expect("the state writes");
            SlotUpdate {
                members: vec![BundleMember {
                    component: 1,
                    state: MemberState::Recorded {
                        class: GAME_MODE_TYPE_INDEX,
                        body: writer.finish(),
                    },
                }],
                ..own_update(Vec::new())
            }
        };
        assert!(
            !sets_end_time(&values(0)),
            "no end time while the run goes on"
        );
        assert!(sets_end_time(&values(END_S)));
    }

    #[test]
    fn the_own_invites_come_from_the_groups_and_generic_invite_states() {
        let mut world = World::default();
        let invite = GroupInviteData::plain(
            INVITE,
            [0; RAW_ID_LEN],
            CharacterRef(None),
            CharacterRef(None),
            0,
        );
        world.read_own_invites(&own_update(vec![
            MemberState::Groups(GroupsState {
                inbound_invites: Some(FullList::first(vec![invite])),
                ..GroupsState::default()
            }),
            MemberState::GenericInvite(GenericInviteState {
                invite_id: Some(INVITE),
                details: None,
            }),
        ]));
        assert_eq!(world.group_invite(), Some(INVITE));
        assert!(world.generic_invite());
        world.read_own_invites(&own_update(vec![
            MemberState::Groups(GroupsState {
                inbound_invites: Some(FullList::first(Vec::new())),
                ..GroupsState::default()
            }),
            MemberState::GenericInvite(GenericInviteState::cleared()),
        ]));
        assert_eq!(world.group_invite(), None);
        assert!(!world.generic_invite());
    }

    fn place(x: f32) -> WorldPosition {
        WorldPosition {
            x,
            y: 0.0,
            z_raw: 0,
        }
    }

    #[test]
    fn the_quest_places_are_the_places_of_the_own_pois_in_view() {
        const KEPT: u64 = 0xa;
        const REMOVED: u64 = 0xb;
        let mut world = World::default();
        let pois = |list| {
            own_update(vec![MemberState::Objectives(ObjectivesState {
                poi_entities: Some(list),
                ..ObjectivesState::default()
            })])
        };
        world.read_own_goals(&pois(IndexedList::Full(FullList::first(vec![
            KEPT, REMOVED,
        ]))));
        world.read_own_goals(&pois(IndexedList::Changes(vec![MapChange {
            key: ListIndex(1),
            version: Some(1),
            value: None,
        }])));
        for (entity, facet, x) in [(1, KEPT, 3.0), (2, REMOVED, 4.0)] {
            world.entities.insert(
                entity,
                Seen {
                    place: Some(place(x)),
                    facet: Some(facet),
                    ..Seen::default()
                },
            );
        }
        assert_eq!(world.quest_places(), vec![(1, place(3.0))]);
    }

    #[test]
    fn the_bot_owns_what_it_wears_and_what_its_bag_holds() {
        use nw_messages::{PaperdollOwner, PaperdollState, ReplicatedList};

        const WORN: u32 = 11;
        const HIDDEN: u32 = 12;
        const BAGGED: u32 = 13;
        let record = |item_index| ItemRecord {
            item_index,
            quantity: 1,
            ..ItemRecord::default()
        };
        let mut world = World {
            bag: vec![record(BAGGED)],
            ..World::default()
        };
        world.read_own_build(&own_update(vec![MemberState::Paperdoll(Box::new(
            PaperdollState {
                owner: Some(PaperdollOwner {
                    visible_items: Some(ReplicatedList::Full(FullList::first(vec![record(WORN)]))),
                    hidden_items: Some(ReplicatedList::Full(FullList::first(vec![record(HIDDEN)]))),
                    ..PaperdollOwner::default()
                }),
                public: None,
            },
        ))]));
        assert!(world.wears(WORN) && world.wears(HIDDEN));
        assert!(!world.wears(BAGGED), "a bag item is not worn");
        assert!(world.owns(WORN) && world.owns(BAGGED));
        assert!(!world.owns(BAGGED + 1));
    }

    #[test]
    fn the_opponents_are_the_players_of_another_team() {
        let mut world = World::default();
        let player = |team| Seen {
            place: Some(place(1.0)),
            team: Some(team),
            ..Seen::default()
        };
        world.entities.insert(1, player(1));
        world.entities.insert(2, player(0));
        world.entities.insert(3, player(NO_TEAM));
        world.entities.insert(
            4,
            Seen {
                place: Some(place(2.0)),
                mob: true,
                ..Seen::default()
            },
        );
        assert_eq!(world.opponents().count(), 0, "in no team, no opponent");
        world.read_own_goals(&own_update(vec![MemberState::GameModeParticipant(
            GameModeParticipantState {
                last_team: Some(0),
                ..GameModeParticipantState::default()
            },
        )]));
        let opponents: Vec<u64> = world.opponents().map(|(entity, _)| entity).collect();
        assert_eq!(opponents, vec![1]);
        let fellows: Vec<u64> = world.fellow_players().map(|(entity, _)| entity).collect();
        assert_eq!(fellows, vec![2, 3], "the players of no other team, no mob");
        let enemies: Vec<u64> = world.enemies().map(|(entity, _)| entity).collect();
        assert_eq!(enemies, vec![4, 1]);
    }

    #[test]
    fn an_object_near_a_place_is_no_mob_and_no_player() {
        const NPC_ID: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
        let thing = |x, mob, team| Seen {
            place: Some(place(x)),
            mob,
            team,
            id: Some(NPC_ID),
            ..Seen::default()
        };
        let world = World::default()
            .with_seen(1, thing(0.5, true, None))
            .with_seen(2, thing(0.6, false, Some(0)))
            .with_seen(3, thing(2.0, false, None))
            .with_seen(4, thing(1.0, false, None));
        let at = [place(1.0).x, place(1.0).y];
        assert_eq!(world.object_near(at, 0.5).map(|(_, found)| found), Some(at));
        assert_eq!(
            World::default()
                .with_seen(3, thing(2.0, false, None))
                .object_near(at, 0.5),
            None,
            "too far"
        );
    }
}
