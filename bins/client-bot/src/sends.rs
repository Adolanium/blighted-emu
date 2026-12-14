// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client messages of the recipes besides the input (plan hard rule 2: only retail
//! messages): each is the retail message of the recipe's proof, sent with the bot's own entity
//! and target (R1 of `nw_rep_client::rewrite`) and nothing else changed. A message is sent only
//! when every field of it is known: its type is one the rewrite sends as recorded
//! (`rewrite::RECORDED_TYPES`), or a reader of `nw-messages` (the facet, option, invite and
//! social calls, the travel, war sign-up, mount and matchmaking calls, the respawn request) reads its body and
//! writes the same bytes back ([`FieldsKnown::Decoded`]). A send of another type keeps its recipe unknown.
//!
//! A message that names the other player ([`Need`]) goes out only once the bot knows that one:
//! a duel challenge (3404) and a group invite (3492) name the partner bot's character id, a
//! group accept (3495) names the invite id of the own groups state, and a duel answer (3406)
//! follows an invite in the own generic invite state. The field takes the bot's value; every
//! other field stays the retail one.
//!
//! A message that carries the bot's own choice ([`Need::Own`]: an equip (3895), a weapon point
//! (1112), a mapped ability (2701), an attribute spend (1502), the game mode of a remote dungeon
//! ask (5039), the bag of a storage ask (387), the object and id of an interaction end (2473),
//! the quest of an accept (3772) or a hand-in (794), the topic of a talk (3158, 5397), the item
//! of a salvage (1733)) goes out only with the value the bot set ([`Prepared::with_fill`],
//! [`Choices`]); a course never plays it.

use std::collections::HashMap;
use std::path::Path;

use nw_capture::{ConnectionId, connection_messages};
use nw_messages::arena::{ArenaClientMsg, REQUEST_REMOTE_INTERACT_TYPE_INDEX};
use nw_messages::client_input::Bit8;
use nw_messages::conversation_client::{
    ConversationClientMsg, FINISHED_TOPICS_TYPE_INDEX, REQUEST_TOPIC_TYPE_INDEX,
};
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX, COMPLETE_OBJECTIVE_TYPE_INDEX,
    EQUIP_ITEM_TYPE_INDEX, INITIATE_SALVAGE_TYPE_INDEX, SET_REPLICATE_STORAGE_TYPE_INDEX,
};
use nw_messages::game_mode::GameModeClientMsg;
use nw_messages::generic_invite::{
    InviteCall, REPLY_TO_INVITE_TYPE_INDEX as DUEL_REPLY_TYPE_INDEX, SEND_NEW_INVITE_TYPE_INDEX,
};
use nw_messages::mount::MountClientMsg;
use nw_messages::points_client::{
    ASSIGN_POOL_POINTS_TYPE_INDEX, CHANGE_MAPPED_ABILITY_TYPE_INDEX,
    SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
};
use nw_messages::social::SocialCall;
use nw_messages::social::groups::{
    GROUP_INVITE_TYPE_INDEX, GroupCall, REPLY_TO_INVITE_TYPE_INDEX as GROUP_REPLY_TYPE_INDEX,
};
use nw_messages::travel::TravelClientMsg;
use nw_messages::war_signup::WarSignupClientMsg;
use nw_messages::{
    BodyCodec, ClientFacetMsg, ClientOptionMsg, PointsClientMsg, RAW_ID_LEN, RequestRespawnMsg,
};
use nw_rep_client::rep::{RepClient, RepError};
use nw_rep_client::rewrite::{
    Identity, MessageClass, class_of, client_message, own_entity, rewrite_own_entity,
};
use thiserror::Error;

use crate::recipe::{Recipe, RecipeStatus};
use crate::scan::{ClientSend, client_sends};

/// How the fields of a retail message are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldsKnown {
    /// The rewrite sends the type as recorded: its fields name nothing of the retail world but
    /// the own entity.
    Recorded,
    /// `nw-messages` reads the body and writes the same bytes back.
    Decoded,
}

