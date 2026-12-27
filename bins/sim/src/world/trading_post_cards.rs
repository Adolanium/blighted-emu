// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spawn groups of the settlements' trading posts (trading post card study, 2026-11-10).
//!
//! A settlement's trading post is not a level object: the retail server spawns it as an entity
//! of its own (slice asset [`TRADING_POST_ASSET`], an id made per world) and the client shows
//! its interaction only with that card. Without it a player found no trading post in a town and
//! the quest step `12A_MSQ_03_VaultTutorial_Trader` (open the `Contracts` screen) never ended
//! (live 2026-11-09). Observed in 932 retail cards of 13 settlements: the card, the buildable
//! controller (component 1), the place (2), the ownership (3), the trading post state (4), the
//! placement obstruction (5) and two interact states (6 and 7); retail sends them in any order.
//! On the same point retail spawns the trading post's building ([`TRADING_POST_BUILDING`]).
//! The places of both come from the town stations table
//! ([`nw_content::town_stations::TownStations::trading_posts`]).
//!
//! The building's steps, floors and walls stand in every player's ground ([`solids`]): the open
//! world's collision keeps them as a deferred slice at the origin of the building's own frame,
//! and each building's place moves and turns them. Without them the server's body walked
//! through the steps on the terrain under the building (live 2026-12-08 16:51:19 to 16:51:58
//! UTC). The level's own `settlement_trading_post_master` slice on the trading post's point is
//! not what the client shows: with its solids the server held the body on its floor at 112.17 m
//! inside while the client stood on the building's at 112.70 m, stopped the body at its rails
//! where the client walked on the terrain, and let it run where the building has walls (live
//! 2026-12-09, Monarch's Bluffs, patched client trace: 370 client places on the building's
//! floors against 172 on the master slice's).
//!
//! The trading post state holds the counts of the world's buy and sell orders. This server
//! keeps no such counts in the sim, so it sends 0 and 0 (Unknown: what the client shows from
//! them; the search answers carry the orders themselves).

use nw_content::town_stations::TownTradingPost;
use nw_messages::buildables::{BuildableControllerState, PlacementObstructionState};
use nw_messages::items::FIRST_VERSION;
use nw_messages::keyed_list::KeyedList;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    AssetId, BundleMember, InteractState, MemberState, PositionInTheWorldReplicatedState,
};
use nw_world::collision::Body;
use nw_world::settlements::TRADING_POST_BUILDING;

use super::crafting::{CHECK_FOUNDATION_EVENTS, Station, dynamic_ref, unowned};
use super::town_props::{spawned_station, station_of};
use super::town_stations::{card_solids, place_state};
use crate::asset_solids::SliceSolids;

/// The trading post slice of the asset catalog, as every retail card names it.
const TRADING_POST_ASSET: AssetId = AssetId {
    id: [
        0xd0, 0xb3, 0x6b, 0xdd, 0x2d, 0x6d, 0x55, 0x01, 0x8b, 0xba, 0x77, 0xd9, 0x7f, 0x35, 0xb3,
        0xee,
    ],
    sub_id: 2,
};
/// Names the ids this server makes for trading posts.
const TRADING_POST_NAMESPACE: u64 = 0x7472_6164_696e_6770;
/// The components of the group's states.
const BUILDABLE_COMPONENT: u64 = 1;
const PLACE_COMPONENT: u64 = 2;
const OWNERSHIP_COMPONENT: u64 = 3;
const TRADING_POST_COMPONENT: u64 = 4;
const OBSTRUCTION_COMPONENT: u64 = 5;
const INTERACT_COMPONENTS: [u64; 2] = [6, 7];
/// `MB::TradingPostComponentReplicatedState`.
const TRADING_POST_CLASS: u64 = 3791;
/// Its first slot with both children set, `totalBuyContracts` and `totalSellContracts` 0.
const NO_ORDER_COUNTS: [u8; 10] = [1, 3, 0, 0, 0, 0, 0, 0, 0, 0];
/// The buildable state of a built structure (retail: 5 in every card).
const BUILT_STATE: u8 = 5;
/// Retail: `hasCompletionObstruction` 1 in 449 of 684 cards.
const COMPLETION_OBSTRUCTION: u8 = 1;
/// Retail: permission rule 1 and no structure name in all 648 ownership states.
const PERMISSION_RULE: u8 = 1;
/// Nobody uses it (retail: 0 in 698 of 963 interact states).
const NO_INTERACTORS: u32 = 0;

