// SPDX-License-Identifier: AGPL-3.0-or-later

use nw_messages::projectile_state::COLLIDED_FLAGS;
use nw_sim_core::LevelGround;
use nw_sim_core::test_support::FlatGround;
use nw_world::collision::{Body as Solid, Geometry, IDENTITY_AFFINE, LevelCollision};
use nw_world::collision_index::CollisionIndex;

use super::super::tests::{CANNON_RESPAWN_MS, NUMBER, admitted_at};
use super::*;
use crate::placed_points::PlacedPoints;
use crate::world::Placement;
use crate::world::tests::{NOW, SERVER_TIME, admit_at, connection};

/// The first cannon's `GdeRef`, `canonfire_marked`: its first eight bytes are its entity, the other
/// way round.
const CANNON_REF: [u8; RAW_ID_LEN] = 0x5b2a_8ab9_37bd_ca61_0000_0000_0000_0000_u128.to_be_bytes();
/// Its 2900, 131.430 s.
const RETAIL_2900: &str = "694c8ae037ef5b1c61cabd37b98a2a5b";
/// The projectile state of its ball's card, 131.457 s.
const RETAIL_BALL: &str =
    "0210018545f4177d4561b533231e4b57ce6245b19861cabd37b98a2a5bb9030304d43b530006";
/// Where its ball hit, 131.865 s.
const RETAIL_IMPACT: [f32; 3] = [7_816.12, 3_602.306, 188.203];
/// The ticks of the sim, ms.
const TICK_MS: u64 = 33;
const FAR_PLAYER: u64 = 2;

/// A world with the first retail cannon, a wall where its ball hit, a player at the cannon and one
/// far from it.
fn cannon_world() -> SimWorld {
    const WALL_HALF_M: f32 = 2.0;
    let point = position_of(CANNON_BALLS[0].point);
    let (mut world, player) = admitted_at(0.0);
    world
        .admit(&admit_at(FAR_PLAYER, 0.0, true), NOW, SERVER_TIME)
        .expect("admit");
    let mut content = (*world.content).clone();
    content.gather_points = PlacedPoints::of([(0, point)]);
    world.content = Arc::new(content);
    let [x, y, z] = RETAIL_IMPACT;
    let mut place = IDENTITY_AFFINE;
    place[0][3] = x;
    place[1][3] = y - WALL_HALF_M;
    place[2][3] = z;
    let wall = CollisionIndex::new(LevelCollision {
        geometries: vec![Geometry::Box {
            half_extents: [WALL_HALF_M; 3],
        }],
        bodies: vec![Solid { geometry: 0, place }],
        ..LevelCollision::default()
    });
    world.ground = Arc::new(LevelGround::new(FlatGround(point.z), Arc::new(wall)));
    world.place_player(player, point, None, Placement::Stand, NOW);
    world.combat_messages.clear();
    world
}

/// The cannon of `world` is harvested at [`NOW`].
fn harvest(world: &mut SimWorld) {
    let point = position_of(CANNON_BALLS[0].point);
    world
        .nodes
        .join(
            CANNON_REF,
            0,
            point,
            NUMBER,
            Some(NodeLayout::BreakingWallsCannon),
            None,
        )
        .expect("free");
    let harvest = HarvestTime {
        at_ms: NOW,
        unix_ms: 0,
    };
    world
        .nodes
        .deplete(&CANNON_REF, harvest, NOW + CANNON_RESPAWN_MS);
}

/// The members of the entities of `world` near the wall, without the players and the nodes.
fn shown(world: &SimWorld) -> Vec<Vec<BundleMember>> {
    const NEAR_M: f32 = 20.0;
    let slot = Slot {
        interest: 1,
        new: true,
    };
    world
        .stations
        .numbers_near(position_of(RETAIL_IMPACT), NEAR_M)
        .filter_map(|number| world.stations.group(number, slot))
        .map(|group| group.members)
        .collect()
}

/// The hex of `member` as it goes out.
fn hex_of(member: &BundleMember) -> String {
    hex::encode(member.encode().expect("encodes"))
}