/// One retail message, ready to send with another entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The framed retail message.
    pub payload: Vec<u8>,
    /// Its carrier channel.
    pub channel: u8,
    /// Its reliable flag.
    pub reliable: bool,
    /// The retail own entity of its connection.
    pub retail_entity: u64,
    /// How its fields are known.
    pub known: FieldsKnown,
    /// What it needs from the bot's world before it goes out.
    pub need: Option<Need>,
    /// The bot's value of the field that names the other player, once [`Prepared::filled`] set
    /// it.
    pub fill: Option<Fill>,
}

/// What a message needs from the bot's world before it goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A duel challenge (3404) or a group invite (3492): the partner bot's character id.
    PartnerCharacter,
    /// A group accept (3495): the invite id of the own groups state.
    GroupInvite,
    /// A duel answer (3406): an invite in the own generic invite state (no field names it).
    GenericInvite,
    /// An equip, a weapon point, a mapped ability, an attribute spend, a dungeon ask, a storage
    /// ask, an interaction end, a quest accept or hand-in, a talk topic or a salvage: the bot's
    /// own choice.
    Own,
}

impl Need {
    /// The need of a message of type `type_index`; `None` for a message that names no other
    /// player.
    pub const fn of(type_index: u64) -> Option<Self> {
        match type_index {
            SEND_NEW_INVITE_TYPE_INDEX | GROUP_INVITE_TYPE_INDEX => Some(Self::PartnerCharacter),
            GROUP_REPLY_TYPE_INDEX => Some(Self::GroupInvite),
            DUEL_REPLY_TYPE_INDEX => Some(Self::GenericInvite),
            EQUIP_ITEM_TYPE_INDEX
            | ASSIGN_POOL_POINTS_TYPE_INDEX
            | CHANGE_MAPPED_ABILITY_TYPE_INDEX
            | SPEND_ATTRIBUTE_POINTS_TYPE_INDEX
            | REQUEST_REMOTE_INTERACT_TYPE_INDEX
            | SET_REPLICATE_STORAGE_TYPE_INDEX
            | CANCEL_INTERACTION_TYPE_INDEX
            | ACCEPT_OBJECTIVE_TYPE_INDEX
            | COMPLETE_OBJECTIVE_TYPE_INDEX
            | REQUEST_TOPIC_TYPE_INDEX
            | FINISHED_TOPICS_TYPE_INDEX
            | INITIATE_SALVAGE_TYPE_INDEX => Some(Self::Own),
            _ => None,
        }
    }
}

/// What the bot knows of the other player, for the [`Need`]s of its messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    /// The partner bot's character id as UUID text, once the partner logged in.
    pub partner_character: Option<String>,
    /// The first invite id of the own groups state.
    pub group_invite: Option<[u8; RAW_ID_LEN]>,
    /// Whether the own generic invite state names an invite.
    pub generic_invite: bool,
}

/// One message of the bot's own choice ([`crate::body::Body::play_own`]): its type and, for a
/// [`Need::Own`] type, the bot's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnSend {
    /// The message type.
    pub type_index: u64,
    /// The bot's value; `None` for a type with no field to fill (an apply, 2857).
    pub fill: Option<Fill>,
}

