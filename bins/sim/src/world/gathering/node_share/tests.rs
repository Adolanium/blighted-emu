// SPDX-License-Identifier: AGPL-3.0-or-later

use nw_bus::LayerId;
use nw_world::collision::SliceState;

use super::super::tests::{
    CANNON_REF_BYTE, CANNON_RESPAWN_MS, OFF_MS, ON_MS, POINT_EAST_M, TELEPORT_MS, admitted_at,
    cannon_timeline, cannon_wall_world, fire_cannon, place_cannon, request, stands_at,
};
use super::*;
use crate::world::Placement;
use crate::world::tests::{BORDER_X, NOW, slot, table};

/// In front of the line of the two sims, on the side of `sim-a`.
const BY_LINE_X: f32 = BORDER_X - 1.0;
/// The clock of `sim-b` is this far from the one of `sim-a`: each sim starts its own.
const OTHER_CLOCK_MS: u64 = 700_000;
/// How long a message is on its way in these tests.
const ON_THE_WAY_MS: u64 = 40;
const UNIX_NOW_MS: u64 = 1_800_000_000_000;
const PLAYER_A: u64 = 1;
const VEIN_REF: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
const VEIN_POINT: usize = 0;
/// The ids of a node both sims know, by the order in which each met it.
const FIRST_REF: [u8; RAW_ID_LEN] = [8; RAW_ID_LEN];

/// The same Unix time as sim ms [`NOW`] of `sim-a`.
fn on_clock(world: &mut SimWorld, now_ms: u64) {
    world.set_server_time(now_ms, UNIX_NOW_MS - SERVER_EPOCH_UNIX_MS);
}

/// `sim-a` and `sim-b` beside each other, each with the test cannon at the line and a player in
/// its wall.
fn cannon_sims() -> [(SimWorld, Entity, Position); 2] {
    ["sim-a", "sim-b"].map(|name| {
        let (mut world, entity, at, _) = cannon_wall_world(BY_LINE_X, cannon_timeline);
        world.me = slot(name);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        place_cannon(&mut world);
        (world, entity, at)
    })
}

/// The server clock also moves between two ticks. The pair was mixed, and a node's time then ran
/// late by the part of a tick.
#[test]
fn the_unix_time_is_right_between_two_ticks() {
    const PART_OF_A_TICK_MS: u64 = 20;
    let [(mut world, ..), _] = cannon_sims();
    on_clock(&mut world, NOW);
    let later_ms = NOW + PART_OF_A_TICK_MS;
    let later_unix_ms = UNIX_NOW_MS + PART_OF_A_TICK_MS;
    world.set_server_time(later_ms, later_unix_ms - SERVER_EPOCH_UNIX_MS);
    assert_eq!(world.unix_clock()(later_ms), later_unix_ms);
}

/// A cannon that a player of one sim fires opens the wall of the sim next to it at the same time,
/// sends the player in its gap out, closes the wall and grows back: live 2026-12-23 22:12:02 UTC
/// the wall of the second sim stayed closed.
#[test]
fn a_cannon_fired_on_one_sim_plays_on_the_sim_beside_it() {
    let [(mut a, player, _), (mut b, other, at)] = cannon_sims();
    let cannon = facet_of_raw_id(&[CANNON_REF_BYTE; RAW_ID_LEN]);
    on_clock(&mut a, NOW);
    let fired_ms = fire_cannon(&mut a, player);
    let news = a.take_node_news();
    let [(to, news)] = news.as_slice() else {
        panic!("one message: {news:?}");
    };
    assert_eq!(*to, slot("sim-b").id);
    assert!(a.take_node_news().is_empty(), "told once");

    let came_ms = fired_ms + ON_THE_WAY_MS;
    let on_b = |on_a_ms: u64| on_a_ms + OTHER_CLOCK_MS;
    b.node_news_arrived(news, on_b(came_ms), UNIX_NOW_MS + came_ms - NOW);
    let states = Arc::clone(&b.entity_states);
    assert_eq!(states.state_of(cannon), Some(SliceState::Healthy));
    assert!(b.nodes.nodes[0].depleted(), "used");
    b.gathers_due(on_b(fired_ms + OFF_MS));
    assert_eq!(states.state_of(cannon), Some(SliceState::Depleted), "open");
    assert_eq!(stands_at(&b, other), at, "in the gap");
    b.gathers_due(on_b(fired_ms + TELEPORT_MS));
    assert!(
        stands_at(&b, other).x - at.x > POINT_EAST_M - 0.01,
        "sent out"
    );
    b.gathers_due(on_b(fired_ms + ON_MS));
    assert_eq!(states.state_of(cannon), Some(SliceState::Healthy), "closed");
    b.gathers_due(on_b(fired_ms + CANNON_RESPAWN_MS));
    assert!(!b.nodes.nodes[0].depleted(), "ready again");
    assert!(b.take_node_news().is_empty(), "news does not come back");
}

