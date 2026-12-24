// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's move to another layer by hand: the chat line `!layer` names the layers of the
//! world, `!layer 2` moves the player to the same place of layer 2. Every player may type it
//! (the GM commands of [`super::gm_chat`] need the rank).
//!
//! The move is the way into an instance: the loading screen, the empty phasing, then the handoff
//! with a level change ([`super::instances::Transfer`]), so the character goes with all it has
//! and keeps its group, company and chats. It is refused in a fight, while dead, in an instance
//! or the tutorial, during another move, before the wait after the last move is over
//! ([`nw_bus::CellTable::switch_wait_ms`]) and when the layer takes no players at the place. A
//! game master does not wait and goes to a closed place too: staff must reach every player.

use bevy_ecs::entity::Entity;
use nw_bus::{AdminReply, CellTable, HandoffOffer, LayerId, LayerTable, Point};
use nw_common::time::unix_ms;
use nw_sim_core::Position;

use super::instances::{Destination, Transfer};
use super::{Body, Departure, Outgoing, Player, SimWorld, Vitals, WorldError, send_now, travel};

/// The chat command.
const COMMAND: &str = "!layer";
const USAGE: &str = "!layer shows the layers; !layer <number> moves you to that layer.";
const MS_PER_SECOND: u64 = 1_000;

/// What a chat line with [`COMMAND`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LayerCommand {
    /// The list of the layers.
    List,
    /// The move to a layer.
    MoveTo(LayerId),
    /// Neither: the player gets the usage.
    Unclear,
}

/// Why a player does not move to another layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum LayerRefusal {
    /// The sim runs an instance or the tutorial.
    #[error("You cannot change the layer here. Go back to the open world first.")]
    NotHere,
    /// It is on the layer already.
    #[error("You are on layer {0} already.")]
    Same(LayerId),
    /// No live layer has the number.
    #[error("There is no layer {0}.")]
    Unknown(LayerId),
    /// The player is dead.
    #[error("You cannot change the layer while you are dead.")]
    Dead,
    /// The player fights.
    #[error("You cannot change the layer in a fight.")]
    Fight,
    /// The player enters the world, or is on its way to another place.
    #[error("You cannot change the layer while you travel.")]
    Moving,
    /// The last move was too short ago.
    #[error("You can change the layer again in {0} seconds.")]
    Wait(u64),
    /// The layer takes no players at the place.
    #[error("Layer {0} is full here. Try another layer or try again later.")]
    Full(LayerId),
}

/// The layer command of the chat line `line`; `None` for any other line.
pub(super) fn read(line: &str) -> Option<LayerCommand> {
    let mut words = line.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case(COMMAND) {
        return None;
    }
    let number = words.next();
    if words.next().is_some() {
        return Some(LayerCommand::Unclear);
    }
    Some(match number {
        None => LayerCommand::List,
        Some(number) => number
            .parse::<u16>()
            .ok()
            .and_then(|number| LayerId::try_from(number).ok())
            .map_or(LayerCommand::Unclear, LayerCommand::MoveTo),
    })
}

/// The line of `layer` in the list for a player at `position`.
fn layer_line(table: &CellTable, layer: &LayerTable, position: Point) -> String {
    let state = if table.is_open_at(layer.layer, position) {
        "open"
    } else {
        "full"
    };
    let players = match layer.players {
        1 => "1 player".to_owned(),
        players => format!("{players} players"),
    };
    format!("Layer {}: {players}, {state}.", layer.layer)
}

impl SimWorld {
    /// Runs the layer command `command` of player `entity` at `now_ms`; returns the lines for
    /// the player. A move that starts needs none: the loading screen shows it.
    pub(super) fn layer_command(&mut self, entity: Entity, command: LayerCommand) -> Vec<String> {
        match command {
            LayerCommand::Unclear => vec![USAGE.to_owned()],
            LayerCommand::List => self.layer_lines(entity),
            LayerCommand::MoveTo(layer) => match self.change_layer(entity, layer) {
                Ok(()) => Vec::new(),
                Err(refusal) => vec![refusal.to_string()],
            },
        }
    }

    fn layer_lines(&self, entity: Entity) -> Vec<String> {
        let (Some(player), Some(body), Some(table)) = (
            self.world.get::<Player>(entity),
            self.world.get::<Body>(entity),
            self.applied_table.as_deref(),
        ) else {
            return Vec::new();
        };
        let position = Point::from(body.motion.position());
        std::iter::once(format!("You are on layer {}.", player.layer.home))
            .chain(
                table
                    .layers
                    .iter()
                    .map(|layer| layer_line(table, layer, position)),
            )
            .collect()
    }

