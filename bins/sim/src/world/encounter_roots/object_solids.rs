// SPDX-License-Identifier: AGPL-3.0-or-later
//! The solids of the start objects that stand (the explosive barrels, altars, rubble piles): the
//! client stands against the body of each object it shows, so the players' ground has it too.
//!
//! Observed (VM trace 2026-12-25 03:38, a barrel of a pirate camp of Monarch's Bluffs): the
//! client climbed onto the barrel from 13.03 s while the server walked through it, which is the
//! first pull; the barrel broke at 13.435 s and the client fell off it about 0.1 s later. So the
//! body stands from the object's card and goes when the object breaks, before its card goes.
//!
//! The solids of a slice are those the open world's collision keeps at its own origin
//! ([`super::super::town_stations::card_solids`]), by the object's gatherable state. A slice
//! whose card has a timeline moves its body with it, and the collision does not say where to:
//! such an object has no solid here.
//!
//! The mobs' ground does not have them: no mob stops at one (Unknown for retail).

use std::collections::HashMap;
use std::sync::Arc;

use nw_messages::MemberState;
use nw_messages::timeline_state::TIMELINE_TYPE_INDEX;
use nw_sim_core::Position;
use nw_world::collision::{Body, SliceState};
use nw_world::collision_index::CollisionIndex;

use super::super::town_stations::card_solids_in;
use super::super::{Player, SimWorld};
use super::{EncounterObjects, StartObject};
use crate::asset_solids::{ShownSolids, SliceSolids};

/// How far from a new solid object a player is moved out of it, m (our choice: past the largest
/// object's half width).
const FREE_WITHIN_M: f32 = 10.0;

/// The solids of the start objects that stand now.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ObjectSolids {
    /// Each solid object's state and bodies, by entity number; no bodies for a slice without.
    standing: HashMap<u64, (SliceState, Vec<Body>)>,
    shown: ShownSolids,
}

impl StartObject {
    /// The state its solids stand in; `None` once it broke, and for one whose timeline moves
    /// its body.
    fn solid_state(&self) -> Option<SliceState> {
        let broken = self.defended.is_some_and(|run| run.broken_at_ms.is_some());
        let moves = self
            .members
            .iter()
            .any(|member| member.state.type_index() == TIMELINE_TYPE_INDEX);
        (!broken && !moves).then_some(if self.depleted {
            SliceState::Depleted
        } else {
            SliceState::Healthy
        })
    }

    /// Its solids of `solids` in `state`, for its slice's asset `asset`.
    fn bodies(&self, solids: &SliceSolids, asset: [u8; 16], state: SliceState) -> Vec<Body> {
        self.members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Position(place) => Some(card_solids_in(solids, asset, place, state)),
                _ => None,
            })
            .unwrap_or_default()
    }
}

impl EncounterObjects {
    /// Takes the solids of `solids` for the objects that stand now; the places of those that
    /// got a solid.
    fn sync_solids(&mut self, solids: &SliceSolids) -> Vec<Position> {
        let Self {
            objects,
            kinds,
            solids: held,
            ..
        } = self;
        let mut changed = false;
        held.standing.retain(|number, (state, bodies)| {
            let stays = objects.get(number).and_then(StartObject::solid_state) == Some(*state);
            changed |= !stays && !bodies.is_empty();
            stays
        });
        let mut came = Vec::new();
        for (number, object) in objects {
            let Some(state) = object.solid_state() else {
                continue;
            };
            if held.standing.contains_key(number) {
                continue;
            }
            let bodies = kinds
                .get(&object.slice)
                .map(|kind| object.bodies(solids, kind.asset, state))
                .unwrap_or_default();
            if !bodies.is_empty() {
                came.push(object.position);
            }
            held.standing.insert(*number, (state, bodies));
        }
        if changed || !came.is_empty() {
            let bodies = held.standing.values().flat_map(|(_, bodies)| bodies);
            held.shown.show(solids, bodies.copied().collect());
        }
        came
    }

    /// The solids of the objects that stand, over the level's ground; `None` without any.
    pub(in crate::world) fn solids(&self) -> Option<Arc<CollisionIndex>> {
        self.solids.shown.index().cloned()
    }
}