/// A harvested cannon sends retail's messages in retail's order and at its times: the timeline
/// starts, the 2900 goes to the players near it, the ball's card has retail's bytes, and the ball
/// hits at retail's place, where the impact slice comes. The windows are the least and the most of
/// the 8 uses in the module doc, one tick wider.
#[test]
fn a_cannon_s_shot_has_retail_s_messages_places_and_times() {
    const SHOWN_MS: (u64, u64) = (47, 70);
    const SHOT_SEEN_MS: (u64, u64) = (2_000, 2_068);
    const IMPACT_AFTER_SHOT_MS: (u64, u64) = (399, 464);
    const NEAR_M: f32 = 0.01;
    let within = |ms: u64, (least, most): (u64, u64)| {
        assert!(
            (least.saturating_sub(TICK_MS)..=most + TICK_MS).contains(&ms),
            "{ms} ms is not in {least} to {most}"
        );
    };
    let mut world = cannon_world();
    harvest(&mut world);
    let (mut starts, mut shot, mut impact) = (None, None, None);
    for tick in 0..=(SHOT_SEEN_MS.1 + 1_000) / TICK_MS {
        let ms = tick * TICK_MS;
        world.gathers_due(NOW + ms);
        world.tick_shot_entities(NOW + ms);
        if world.nodes.nodes[0].timeline.is_some_and(|play| play.shown) {
            starts.get_or_insert(ms);
        }
        let sent = std::mem::take(&mut world.combat_messages);
        if let [out] = sent.as_slice() {
            assert_eq!(out.connection, connection(NUMBER));
            assert!(hex::encode(&out.envelopes[0]).ends_with(RETAIL_2900));
            assert_eq!(shot.replace(ms), None, "one shot");
            let [ball] = shown(&world).try_into().expect("the ball alone");
            assert!(matches!(ball[1].state, MemberState::Ownership(_)));
            assert_eq!(hex_of(&ball[2]), RETAIL_BALL);
        } else {
            assert!(sent.is_empty(), "for the player near the cannon alone");
        }
        if impact.is_none() {
            let entities = shown(&world);
            let hit = entities
                .iter()
                .flatten()
                .find_map(|member| match member.state {
                    MemberState::Projectile(state) if state.flags == Some(COLLIDED_FLAGS) => {
                        state.position
                    }
                    _ => None,
                });
            if let Some(at) = hit {
                impact = Some(ms);
                assert!(
                    (at.x - RETAIL_IMPACT[0]).hypot(at.y - RETAIL_IMPACT[1]) < NEAR_M,
                    "{at:?}"
                );
                assert_eq!(entities.len(), 2, "the impact slice comes with it");
            }
        }
    }
    let shot = shot.expect("it fires");
    within(starts.expect("the timeline starts"), SHOWN_MS);
    within(shot, SHOT_SEEN_MS);
    within(impact.expect("the ball hits") - shot, IMPACT_AFTER_SHOT_MS);
}

/// A sim that hears of the use after the shot fires nothing, and one that hears before fires at the
/// shot's own time.
#[test]
fn a_use_that_is_heard_of_late_does_not_fire_again() {
    const LATE_MS: u64 = TIMELINE_CLOCK_MS + SHOT_MS + 1;
    let fires = |ago_ms: u64, at_ms: u64| {
        let mut play = CannonPlay::of_harvest(NOW, ago_ms).expect("it plays");
        std::iter::from_fn(|| play.step(at_ms).filter(|step| *step != CannonStep::End))
            .any(|step| step == CannonStep::Fire)
    };
    let shot_ms = NOW + TIMELINE_CLOCK_MS + SHOT_MS;
    assert!(!fires(0, shot_ms - 1));
    assert!(fires(0, shot_ms));
    assert!(fires(TICK_MS, shot_ms - TICK_MS));
    assert!(!fires(LATE_MS, NOW + SHOT_MS));
}

/// On the level's own solids the four balls of the captures hit where retail's did.
#[cfg(feature = "local-data")]
#[test]
fn the_balls_hit_the_level_where_retail_s_did() {
    const RETAIL: [[f32; 3]; 4] = [
        RETAIL_IMPACT,
        [7_798.625, 3_566.071, 187.562],
        [9_691.837, 7_621.734, 331.952],
        [9_837.971, 7_691.343, 366.688],
    ];
    /// The cannons' level entities, in the order of [`CANNON_BALLS`].
    const CANNONS: [u64; 6] = [
        0x61ca_bd37_b98a_2a5b,
        0xe9b7_b1dd_e9b4_524b,
        0x6d9a_05f1_ff2f_895b,
        0x7402_8956_110a_f223,
        0x2737_c0b1_7c9a_55a3,
        0xc4ef_1b2d_7f5b_a0c3,
    ];
    const NEAR_M: f32 = 0.1;
    let (level, _) = nw_sim_core::test_support::installed_player_ground(
        nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
    );
    let hits: Vec<_> = CANNON_BALLS
        .iter()
        .zip(CANNONS)
        .map(|(ball, cannon)| ball.flight().hit(cannon, &level))
        .collect();
    for (hit, retail) in hits.iter().zip(RETAIL) {
        let at = hit.expect("the wall stands").at;
        assert!(
            at.horizontal_distance(position_of(retail)) < NEAR_M
                && (at.z - retail[2]).abs() < NEAR_M,
            "{hits:?}"
        );
    }
    assert!(hits.iter().all(Option::is_some), "{hits:?}");
}
