// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client messages of the recipes besides the input (plan hard rule 2: only retail
//! messages): each is the retail message of the recipe's proof, sent with the bot's own entity
//! and target (R1 of `nw_rep_client::rewrite`) and nothing else changed. A message is sent only
//! when every field of it is known: its type is one the rewrite sends as recorded
//! (`rewrite::RECORDED_TYPES`), or a reader of `nw-messages` (the facet and option calls, the
//! travel, war sign-up, mount and matchmaking calls, the respawn request) reads its body and
//! writes the same bytes back ([`FieldsKnown::Decoded`]). A send of another type keeps its recipe unknown.

use std::collections::HashMap;
use std::path::Path;

use nw_capture::{ConnectionId, connection_messages};
use nw_messages::game_mode::GameModeClientMsg;
use nw_messages::mount::MountClientMsg;
use nw_messages::travel::TravelClientMsg;
use nw_messages::war_signup::WarSignupClientMsg;
use nw_messages::{BodyCodec, ClientFacetMsg, ClientOptionMsg, RequestRespawnMsg};
use nw_rep_client::rep::{RepClient, RepError};
use nw_rep_client::rewrite::{Identity, MessageClass, class_of, own_entity, rewrite_own_entity};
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
}

impl Prepared {
    /// Sends the message as `own_entity` on `client`.
    ///
    /// # Errors
    ///
    /// Returns [`SendError`] when the rewrite or the send fails.
    pub fn send(&self, client: &mut RepClient, own_entity: u64) -> Result<(), SendError> {
        let payload = rewrite_own_entity(
            &self.payload,
            Identity {
                from: self.retail_entity,
                to: own_entity,
            },
        )
        .map_err(|error| SendError::Rewrite(error.to_string()))?;
        Ok(client.send_raw(self.channel, self.reliable, &payload)?)
    }
}

/// A message that cannot go out.
#[derive(Debug, Error)]
pub enum SendError {
    /// The rewrite failed.
    #[error("rewrite: {0}")]
    Rewrite(String),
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
    let readers: [&dyn Fn() -> Option<Vec<u8>>; 7] = [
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

    /// Reads the retail message of every send of every built recipe of `recipes` from the
    /// captures folder `captures`.
    ///
    /// # Errors
    ///
    /// Returns the reason when a ledger does not read, a send's message is not in it, or a
    /// field of one is Unknown ([`fields_known`]).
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
                by_key.insert(
                    (ledger.clone(), record, type_index),
                    Prepared {
                        payload: send.payload.clone(),
                        channel: send.channel,
                        reliable: send.reliable,
                        retail_entity: *retail_entity,
                        known,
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
}