    /// Whether player `entity` may move to `position` on layer `to` now; the wait and the closed
    /// places are for players only, not for a move `by_staff`.
    fn may_change_layer(
        &self,
        entity: Entity,
        to: LayerId,
        position: Position,
        by_staff: bool,
    ) -> Result<(), LayerRefusal> {
        let (Some(player), Some(vitals), Some(table), Some(own)) = (
            self.world.get::<Player>(entity),
            self.world.get::<Vitals>(entity),
            self.applied_table.as_deref(),
            self.settings.layer,
        ) else {
            return Err(LayerRefusal::NotHere);
        };
        if to == own {
            return Err(LayerRefusal::Same(to));
        }
        if table.layer(to).is_none() {
            return Err(LayerRefusal::Unknown(to));
        }
        if vitals.health.is_dead() {
            return Err(LayerRefusal::Dead);
        }
        // a key arena's fighter is out of combat between two waves
        if player.combat.in_combat() || player.arena.fights() {
            return Err(LayerRefusal::Fight);
        }
        let travels = player.frozen
            || !vitals.spawned
            || player.arena.moving_on()
            || player.travel.unstuck_due()
            || travel::moved_by_server(player);
        if travels {
            return Err(LayerRefusal::Moving);
        }
        if by_staff {
            return Ok(());
        }
        let ready_ms = match player.layer.moved_at_ms {
            0 => 0,
            moved_ms => moved_ms.saturating_add(table.switch_wait_ms),
        };
        let left_ms = ready_ms.saturating_sub(unix_ms());
        if left_ms > 0 {
            return Err(LayerRefusal::Wait(left_ms.div_ceil(MS_PER_SECOND)));
        }
        if !table.is_open_at(to, Point::from(position)) {
            return Err(LayerRefusal::Full(to));
        }
        Ok(())
    }

    /// Moves the player `number` to `at` on layer `to` for a game master ([`AdminAction::TeleportPlayer`]).
    pub(super) fn send_to_layer(&mut self, number: u64, to: LayerId, at: Point) -> AdminReply {
        let Some(entity) = self.player_by_number(number) else {
            return AdminReply::NotMine;
        };
        match self.start_layer_move(entity, to, Position::from(at), true) {
            Ok(()) => AdminReply::Done,
            Err(refusal) => AdminReply::Failed {
                reason: refusal.to_string(),
            },
        }
    }

    /// Starts the move of player `entity` to its own place on layer `to`.
    fn change_layer(&mut self, entity: Entity, to: LayerId) -> Result<(), LayerRefusal> {
        let (Some(player), Some(body)) = (
            self.world.get::<Player>(entity),
            self.world.get::<Body>(entity),
        ) else {
            return Err(LayerRefusal::NotHere);
        };
        let (position, by_staff) = (body.motion.position(), player.game_master);
        self.start_layer_move(entity, to, position, by_staff)
    }

    /// Starts the move of player `entity` to `position` on layer `to`: the loading screen now,
    /// the handoff after its empty phasing ([`SimWorld::instance_transfers`]).
    fn start_layer_move(
        &mut self,
        entity: Entity,
        to: LayerId,
        position: Position,
        by_staff: bool,
    ) -> Result<(), LayerRefusal> {
        self.may_change_layer(entity, to, position, by_staff)?;
        let mut player = self
            .world
            .get_mut::<Player>(entity)
            .ok_or(LayerRefusal::NotHere)?;
        tracing::info!(
            character = %player.character,
            from = %player.layer.home,
            %to,
            "a player moves to another layer"
        );
        player.arena.transfer = Some(Transfer {
            to: Destination::Layer(to),
            position,
            phasing_left_ms: None,
        });
        let loading = player.flow.leave();
        let connection = player.connection.clone();
        send_now(&mut self.combat_messages, &connection, &loading);
        Ok(())
    }

    /// Brings the player of `offer`, which is on this sim, in again by its own handoff offer: the
    /// layer it moved to did not take it, and its place is here. Returns the level change for its
    /// client.
    ///
    /// # Errors
    ///
    /// Returns [`NotTakenBack`] when the world refuses it: it is out of the world then.
    pub fn take_back(
        &mut self,
        offer: &HandoffOffer,
        now_ms: u64,
        server_time: u64,
    ) -> Result<Option<Outgoing>, NotTakenBack> {
        let entity = self.by_connection.get(&offer.connection).copied();
        let departure = entity.and_then(|entity| self.departure(entity));
        if let Some(entity) = entity {
            self.remove_player(&offer.connection, entity);
        }
        self.take(offer, now_ms, server_time)
            .map_err(|error| NotTakenBack {
                error,
                departure: departure.map(Box::new),
            })
    }
}

