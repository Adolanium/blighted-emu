// SPDX-License-Identifier: AGPL-3.0-or-later
//! The solids of the start objects that stand (the explosive barrels, altars, rubble piles): the
//! client stands against the body of each object it shows, so the players' ground has it too.
//!
//! The body stands from the object's card. A kind with `solid_when_broken` (the explosive barrels,
//! the scorpion nest) keeps it after its break until its card goes; the others lose it earlier.
//!
//! Observed (client traces of two plays of 2026-12-25, barrels of a pirate camp of Monarch's
//! Bluffs): the client stood on a broken barrel for 3.66 s and 3.62 s after its break, until its
//! card went, which the last delayed event of its break ends after 3.5 s. Observed (game files):
//! the other barrel slice has the same body, events and delays.
//!
//! Observed (a retail capture of a Brimstone Sands hunt): a player stood 0.66 to 0.69 m high on a
//! nest 1.0 to 1.4 s after its break, and one 0.44 m high 2.7 s after a break. Observed (game paks):
//! its death timeline moves only the entity `Art`, and no event turns its body off.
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
        let broken = self
            .defended
            .is_some_and(|run| run.broken_at_ms.is_some() && !run.rules.kind.solid_when_broken);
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
    use nw_content::layout::repo_layout;
    use nw_content::town_props::TownProps;
    use nw_messages::DYNAMIC_SLICE_SUB_ID;
    use nw_sim_core::Motion;
    use nw_world::cocoons::SCORPION_NEST;
    use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
    use nw_world::dungeon_scripts::{
        DungeonScripts, Encounter, LevelScript, OPEN_WORLD_LEVEL, ObjectiveSpec, Spawn, Stage,
        StageAction, StageObjective, Target, TargetSlice,
    };
    use uuid::Uuid;

    use super::super::object_scripts::{
        CAVE_IN, DOOR_SOLIDS_GO_MS, HOLDOUT_DOOR, KEG_EXPLODES_MS, KEG_GOES_MS, POWDER_KEG,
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
    const TICK_MS: u64 = 50;
    /// When a barrel's card goes after its break.
    const BARREL_GOES_MS: u64 = 3_500;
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
                passed_by_mobs: Vec::new(),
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

    /// The client stood on a broken barrel until its card went (module doc).
    #[test]
    fn a_barrel_is_solid_until_its_card_goes_and_again_when_it_comes_back() {
        const EAST_M: f32 = 5.0;
        let mut world = world();
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        world.encounter_objects.tick(NOW_MS, 0);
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
        let mut solid_and_stands = |after_ms: u64| {
            let now_ms = NOW_MS + after_ms;
            world.encounter_objects.tick(now_ms, 0);
            world.tick_object_solids(now_ms);
            (
                floor_over(&mut world, at) == Some(on_top),
                world.encounter_objects.stands(barrel),
            )
        };
        assert_eq!(solid_and_stands(0), (true, true));
        assert_eq!(solid_and_stands(BARREL_GOES_MS), (true, true));
        assert_eq!(solid_and_stands(BARREL_GOES_MS + TICK_MS), (false, false));
        assert_eq!(floor_over(&mut world, at), None);
        spawn(&mut world);
        assert_eq!(floor_over(&mut world, at), Some(on_top));
    }

    /// Retail: a player stood on a broken nest; its card goes 4 s after the break.
    #[test]
    fn a_nest_stays_solid_after_its_break_until_it_goes() {
        const EAST_M: f32 = 5.0;
        const NEST_GOES_MS: u64 = 4_000;
        const NEST_ASSET: &str = "6d3d3eb94f35588f83cb3a637aef830e";
        const NEST_MEMBERS: &str = r#"["010f01ff41d8000000000000000bbacade137df7220000000000000000ff0041d8000000003f8000004b00000429e2f90000003f001b",
            "050d010300000000000000000c3107", "0683310103000000", "0b83310103000000",
            "0c83310103000000", "0d83310103000000", "0e83310103000000"]"#;
        let table = TownProps::parse(&format!(
            r#"{{"props": [{{"asset": "{NEST_ASSET}", "slice": "{SCORPION_NEST}",
            "members": {NEST_MEMBERS}}}]}}"#
        ))
        .expect("table");
        let mut world = world_of(NEST_ASSET, &table, false);
        let mut at = player_at(&mut world);
        at.x += EAST_M;
        world.encounter_objects.tick(NOW_MS, 0);
        let nest = world
            .encounter_objects
            .spawn(SCORPION_NEST, [at.x, at.y, at.z], 0.0)
            .expect("spawned");
        world.tick_object_solids(NOW_MS);
        assert!(floor_over(&mut world, at).is_some());
        assert!(world.encounter_objects.hurt(nest, HEAVY_HIT, NOW_MS));
        let mut solid_and_stands = |after_ms: u64| {
            let now_ms = NOW_MS + after_ms;
            world.encounter_objects.tick(now_ms, 0);
            world.tick_object_solids(now_ms);
            (
                floor_over(&mut world, at).is_some(),
                world.encounter_objects.stands(nest),
            )
        };
        assert_eq!(solid_and_stands(0), (true, true));
        assert_eq!(solid_and_stands(NEST_GOES_MS - TICK_MS), (true, true));
        assert_eq!(solid_and_stands(NEST_GOES_MS), (true, true));
        assert_eq!(solid_and_stands(NEST_GOES_MS + TICK_MS), (false, false));
    }

    /// The holdout's door holds players until its move timeline turns its collision off, and its
    /// card stays (four retail plays, [`super::super::object_scripts`]).
    #[test]
    fn the_holdout_door_is_solid_until_it_opens() {
        const EAST_M: f32 = 5.0;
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
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn scratchrock_opens_after_the_fuse_and_closes_on_the_next_spawn() {
        const ASSET: &str = "f0841213e53e50dcba5fb51e41e85cfb";
        // The test player stands this far east of the wall, in its encounter's reach.
        const PLAYER_EAST_M: f32 = 5.0;
        const NEAR_M: f32 = 50.0;
        const RESPAWN_MS: u64 = 60_000;
        // The wall stands by then.
        const SPAWNED_MS: u64 = 30_000;
        // Times after the gather: before the blast, after the body went, before the wall
        // went, after it went, and after the next wall came.
        const BEFORE_BLAST_MS: u64 = 5_000;
        const OPEN_MS: u64 = 5_500;
        const STILL_STANDING_MS: u64 = 20_000;
        const GONE_MS: u64 = 35_000;
        const NEXT_WALL_MS: u64 = 40_000;
        let layout = repo_layout();
        let props =
            TownProps::load(&layout, nw_content::layout::ENCOUNTER_OBJECTS).expect("objects");
        let mut world = world_of(ASSET, &props, false);
        world.set_table(&table(&["sim-a"])).expect("table");
        let mut at = player_at(&mut world);
        at.x += PLAYER_EAST_M;
        let mut cave = DungeonScripts::load(&layout)
            .expect("scripts")
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|e| e.name.ends_with("ScratchrockCaveIn"))
            .expect("cave")
            .clone();
        // Move the encounter to the test player, retaining its stages, target and respawn rules.
        cave.position = [at.x, at.y, at.z];
        cave.detector = None;
        world.world_events = Some(DungeonRun::of_open_world(
            script_of_one(cave),
            OpenWorldRules {
                near_m: NEAR_M,
                respawn_ms: RESPAWN_MS,
            },
            &|_| true,
        ));
        world.last_now_ms = NOW_MS;
        play_to(&mut world, NOW_MS + SPAWNED_MS);
        let start = world.last_now_ms;
        let (first, solid) = object_and_body(&world, at);
        assert!(solid);
        let number = first.expect("wall");
        assert_eq!(world.encounter_objects.slice_of(number), Some(CAVE_IN));
        world.encounter_objects.gathered(number, start);
        play_to(&mut world, start + BEFORE_BLAST_MS);
        assert_eq!(object_and_body(&world, at), (first, true));
        play_to(&mut world, start + OPEN_MS);
        assert_eq!(object_and_body(&world, at), (first, false));
        play_to(&mut world, start + STILL_STANDING_MS);
        assert_eq!(object_and_body(&world, at), (first, false));
        play_to(&mut world, start + GONE_MS);
        assert_eq!(object_and_body(&world, at), (None, false));
        play_to(&mut world, start + NEXT_WALL_MS);
        let (next, solid) = object_and_body(&world, at);
        assert!(solid && next.is_some() && next != first);
    }

    #[test]
    fn another_layer_s_barrel_keeps_its_body() {
        let [mut broken, mut whole] = [world(), world()];
        let at = player_at(&mut broken);
        let place = [at.x + 5.0, at.y, at.z];
        for world in [&mut broken, &mut whole] {
            world.encounter_objects.tick(NOW_MS, 0);
            let barrel = world.encounter_objects.spawn(BARREL_SLICE, place, 0.0);
            assert!(barrel.is_some());
            world.tick_object_solids(NOW_MS);
        }
        let barrel = super::super::ENCOUNTER_OBJECT_ENTITY_BASE;
        assert!(broken.encounter_objects.hurt(barrel, HEAVY_HIT, NOW_MS));
        for after_ms in [BARREL_GOES_MS, BARREL_GOES_MS + TICK_MS] {
            for world in [&mut broken, &mut whole] {
                world.encounter_objects.tick(NOW_MS + after_ms, 0);
                world.tick_object_solids(NOW_MS + after_ms);
            }
        }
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

    /// How a stage takes the start object of an instance's encounter away.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Ends {
        /// The fight ends; the clean-up stage kills the spawns at its end.
        CleanUpEnd,
        /// The fight ends; the clean-up stage kills the spawns at its start.
        CleanUpStart,
        /// The players use the object, which ends its stage; the clean-up stage follows.
        Used,
    }

    /// One solid start object of an instance's encounter: its slice, its asset, its members and
    /// the length and the action of its encounter's clean-up stage.
    struct InstanceObject {
        slice: &'static str,
        asset: &'static str,
        members: &'static str,
        clean_up_s: u32,
        ends: Ends,
    }

    /// The core of the expedition's gate monolith at one difficulty.
    macro_rules! monolith_core {
        ($tier:literal, $asset:literal, $variant:literal) => {
            InstanceObject {
                slice: concat!(
                    "slices/darkness/events/general/core/darkness_core_major_monolith_dt",
                    $tier,
                    ".dynamicslice"
                ),
                asset: $asset,
                members: concat!(
                    r#"["010e0101"#,
                    $variant,
                    r#"", "020d010300000000000000000c3107", "030c010104",
                    "0483310103000000", "06b22d010200000000"]"#
                ),
                clean_up_s: 3,
                ends: Ends::Used,
            }
        };
    }

    /// The solid start objects that a stage of an instance's encounter spawns, build 25810808:
    /// - `EncounterCh02Typhon`: the fight stage spawns nine pillars; `Wave 2 - Clean Up`.
    /// - `DraculaEnc`: `Wave 0 - Setup` spawns the platform; `Wave 7 - CleanUp`.
    /// - `EncounterGateMadness`: `Wave_04 - Objective: Destroy Core`;
    ///   `Wave_05 - Cleanup: Monolith`.
    const INSTANCE_OBJECTS: [InstanceObject; 8] = [
        InstanceObject {
            slice: "slices/dungeon/raids/typhon_pillar.dynamicslice",
            asset: "5b98c7d8fe955376bf506ac3bce2238c",
            members: r#"["020d010300000000000000000c3107", "0483310103000000",
                "0583310103000000", "0683310103000000", "0783310103000000", "0883310103000000"]"#,
            clean_up_s: 5,
            ends: Ends::CleanUpEnd,
        },
        InstanceObject {
            slice: "slices/characters/trials/dracula/trial_quest_dracula_lillith_platform.dynamicslice",
            asset: "5034e758bffb5cffa88ce227eff948bc",
            members: r#"["010d010300000000000000000c3107"]"#,
            clean_up_s: 1,
            ends: Ends::CleanUpStart,
        },
        monolith_core!("1", "92295379f6c1582f9e80c4a7716c795d", "00"),
        monolith_core!("2", "c41ec9e7b7ca52198ef7dd151aec353c", "01"),
        monolith_core!("3", "3f911738a72355049e269fa64a6f1d0d", "02"),
        monolith_core!("4", "b82ba4e19c515071837c99b1a6f8eb3e", "03"),
        monolith_core!("5", "d11b802e2ca0572cbc54f64c6832ec38", "04"),
        monolith_core!("6", "84784d40d95e58a4b113628264e479d8", "05"),
    ];

    /// The time that stands for a boss fight.
    const FIGHT_S: u32 = 20;
    const FIGHT_MS: u64 = 20_000;

    impl InstanceObject {
        /// Its encounter at `at`: the stage that spawns it, then the clean-up.
        fn encounter(&self, at: Position) -> Encounter {
            let mut fight = timed_stage("Fight", FIGHT_S);
            fight.spawns = spawn_at(at);
            let mut clean_up = timed_stage("Clean Up", self.clean_up_s);
            match self.ends {
                Ends::CleanUpEnd => clean_up.end_actions.push(StageAction::KillSpawns),
                Ends::CleanUpStart | Ends::Used => {
                    clean_up.start_actions.push(StageAction::KillSpawns);
                }
            }
            if self.ends == Ends::Used {
                fight.objectives = vec![StageObjective {
                    time_limit_s: 0,
                    succeed_on_timeout: false,
                    failure: false,
                    kind: ObjectiveSpec::SliceDestroyed {
                        target: Some(0),
                        required: 1,
                    },
                }];
            }
            encounter_at(at, self.slice, vec![fight, clean_up])
        }
    }

    /// No solid object of an instance locks its group in: its body goes with the reset after a
    /// wipe, stands again on the next try, and goes for good with the step that ends its
    /// encounter.
    #[test]
    fn an_instance_s_solid_objects_go_after_a_wipe_and_after_their_step() {
        const EAST_M: f32 = 5.0;
        for object in &INSTANCE_OBJECTS {
            let slice = object.slice;
            let table = TownProps::parse(&format!(
                r#"{{"props": [{{"asset": "{}", "slice": "{slice}", "members": {}}}]}}"#,
                object.asset, object.members
            ))
            .expect("table");
            let mut world = world_of(object.asset, &table, false);
            let mut at = player_at(&mut world);
            at.x += EAST_M;
            world.instance_sim = true;
            world.dungeon_run = Some(DungeonRun::new(
                Uuid::nil(),
                script_of_one(object.encounter(at)),
            ));
            world.last_now_ms = NOW_MS;
            play_to(&mut world, NOW_MS + STEP_MS);
            let (first, body) = object_and_body(&world, at);
            assert!(first.is_some() && body, "{slice} stands");

            let alive = *vitals(&mut world);
            vitals(&mut world).health.take(u32::MAX);
            let wiped_ms = world.last_now_ms + STEP_MS;
            play_to(&mut world, wiped_ms + GRACE_MS - STEP_MS);
            assert_eq!(object_and_body(&world, at), (first, true), "{slice}: grace");
            play_to(&mut world, wiped_ms + GRACE_MS);
            assert_eq!(object_and_body(&world, at), (None, false), "{slice}: reset");

            *vitals(&mut world) = alive;
            play_to(&mut world, wiped_ms + GRACE_MS + STEP_MS);
            let (second, body) = object_and_body(&world, at);
            assert!(second.is_some() && body, "{slice} stands on the next try");
            assert_ne!(second, first);

            if object.ends == Ends::Used {
                let now_ms = world.last_now_ms;
                let core = second.expect("the core");
                world.encounter_objects.gathered(core, now_ms);
            }
            let clean_up_ms = u64::from(object.clean_up_s) * 1_000;
            let ended_ms = world.last_now_ms + FIGHT_MS + clean_up_ms + STEP_MS;
            play_to(&mut world, ended_ms);
            assert_eq!(object_and_body(&world, at), (None, false), "{slice}: ended");
            play_to(&mut world, ended_ms + FIGHT_MS);
            assert_eq!(object_and_body(&world, at), (None, false), "{slice}: stays");
        }
    }

    /// In the game's own scripts each of [`INSTANCE_OBJECTS`] that a stage spawns meets a
    /// `KillSpawns` of a later top stage, which takes every spawn of the encounter.
    #[test]
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn each_solid_object_of_an_instance_has_a_later_clean_up_stage() {
        fn holds(encounter: &Encounter, stage: usize, wanted: usize) -> bool {
            stage == wanted
                || encounter.stages[stage]
                    .children
                    .iter()
                    .any(|child| holds(encounter, *child, wanted))
        }
        let scripts = DungeonScripts::load(&repo_layout()).expect("scripts");
        let mut seen: Vec<&str> = Vec::new();
        let instances = scripts
            .game_modes
            .iter()
            .filter(|(mode, _)| *mode != OPEN_WORLD_LEVEL);
        for encounter in instances.flat_map(|(_, script)| &script.encounters) {
            for (stage, def) in encounter.stages.iter().enumerate() {
                for path in def
                    .spawns
                    .iter()
                    .flat_map(|spawn| &encounter.targets[spawn.target].slices)
                    .map(|slice| slice.path.as_str())
                {
                    let Some(object) = INSTANCE_OBJECTS.iter().find(|object| object.slice == path)
                    else {
                        continue;
                    };
                    seen.push(object.slice);
                    let ended = encounter
                        .top_stages
                        .iter()
                        .skip_while(|top| !holds(encounter, **top, stage))
                        .skip(1)
                        .any(|top| {
                            let top = &encounter.stages[*top];
                            top.start_actions
                                .iter()
                                .chain(&top.end_actions)
                                .any(|action| *action == StageAction::KillSpawns)
                        });
                    assert!(ended, "{path} of {}", encounter.name);
                }
            }
        }
        for object in &INSTANCE_OBJECTS {
            assert!(seen.contains(&object.slice), "{} is spawned", object.slice);
        }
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