/// A sim that hears late of a shot has the wall where the timeline has it by then.
#[test]
fn late_news_of_a_shot_opens_the_wall_at_once() {
    const LATE_MS: u64 = 10_000;
    let [(mut a, player, _), (mut b, ..)] = cannon_sims();
    let cannon = facet_of_raw_id(&[CANNON_REF_BYTE; RAW_ID_LEN]);
    on_clock(&mut a, NOW);
    let fired_ms = fire_cannon(&mut a, player);
    let (_, news) = a.take_node_news().pop().expect("news");
    let now_ms = fired_ms + LATE_MS;
    b.node_news_arrived(&news, now_ms, UNIX_NOW_MS + now_ms - NOW);
    assert_eq!(b.entity_states.state_of(cannon), Some(SliceState::Depleted));
}

/// The state of a node stays on its layer.
#[test]
fn news_of_another_layer_changes_nothing() {
    let [(mut a, player, _), (mut b, ..)] = cannon_sims();
    on_clock(&mut a, NOW);
    fire_cannon(&mut a, player);
    let (_, mut news) = a.take_node_news().pop().expect("news");
    news.layer = LayerId::try_from(2).expect("a layer");
    b.node_news_arrived(&news, NOW, UNIX_NOW_MS);
    assert!(b.nodes.nodes.is_empty());
}

/// Far from a line nobody has to know.
#[test]
fn a_node_far_from_a_line_is_not_told() {
    let (mut world, player) = admitted_at(0.0);
    world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
    fire_cannon(&mut world, player);
    assert!(world.take_node_news().is_empty());
}

/// A node that a player of the other sim gathers is in use here, until that player stops.
#[test]
fn a_node_in_use_on_one_sim_is_in_use_on_the_other() {
    let at = Position {
        x: BY_LINE_X,
        y: 10.0,
        z: 50.0,
    };
    let [(mut a, ..), (mut b, ..)] = cannon_sims();
    a.nodes
        .join(VEIN_REF, VEIN_POINT, at, PLAYER_A, None, None)
        .expect("free");
    let mut tell = |a: &mut SimWorld| {
        for (_, news) in a.take_node_news() {
            b.node_news_arrived(&news, NOW, UNIX_NOW_MS);
        }
        let taken = b
            .nodes
            .join(VEIN_REF, VEIN_POINT, at, PLAYER_A + 1, None, None);
        b.nodes.release(&VEIN_REF, PLAYER_A + 1);
        taken
    };
    assert_eq!(tell(&mut a), Err(NodeBusy::Gathered));
    a.nodes.release(&VEIN_REF, PLAYER_A);
    assert_eq!(tell(&mut a), Ok(1));
}

/// Two players of two sims start on the same node before either sim hears of the other: the one
/// who started first keeps it on both.
#[test]
fn the_first_of_two_gathers_of_a_node_keeps_it() {
    const LATER_MS: u64 = 10;
    let [(mut a, player_a, _), (mut b, player_b, _)] = cannon_sims();
    let asks = |world: &mut SimWorld, player, now_ms| {
        on_clock(world, NOW);
        let kind = world.content.gatherables.iter().next().expect("one");
        let request = request(1, CANNON_REF_BYTE, &kind.id.clone());
        world.gather_open_world(player, PLAYER_A, request, &[], now_ms);
        assert_eq!(world.open_gathers.len(), 1);
    };
    asks(&mut a, player_a, NOW);
    asks(&mut b, player_b, NOW + LATER_MS);
    let (_, from_a) = a.take_node_news().pop().expect("news");
    let (_, from_b) = b.take_node_news().pop().expect("news");
    a.node_news_arrived(&from_b, NOW + LATER_MS, UNIX_NOW_MS + LATER_MS);
    b.node_news_arrived(&from_a, NOW + LATER_MS, UNIX_NOW_MS + LATER_MS);
    assert_eq!(a.open_gathers.len(), 1, "the first");
    assert!(b.open_gathers.is_empty(), "the second");
}

/// The first mob of `sim-b`, and the two sims beside each other: `sim-b` holds it dead at the line,
/// `sim-a` shows it as the mob of the sim beside it.
fn corpse_sims() -> ([SimWorld; 2], u64) {
    use crate::world::tests::{SERVER_TIME, test_spawn, world_with_spawns};
    const PAST_LINE_X: f32 = BORDER_X + 1.0;
    let mob = crate::mobs::mob_entity(0);
    let [mut a, mut b] = ["sim-a", "sim-b"].map(|name| {
        let mut world = world_with_spawns(vec![test_spawn(PAST_LINE_X)]);
        world.me = slot(name);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world
    });
    crate::world::tests::join(&mut b, PLAYER_A + 1, PAST_LINE_X + 1.0);
    b.tick(NOW, SERVER_TIME).expect("tick");
    let body = b.mobs.get_mut(mob).expect("the mob of its own sim");
    body.health.take(body.health.max());
    b.mobs.died(mob, NOW);
    let (_, at, state) = b
        .mobs
        .awake_states()
        .find(|(entity, ..)| *entity == mob)
        .expect("its corpse");
    let ghost = nw_bus::Ghost {
        entity: mob,
        position: at.into(),
        mob: Some(state),
        player: None,
    };
    a.set_ghosts(&slot("sim-b").id, vec![ghost], NOW);
    for world in [&mut a, &mut b] {
        on_clock(world, NOW);
    }
    ([a, b], mob)
}

