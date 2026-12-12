// SPDX-License-Identifier: AGPL-3.0-or-later
//! What one light bot reads from the server's messages, as the client reads them (plan hard rule
//! 3): its own entity (`ClientAddEntryMsg`), its own states (place, state number, throttle flag:
//! `nw_rep_client::own_state`), its own life (its vitals), the level and phasing messages it
//! answers, the entities in view with their last place, the answers to its interactions, and
//! the invites to it (its own groups and generic invite states).
//! Everything is read with `nw-messages`; nothing is computed by a server rule.

use std::collections::BTreeMap;

use nw_messages::entity_ids::IdHolder;
use nw_messages::social::states::GroupsState;
use nw_messages::{
    EntitySlots, InputPosition, LOCAL_PLAYER_INTEREST, MemberState, MessageError, PLAYER_VITALS_ID,
    RAW_ID_LEN, ServerMessage, SlotRead, SlotUpdate, VitalsData, WorldPosition, facet_of_raw_id,
    number_of_seen_raw_id, release_raw_id,
};
use nw_rep_client::own_state::{KeptState, OwnStateReader};
use nw_rep_client::rep::Received;
use thiserror::Error;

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
        let Some(decoded) = ServerMessage::from_envelope(envelope) else {
            return Ok(Vec::new());
        };
        let type_index = envelope.type_index().unwrap_or_default();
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
            if update.interest == LOCAL_PLAYER_INTEREST {
                self.own_card_seen |= update.card.is_some();
                if let Some(dead) = vitals_dead(update) {
                    self.own_dead = Some(dead);
                }
                self.read_own_invites(update);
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
            let seen = self.entities.entry(entity).or_default();
            seen.mob |= is_mob_card(update);
            if let Some(place) = update.position {
                seen.place = Some(place);
            }
            if let Some(dead) = vitals_dead(update) {
                seen.dead = dead;
            }
        }
        Ok(())
    }

    /// Keeps the invites of the own groups state (a full list replaces the last one) and of the
    /// own generic invite state (all zero: none) of `update`.
    fn read_own_invites(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Groups(GroupsState {
                    inbound_invites: Some(invites),
                    ..
                }) => {
                    self.group_invites = invites.elements.iter().map(|data| data.invite).collect();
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

    /// Whether the client is in the game: its own spawn card came after the last entry.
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
    use nw_messages::generic_invite::GenericInviteState;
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
}