/// A player that this sim did not take back ([`SimWorld::take_back`]).
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct NotTakenBack {
    /// Why.
    error: WorldError,
    /// What to save of it.
    pub departure: Option<Box<Departure>>,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::world::tests::{
        NOW, SKINNING_KNIFE, beach_world, connection, join, settings, slot, table, tick,
        world_with_spawns_in,
    };
    use crate::world::{PHASING_BEFORE_HANDOFF_MS, WorldSettings};
    use nw_bus::EntersFrom;

    const X: f32 = 500.0;
    const WAIT_MS: u64 = 600_000;
    const PLAYER: u64 = 1;

    fn layer(number: u16) -> LayerId {
        LayerId::try_from(number).expect("a layer")
    }

    /// `sim-a` on layer 1 and `sim-b` on layer 2 run the whole map.
    fn two_layers() -> CellTable {
        let mut table = table(&["sim-a"]);
        table.sims.push(slot("sim-b"));
        let owners = vec![Some(1); table.layers[0].owners.len()];
        table.layers.push(LayerTable {
            layer: layer(2),
            owners,
            players: 12,
            ..table.layers[0].clone()
        });
        table.switch_wait_ms = WAIT_MS;
        table
    }

    fn world() -> (SimWorld, Entity) {
        let mut world = world_with_spawns_in(settings(10, 10), Vec::new());
        world.set_table(&two_layers()).expect("table");
        join(&mut world, PLAYER, X);
        let entity = world.player_by_number(PLAYER).expect("player");
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .spawned = true;
        (world, entity)
    }

    #[test]
    fn the_command_reads() {
        assert_eq!(read("hello !layer 2"), None);
        assert_eq!(read("!layers"), None);
        assert_eq!(read(" !layer "), Some(LayerCommand::List));
        assert_eq!(read("!Layer 2"), Some(LayerCommand::MoveTo(layer(2))));
        for unclear in ["!layer 0", "!layer two", "!layer 2 3"] {
            assert_eq!(read(unclear), Some(LayerCommand::Unclear), "{unclear}");
        }
    }

    #[test]
    fn the_list_names_each_layer_with_its_players() {
        let (mut world, entity) = world();
        let mut table = two_layers();
        table.layers[0].players = 1;
        table.layers[1].full = true;
        world.set_table(&table).expect("table");
        assert_eq!(
            world.layer_command(entity, LayerCommand::List),
            [
                "You are on layer 1.",
                "Layer 1: 1 player, open.",
                "Layer 2: 12 players, full."
            ]
        );
    }

    #[test]
    fn a_player_that_the_other_layer_does_not_take_comes_back() {
        let (mut world, entity) = world();
        let move_to = LayerCommand::MoveTo(layer(2));
        assert_eq!(
            world.layer_command(entity, move_to),
            Vec::<String>::new(),
            "the loading screen is the answer"
        );
        assert_eq!(
            world.layer_command(entity, move_to),
            [LayerRefusal::Moving.to_string()]
        );
        assert!(tick(&mut world, NOW + 1).handoffs.is_empty());
        let mut handoffs = tick(&mut world, NOW + 1 + PHASING_BEFORE_HANDOFF_MS).handoffs;
        let start = handoffs.pop().expect("the handoff");
        assert_eq!(start.target, slot("sim-b"));
        assert_eq!(start.offer.enters_from, Some(EntersFrom::Layer));
        assert!((start.offer.position.x - X).abs() < f32::EPSILON);
        assert!(start.offer.layer.moved_at_ms > 0, "the wait starts now");
        // The layer did not take it: it comes back to its place here and need not wait.
        let who = connection(PLAYER);
        let refused_ms = NOW + 2 + PHASING_BEFORE_HANDOFF_MS;
        world.handoff_done(&who, None, refused_ms);
        let retry_ms = refused_ms + world.settings.handoff_retry_ms;
        let mut handoffs = tick(&mut world, retry_ms).handoffs;
        let start = handoffs.pop().expect("back home");
        assert_eq!(start.target, slot("sim-a"));
        assert_eq!(start.offer.layer.moved_at_ms, 0);
    }

    /// The layer the player goes to has its place, its items and its quest, and saves them.
    #[test]
    fn a_player_on_another_layer_has_its_place_its_items_and_its_quests() {
        const ASKED: u64 = NOW + 5_000;
        let mut from = beach_world();
        from.set_table(&two_layers()).expect("table");
        from.start_quest(PLAYER, SKINNING_KNIFE, ASKED)
            .expect("the quest starts");
        let had = from.positions().remove(0);
        let entity = from.player_by_number(PLAYER).expect("player");
        let player = from.world.get::<Player>(entity).expect("player");
        let carried = player.gear.as_ref().expect("gear").carried();
        assert!(!carried.is_empty());
        let move_to = LayerCommand::MoveTo(layer(2));
        assert_eq!(from.layer_command(entity, move_to), Vec::<String>::new());
        assert!(tick(&mut from, ASKED + 1).handoffs.is_empty());
        let mut handoffs = tick(&mut from, ASKED + 1 + PHASING_BEFORE_HANDOFF_MS).handoffs;
        let offer = handoffs.pop().expect("the handoff").offer;

        let on_layer_2 = WorldSettings {
            layer: Some(layer(2)),
            ..settings(10, 10)
        };
        let mut to = world_with_spawns_in(on_layer_2, Vec::new());
        to.me = slot("sim-b");
        to.content = Arc::clone(&from.content);
        to.set_table(&two_layers()).expect("table");
        assert!(tick(&mut to, ASKED).handoffs.is_empty());
        to.take(&offer, ASKED, ASKED).expect("taken");
        let has = to.positions().remove(0);
        assert_eq!(has.position, had.position);
        assert_eq!(has.items, Some(carried));
        assert_eq!(offer.quests.active[0].0, SKINNING_KNIFE);
        assert_eq!(has.quests.expect("quests").active, offer.quests.active);
    }

    #[test]
    fn a_game_master_sends_a_player_to_a_place_on_another_layer() {
        const PLACE: Point = Point {
            x: 700.0,
            y: 800.0,
            z: 10.0,
        };
        let (mut world, _) = world();
        assert_eq!(
            world.send_to_layer(PLAYER, layer(2), PLACE),
            AdminReply::Done
        );
        assert!(tick(&mut world, NOW + 1).handoffs.is_empty());
        let mut handoffs = tick(&mut world, NOW + 1 + PHASING_BEFORE_HANDOFF_MS).handoffs;
        let start = handoffs.pop().expect("the handoff");
        assert_eq!(start.target, slot("sim-b"));
        assert!((start.offer.position.y - PLACE.y).abs() < f32::EPSILON);
        assert_eq!(
            world.send_to_layer(PLAYER + 1, layer(2), PLACE),
            AdminReply::NotMine
        );
    }

    #[test]
    fn a_move_has_its_rules() {
        let (mut world, entity) = world();
        let place = Position { x: X, y: X, z: 0.0 };
        let asked = |world: &SimWorld, to| world.may_change_layer(entity, to, place, false);
        assert_eq!(asked(&world, layer(1)), Err(LayerRefusal::Same(layer(1))));
        assert_eq!(
            asked(&world, layer(3)),
            Err(LayerRefusal::Unknown(layer(3)))
        );
        assert_eq!(asked(&world, layer(2)), Ok(()));
        // The wait after the last move, which a game master does not have.
        let set = |world: &mut SimWorld, change: &dyn Fn(&mut Player)| {
            change(&mut world.world.get_mut::<Player>(entity).expect("player"));
        };
        set(&mut world, &|player| player.layer.moved_at_ms = unix_ms());
        assert!(matches!(
            asked(&world, layer(2)),
            Err(LayerRefusal::Wait(1..=600))
        ));
        let staff = world.may_change_layer(entity, layer(2), place, true);
        assert_eq!(staff, Ok(()));
        set(&mut world, &|player| player.layer.moved_at_ms = 0);
        // A closed place.
        let mut table = two_layers();
        table.layers[1].closed = (0..table.layers[1].owners.len())
            .map(|block| u16::try_from(block).expect("a block"))
            .collect();
        world.set_table(&table).expect("table");
        assert_eq!(asked(&world, layer(2)), Err(LayerRefusal::Full(layer(2))));
        world.set_table(&two_layers()).expect("table");
        // A key arena between two waves, a fight, then dead.
        set(&mut world, &|player| player.arena.set_fights(true));
        assert_eq!(asked(&world, layer(2)), Err(LayerRefusal::Fight));
        set(&mut world, &|player| player.arena.set_fights(false));
        assert_eq!(asked(&world, layer(2)), Ok(()));
        set(&mut world, &|player| player.combat.hit(NOW, false));
        assert_eq!(asked(&world, layer(2)), Err(LayerRefusal::Fight));
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .health
            .take(u32::MAX);
        assert_eq!(asked(&world, layer(2)), Err(LayerRefusal::Dead));
        // A sim that all layers share has no other place of the same land.
        world.settings.layer = None;
        assert_eq!(asked(&world, layer(2)), Err(LayerRefusal::NotHere));
    }
}