/// `from` tells `to` its news.
fn tell(from: &mut SimWorld, to: &mut SimWorld) {
    for (_, news) in from.take_node_news() {
        to.node_news_arrived(&news, NOW, UNIX_NOW_MS);
    }
}

/// An animal that died past the line can be skinned from this side, once: its own sim hears of it.
#[test]
fn a_corpse_of_the_next_sim_is_skinned_once_for_both() {
    let ([mut a, mut b], mob) = corpse_sims();
    assert!(a.mobs.health(mob).is_none(), "not a mob of this sim");
    assert!(a.start_skinning(mob, PLAYER_A).is_ok(), "its corpse shows");
    a.skinned.insert(mob, NOW);
    a.corpse_share.changed(mob);
    assert!(b.start_skinning(mob, PLAYER_A + 1).is_ok(), "not told yet");
    tell(&mut a, &mut b);
    assert!(b.start_skinning(mob, PLAYER_A + 1).is_err(), "told");
    assert_eq!(b.skinned.get(&mob), Some(&NOW));
    a.forget_gone_corpses();
    assert!(a.skinned.contains_key(&mob), "it still lies there");
    a.set_ghosts(&slot("sim-b").id, Vec::new(), NOW);
    a.forget_gone_corpses();
    assert!(a.skinned.is_empty(), "it is gone");
}

/// A corpse in work on one sim is refused on the other one, until its skinner stops.
#[test]
fn a_corpse_in_work_on_one_sim_is_in_work_on_the_other() {
    let ([mut a, mut b], mob) = corpse_sims();
    let in_work = |state| NodeNews {
        from: slot("sim-a").id,
        layer: LayerId::FIRST,
        nodes: Vec::new(),
        corpses: vec![SharedCorpse { mob, state }],
    };
    let since = SharedCorpseState::InWork {
        since_unix_ms: UNIX_NOW_MS,
    };
    b.node_news_arrived(&in_work(since), NOW, UNIX_NOW_MS);
    assert!(b.start_skinning(mob, PLAYER_A + 1).is_err(), "in work");
    b.node_news_arrived(&in_work(SharedCorpseState::Whole), NOW, UNIX_NOW_MS);
    assert!(b.start_skinning(mob, PLAYER_A + 1).is_ok(), "stopped");
    // a sim that did not hear of a skinning is told again
    b.skinned.insert(mob, NOW);
    b.node_news_arrived(&in_work(since), NOW, UNIX_NOW_MS);
    tell(&mut b, &mut a);
    assert!(a.start_skinning(mob, PLAYER_A).is_err(), "told again");
}

/// A player who gathers past the line stays on its sim until the gather ends: the next sim would
/// not end it, and the node and its loot were lost.
#[test]
fn a_gatherer_is_handed_over_after_its_gather() {
    const PAST_M: f32 = 50.0;
    let [(mut a, player, at), _] = cannon_sims();
    on_clock(&mut a, NOW);
    let cannon = a.content.gatherables.iter().next().expect("one").id.clone();
    a.gather_open_world(
        player,
        PLAYER_A,
        request(1, CANNON_REF_BYTE, &cannon),
        &[],
        NOW,
    );
    let end_ms = a.open_gathers.first().expect("the cannon is used").end_ms;
    let past = Position {
        x: at.x + PAST_M,
        ..at
    };
    a.place_player(player, past, None, Placement::Stand, NOW);
    // its client has the move
    a.world.get_mut::<Player>(player).expect("player").moved = false;
    assert!(a.start_handoffs(NOW).is_empty(), "it gathers");
    a.gathers_due(end_ms);
    assert_eq!(a.start_handoffs(end_ms).len(), 1);
}

/// Two sims that met the nodes in another order give a node the same slot key: a handed-over
/// player's client keeps the right node in each slot.
#[test]
fn a_node_has_one_slot_key_on_every_sim() {
    const POINTS: [usize; 2] = [40, 41];
    let at = Position {
        x: BY_LINE_X,
        y: 10.0,
        z: 50.0,
    };
    let [first, second] = [[0, 1], [1, 0]].map(|order| {
        let mut nodes = Nodes::default();
        for index in order {
            let node = [FIRST_REF, VEIN_REF][index];
            nodes
                .join(
                    node,
                    POINTS[index],
                    at,
                    PLAYER_A,
                    Some(NodeLayout::Plant),
                    None,
                )
                .expect("free");
        }
        let mut numbers: Vec<([u8; RAW_ID_LEN], u64)> = nodes
            .nodes
            .iter()
            .map(|node| (node.gde_ref, GATHERABLE_ENTITY_BASE + node.point as u64))
            .collect();
        numbers.sort_unstable();
        let mut shown: Vec<u64> = nodes.numbers_near(at, 1.0).collect();
        shown.sort_unstable();
        assert!(numbers.iter().all(|(_, number)| shown.contains(number)));
        numbers
    });
    assert_eq!(first, second);
}