/// The trading posts `posts` and their buildings as stations of the level's station list: each
/// has a card and a place, and comes into a view as a crafting station does. They have no
/// station type, so no recipe names them. One whose place does not read is left out: without a
/// place it is in no view.
pub(super) fn stations(posts: &[TownTradingPost]) -> Vec<Station> {
    posts
        .iter()
        .enumerate()
        .flat_map(|(index, post)| {
            let trading_post =
                place_state(std::iter::once(post.place.as_slice())).and_then(|place| {
                    station_of(
                        gde_ref(index),
                        TRADING_POST_ASSET.id,
                        members(place),
                        String::new(),
                        Vec::new(),
                    )
                });
            let building = spawned_station(
                gde_ref(posts.len() + index),
                TRADING_POST_BUILDING.id,
                std::iter::once(post.building.as_slice()),
                String::new(),
                Vec::new(),
            );
            [trading_post, building]
        })
        .flatten()
        .collect()
}

/// The solids of the buildings of `posts`, as they stand in the players' ground: those of the
/// building's slice that the level of `slices` keeps at the origin of its own frame, moved and
/// turned to each building's place ([`card_solids`]). A level without the slice has none.
pub(super) fn solids(posts: &[TownTradingPost], slices: &SliceSolids) -> Vec<Body> {
    posts
        .iter()
        .filter_map(|post| place_state(std::iter::once(post.building.as_slice())))
        .flat_map(|place| card_solids(slices, TRADING_POST_BUILDING.id, &place))
        .collect()
}

/// The id of trading post entity `index` (the trading posts, then their buildings): the same on
/// every start, in the dynamic form.
fn gde_ref(index: usize) -> [u8; RAW_ID_LEN] {
    dynamic_ref(TRADING_POST_NAMESPACE, index)
}

/// The states of a trading post at the place state `place`, by component.
fn members(place: PositionInTheWorldReplicatedState) -> Vec<BundleMember> {
    let member = |component, state| BundleMember { component, state };
    let interact = |component| {
        member(
            component,
            MemberState::Interact(InteractState {
                enabled: None,
                has_interactors: Some(NO_INTERACTORS),
            }),
        )
    };
    vec![
        member(
            BUILDABLE_COMPONENT,
            MemberState::BuildableController(BuildableControllerState {
                current_state: Some(BUILT_STATE),
                check_foundation_events: Some(CHECK_FOUNDATION_EVENTS),
                committed_resources: Some(KeyedList::full(FIRST_VERSION, Vec::new())),
                ..BuildableControllerState::default()
            }),
        ),
        member(PLACE_COMPONENT, MemberState::Position(place)),
        member(
            OWNERSHIP_COMPONENT,
            MemberState::Ownership(unowned(PERMISSION_RULE, "")),
        ),
        member(
            TRADING_POST_COMPONENT,
            MemberState::Recorded {
                class: TRADING_POST_CLASS,
                body: NO_ORDER_COUNTS.to_vec(),
            },
        ),
        member(
            OBSTRUCTION_COMPONENT,
            MemberState::PlacementObstruction(PlacementObstructionState {
                has_completion_obstruction: Some(COMPLETION_OBSTRUCTION),
            }),
        ),
        interact(INTERACT_COMPONENTS[0]),
        interact(INTERACT_COMPONENTS[1]),
    ]
}

#[cfg(test)]
pub(super) mod tests {
    use nw_world::collision::transform_point;

    use super::*;

    /// A trading post at (2000, 4000) with no turn, whose building stands on the same point
    /// turned a quarter turn left.
    pub(in crate::world) fn post() -> TownTradingPost {
        let bytes = |text: &str| hex::decode(text).expect("hex");
        TownTradingPost {
            territory: 6,
            place: bytes("020d010344fa0000457a00008000037fff"),
            building: bytes("010d010344fa0000457a0000800003da81"),
        }
    }

    fn hex_of(member: &BundleMember) -> String {
        hex::encode(member.encode().expect("encode"))
    }

