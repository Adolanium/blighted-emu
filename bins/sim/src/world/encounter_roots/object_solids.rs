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
//! such an object has a solid here only while its script proves that it still stands closed (the
//! holdout's door, [`super::object_scripts`]). A script also takes the solids of an object with no
//! timeline (the powder keg when it explodes).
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
use super::object_scripts::ScriptRun;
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
    /// The state its solids stand in; `None` once it broke or its script took them, and for one
    /// whose timeline moves its body when no script says that they still stand.
    fn solid_state(&self) -> Option<SliceState> {
        let broken = self.defended.is_some_and(|run| run.broken_at_ms.is_some());
        let stands = self
            .script
            .as_ref()
            .and_then(ScriptRun::solids_stand)
            .unwrap_or_else(|| {
                !self
                    .members
                    .iter()
                    .any(|member| member.state.type_index() == TIMELINE_TYPE_INDEX)
            });
        (!broken && stands).then_some(if self.depleted {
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
    use nw_content::town_props::TownProps;
    use nw_messages::DYNAMIC_SLICE_SUB_ID;
    use nw_sim_core::Motion;
    use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
    use nw_world::dungeon_scripts::{
        Encounter, LevelScript, ObjectiveSpec, Spawn, Stage, StageObjective, Target, TargetSlice,
    };

    use super::super::object_scripts::{
        DOOR_SOLIDS_GO_MS, HOLDOUT_DOOR, KEG_EXPLODES_MS, KEG_GOES_MS, POWDER_KEG,
    };
    use super::super::tests::{BARREL_ASSET, BARREL_SLICE, barrel_table};
    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::Vitals;
    use crate::world::dungeon_script::{DungeonRun, OpenWorldRules};
    use crate::world::tests::{join, table, world_with_spawns};

    const NOW_MS: u64 = 50_000;
    /// The test barrel: a box this high and half as wide to each side.
    const BARREL_HEIGHT_M: f32 = 1.2;
    const HALF_HEIGHT_M: f32 = BARREL_HEIGHT_M / 2.0;
    const HALF_WIDTH_M: f32 = 0.5;
    const TOLERANCE_M: f32 = 0.02;
    /// Health no test barrel has: one hit breaks it.
    const HEAVY_HIT: u32 = 1_000_000;
    const PLAYER: u64 = 1;
    /// The holdout door's asset, and its row of the encounter objects table.
    const DOOR_ASSET: &str = "6ab34715226a58ceb7e3f58ceb6c4871";
    const DOOR_MEMBERS: &str = r#"["010d010300000000000000000c3107",
        "02af19010300010201000001020100000000", "03af19010300010301010001030100000000"]"#;
    /// The powder keg's.
    const KEG_ASSET: &str = "3d04719e24f552f89af00ddf677d7631";
    const KEG_MEMBERS: &str = r#"["010d010300000000000000000c3107", "0283310103480000",
        "0383310103000000", "0483310103000000", "0583310103000000"]"#;

    /// A world with the barrel kind and its solid, and a player at x 0.
    fn world() -> SimWorld {
        world_of(BARREL_ASSET, &barrel_table(None), false)
    }

    /// A world with the start objects of `table` and a solid of slice `asset_id`, which a
    /// timeline moves when `moved`, and a player at x 0.
    fn world_of(asset_id: &str, table: &TownProps, moved: bool) -> SimWorld {
        let mut asset = [0; 16];
        hex::decode_to_slice(asset_id, &mut asset).expect("asset id");
        let mut place = IDENTITY_AFFINE;
        place[2][3] = HALF_HEIGHT_M;
        let body = Body { geometry: 0, place };
        let (bodies, healthy) = if moved {
            (Vec::new(), vec![body])
        } else {
            (vec![body], Vec::new())
        };
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [HALF_WIDTH_M, HALF_WIDTH_M, HALF_HEIGHT_M],
            }],
            deferred: vec![DeferredSlice {
                slice: asset,
                sub_id: DYNAMIC_SLICE_SUB_ID,
                origin: super::super::super::town_stations::OWN_FRAME_ORIGIN,
                bodies,
                healthy,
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
        world.encounter_objects = EncounterObjects::build(table);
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

    /// The holdout's door holds players until its move timeline turns its collision off, and its
    /// card stays (four retail plays, [`super::super::object_scripts`]).
    #[test]
    fn the_holdout_door_is_solid_until_it_opens() {
        const EAST_M: f32 = 5.0;
        const TICK_MS: u64 = 50;
        let table = TownProps::parse(&format!(
            r#"{{"props": [{{"asset": "{DOOR_ASSET}", "slice": "{HOLDOUT_DOOR}",
            "members": {DOOR_MEMBERS}}}]}}"#
        ))
        .expect("table");
        let mut world = world_of(DOOR_ASSET, &table, true);
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        world.encounter_objects.tick(NOW_MS, 0);
        let door = world
            .encounter_objects
            .spawn(HOLDOUT_DOOR, [at.x, at.y, at.z], 0.0)
            .expect("spawned");
        let mut solid_at = |after_ms: u64| {
            let now_ms = NOW_MS + after_ms;
            world.encounter_objects.tick(now_ms, 0);
            world.tick_object_solids(now_ms);
            assert!(world.encounter_objects.stands(door), "its card stays");
            floor_over(&mut world, at).is_some()
        };
        assert!(solid_at(0));
        assert!(solid_at(DOOR_SOLIDS_GO_MS - TICK_MS));
        assert!(!solid_at(DOOR_SOLIDS_GO_MS));
        assert!(!solid_at(2 * DOOR_SOLIDS_GO_MS));
    }

    /// The keg slice's own events: the body goes at the explosion, the keg 5 s later, which ends
    /// the stage `Wave_01a: Detonate Powderkeg` of its event.
    #[test]
    fn the_powder_keg_loses_its_body_when_it_explodes_and_then_goes() {
        const EAST_M: f32 = 5.0;
        const TICK_MS: u64 = 50;
        let table = TownProps::parse(&format!(
            r#"{{"props": [{{"asset": "{KEG_ASSET}", "slice": "{POWDER_KEG}",
            "members": {KEG_MEMBERS}}}]}}"#
        ))
        .expect("table");
        let mut world = world_of(KEG_ASSET, &table, false);
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        world.encounter_objects.tick(NOW_MS, 0);
        let keg = world
            .encounter_objects
            .spawn(POWDER_KEG, [at.x, at.y, at.z], 0.0)
            .expect("spawned");
        let mut solid_and_stands = |after_ms: u64| {
            let now_ms = NOW_MS + after_ms;
            world.encounter_objects.tick(now_ms, 0);
            world.tick_object_solids(now_ms);
            (
                floor_over(&mut world, at).is_some(),
                world.encounter_objects.stands(keg),
            )
        };
        assert_eq!(solid_and_stands(0), (true, true));
        assert_eq!(solid_and_stands(KEG_EXPLODES_MS - TICK_MS), (true, true));
        assert_eq!(solid_and_stands(KEG_EXPLODES_MS), (false, true));
        assert_eq!(solid_and_stands(KEG_GOES_MS), (false, true));
        assert_eq!(solid_and_stands(KEG_GOES_MS + TICK_MS), (false, false));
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

    /// The step of the encounter tests.
    const STEP_MS: u64 = 500;
    /// The grace period of the trial's, the expedition's and the holdout's encounters.
    const GRACE_S: u32 = 10;
    const GRACE_MS: u64 = 10_000;

    /// A stage that ends by itself after `limit_s`.
    fn timed_stage(name: &str, limit_s: u32) -> Stage {
        Stage {
            name: name.to_owned(),
            objectives: vec![StageObjective {
                time_limit_s: limit_s,
                succeed_on_timeout: true,
                failure: false,
                kind: ObjectiveSpec::InvasionWave,
            }],
            ..Stage::default()
        }
    }

    /// An encounter at `at` that starts by itself and runs `stages` one after the other; its
    /// target 0 is the object of slice `slice`.
    fn encounter_at(at: Position, slice: &str, stages: Vec<Stage>) -> Encounter {
        Encounter {
            position: [at.x, at.y, at.z],
            auto_activate: true,
            grace_period_s: GRACE_S,
            top_stages: (0..stages.len()).collect(),
            stages,
            targets: vec![Target {
                name: slice.to_owned(),
                slices: vec![TargetSlice {
                    path: slice.to_owned(),
                    ..TargetSlice::default()
                }],
            }],
            ..Encounter::default()
        }
    }

    /// The spawn of target 0 at `at`.
    fn spawn_at(at: Position) -> Vec<Spawn> {
        vec![Spawn {
            target: 0,
            count: 1,
            locations: vec![[at.x, at.y, at.z]],
            ..Spawn::default()
        }]
    }

    fn script_of_one(encounter: Encounter) -> LevelScript {
        LevelScript {
            encounters: vec![encounter],
            ..LevelScript::default()
        }
    }

    /// Ticks the objects, the encounters and the solids of `world` to `to_ms`, in the sim's order.
    fn play_to(world: &mut SimWorld, to_ms: u64) {
        while world.last_now_ms < to_ms {
            let now_ms = world.last_now_ms + STEP_MS;
            world.last_now_ms = now_ms;
            world.encounter_objects.tick(now_ms, 0);
            world.tick_dungeon_script(now_ms);
            world.tick_object_solids(now_ms);
        }
    }

    /// The start object that stands, and whether an object has a body.
    fn object_and_body(world: &SimWorld, at: Position) -> (Option<u64>, bool) {
        let objects = &world.encounter_objects;
        (
            objects.numbers_near(at, HALF_WIDTH_M).next(),
            objects.solids().is_some(),
        )
    }

    fn vitals(world: &mut SimWorld) -> bevy_ecs::world::Mut<'_, Vitals> {
        let entity = world.player_by_number(PLAYER).expect("player");
        world.world.get_mut::<Vitals>(entity).expect("vitals")
    }

    /// The stage times of `WorldEvent_Holdout` and its respawn, build 25810808: no stage has a
    /// failure objective, and each one from `Wave_02 - Holdout` on ends by its time.
    const HOLDOUT_SETUP_S: u32 = 3;
    const HOLDOUT_STAGE_S: u32 = 60;
    const HOLDOUT_CLEANUP_S: u32 = 3;
    const HOLDOUT_RESPAWN_MS: u64 = 10_000;
    /// The door's card comes when the setup ends (the test leaves the glyph's stage out).
    const DOOR_CARD_MS: u64 = NOW_MS + STEP_MS + 3_000;
    /// The slot stops 132.9 to 133.1 s after the card: 60 + 60 + 3 + 10 s (four retail plays).
    const DOOR_GOES_MS: u64 = 133_000;
    const DOOR_GOES_WITHIN_MS: u64 = 1_000;
    /// The last step before the door's body goes, ms after its card.
    const DOOR_LAST_SHUT_MS: u64 = DOOR_SOLIDS_GO_MS - DOOR_SOLIDS_GO_MS % STEP_MS;

    /// A world whose holdout event has just shown its door, and the door's place.
    fn holdout() -> (SimWorld, Position) {
        const EAST_M: f32 = 5.0;
        const NEAR_M: f32 = 120.0;
        let props = TownProps::parse(&format!(
            r#"{{"props": [{{"asset": "{DOOR_ASSET}", "slice": "{HOLDOUT_DOOR}",
            "members": {DOOR_MEMBERS}}}]}}"#
        ))
        .expect("table");
        let mut world = world_of(DOOR_ASSET, &props, true);
        world.set_table(&table(&["sim-a"])).expect("table");
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        let mut hold = timed_stage("Wave_02 - Holdout", HOLDOUT_STAGE_S);
        hold.spawns = spawn_at(at);
        let encounter = encounter_at(
            at,
            HOLDOUT_DOOR,
            vec![
                timed_stage("Wave_00 - Setup", HOLDOUT_SETUP_S),
                hold,
                timed_stage("Wave_03 - Get Out", HOLDOUT_STAGE_S),
                timed_stage("Wave_04 - Cleanup", HOLDOUT_CLEANUP_S),
            ],
        );
        let rules = OpenWorldRules {
            near_m: NEAR_M,
            respawn_ms: HOLDOUT_RESPAWN_MS,
        };
        world.world_events = Some(DungeonRun::of_open_world(
            script_of_one(encounter),
            rules,
            &|_| true,
        ));
        world.last_now_ms = NOW_MS;
        play_to(&mut world, DOOR_CARD_MS - STEP_MS);
        assert_eq!(object_and_body(&world, at), (None, false));
        play_to(&mut world, DOOR_CARD_MS);
        assert!(matches!(object_and_body(&world, at), (Some(_), true)));
        (world, at)
    }

    /// The next door of the event is shut for its whole time again.
    fn assert_next_door_is_whole(world: &mut SimWorld, at: Position, last: Option<u64>) {
        let from_ms = world.last_now_ms;
        while object_and_body(world, at).0.is_none() {
            let next_ms = world.last_now_ms + STEP_MS;
            assert!(next_ms <= from_ms + 2 * HOLDOUT_RESPAWN_MS);
            play_to(world, next_ms);
        }
        let card_ms = world.last_now_ms;
        let (door, body) = object_and_body(world, at);
        assert!(body);
        assert_ne!(door, last);
        play_to(world, card_ms + DOOR_LAST_SHUT_MS);
        assert_eq!(object_and_body(world, at), (door, true));
        play_to(world, card_ms + DOOR_LAST_SHUT_MS + STEP_MS);
        assert_eq!(object_and_body(world, at), (door, false));
    }

    #[test]
    fn the_holdout_door_opens_at_its_time_and_goes_with_its_event() {
        let (mut world, at) = holdout();
        let (door, _) = object_and_body(&world, at);
        play_to(&mut world, DOOR_CARD_MS + DOOR_LAST_SHUT_MS);
        assert_eq!(object_and_body(&world, at), (door, true));
        play_to(&mut world, DOOR_CARD_MS + DOOR_LAST_SHUT_MS + STEP_MS);
        assert_eq!(object_and_body(&world, at), (door, false));
        play_to(&mut world, DOOR_CARD_MS + DOOR_GOES_MS - STEP_MS);
        assert_eq!(object_and_body(&world, at), (door, false));
        play_to(
            &mut world,
            DOOR_CARD_MS + DOOR_GOES_MS + DOOR_GOES_WITHIN_MS,
        );
        assert_eq!(object_and_body(&world, at), (None, false));
        assert_next_door_is_whole(&mut world, at, door);
    }

    /// Everybody dies while the door is shut: it stays shut through the event's grace period,
    /// then the reset takes its body and its card together.
    #[test]
    fn the_holdout_door_goes_with_the_reset_of_its_event() {
        const DEATH_MS: u64 = 30_000;
        let (mut world, at) = holdout();
        let (door, _) = object_and_body(&world, at);
        play_to(&mut world, DOOR_CARD_MS + DEATH_MS);
        let alive = *vitals(&mut world);
        vitals(&mut world).health.take(u32::MAX);
        let wiped_ms = world.last_now_ms + STEP_MS;
        play_to(&mut world, wiped_ms + GRACE_MS - STEP_MS);
        assert_eq!(object_and_body(&world, at), (door, true));
        play_to(&mut world, wiped_ms + GRACE_MS);
        assert_eq!(object_and_body(&world, at), (None, false));
        *vitals(&mut world) = alive;
        assert_next_door_is_whole(&mut world, at, door);
    }

    /// Everybody leaves while the door is shut: the stages left end by their time, so the event
    /// goes on and the door opens at its time.
    #[test]
    fn the_holdout_door_opens_at_its_time_when_everybody_left() {
        const LEFT_MS: u64 = 30_000;
        const AWAY_M: f32 = 500.0;
        let (mut world, at) = holdout();
        let (door, _) = object_and_body(&world, at);
        play_to(&mut world, DOOR_CARD_MS + LEFT_MS);
        let entity = world.player_by_number(PLAYER).expect("player");
        let away = Position {
            x: at.x + AWAY_M,
            ..at
        };
        let motion = Motion::new(away, world.last_now_ms, &world.settings.limits);
        world
            .world
            .get_mut::<super::super::super::Body>(entity)
            .expect("body")
            .motion = motion;
        play_to(&mut world, DOOR_CARD_MS + DOOR_LAST_SHUT_MS);
        assert_eq!(object_and_body(&world, at), (door, true));
        play_to(&mut world, DOOR_CARD_MS + DOOR_LAST_SHUT_MS + STEP_MS);
        assert_eq!(object_and_body(&world, at), (door, false));
    }
}
