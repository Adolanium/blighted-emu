// SPDX-License-Identifier: AGPL-3.0-or-later
//! This sim's side of the world's social service (run 15 social study): what the service knows
//! of its players, the delivery of the service's messages to their clients, and the coin moves
//! of the company treasury.

use std::collections::HashMap;

use bevy_ecs::entity::Entity;
use nw_bus::{
    CoinReply, CoinTransfer, SocialDelivery, SocialFacetKind, SocialHeader, SocialPlayer,
};
use nw_messages::FacetHeader;
use nw_messages::appearance::PlayerIconData;
use nw_messages::social::guilds::GUILD_DATA_UPDATED_TYPE_INDEX;
use nw_messages::social::{SocialFacet, icon_bytes, push_envelope};
use uuid::Uuid;

use super::wallet::CoinReason;
use super::{Body, MESSAGE_CHANNEL, Outgoing, Player, SimWorld};

/// How long a done coin move is remembered: well past the social service's repeats of an
/// unanswered move (Inferred: its attempts times its coin timeout are seconds).
pub(super) const COIN_MOVE_MEMORY_MS: u64 = 600_000;

/// The component of a bus facet kind.
const fn facet_of(kind: SocialFacetKind) -> SocialFacet {
    match kind {
        SocialFacetKind::Chat => SocialFacet::Chat,
        SocialFacetKind::Social => SocialFacet::Social,
        SocialFacetKind::Groups => SocialFacet::Groups,
        SocialFacetKind::Guilds => SocialFacet::Guilds,
        SocialFacetKind::VoiceChat => SocialFacet::VoiceChat,
    }
}

impl SimWorld {
    /// What the social service knows of the player `entity`, as this sim `sim` has it.
    pub(super) fn social_player_of(
        &self,
        entity: Entity,
        sim: &nw_bus::BusId,
    ) -> Option<SocialPlayer> {
        let player = self.world.get::<Player>(entity)?;
        let at = self.world.get::<Body>(entity)?.motion.position();
        let icon = player
            .look
            .as_ref()
            .map_or_else(PlayerIconData::default, PlayerIconData::of);
        Some(SocialPlayer {
            character: player.character,
            name: player.name.clone(),
            level: self.content.progression.level_of(player.experience),
            icon: icon_bytes(&icon),
            pronoun: player.pronoun,
            sim: sim.clone(),
            level_name: self.settings.level.folder.to_owned(),
            territories: player.territories.clone(),
            faction: player.faction.faction,
            position: [at.x, at.y],
            instanced: self.settings.instance_role
                || self.settings.level.folder == nw_sim_core::TUTORIAL_FOLDER,
            steam_id: player.steam_id,
            layer: player.layer.home,
        })
    }

    /// The social view of the player of `connection` on sim `sim`.
    pub fn social_player(
        &self,
        connection: &nw_bus::ConnectionRef,
        sim: &nw_bus::BusId,
    ) -> Option<SocialPlayer> {
        self.social_player_of(*self.by_connection.get(connection)?, sim)
    }

    /// The social view of the player numbered `number` on sim `sim`, when it is here.
    pub fn social_player_of_number(
        &mut self,
        number: u64,
        sim: &nw_bus::BusId,
    ) -> Option<SocialPlayer> {
        let entity = self.player_by_number(number)?;
        self.social_player_of(entity, sim)
    }

    /// The social view of every player of this sim `sim`.
    pub fn social_players(&self, sim: &nw_bus::BusId) -> Vec<SocialPlayer> {
        self.by_connection
            .values()
            .filter_map(|entity| self.social_player_of(*entity, sim))
            .collect()
    }

