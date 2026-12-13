// SPDX-License-Identifier: AGPL-3.0-or-later
//! The goal readers of the bot's world (plan step 5) on the retail ledgers of the recipes: the
//! retail connection's server messages go through a [`World`] as the bot reads its own, and what
//! the retail player did shows the goal was there to read.
#![cfg(feature = "local-data")]

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use client_bot::dungeon::Route;
use client_bot::recipe::{Proof, RECIPES_DIR, Recipe, read_recipes};
use client_bot::world::World;
use nw_capture::{RawMessage, SERVER_TO_CLIENT};
use nw_messages::arena::ArenaServerMsg;
use nw_messages::{MemberState, NO_GATHERABLE};
use nw_rep_client::own_state::{own_members, server_envelopes};
use nw_rep_client::rep::Received;

fn recipes() -> Vec<Recipe> {
    read_recipes(Path::new(RECIPES_DIR)).expect("the recipes read")
}

fn proof(name: &str) -> Proof {
    recipes()
        .into_iter()
        .find(|recipe| recipe.name == name)
        .map(|recipe| recipe.proof)
        .expect("the recipe is there")
}

/// Reads the server message `message` into `world`, as the bot does; a message the world
/// cannot read is left out, as the bot leaves it.
fn read(world: &mut World, message: &RawMessage) {
    if message.direction != SERVER_TO_CLIENT {
        return;
    }
    for envelope in server_envelopes(&message.payload).expect("the payload reads") {
        let _ = world.read(&Received {
            channel: message.channel,
            envelope,
        });
    }
}

#[test]
fn the_duel_opponent_is_the_one_player_of_the_other_team() {
    let proof = proof("duel");
    let mut world = World::default();
    let mut opponents = BTreeSet::new();
    for message in common::proof_messages(&proof) {
        read(&mut world, &message);
        let now: Vec<u64> = world.opponents().map(|(entity, _)| entity).collect();
        assert!(now.len() <= 1, "a duel has one opponent: {now:?}");
        opponents.extend(now);
    }
    assert_eq!(
        opponents.len(),
        1,
        "the duels of the connection have one opponent"
    );
}

/// A node the own gathering state names (retail names it once the gather ends) was a healthy
/// gatherable in view before, when retail sent it with a place (a spawned node); a node of the
/// level's own plants comes as its id alone, with no place, and a skinned mob is no node.
#[test]
fn a_gathered_node_with_a_place_is_a_gatherable_in_view() {
    let connections: BTreeSet<(String, String)> = recipes()
        .into_iter()
        .map(|recipe| (recipe.proof.ledger, recipe.proof.connection))
        .collect();
    let mut gathered = 0_usize;
    let mut placed = 0_usize;
    for (ledger, connection) in connections {
        let proof = Proof {
            ledger,
            connection,
            ..Proof::default()
        };
        let mut world = World::default();
        let mut named = BTreeSet::new();
        let mut were_gatherables = BTreeSet::new();
        for message in common::proof_messages(&proof) {
            let nodes: Vec<u64> = (message.direction == SERVER_TO_CLIENT)
                .then(|| server_envelopes(&message.payload).expect("the payload reads"))
                .into_iter()
                .flatten()
                .flat_map(|envelope| own_members(&envelope).unwrap_or_default())
                .filter_map(|member| match member.state {
                    MemberState::Gathering(state) => state.gatherable,
                    _ => None,
                })
                .filter(|node| *node != NO_GATHERABLE)
                .collect();
            read(&mut world, &message);
            were_gatherables.extend(world.gatherables().filter_map(|(_, seen)| seen.facet));
            for node in nodes {
                if named.insert(node) {
                    gathered += 1;
                    let placed_card = world
                        .entities()
                        .values()
                        .any(|seen| seen.facet == Some(node) && seen.place.is_some() && !seen.mob);
                    if placed_card {
                        placed += 1;
                        assert!(
                            were_gatherables.contains(&node),
                            "{}: node {node:#x} was a gatherable in view",
                            proof.ledger
                        );
                    }
                }
            }
        }
    }
    assert!(gathered > 0, "a recipe connection gathers");
    assert!(placed > 0, "a gathered node came with a place");
}