    #[test]
    fn a_trading_post_is_a_card_its_place_and_its_states_beside_its_building() {
        let stations = stations(&[post()]);
        let [trading_post, building] = stations.as_slice() else {
            panic!("a trading post and its building");
        };
        let hex: Vec<_> = trading_post.members.iter().map(hex_of).collect();
        assert!(hex[0].starts_with("000a0103d0b36bdd2d6d55018bba77d97f35b3ee00000002"));
        assert!(hex[1].starts_with("01ba1801070500"), "{}", hex[1]);
        assert_eq!(hex[2], "020d010344fa0000457a00008000037fff");
        assert_eq!(hex[4], "048f3b01030000000000000000");
        assert_eq!(hex[5], "058b22010101");
        assert_eq!(hex[6], "06b22d010200000000");
        assert_eq!(hex[7], "07b22d010200000000");
        let hex: Vec<_> = building.members.iter().map(hex_of).collect();
        assert_eq!(hex.len(), 2);
        assert!(hex[0].starts_with("000a01038ef76855695d54529c2cb3e727280bbf00000002"));
        assert_eq!(hex[1], "010d010344fa0000457a0000800003da81");
    }

    /// How far east of the building's origin the test box stands, m.
    const BOX_EAST_M: f32 = 2.0;

    /// A level that keeps a box of the slice `slice` at the origin of the slice's own frame,
    /// 2 m east of that origin, and its solids.
    fn level_with(slice: [u8; 16]) -> SliceSolids {
        use std::sync::Arc;

        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        use nw_world::collision_index::CollisionIndex;

        let mut place = IDENTITY_AFFINE;
        place[0][3] = BOX_EAST_M;
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [1.0, 1.0, 1.0],
            }],
            deferred: vec![DeferredSlice {
                slice,
                sub_id: TRADING_POST_BUILDING.sub_id,
                origin: super::super::town_stations::OWN_FRAME_ORIGIN,
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
                passed_by_mobs: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        SliceSolids::of(&collision, &index)
    }

    #[test]
    fn a_trading_post_building_stands_with_its_slice_turned_to_its_place() {
        const TOLERANCE: f32 = 0.01;
        let solids = solids(&[post()], &level_with(TRADING_POST_BUILDING.id));
        assert_eq!(solids.len(), 1);
        let centre = transform_point(&solids[0].place, [0.0; 3]);
        for (axis, (got, want)) in centre.iter().zip([2000.0, 4000.0 + BOX_EAST_M]).enumerate() {
            assert!(
                (got - want).abs() < TOLERANCE,
                "axis {axis}: {got} against {want}"
            );
        }
    }

    #[test]
    fn a_level_without_the_building_slice_has_no_trading_post_solids() {
        const ANOTHER_SLICE: [u8; 16] = [0x11; 16];
        assert!(solids(&[post()], &level_with(ANOTHER_SLICE)).is_empty());
    }

    #[test]
    fn each_trading_post_has_its_own_dynamic_id() {
        let posts = [post(), post(), post()];
        let mut ids: Vec<_> = stations(&posts)
            .iter()
            .map(|station| station.gde_ref)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 2 * posts.len());
        assert!(
            ids.iter()
                .all(|id| nw_messages::as_dynamic_raw_id(*id) == *id)
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
mod retail_tests {
    use nw_content::layout::repo_layout;
    use nw_content::town_stations::TownStations;
    use nw_world::dungeon_scripts::OPEN_WORLD_LEVEL;
    use nw_world::records::WorldFile;
    use nw_world::settlements::is_settlement_slice;

    use super::*;
    use crate::trading_post::Settlements;

    /// Every trading post stands in reach of the settlement whose capital is nearest, so
    /// its orders name that settlement (a Discord report: orders at two settlements' trading
    /// posts failed with `InvalidOutpost`).
    #[test]
    fn every_trading_post_names_a_settlement() {
        let level = WorldFile::load(&repo_layout(), OPEN_WORLD_LEVEL).expect("world");
        let settlements = Settlements::from_capitals(&level.capitals);
        let table = TownStations::load(&repo_layout()).expect("town stations");
        assert!(!table.trading_posts().is_empty());
        let far: Vec<_> = table
            .trading_posts()
            .iter()
            .map(|post| {
                place_state(std::iter::once(post.place.as_slice()))
                    .and_then(|place| place.position)
                    .expect("a place")
            })
            .filter(|post| settlements.nearest(post.x, post.y).is_none())
            .map(|post| {
                let nearest = level
                    .capitals
                    .iter()
                    .filter(|capital| is_settlement_slice(&capital.slice_name))
                    .map(|capital| {
                        (capital.position[0] - post.x).hypot(capital.position[1] - post.y)
                    })
                    .fold(f32::INFINITY, f32::min);
                (post.x, post.y, nearest)
            })
            .collect();
        assert!(
            far.is_empty(),
            "trading posts out of reach (x, y, m): {far:?}"
        );
    }
}