/// The bot's value of a field that names the other player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fill {
    /// The invitee: the partner's character id as UUID text.
    Character(String),
    /// The invite the accept answers.
    GroupInvite([u8; RAW_ID_LEN]),
    /// An equip (3895): the item's bag slot and instance and the paperdoll slot.
    Equip {
        /// The bag slot.
        bag_slot: u32,
        /// The paperdoll slot.
        equip_slot: u32,
        /// The item instance id.
        instance: [u8; RAW_ID_LEN],
    },
    /// A weapon point (1112): the pool and the progression point (CRC-32 of each lowercase id).
    Point {
        /// The pool.
        pool: u32,
        /// The progression point.
        point: u32,
    },
    /// A mapped ability (2701): the table's place in the own ability state, the slot and the
    /// ability (CRC-32 of its lowercase id).
    Mapped {
        /// The table.
        table: u16,
        /// The slot.
        slot: u32,
        /// The ability.
        ability: u32,
    },
    /// An attribute spend (1502): each attribute (`CharacterAttributeType`) and its points.
    Attributes {
        /// The attributes.
        attributes: Vec<u32>,
        /// The points of each.
        points: Vec<u32>,
    },
    /// A remote dungeon ask (5039): the game mode (CRC-32 of its lowercase id).
    GameMode(u32),
    /// A storage ask (387): the storage, a loot bag's id.
    Storage([u8; RAW_ID_LEN]),
    /// An interaction end (2473): the object, its facet entity and the interaction id.
    InteractionEnd {
        /// The object's entity id.
        target: [u8; RAW_ID_LEN],
        /// Its facet entity.
        target_entity: u64,
        /// The interaction id.
        interaction: u64,
    },
    /// A quest accept (3772) or hand-in (794): the objective (CRC-32 of its lowercase id).
    Objective(u32),
    /// A topic pick (3158) or the topics a talk finished (5397): the topic (CRC-32 of its
    /// lowercase `ConversationTopicID`).
    Topic(u32),
    /// A salvage (1733): the item's bag slot and instance and how many.
    Salvage {
        /// The bag slot.
        bag_slot: u32,
        /// The item instance id.
        instance: [u8; RAW_ID_LEN],
        /// How many of the stack.
        quantity: u32,
    },
}

/// The bot's choices for one play of a recipe ([`crate::body::Body::play`]): the object its
/// interaction frames name, its value of each [`Need::Own`] message by type, and the types it
/// leaves out (a talk that only hands in sends no accept).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// The object the interaction frames name (mask bit 8).
    pub interaction: Option<Bit8>,
    /// The bot's value of each message type.
    pub fills: Vec<(u64, Fill)>,
    /// The message types that do not go out.
    pub left_out: Vec<u64>,
}

impl Choices {
    /// The bot's value for a message of type `type_index`.
    pub fn fill(&self, type_index: u64) -> Option<&Fill> {
        self.fills
            .iter()
            .find(|(filled, _)| *filled == type_index)
            .map(|(_, fill)| fill)
    }

    /// Whether a message of type `type_index` goes out.
    pub fn sends(&self, type_index: u64) -> bool {
        !self.left_out.contains(&type_index)
    }
}