impl SimWorld {
    /// The players' ground takes the solids of the start objects that stand now (module doc).
    /// An object that comes on a player does not hold it ([`SimWorld::free_player`]).
    pub(in crate::world) fn tick_object_solids(&mut self, now_ms: u64) {
        let came = self
            .encounter_objects
            .sync_solids(&self.content.slice_solids);
        if came.is_empty() {
            return;
        }
        let near: Vec<_> = {
            let mut query = self
                .world
                .query_filtered::<(bevy_ecs::entity::Entity, &super::super::Body), bevy_ecs::query::With<Player>>();
            query
                .iter(&self.world)
                .filter(|(_, body)| {
                    let at = body.motion.position();
                    came.iter()
                        .any(|place| place.horizontal_distance(at) <= FREE_WITHIN_M)
                })
                .map(|(entity, _)| entity)
                .collect()
        };
        for entity in near {
            self.free_player(entity, now_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::DYNAMIC_SLICE_SUB_ID;
    use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};

    use super::super::tests::{BARREL_ASSET, BARREL_SLICE, barrel_table};
    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::tests::{join, world_with_spawns};

    const NOW_MS: u64 = 50_000;
    /// The test barrel: a box this high and half as wide to each side.
    const BARREL_HEIGHT_M: f32 = 1.2;
    const HALF_HEIGHT_M: f32 = BARREL_HEIGHT_M / 2.0;
    const HALF_WIDTH_M: f32 = 0.5;
    const TOLERANCE_M: f32 = 0.02;
    /// Health no test barrel has: one hit breaks it.
    const HEAVY_HIT: u32 = 1_000_000;
    const PLAYER: u64 = 1;

    /// A world with the barrel kind and its solid, and a player at x 0.
    fn world() -> SimWorld {
        let mut asset = [0; 16];
        hex::decode_to_slice(BARREL_ASSET, &mut asset).expect("asset id");
        let mut place = IDENTITY_AFFINE;
        place[2][3] = HALF_HEIGHT_M;
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [HALF_WIDTH_M, HALF_WIDTH_M, HALF_HEIGHT_M],
            }],
            deferred: vec![DeferredSlice {
                slice: asset,
                sub_id: DYNAMIC_SLICE_SUB_ID,
                origin: super::super::super::town_stations::OWN_FRAME_ORIGIN,
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        world.encounter_objects = EncounterObjects::build(&barrel_table(None));
        join(&mut world, PLAYER, 0.0);
        world
    }

    /// The floor of the player's ground in `world` at `at`, m over `at`; the test level has none.
    fn floor_over(world: &mut SimWorld, at: Position) -> Option<f32> {
        let entity = world.player_by_number(PLAYER).expect("player");
        world
            .over_player_ground_at(entity, at, |ground, at, _| {
                ground
                    .floor_at(at.x, at.y, at.z + 2.0 * BARREL_HEIGHT_M)
                    .map(|floor| floor - at.z)
            })
            .expect("ground")
    }

    fn player_at(world: &mut SimWorld) -> Position {
        let entity = world.player_by_number(PLAYER).expect("player");
        world
            .world
            .get::<super::super::super::Body>(entity)
            .expect("body")
            .motion
            .position()
    }

    #[test]
    fn a_barrel_is_solid_until_it_breaks_and_again_when_it_comes_back() {
        const EAST_M: f32 = 5.0;
        let mut world = world();
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        assert_eq!(floor_over(&mut world, at), None);
        let spawn = |world: &mut SimWorld| {
            let barrel = world
                .encounter_objects
                .spawn(BARREL_SLICE, [at.x, at.y, at.z], 0.0)
                .expect("spawned");
            world.tick_object_solids(NOW_MS);
            barrel
        };
        let barrel = spawn(&mut world);
        let on_top = floor_over(&mut world, at).expect("the barrel's top");
        assert!((on_top - BARREL_HEIGHT_M).abs() < TOLERANCE_M, "{on_top}");
        assert!(world.encounter_objects.hurt(barrel, HEAVY_HIT, NOW_MS));
        world.tick_object_solids(NOW_MS);
        assert!(world.encounter_objects.stands(barrel), "its card is there");
        assert_eq!(
            floor_over(&mut world, at),
            None,
            "a broken barrel has no body"
        );
        spawn(&mut world);
        assert_eq!(floor_over(&mut world, at), Some(on_top));
    }

    #[test]
    fn another_layer_s_barrel_keeps_its_body() {
        let [mut broken, mut whole] = [world(), world()];
        let at = player_at(&mut broken);
        let place = [at.x + 5.0, at.y, at.z];
        for world in [&mut broken, &mut whole] {
            let barrel = world.encounter_objects.spawn(BARREL_SLICE, place, 0.0);
            assert!(barrel.is_some());
            world.tick_object_solids(NOW_MS);
        }
        let barrel = super::super::ENCOUNTER_OBJECT_ENTITY_BASE;
        assert!(broken.encounter_objects.hurt(barrel, HEAVY_HIT, NOW_MS));
        broken.tick_object_solids(NOW_MS);
        assert!(broken.encounter_objects.solids().is_none());
        assert!(whole.encounter_objects.solids().is_some());
    }

    #[test]
    fn a_barrel_that_comes_on_a_player_does_not_hold_it() {
        let mut world = world();
        let at = player_at(&mut world);
        world
            .encounter_objects
            .spawn(BARREL_SLICE, [at.x, at.y, at.z], 0.0)
            .expect("spawned");
        world.tick_object_solids(NOW_MS);
        let out = player_at(&mut world);
        assert!(
            out.horizontal_distance(at) >= HALF_WIDTH_M
                || out.z >= at.z + BARREL_HEIGHT_M - TOLERANCE_M,
            "still inside at {out:?}"
        );
    }

    /// The mobs' ground is the level alone: a barrel in a mob's way cannot hold it.
    #[test]
    fn a_barrel_stops_no_mob() {
        let mut world = world();
        let before = Arc::clone(&world.mob_ground);
        let at = player_at(&mut world);
        world
            .encounter_objects
            .spawn(BARREL_SLICE, [at.x + 5.0, at.y, at.z], 0.0)
            .expect("spawned");
        world.tick_object_solids(NOW_MS);
        assert!(Arc::ptr_eq(&before, &world.mob_ground));
    }
}
