// SPDX-License-Identifier: AGPL-3.0-or-later
//! The goal readers of the bot's world (plan step 5) on the retail ledgers of the recipes: the
//! retail connection's server messages go through a [`World`] as the bot reads its own, and what
//! the retail player did shows the goal was there to read.
#![cfg(feature = "local-data")]

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use client_bot::recipe::{Proof, RECIPES_DIR, Recipe, read_recipes};
use client_bot::world::World;
use nw_capture::{RawMessage, SERVER_TO_CLIENT};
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