impl Fill {
    /// The body `body` of message `type_index` with this value in its field.
    fn apply(&self, type_index: u64, body: &[u8]) -> Result<Vec<u8>, SendError> {
        let refused = || SendError::Fill { type_index };
        let failed = |error: nw_messages::MessageError| SendError::Rewrite(error.to_string());
        if let Some(call) = PointsClientMsg::decode(type_index, body) {
            let filled = match (self, call.map_err(failed)?) {
                (
                    Self::Point { pool, point },
                    PointsClientMsg::AssignPoolPoints { header, points, .. },
                ) => PointsClientMsg::AssignPoolPoints {
                    header,
                    pool: *pool,
                    point: *point,
                    points,
                },
                (
                    Self::Mapped {
                        table,
                        slot,
                        ability,
                    },
                    PointsClientMsg::ChangeMappedAbility { header, .. },
                ) => PointsClientMsg::ChangeMappedAbility {
                    header,
                    table: *table,
                    slot: *slot,
                    ability: *ability,
                },
                (
                    Self::Attributes { attributes, points },
                    PointsClientMsg::SpendAttributePoints { header, .. },
                ) => PointsClientMsg::SpendAttributePoints {
                    header,
                    attributes: attributes.clone(),
                    points: points.clone(),
                },
                _ => return Err(refused()),
            };
            return Ok(filled.encode());
        }
        if let Some(call) = ArenaClientMsg::decode(type_index, body) {
            let (Self::GameMode(game_mode), ArenaClientMsg::RequestRemoteInteract { header, .. }) =
                (self, call.map_err(failed)?)
            else {
                return Err(refused());
            };
            let filled = ArenaClientMsg::RequestRemoteInteract {
                header,
                game_mode: *game_mode,
            };
            return Ok(filled.encode());
        }
        if let Some(call) = ConversationClientMsg::decode(type_index, body) {
            let filled = match (self, call.map_err(failed)?) {
                (Self::Topic(topic), ConversationClientMsg::RequestTopic { header, .. }) => {
                    ConversationClientMsg::RequestTopic {
                        header,
                        topic: *topic,
                    }
                }
                (Self::Topic(topic), ConversationClientMsg::FinishedTopics { header, .. }) => {
                    ConversationClientMsg::FinishedTopics {
                        header,
                        topics: vec![*topic],
                    }
                }
                _ => return Err(refused()),
            };
            return Ok(filled.encode());
        }
        if Need::of(type_index) == Some(Need::Own)
            && let Some(call) = ClientFacetMsg::decode(type_index, body)
        {
            let filled = match (self, call.map_err(failed)?) {
                (
                    Self::Equip {
                        bag_slot,
                        equip_slot,
                        instance,
                    },
                    ClientFacetMsg::EquipItem {
                        header,
                        quantity,
                        flag,
                        ..
                    },
                ) => ClientFacetMsg::EquipItem {
                    header,
                    bag_slot: *bag_slot,
                    equip_slot: *equip_slot,
                    quantity,
                    instance: *instance,
                    flag,
                },
                (Self::Storage(storage), ClientFacetMsg::SetReplicateStorage { header, .. }) => {
                    ClientFacetMsg::SetReplicateStorage {
                        header,
                        storage: *storage,
                    }
                }
                (
                    Self::InteractionEnd {
                        target,
                        target_entity,
                        interaction,
                    },
                    ClientFacetMsg::CancelInteraction { header, .. },
                ) => ClientFacetMsg::CancelInteraction {
                    header,
                    target: *target,
                    target_entity: *target_entity,
                    interaction: *interaction,
                },
                (Self::Objective(objective), ClientFacetMsg::AcceptObjective { header, .. }) => {
                    ClientFacetMsg::AcceptObjective {
                        header,
                        objective: *objective,
                    }
                }
                (Self::Objective(objective), ClientFacetMsg::CompleteObjective { header, .. }) => {
                    ClientFacetMsg::CompleteObjective {
                        header,
                        objective: *objective,
                    }
                }
                (
                    Self::Salvage {
                        bag_slot,
                        instance,
                        quantity,
                    },
                    ClientFacetMsg::InitiateSalvage {
                        header,
                        first,
                        unknown,
                        ..
                    },
                ) => ClientFacetMsg::InitiateSalvage {
                    header,
                    first,
                    bag_slot: *bag_slot,
                    instance: *instance,
                    unknown,
                    quantity: *quantity,
                },
                _ => return Err(refused()),
            };
            return filled.encode().map_err(failed);
        }
        if let Some(call) = InviteCall::decode(type_index, body) {
            let (
                Self::Character(character),
                InviteCall::Send {
                    header,
                    activity,
                    forward,
                    ..
                },
            ) = (self, call.map_err(failed)?)
            else {
                return Err(refused());
            };
            let filled = InviteCall::Send {
                header,
                activity,
                forward,
                target: character.clone().into_bytes(),
            };
            return filled.encode().map_err(failed);
        }
        let (header, call) = SocialCall::decode(type_index, body)
            .ok_or_else(refused)?
            .map_err(failed)?;
        let filled = match (self, call) {
            (
                Self::Character(character),
                SocialCall::Group(GroupCall::Invite { extra, flag, .. }),
            ) => GroupCall::Invite {
                character: character.clone(),
                extra,
                flag,
            },
            (Self::GroupInvite(invite), SocialCall::Group(GroupCall::Reply { answer, .. })) => {
                GroupCall::Reply {
                    invite: *invite,
                    answer,
                }
            }
            _ => return Err(refused()),
        };
        SocialCall::Group(filled).encode(header).map_err(failed)
    }
}

impl Prepared {
    /// This message with the bot's values of `known` in its field; `None` while the bot does
    /// not know what it [`Need`]s.
    pub fn filled(&self, known: &Known) -> Option<Self> {
        let fill = match self.need {
            None => None,
            Some(Need::PartnerCharacter) => Some(Fill::Character(known.partner_character.clone()?)),
            Some(Need::GroupInvite) => Some(Fill::GroupInvite(known.group_invite?)),
            Some(Need::GenericInvite) => known.generic_invite.then_some(None)?,
            Some(Need::Own) => return None,
        };
        Some(Self {
            fill,
            ..self.clone()
        })
    }

