// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level solids that stand in one state of their entity only
//! ([`nw_world::collision::StatedBody`]): a Fire Cannon's wall while the cannon is healthy, a
//! swapped door's frame while it is depleted. The sim gives each such entity's state to the
//! level collision here, in one place, for the players' and the mobs' ground alike.
//!
//! A body that a solid comes back on is not held in it: it goes to the nearest place where it
//! stands ([`nw_sim_core::out_of_solid`]). Observed (the Fire Cannon's timeline
//! `gimmick_breakingwallscannon_01`): retail moves the players in the wall's gap out at 29.65 to
//! 29.85 s, before the wall's collision comes back at 29.8 s.

use bevy_ecs::entity::Entity;
use nw_sim_core::character::{PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M};
use nw_sim_core::{Ground, Position, out_of_solid};
use nw_world::collision::SliceState;

use super::{Body, Placement, Player, SimWorld};

/// The height of a standing player's capsule, m: its middle line and a radius at each end.
const PLAYER_HEIGHT_M: f32 = PLAYER_CAPSULE_LINE_M + 2.0 * PLAYER_RADIUS_M;

impl SimWorld {
    /// The level entity with GDE id `entity` is in `state` at `now_ms`: its solids that stand
    /// in that state stand from now, its others go. The mobs' walk map judges the changed area
    /// again ([`Ground::solids_changed`]), and each player whose body the change leaves inside
    /// a solid goes out of it ([`Self::free_player`]). Nothing where no solid of the entity
    /// changes.
    pub(super) fn set_entity_state(&mut self, entity: u64, state: SliceState, now_ms: u64) {
        let Some(area) = self.content.entity_states.set(entity, state) else {
            return;
        };
        let (min, max) = (area.min(), area.max());
        self.mob_ground
            .solids_changed([min[0], min[1]], [max[0], max[1]]);
        // A body reaches into the area from its feet up to its capsule's top, and round its
        // middle line by its radius.
        let in_area = |at: Position| {
            (min[0] - PLAYER_RADIUS_M..=max[0] + PLAYER_RADIUS_M).contains(&at.x)
                && (min[1] - PLAYER_RADIUS_M..=max[1] + PLAYER_RADIUS_M).contains(&at.y)
                && (min[2] - PLAYER_HEIGHT_M..=max[2]).contains(&at.z)
        };
        let inside: Vec<Entity> = self
            .world
            .query::<(Entity, &Body, &Player)>()
            .iter(&self.world)
            .filter(|(_, body, _)| in_area(body.motion.position()))
            .map(|(entity, ..)| entity)
            .collect();
        for player in inside {
            self.free_player(player, now_ms);
        }
    }

    /// Player `entity`'s body goes out of the solid it is in at `now_ms` (its standing capsule
    /// does not fit where it is, over its ground with the solids shown to it) to the nearest
    /// place where it stands; nothing where it fits or no place near it has room.
    pub(super) fn free_player(&mut self, entity: Entity, now_ms: u64) {
        let out = self
            .over_player_ground(entity, |ground, at, sea_level_m| {
                out_of_solid(ground, at, sea_level_m)
            })
            .flatten();
        if let Some(place) = out {
            self.place_player(entity, place, None, Placement::Stand, now_ms);
        }
    }
}
