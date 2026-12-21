// SPDX-License-Identifier: AGPL-3.0-or-later
//! The world's side of a player's script ([`super::script_facts`] has the player's own): what the
//! script asks of the wars, the game modes, the gathers and the performances around the player,
//! read before its input records run.

use bevy_ecs::entity::Entity;
use nw_messages::music::PerformanceStage;
use nw_sim_core::slayer_script::buses::{Interaction, PlayerGameModes, Warfare};

use super::gathering::cage_gather;
use super::{Player, SimWorld, duel};

/// What the script asks of the world around a player.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct WorldFacts {
    /// The game modes it takes part in.
    pub(super) game_modes: PlayerGameModes,
    /// What it interacts with.
    pub(super) interaction: Interaction,
    /// The weight of its bag as a share of its encumbrance limit.
    pub(super) encumbrance: f32,
    /// It wears the tool of the object it gathers, or the object needs none.
    pub(super) gathering_item_valid: bool,
    /// The stage of the performance it plays in; `Unknown` (0) for none.
    pub(super) performance: PerformanceStage,
    /// It is in the tutorial.
    pub(super) in_tutorial: bool,
}

impl SimWorld {
    /// What the script of player `entity` asks of the world now; `None` for no such player.
    pub(super) fn script_world(&self, entity: Entity) -> Option<WorldFacts> {
        let player = self.world.get::<Player>(entity)?;
        let number = player.number;
        let mode = self
            .arena_matches
            .game_mode_of(number)
            .or_else(|| self.duels.dueling(number).then_some(duel::DUEL_GAME_MODE));
        let gather = cage_gather(&self.open_gathers, number);
        let gear = player.gear.as_ref();
        let interaction = if gear.and_then(super::gear::Gear::open_storage_id).is_some() {
            Interaction::Storage
        } else if gather.is_some() || player.open_interaction.is_some() {
            Interaction::Entity
        } else {
            Interaction::None
        };
        Some(WorldFacts {
            game_modes: PlayerGameModes {
                modes: mode.into_iter().map(str::to_owned).collect(),
                warfare: self.war_kind_of(entity).map(|invasion| {
                    if invasion {
                        Warfare::Invasion
                    } else {
                        Warfare::War
                    }
                }),
            },
            interaction,
            // A share of some tenths.
            #[allow(clippy::cast_possible_truncation)]
            encumbrance: self.encumbrance_share(entity) as f32,
            gathering_item_valid: gather
                .and_then(|gather| gather.tool_slot)
                .is_none_or(|slot| gear.is_some_and(|gear| gear.worn_item(slot).is_some())),
            performance: self.performances.stage_of(number),
            in_tutorial: self.tutorials.contains_key(&number),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{connection, join, runner_world};
    use super::*;

    /// A player in the open world with nothing open is in no mode and interacts with nothing;
    /// one whose interaction is open interacts with an entity.
    #[test]
    fn a_player_at_rest_asks_nothing_of_the_world() {
        const TARGET: u64 = 77;
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let rest = world.script_world(entity).expect("the player");
        assert_eq!(
            rest,
            WorldFacts {
                game_modes: PlayerGameModes::default(),
                interaction: Interaction::None,
                encumbrance: rest.encumbrance,
                gathering_item_valid: true,
                performance: PerformanceStage::Unknown,
                in_tutorial: false,
            }
        );
        world
            .world
            .get_mut::<Player>(entity)
            .expect("the player")
            .open_interaction = Some((TARGET, Vec::new()));
        let open = world.script_world(entity).expect("the player");
        assert_eq!(open.interaction, Interaction::Entity);
    }
}