    /// This message with the bot's own value `fill` in its field ([`Need::Own`]).
    #[must_use]
    pub fn with_fill(&self, fill: Fill) -> Self {
        Self {
            fill: Some(fill),
            ..self.clone()
        }
    }

    /// Sends the message as `own_entity` on `client`.
    ///
    /// # Errors
    ///
    /// Returns [`SendError`] when the rewrite or the send fails, or the message names the
    /// other player and was not [`Prepared::filled`].
    pub fn send(&self, client: &mut RepClient, own_entity: u64) -> Result<(), SendError> {
        let payload = rewrite_own_entity(
            &self.payload,
            Identity {
                from: self.retail_entity,
                to: own_entity,
            },
        )
        .map_err(|error| SendError::Rewrite(error.to_string()))?;
        let fill = match (&self.fill, self.need) {
            (None, None | Some(Need::GenericInvite)) => {
                return Ok(client.send_raw(self.channel, self.reliable, &payload)?);
            }
            (Some(fill), _) => fill,
            (None, Some(need)) => return Err(SendError::Unfilled(need)),
        };
        let (type_index, body) =
            client_message(&payload).map_err(|error| SendError::Rewrite(error.to_string()))?;
        let body = fill.apply(type_index, &body)?;
        Ok(client.send_message(self.channel, self.reliable, type_index, body)?)
    }
}

/// A message that cannot go out.
#[derive(Debug, Error)]
pub enum SendError {
    /// The rewrite failed.
    #[error("rewrite: {0}")]
    Rewrite(String),
    /// The message names the other player and the bot has no value for it.
    #[error("message needs {0:?}")]
    Unfilled(Need),
    /// The value does not fit the message's field.
    #[error("message {type_index} has no field for the value")]
    Fill {
        /// The message type.
        type_index: u64,
    },
    /// The client side failed.
    #[error(transparent)]
    Rep(#[from] RepError),
}

/// How the fields of the retail message `send` are known; `None` when a field is Unknown.
pub fn fields_known(send: &ClientSend) -> Option<FieldsKnown> {
    if class_of(send.type_index) == Some(MessageClass::Recorded) {
        return Some(FieldsKnown::Recorded);
    }
    let (type_index, body) = (send.type_index, send.body.as_slice());
    let readers: [&dyn Fn() -> Option<Vec<u8>>; 12] = [
        &|| {
            Some(
                ConversationClientMsg::decode(type_index, body)?
                    .ok()?
                    .encode(),
            )
        },
        &|| Some(ArenaClientMsg::decode(type_index, body)?.ok()?.encode()),
        &|| Some(PointsClientMsg::decode(type_index, body)?.ok()?.encode()),
        &|| InviteCall::decode(type_index, body)?.ok()?.encode().ok(),
        &|| {
            let (header, call) = SocialCall::decode(type_index, body)?.ok()?;
            call.encode(header).ok()
        },
        &|| {
            ClientFacetMsg::decode(type_index, body)?
                .ok()?
                .encode()
                .ok()
        },
        &|| Some(ClientOptionMsg::decode(type_index, body)?.ok()?.encode()),
        &|| Some(TravelClientMsg::decode(type_index, body)?.ok()?.encode()),
        &|| {
            WarSignupClientMsg::decode(type_index, body)?
                .ok()?
                .encode()
                .ok()
        },
        &|| Some(MountClientMsg::decode(type_index, body)?.ok()?.encode()),
        &|| {
            GameModeClientMsg::decode(type_index, body)?
                .ok()?
                .encode()
                .ok()
        },
        &|| {
            (type_index == RequestRespawnMsg::TYPE_INDEX)
                .then(|| RequestRespawnMsg::decode(body).ok()?.encode().ok())
                .flatten()
        },
    ];
    readers
        .iter()
        .find_map(|read| read())
        .is_some_and(|written| written == body)
        .then_some(FieldsKnown::Decoded)
}

/// The key of a recipe send: the ledger, the record and the type.
pub type SendKey = (String, u32, u64);

/// The prepared sends of the built recipes, by [`SendKey`].
#[derive(Debug, Clone, Default)]
pub struct PreparedSends {
    by_key: HashMap<SendKey, Prepared>,
}

impl PreparedSends {
    /// The send of `recipe`'s ledger at `record` of `type_index`.
    pub fn get(&self, recipe: &Recipe, record: u32, type_index: u64) -> Option<&Prepared> {
        self.by_key
            .get(&(recipe.proof.ledger.clone(), record, type_index))
    }