    /// The messages of `deliveries` for the players of this sim, as outgoing envelopes. A
    /// recipient that is not here (it left or moved on) is skipped. A company data change
    /// (5429) on a recipient's own header goes to the players that see it too (Observed, 1,267
    /// retail ledgers: another player's 5429 in 45 ledgers, three at its world entry like the
    /// own three, for its company or another).
    pub fn social_outgoing(&mut self, deliveries: &[SocialDelivery]) -> Vec<Outgoing> {
        let here: HashMap<Uuid, (Entity, u64, nw_bus::ConnectionRef)> = self
            .by_connection
            .values()
            .filter_map(|entity| {
                let player = self.world.get::<Player>(*entity)?;
                Some((
                    player.character,
                    (*entity, player.number, player.connection.clone()),
                ))
            })
            .collect();
        let mut outgoing = Vec::new();
        for delivery in deliveries {
            for recipient in &delivery.recipients {
                let Some((entity, number, connection)) = here.get(recipient) else {
                    continue;
                };
                let header = match delivery.header {
                    SocialHeader::Echo { target, entity } => FacetHeader { target, entity },
                    SocialHeader::Facet(kind) => facet_of(kind).header(*number),
                };
                let envelope = match push_envelope(delivery.type_index, header, &delivery.args) {
                    Ok(envelope) => envelope,
                    Err(error) => {
                        tracing::warn!(type_index = delivery.type_index, %error, "social message not sent");
                        continue;
                    }
                };
                let seen = delivery.type_index == GUILD_DATA_UPDATED_TYPE_INDEX
                    && matches!(delivery.header, SocialHeader::Facet(_));
                let seers = if seen {
                    self.seers_of(*entity)
                } else {
                    Vec::new()
                };
                for connection in std::iter::once(connection.clone()).chain(seers) {
                    outgoing.push(Outgoing {
                        connection,
                        channel: MESSAGE_CHANNEL,
                        reliable: true,
                        envelopes: vec![envelope.clone()],
                    });
                }
            }
        }
        outgoing
    }

    /// Moves the coins of `transfer` (the company treasury) at sim ms `now_ms`: the player's
    /// coins change and its client gets them with the next own state. A move of an id done in
    /// the last [`COIN_MOVE_MEMORY_MS`] gets its first answer again and moves nothing.
    pub fn move_coins(&mut self, transfer: &CoinTransfer, now_ms: u64) -> CoinReply {
        self.coin_moves
            .retain(|_, (_, done_ms)| now_ms.saturating_sub(*done_ms) < COIN_MOVE_MEMORY_MS);
        if let Some((reply, _)) = self.coin_moves.get(&transfer.id) {
            return *reply;
        }
        let reply = self.apply_coin_move(transfer);
        if matches!(reply, CoinReply::Done { .. }) {
            self.coin_moves.insert(transfer.id, (reply, now_ms));
        }
        reply
    }

    fn apply_coin_move(&mut self, transfer: &CoinTransfer) -> CoinReply {
        let Some(entity) = self.by_connection.values().copied().find(|entity| {
            self.world
                .get::<Player>(*entity)
                .is_some_and(|player| player.character == transfer.character)
        }) else {
            return CoinReply::NotHere;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return CoinReply::NotHere;
        };
        match player.change_coins(transfer.change, CoinReason::Treasury) {
            Some(coins) => CoinReply::Done { coins },
            None => CoinReply::TooFew,
        }
    }
}