#[test]
fn the_quest_pois_have_places_in_view() {
    let proof = proof("interact");
    let mut world = World::default();
    let mut most = 0;
    for message in common::proof_messages(&proof) {
        read(&mut world, &message);
        most = most.max(world.quest_places().len());
    }
    assert!(most > 0, "a quest POI of the own objectives comes in view");
}

/// How near the retail player stands to the mob it fights, at most, m.
const HIT_REACH_M: f32 = 5.0;

#[test]
fn the_enemies_a_retail_player_fights_come_within_reach() {
    for name in ["light_attack", "sheathe_and_draw"] {
        let proof = proof(name);
        let mut world = World::default();
        let mut nearest = f32::INFINITY;
        for message in common::proof_messages(&proof) {
            read(&mut world, &message);
            let Some(own) = world.own_place() else {
                continue;
            };
            nearest = world
                .enemies()
                .filter_map(|(_, seen)| seen.place)
                .map(|place| (place.x - own.x).hypot(place.y - own.y))
                .fold(nearest, f32::min);
        }
        assert!(
            nearest <= HIT_REACH_M,
            "{name}: the nearest enemy came {nearest} m near"
        );
    }
}

/// The answers of a retail soul trial read as the dungeon run reads them: the allowed answer to
/// the ask, the queued instance, then the player in it, then out of it after its leave.
#[test]
fn a_retail_run_reads_as_the_dungeon_run_waits_for_it() {
    let proof = proof("dungeon_ask");
    let mut world = World::default();
    let (mut allowed, mut queued, mut inside, mut out_again) = (false, false, false, false);
    for message in common::proof_messages(&proof) {
        read(&mut world, &message);
        allowed |= world.take_arena_answers().iter().any(|answer| {
            matches!(
                answer,
                ArenaServerMsg::RemoteInteractResult { allowed: true, .. }
            )
        });
        queued |= allowed && world.queued();
        inside |= queued && world.in_arena();
        out_again |= inside && !world.in_arena();
    }
    assert!(allowed, "the ask was allowed");
    assert!(queued, "the instance was queued after the answer");
    assert!(inside, "the player stood in the instance after the queue");
    assert!(out_again, "the player stood outside after its leave");
}

/// A retail group expedition run sets its end time in a game mode state the player sees, while
/// the player stands in the instance. The client keeps one world through its handoffs: the
/// connections of the ledger go through one [`World`] in order.
#[test]
fn a_retail_expedition_shows_its_run_end() {
    const DEPTHS_RUN: &str = "ow captures extracted/the_depths_group_run_tank_pov-0482c75e657c3b98/the_depths_group_run_tank_pov/dtls/ledger.bin";
    let bytes = std::fs::read(common::captures_dir().join(DEPTHS_RUN)).expect("the ledger reads");
    let mut world = World::default();
    let mut ended_inside = false;
    for span in nw_capture::connections(&bytes).expect("the connections read") {
        let messages = nw_capture::connection_messages(&bytes, span.id)
            .expect("the connection reads")
            .messages;
        for message in &messages {
            read(&mut world, message);
            ended_inside |= world.take_run_end() && world.in_arena();
        }
    }
    assert!(
        ended_inside,
        "the run's end came while the player was inside"
    );
}

/// A retail run through Amrine and the dungeon script file give a route that walks the retail
/// player's way: from the instance's start it goes north round the wall, not straight east to
/// the first encounter.
#[test]
fn a_retail_walk_and_the_dungeon_script_file_give_a_run_its_route() {
    const SCRIPTS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../local-data/content/25810808/instances/dungeon-scripts.json"
    );
    const AMRINE_RUN: &str = "ow captures extracted/01-Amrine_Excavation-7f9a78dd54b66ed2/EXP-Amrine Excavation/ledger.bin";
    const GAME_MODE: &str = "DungeonAmrine";
    const AMRINE_ENCOUNTERS: usize = 6;
    /// Where the instance puts a player (the own place of a live run).
    const START: [f32; 2] = [660.3, 670.7];
    let walk = common::captures_dir().join(AMRINE_RUN);
    let mut route = Route::read(Path::new(SCRIPTS), GAME_MODE, &walk).expect("the route reads");
    assert_eq!(route.len(), AMRINE_ENCOUNTERS);
    let first = route.next(START).expect("the walk has a point");
    assert!(first[1] > START[1], "the walk goes north first: {first:?}");
    assert!(Route::read(Path::new(SCRIPTS), "NoSuchGameMode", &walk).is_err());
}