    /// Whether the bot knows what every message of `recipe` [`Need`]s (`known`).
    pub fn ready(&self, recipe: &Recipe, known: &Known) -> bool {
        recipe.sends().into_iter().all(|(type_index, record, _)| {
            self.get(recipe, record, type_index)
                .is_some_and(|prepared| prepared.filled(known).is_some())
        })
    }

    /// Whether a message of `recipe` [`Need`]s `need`.
    pub fn needs(&self, recipe: &Recipe, need: Need) -> bool {
        recipe.sends().into_iter().any(|(type_index, record, _)| {
            self.get(recipe, record, type_index)
                .is_some_and(|prepared| prepared.need == Some(need))
        })
    }

    /// Reads the retail message of every send of every built recipe of `recipes` from the
    /// captures folder `captures`.
    ///
    /// # Errors
    ///
    /// Returns the reason when a ledger does not read, a send's message is not in it, a field of
    /// one is Unknown ([`fields_known`]), or its own entity cannot be rewritten (an unknown target
    /// form): a bot would stop at that send.
    pub fn prepare(recipes: &[Recipe], captures: &Path) -> Result<Self, String> {
        let mut by_key = HashMap::new();
        let mut ledgers: HashMap<String, Vec<u8>> = HashMap::new();
        let mut connections: HashMap<(String, ConnectionId), (Vec<ClientSend>, u64)> =
            HashMap::new();
        for recipe in recipes
            .iter()
            .filter(|recipe| recipe.status == RecipeStatus::Built)
        {
            let sends = recipe.sends();
            if sends.is_empty() {
                continue;
            }
            let ledger = recipe.proof.ledger.clone();
            if !ledgers.contains_key(&ledger) {
                let path = captures.join(&ledger);
                let bytes =
                    std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
                ledgers.insert(ledger.clone(), bytes);
            }
            let id = recipe
                .proof
                .connection_id()
                .map_err(|error| error.to_string())?;
            let key = (ledger.clone(), id);
            if !connections.contains_key(&key) {
                let messages = connection_messages(&ledgers[&ledger], id)
                    .map_err(|error| format!("{ledger}: {error}"))?
                    .messages;
                let entity = own_entity(&messages).map_err(|error| format!("{ledger}: {error}"))?;
                connections.insert(key.clone(), (client_sends(&messages), entity));
            }
            let (client, retail_entity) = &connections[&key];
            for (type_index, record, _) in sends {
                let send = client
                    .iter()
                    .find(|send| send.record == record && send.type_index == type_index)
                    .ok_or_else(|| {
                        format!(
                            "recipe {}: no message {type_index} at record {record}",
                            recipe.name
                        )
                    })?;
                let known = fields_known(send).ok_or_else(|| {
                    format!(
                        "recipe {}: message {type_index} at record {record} has Unknown fields",
                        recipe.name
                    )
                })?;
                rewrite_own_entity(
                    &send.payload,
                    Identity {
                        from: *retail_entity,
                        to: *retail_entity,
                    },
                )
                .map_err(|error| {
                    format!(
                        "recipe {}: message {type_index} at record {record}: {error}",
                        recipe.name
                    )
                })?;
                by_key.insert(
                    (ledger.clone(), record, type_index),
                    Prepared {
                        payload: send.payload.clone(),
                        channel: send.channel,
                        reliable: send.reliable,
                        retail_entity: *retail_entity,
                        known,
                        need: Need::of(type_index),
                        fill: None,
                    },
                );
            }
        }
        Ok(Self { by_key })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_messages::FacetHeader;
    use nw_messages::facet::component;
    use nw_messages::social::SocialFacet;

    const PARTNER: &str = "0a1b2c3d-0000-4000-8000-000000000001";
    const INVITE: [u8; RAW_ID_LEN] = [9; RAW_ID_LEN];

    fn prepared_of(type_index: u64) -> Prepared {
        Prepared {
            payload: Vec::new(),
            channel: 0,
            reliable: true,
            retail_entity: 0,
            known: FieldsKnown::Decoded,
            need: Need::of(type_index),
            fill: None,
        }
    }

    fn send_of(type_index: u64, body: Vec<u8>) -> ClientSend {
        ClientSend {
            record: 1,
            time_ms: 0,
            channel: 0,
            reliable: true,
            type_index,
            body,
            payload: Vec::new(),
        }
    }

    #[test]
    fn a_call_that_reads_and_writes_back_is_known_and_a_strange_type_is_not() {
        let call = ClientFacetMsg::TimeSyncRequest {
            header: FacetHeader::of(component::TIME, 7),
        };
        let body = call.encode().expect("encodes");
        assert_eq!(
            fields_known(&send_of(call.type_index(), body)),
            Some(FieldsKnown::Decoded)
        );
        assert_eq!(
            fields_known(&send_of(u64::from(u32::MAX), vec![1, 2, 3])),
            None
        );
    }

    #[test]
    fn a_respawn_request_that_writes_back_is_known_and_a_cut_one_is_not() {
        let request = RequestRespawnMsg {
            payload: b"[7]0".to_vec(),
            ..RequestRespawnMsg::default()
        };
        let body = request.encode().expect("encodes");
        let cut = body[..body.len() - 1].to_vec();
        assert_eq!(
            fields_known(&send_of(RequestRespawnMsg::TYPE_INDEX, body)),
            Some(FieldsKnown::Decoded)
        );
        assert_eq!(
            fields_known(&send_of(RequestRespawnMsg::TYPE_INDEX, cut)),
            None
        );
    }

    #[test]
    fn a_message_that_names_the_other_player_waits_for_what_the_bot_knows() {
        let known = Known {
            partner_character: Some(PARTNER.to_owned()),
            group_invite: Some(INVITE),
            generic_invite: true,
        };
        for type_index in [
            SEND_NEW_INVITE_TYPE_INDEX,
            GROUP_INVITE_TYPE_INDEX,
            GROUP_REPLY_TYPE_INDEX,
            DUEL_REPLY_TYPE_INDEX,
        ] {
            let prepared = prepared_of(type_index);
            assert!(prepared.need.is_some(), "{type_index}");
            assert_eq!(prepared.filled(&Known::default()), None, "{type_index}");
            assert!(prepared.filled(&known).is_some(), "{type_index}");
        }
        assert_eq!(Need::of(RequestRespawnMsg::TYPE_INDEX), None);
        let respawn = prepared_of(RequestRespawnMsg::TYPE_INDEX);
        assert_eq!(respawn.filled(&Known::default()), Some(respawn));
    }

    #[test]
    fn an_own_choice_goes_out_only_with_the_bot_value_and_keeps_the_retail_header() {
        const RETAIL_HEADER: FacetHeader = FacetHeader {
            target: 12_344_522_775_171_595_500,
            entity: 16_379_051_929_854_637_260,
        };
        const POOL: u32 = 477_741_255;
        const POINT: u32 = 504_452_061;
        for type_index in [
            EQUIP_ITEM_TYPE_INDEX,
            ASSIGN_POOL_POINTS_TYPE_INDEX,
            CHANGE_MAPPED_ABILITY_TYPE_INDEX,
            SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
        ] {
            assert_eq!(Need::of(type_index), Some(Need::Own));
            assert_eq!(prepared_of(type_index).filled(&Known::default()), None);
        }
        let retail_point = PointsClientMsg::AssignPoolPoints {
            header: RETAIL_HEADER,
            pool: 1,
            point: 2,
            points: 1,
        };
        let filled = Fill::Point {
            pool: POOL,
            point: POINT,
        }
        .apply(ASSIGN_POOL_POINTS_TYPE_INDEX, &retail_point.encode())
        .expect("fills");
        let expected = PointsClientMsg::AssignPoolPoints {
            header: RETAIL_HEADER,
            pool: POOL,
            point: POINT,
            points: 1,
        };
        assert_eq!(filled, expected.encode());
        let retail_spend = PointsClientMsg::SpendAttributePoints {
            header: RETAIL_HEADER,
            attributes: vec![0, 3],
            points: vec![3, 6],
        };
        let filled = Fill::Attributes {
            attributes: vec![2],
            points: vec![9],
        }
        .apply(SPEND_ATTRIBUTE_POINTS_TYPE_INDEX, &retail_spend.encode())
        .expect("fills");
        let expected = PointsClientMsg::SpendAttributePoints {
            header: RETAIL_HEADER,
            attributes: vec![2],
            points: vec![9],
        };
        assert_eq!(filled, expected.encode());
        let retail_equip = ClientFacetMsg::EquipItem {
            header: RETAIL_HEADER,
            bag_slot: 169,
            equip_slot: 25,
            quantity: 1,
            instance: [1; RAW_ID_LEN],
            flag: 0,
        };
        let filled = Fill::Equip {
            bag_slot: 3,
            equip_slot: 0,
            instance: INVITE,
        }
        .apply(
            EQUIP_ITEM_TYPE_INDEX,
            &retail_equip.encode().expect("encodes"),
        )
        .expect("fills");
        let expected = ClientFacetMsg::EquipItem {
            header: RETAIL_HEADER,
            bag_slot: 3,
            equip_slot: 0,
            quantity: 1,
            instance: INVITE,
            flag: 0,
        };
        assert_eq!(filled, expected.encode().expect("encodes"));
        assert!(matches!(
            Fill::Point { pool: 1, point: 2 }
                .apply(SPEND_ATTRIBUTE_POINTS_TYPE_INDEX, &retail_spend.encode()),
            Err(SendError::Fill { .. })
        ));
    }

    #[test]
    fn a_fill_puts_the_bot_value_in_the_field_and_keeps_the_rest() {
        let header = SocialFacet::Groups.header(5);
        let retail_invite = SocialCall::Group(GroupCall::Invite {
            character: "retail".to_owned(),
            extra: [0; RAW_ID_LEN],
            flag: 0,
        });
        let body = retail_invite.encode(header).expect("encodes");
        let filled = Fill::Character(PARTNER.to_owned())
            .apply(GROUP_INVITE_TYPE_INDEX, &body)
            .expect("fills");
        let expected = SocialCall::Group(GroupCall::Invite {
            character: PARTNER.to_owned(),
            extra: [0; RAW_ID_LEN],
            flag: 0,
        });
        assert_eq!(filled, expected.encode(header).expect("encodes"));
        let accept = SocialCall::Group(GroupCall::Reply {
            invite: [1; RAW_ID_LEN],
            answer: 1,
        });
        let filled = Fill::GroupInvite(INVITE)
            .apply(
                GROUP_REPLY_TYPE_INDEX,
                &accept.encode(header).expect("encodes"),
            )
            .expect("fills");
        let expected = SocialCall::Group(GroupCall::Reply {
            invite: INVITE,
            answer: 1,
        });
        assert_eq!(filled, expected.encode(header).expect("encodes"));
        let challenge = InviteCall::Send {
            header: FacetHeader::of(component::TIME, 7),
            activity: 3,
            forward: 1,
            target: b"retail".to_vec(),
        };
        let filled = Fill::Character(PARTNER.to_owned())
            .apply(
                SEND_NEW_INVITE_TYPE_INDEX,
                &challenge.encode().expect("encodes"),
            )
            .expect("fills");
        let InviteCall::Send { target, .. } =
            InviteCall::decode(SEND_NEW_INVITE_TYPE_INDEX, &filled)
                .expect("an invite call")
                .expect("reads")
        else {
            panic!("a challenge");
        };
        assert_eq!(target, PARTNER.as_bytes());
        assert!(matches!(
            Fill::GroupInvite(INVITE).apply(
                SEND_NEW_INVITE_TYPE_INDEX,
                &challenge.encode().expect("encodes")
            ),
            Err(SendError::Fill { .. })
        ));
    }
}