impl Player {
    /// Changes the player's coins by `change` (hundredths; below 0 takes them) and marks them
    /// for its client: the coins after the change, or `None` and no change when it holds fewer
    /// than the take. Coins never go below 0. The company treasury and a staff rollback move
    /// coins this way.
    pub(super) fn change_coins(&mut self, change: i64, reason: CoinReason) -> Option<u64> {
        let coins = if change < 0 {
            self.coins.checked_sub(change.unsigned_abs())?
        } else {
            self.coins.saturating_add(change.unsigned_abs())
        };
        self.set_coins(coins, reason);
        Some(coins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_bus::BusId;
    use nw_messages::social::chat::RECEIVE_CHAT_MESSAGE_TYPE_INDEX;
    use nw_reflect::Envelope;

    use crate::world::tests::{NOW, SERVER_TIME, admit_at, connection, world_with_spawns};

    /// The player's number.
    const PLAYER: u64 = 1;

    /// A world with one player; its character.
    fn admitted() -> (SimWorld, Uuid) {
        let mut world = world_with_spawns(Vec::new());
        let admit = admit_at(PLAYER, 0.0, true);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        (world, admit.character)
    }

    #[test]
    fn a_delivery_reaches_its_player_with_its_own_header() {
        let (mut world, character) = admitted();
        let sim = BusId::try_from("sim-1".to_owned()).expect("id");
        let player = world
            .social_player(&connection(PLAYER), &sim)
            .expect("a player");
        assert_eq!(player.character, character);
        assert_eq!(world.social_players(&sim).len(), 1);
        let delivery = SocialDelivery {
            recipients: vec![character, Uuid::from_u128(999)],
            header: SocialHeader::Facet(SocialFacetKind::Chat),
            type_index: RECEIVE_CHAT_MESSAGE_TYPE_INDEX,
            args: vec![7],
        };
        let outgoing = world.social_outgoing(&[delivery]);
        assert_eq!(outgoing.len(), 1, "the other recipient is not here");
        let envelope = Envelope::decode(&outgoing[0].envelopes[0]).expect("envelope");
        assert_eq!(envelope.type_index(), Some(RECEIVE_CHAT_MESSAGE_TYPE_INDEX));
        assert_eq!(envelope.body.last(), Some(&7));
    }

    /// Retail (1,267 ledgers): another player's 5429 in 45 ledgers, three at its world entry
    /// like its own three. A player that sees the receiver gets each of its company data
    /// changes with the receiver's header; ours sent them to the receiver alone. A chat line
    /// goes to its recipients alone.
    #[test]
    fn the_players_that_see_it_get_its_company_data_changes() {
        const SEER: u64 = PLAYER + 1;
        let (mut world, character) = admitted();
        world
            .admit(&admit_at(SEER, 1.0, true), NOW, SERVER_TIME)
            .expect("seer");
        let to_seer = |world: &mut SimWorld, type_index: u64| {
            let delivery = SocialDelivery {
                recipients: vec![character],
                header: SocialHeader::Facet(SocialFacetKind::Guilds),
                type_index,
                args: vec![7],
            };
            world
                .social_outgoing(&[delivery])
                .into_iter()
                .filter(|out| out.connection == connection(SEER))
                .map(|out| {
                    let envelope = Envelope::decode(&out.envelopes[0]).expect("envelope");
                    (envelope.type_index(), envelope.body[..16].to_vec())
                })
                .collect::<Vec<_>>()
        };
        let header = facet_of(SocialFacetKind::Guilds).header(PLAYER);
        let mut own = header.target.to_be_bytes().to_vec();
        own.extend(header.entity.to_be_bytes());
        assert_eq!(
            to_seer(&mut world, GUILD_DATA_UPDATED_TYPE_INDEX),
            [(Some(GUILD_DATA_UPDATED_TYPE_INDEX), own)]
        );
        assert!(to_seer(&mut world, RECEIVE_CHAT_MESSAGE_TYPE_INDEX).is_empty());
    }

    /// Live 2026-12-08: the 405 after a recall listed the channels of the place before it (the
    /// service had the place of the last save round), the joins near the new place were
    /// refused, and the client showed its voice channel failure. A move by the server (a
    /// recall, a teleport) tells the service the new place in the same batch.
    #[test]
    fn a_move_by_the_server_tells_the_social_service_the_new_place_at_once() {
        const RECALL_TO: nw_sim_core::Position = nw_sim_core::Position {
            x: 7_380.902,
            y: 3_731.0,
            z: 112.669,
        };
        let (mut world, character) = admitted();
        world.take_social_inputs();
        let entity = world.player_by_number(PLAYER).expect("player");
        world.place_player(entity, RECALL_TO, None, super::super::Placement::Drop, NOW);
        let places: Vec<[f32; 2]> = world
            .take_social_inputs()
            .into_iter()
            .filter_map(|input| match input {
                nw_bus::SocialInput::Updated(player) if player.character == character => {
                    Some(player.position)
                }
                _ => None,
            })
            .collect();
        assert_eq!(places, vec![[RECALL_TO.x, RECALL_TO.y]]);
    }

    fn transfer(id: u128, character: Uuid, change: i64) -> CoinTransfer {
        CoinTransfer {
            id: Uuid::from_u128(id),
            character,
            change,
        }
    }

    #[test]
    fn coins_move_and_never_below_zero() {
        let (mut world, character) = admitted();
        let before = match world.move_coins(&transfer(1, character, 0), NOW) {
            CoinReply::Done { coins } => coins,
            other => panic!("done: {other:?}"),
        };
        assert_eq!(
            world.move_coins(&transfer(2, character, 500), NOW),
            CoinReply::Done {
                coins: before + 500
            }
        );
        assert_eq!(
            world.move_coins(
                &transfer(3, character, -i64::try_from(before + 501).expect("small")),
                NOW
            ),
            CoinReply::TooFew
        );
        assert_eq!(
            world.move_coins(&transfer(4, Uuid::from_u128(999), 1), NOW),
            CoinReply::NotHere
        );
    }

    #[test]
    fn a_repeated_move_is_answered_again_and_moves_once() {
        let (mut world, character) = admitted();
        let first = world.move_coins(&transfer(1, character, 500), NOW);
        assert_eq!(
            world.move_coins(&transfer(1, character, 500), NOW + 1),
            first
        );
        assert_eq!(
            world.move_coins(&transfer(2, character, 0), NOW + 1),
            first,
            "the coins moved once"
        );
        let later = NOW + COIN_MOVE_MEMORY_MS;
        assert_ne!(
            world.move_coins(&transfer(1, character, 500), later),
            first,
            "a forgotten id is a new move"
        );
    }
}
