// SPDX-License-Identifier: AGPL-3.0-or-later
//! The settlements' crafting and refining stations ([`nw_content::town_stations`]): the open
//! world's sim spawns each slot as the slice of the tier its territory's claim has for the slot's
//! upgrade, with a card of that slice, its place and the slice's retail states. A station comes
//! into a view as a camp does; its use opens it as any crafting station
//! ([`SimWorld::open_station`]), and recipes take its station type.
//!
//! Each shown station has its building beside it: the building slice its station slice spawns
//! ([`nw_world::station_buildings`]), a card of its own with only a place state, on component
//! [`BUILDING_PLACE_COMPONENT`], at the station's place moved by the building's offset turned
//! as the station is ([`building_place`]). Observed: every retail building card of the
//! captures named the building of the station at its place, refining `t3` stations the `t4`
//! building (station buildings findings, 2026-12-20).
//!
//! A claim tier changes with a town project or a lost invasion ([`super::invasions`]): the slot
//! then leaves every view and comes back as the new tier's slice with its building, each with a
//! new id (Inferred: retail sent each tier as its own slice card at one place; the captures show
//! a station and its building at another tier only between two visits).
//!
//! A shown station's slice and building stand in every player's ground with their solids: the
//! client stands on the station's floor, not on the terrain under it. So do the settlements'
//! trading post buildings ([`super::trading_post_cards::solids`]) and the town props
//! ([`nw_content::town_props`]: lights, fireplaces, armories, house plots). A prop that a
//! station slice spawns stands while its station shows that slice's tier; the others always
//! stand ([`super::town_props::standing`]). Each is a card of its slice with a place state, and the
//! client puts the slice where that state places it, turned and scaled as it says; the open
//! world's collision keeps each such slice at the origin of its own frame, and [`card_solids`]
//! moves its solids to the card's place. Observed (live 2026-12-09, Monarch's Bluffs, patched
//! client trace): the client stood on the trading post building's floors turned as its card
//! sent it, where the level's own slice on that point stood 0.53 m lower and turned another
//! way.

use std::sync::Arc;

use nw_content::town_props::{ASSET_ID_LEN, PropStation, TownProp, TownProps};
use nw_content::town_stations::{TownStationSlot, TownStations, station_tier};
use nw_messages::{
    BundleMember, DYNAMIC_SLICE_SUB_ID, MemberState, PositionInTheWorldReplicatedState,
    WorldPosition,
};
use nw_sim_core::{Ground, LevelGround};
use nw_world::collision::{Affine, Body, IDENTITY_AFFINE, compose, place_of, transform_vector};
use nw_world::collision_index::CollisionIndex;
use nw_world::station_buildings::StationBuildings;

use crate::asset_solids::SliceSolids;
use crate::player_content::PlayerContent;

use super::crafting::{Station, Stations, dynamic_ref};
use super::town_props::{spawned_station, standing, station, station_of};
use super::{Player, SimWorld};

/// Names the ids this server makes for settlement stations.
const TOWN_STATION_NAMESPACE: u64 = 0x746f_776e_7374_6174;
/// Names the ids this server makes for settlement station buildings.
const TOWN_BUILDING_NAMESPACE: u64 = 0x746f_776e_6275_696c;
/// The ids of the station buildings start here: a building's id is its station's above this,
/// over the ids of every slot of a table.
const BUILDING_IDS_AT: u64 = 1 << 20;
/// The ids of the props of the station tiers start here, by their place in the props table.
const PROP_IDS_AT: u64 = 1 << 21;
/// The component of a station building's place state (Observed: all 133 retail building cards;
/// the station's own place state is on component 2).
const BUILDING_PLACE_COMPONENT: u64 = 1;
/// Where the open world's collision keeps the solids of a slice the sim spawns by a card: the
/// origin of the slice's own frame (content-tool `collision`).
pub(super) const OWN_FRAME_ORIGIN: [f32; 3] = [0.0; 3];
/// The turn of a place state without a rotation: none (the quaternion x, y, z, w).
const NO_TURN: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// The scale of `place_of` when the scale goes on as its own factors.
const UNIT_SCALE: f32 = 1.0;
/// The axes of a place.
const AXES: usize = 3;
/// The ids of one slot: one per station type it can show.
const IDS_PER_SLOT: usize = 8;

/// What one slot shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShownSlot {
    /// The station's slot key.
    station: u64,
    /// The station building's slot key, when the station slice spawns one.
    building: Option<u64>,
    /// The slot keys of the props that hang under its station at this tier.
    props: Vec<u64>,
    /// The station type it shows.
    station_type: u8,
}

impl ShownSlot {
    /// The slot keys of all it shows.
    fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        std::iter::once(self.station)
            .chain(self.building)
            .chain(self.props.iter().copied())
    }
}

/// The settlement stations this sim shows: per slot of the table, what it shows.
#[derive(Debug, Clone, Default)]
pub(super) struct TownStationsShown {
    shown: Vec<Option<ShownSlot>>,
    /// The solids of each slot's shown slice, building and props.
    bodies: Vec<Vec<Body>>,
    /// The solids of the trading post buildings and of the props that always stand;
    /// `None` before the first sync.
    standing: Option<Vec<Body>>,
    /// The solids of all shown slices, of the trading post buildings and of the town props, as
    /// the players' ground has them.
    solids: Option<Arc<CollisionIndex>>,
}

/// Two are equal when they show the same slices: the index only places their solids.
impl PartialEq for TownStationsShown {
    fn eq(&self, other: &Self) -> bool {
        self.shown == other.shown && self.bodies == other.bodies && self.standing == other.standing
    }
}

impl TownStationsShown {
    /// Shows each station slot of `content` among `stations` as the slice of the claim tier
    /// `tier_of` gives its territory and upgrade, with the building and the props that slice
    /// spawns, and with the solids of all; a slot whose station type changed leaves every view
    /// and comes back as the new one (module doc). The first sync adds the solids of the trading
    /// post buildings and of the props that always stand.
    fn sync(
        &mut self,
        content: &PlayerContent,
        stations: &mut Stations,
        tier_of: impl Fn(u16, u8) -> u8,
    ) {
        let (table, solids) = (&content.town_stations, &content.slice_solids);
        let slots = table.slots();
        self.shown.resize(slots.len(), None);
        self.bodies.resize(slots.len(), Vec::new());
        let mut changed = self.standing.is_none();
        let standing = self.standing.get_or_insert_with(|| {
            let mut bodies = super::trading_post_cards::solids(table.trading_posts(), solids);
            bodies.extend(props_solids(&content.town_props, solids));
            bodies
        });
        for (index, slot) in slots.iter().enumerate() {
            let tier = tier_of(slot.territory, slot.upgrade);
            let station_type = station_tier(slot.upgrade, tier);
            if self.shown[index]
                .as_ref()
                .is_some_and(|shown| shown.station_type == station_type)
            {
                continue;
            }
            if let Some(shown) = self.shown[index].take() {
                for key in shown.keys() {
                    stations.remove_camp(key);
                }
            }
            changed = true;
            self.bodies[index].clear();
            let Some(((id, shown), slice)) =
                town_station(table, index, slot, tier).zip(table.slice_of(slot, tier))
            else {
                continue;
            };
            let place = place_state(std::iter::once(slot.place.as_slice()));
            let mut bodies = place
                .as_ref()
                .map(|place| card_solids(solids, slice.asset, place))
                .unwrap_or_default();
            let building = place
                .as_ref()
                .and_then(|place| {
                    town_building(&content.station_buildings, solids, id, slice.asset, place)
                })
                .map(|(building_id, building, building_solids)| {
                    bodies.extend(building_solids);
                    stations.place_town_station(building_id, building)
                });
            let shown_tier = PropStation {
                territory: slot.territory,
                upgrade: slot.upgrade,
                tier: station_type,
            };
            let props = props_of(&content.town_props, shown_tier)
                .filter_map(|(id, prop)| {
                    bodies.extend(prop_solids(prop, solids));
                    let prop = station(id, prop)?;
                    Some(stations.place_town_station(PROP_IDS_AT + id as u64, prop))
                })
                .collect();
            self.bodies[index] = bodies;
            self.shown[index] = Some(ShownSlot {
                station: stations.place_town_station(id, shown),
                building,
                props,
                station_type,
            });
        }
        if changed {
            self.solids = solids.index([self.bodies.concat(), standing.clone()].concat());
        }
    }
}

impl SimWorld {
    /// `look` over the level's ground with the solids of the settlements' stations, trading post
    /// buildings and props, as every player's ground has them: for a place that no player's body
    /// stands at yet. Over the level's ground alone, a login on the Prydwen trading post's floor
    /// (112.71 m) put the player on the terrain under it (111.41 m; live 2026-12-25).
    pub(super) fn over_town_ground<T>(&self, look: impl FnOnce(&dyn Ground) -> T) -> T {
        match &self.town_stations.solids {
            Some(solids) => look(&LevelGround::new(&*self.ground, Arc::clone(solids))),
            None => look(&*self.ground),
        }
    }

    /// Shows each settlement station at the tier its claim has now ([`TownStationsShown::sync`]).
    /// The tutorial has no settlement; the content of an instance's level has no station slot
    /// ([`crate::run::load_level`]).
    pub(super) fn tick_town_stations(&mut self) {
        if self.is_tutorial() {
            return;
        }
        let dominion = self.territories.dominion();
        self.town_stations
            .sync(&self.content, &mut self.stations, |territory, upgrade| {
                dominion.tier(territory, upgrade)
            });
        let solids = &self.town_stations.solids;
        let mut query = self.world.query::<&mut Player>();
        for mut player in query.iter_mut(&mut self.world) {
            let same = match (&player.solids, solids) {
                (Some(held), Some(shown)) => Arc::ptr_eq(held, shown),
                (held, shown) => held.is_none() && shown.is_none(),
            };
            if !same {
                player.solids.clone_from(solids);
            }
        }
    }
}

/// The props of `props` that hang under the station tier `shown`, with their place in the table.
fn props_of(props: &TownProps, shown: PropStation) -> impl Iterator<Item = (usize, &TownProp)> {
    props
        .iter()
        .enumerate()
        .filter(move |(_, prop)| prop.station == Some(shown))
}

/// The solids of the props of `props` that always stand.
fn props_solids(props: &TownProps, solids: &SliceSolids) -> Vec<Body> {
    standing(props)
        .flat_map(|(_, prop)| prop_solids(prop, solids))
        .collect()
}

/// The solids of the prop `prop` where its card's place state puts it ([`card_solids`]); a prop
/// without a place state has none, as it is in no view.
fn prop_solids(prop: &TownProp, solids: &SliceSolids) -> Vec<Body> {
    place_state(prop.members.iter().map(Vec::as_slice))
        .map(|place| card_solids(solids, prop.asset, &place))
        .unwrap_or_default()
}

/// The place state among the bundle members `members` (each the bytes of one member); `None`
/// when none reads as one.
pub(super) fn place_state<'a>(
    members: impl IntoIterator<Item = &'a [u8]>,
) -> Option<PositionInTheWorldReplicatedState> {
    members
        .into_iter()
        .find_map(|bytes| match BundleMember::read_from(bytes).ok()?.0.state {
            MemberState::Position(place) => Some(place),
            _ => None,
        })
}

/// The solids of the dynamic slice `asset` that a card places as its place state `place` says:
/// the slice's solids that the level collision of `solids` keeps at the origin of the slice's
/// own frame, moved, turned and scaled as the client puts the slice it shows (module doc).
/// Empty when the state holds no position or the collision keeps no such slice.
pub(super) fn card_solids(
    solids: &SliceSolids,
    asset: [u8; 16],
    place: &PositionInTheWorldReplicatedState,
) -> Vec<Body> {
    let Some(card) = card_place(place) else {
        return Vec::new();
    };
    solids
        .bodies_of(asset, DYNAMIC_SLICE_SUB_ID, OWN_FRAME_ORIGIN)
        .into_iter()
        .map(|body| Body {
            geometry: body.geometry,
            place: compose(&card, &body.place),
        })
        .collect()
}

/// Where the place state `place` puts the slice of its card: moved, turned and scaled as it
/// says; `None` when it holds no position.
fn card_place(place: &PositionInTheWorldReplicatedState) -> Option<Affine> {
    let at = place.position?;
    let turn = place
        .rotation
        .map_or(NO_TURN, |rotation| rotation.quaternion());
    let factors = place
        .scale
        .map_or([UNIT_SCALE; AXES], |scale| scale.factors());
    Some(compose(
        &place_of(turn, UNIT_SCALE, [at.x, at.y, at.z()]),
        &scaled(factors),
    ))
}

/// The place state of a station building whose station's place state is `place` and whose
/// offset in the station's own frame is `offset`: the station's, moved east and north by the
/// offset turned and scaled as the station is (Observed: the retail `alchemy_t2` buildings
/// stood 1.451 m from their stations, in the direction of each station's turn, with the
/// station's height, turn and scale bytes); `None` when it holds no position.
fn building_place(
    place: &PositionInTheWorldReplicatedState,
    offset: [f32; 2],
) -> Option<PositionInTheWorldReplicatedState> {
    let at = place.position?;
    let [east, north, _] = transform_vector(&card_place(place)?, [offset[0], offset[1], 0.0]);
    Some(PositionInTheWorldReplicatedState {
        position: Some(WorldPosition {
            x: at.x + east,
            y: at.y + north,
            z_raw: at.z_raw,
        }),
        ..*place
    })
}

/// The building that the station slice of asset `station_asset` spawns ([`StationBuildings`]),
/// for the station of id `station_id` whose place state is `place`: its id (the station's above
/// [`BUILDING_IDS_AT`]), a card of its slice with only its place state ([`building_place`]),
/// and the solids of `solids` there. `None` when the slice spawns no building of `buildings`
/// or the place holds no position.
fn town_building(
    buildings: &StationBuildings,
    solids: &SliceSolids,
    station_id: u64,
    station_asset: [u8; ASSET_ID_LEN],
    place: &PositionInTheWorldReplicatedState,
) -> Option<(u64, Station, Vec<Body>)> {
    let building = buildings.of_station(station_asset)?;
    let placed = building_place(place, building.offset)?;
    let id = BUILDING_IDS_AT + station_id;
    let station = station_of(
        dynamic_ref(TOWN_BUILDING_NAMESPACE, usize::try_from(id).ok()?),
        building.asset,
        vec![BundleMember {
            component: BUILDING_PLACE_COMPONENT,
            state: MemberState::Position(placed),
        }],
        String::new(),
        Vec::new(),
    )?;
    Some((id, station, card_solids(solids, building.asset, &placed)))
}

/// The place that scales by `factors` along x, y and z.
fn scaled(factors: [f32; AXES]) -> Affine {
    let mut place = IDENTITY_AFFINE;
    for (axis, factor) in factors.into_iter().enumerate() {
        place[axis][axis] = factor;
    }
    place
}

/// The station slot `slot` (index `index` of `table`) shows at the claim tier `tier`, with its
/// own number (the slot and the slice tier); `None` when the table has no slice for it or its
/// states do not read.
fn town_station(
    table: &TownStations,
    index: usize,
    slot: &TownStationSlot,
    tier: u8,
) -> Option<(u64, Station)> {
    let slice = table.slice_of(slot, tier)?;
    let id = index * IDS_PER_SLOT + usize::from(slice.tier);
    let station = spawned_station(
        dynamic_ref(TOWN_STATION_NAMESPACE, id),
        slice.asset,
        std::iter::once(slot.place.as_slice()).chain(slice.members.iter().map(Vec::as_slice)),
        slice.station_type.clone(),
        slice.name.as_bytes().to_vec(),
    )?;
    Some((id as u64, station))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::town_stations::TownStations;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::tests::{join, world_with_spawns};

    /// The Windsward smelter slot and its type-3 and type-4 slices (retail captures).
    const TABLE: &str = r#"{"slots": [
        {"territory": 6, "upgrade": 9, "place": "020d01034611c11f45284f5b164443f4ee", "alt": false}
      ], "slices": [
        {"upgrade": 9, "station_type": "Smelting3", "name": "@SmeltingT2_MasterName", "alt": false,
         "asset": "3c6f2d1aa36a5a1b8a4f2e7b9d1c0e55",
         "members": ["01ba180107050000017a00", "038b22010100", "04b22d010200000000"]},
        {"upgrade": 9, "station_type": "Smelting4", "name": "@SmeltingT3_MasterName", "alt": false,
         "asset": "1170a97191f759ac97698f128ab0609a",
         "members": ["01ba180107050000017a00", "038b22010100", "04b22d010200000000"]}
    ]}"#;

    fn world() -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            town_stations: TownStations::parse(TABLE).expect("table"),
            ..PlayerContent::default()
        });
        world
    }

    /// The asset ids of the test table's type-3 and type-4 smelter slices.
    const SMELTER_3: &str = "3c6f2d1aa36a5a1b8a4f2e7b9d1c0e55";
    const SMELTER_4: &str = "1170a97191f759ac97698f128ab0609a";
    /// The buildings of the two smelter slices.
    const BUILDING_3: [u8; ASSET_ID_LEN] = [0x33; ASSET_ID_LEN];
    const BUILDING_4: [u8; ASSET_ID_LEN] = [0x44; ASSET_ID_LEN];
    /// The type-4 building stands this far east in its station's frame, as the retail
    /// `alchemy_t2` building does (paks 25810808).
    const BUILDING_4_OFFSET: [f32; 2] = [1.450_927_7, 0.0];

    fn asset(hex: &str) -> [u8; ASSET_ID_LEN] {
        let mut asset = [0; ASSET_ID_LEN];
        hex::decode_to_slice(hex, &mut asset).expect("asset id");
        asset
    }

    /// [`world`] with a building for each smelter slice.
    fn world_with_buildings() -> SimWorld {
        use nw_world::station_buildings::StationBuilding;
        let building = |station: &str, asset, offset| StationBuilding {
            station: station.to_owned(),
            station_asset: self::asset(station),
            slice: String::new(),
            asset,
            offset,
        };
        let mut world = world();
        world.content = Arc::new(PlayerContent {
            town_stations: TownStations::parse(TABLE).expect("table"),
            station_buildings: StationBuildings::of([
                building(SMELTER_3, BUILDING_3, [0.0; 2]),
                building(SMELTER_4, BUILDING_4, BUILDING_4_OFFSET),
            ]),
            ..PlayerContent::default()
        });
        world
    }

    /// The card asset and the place state of the station or building of slot key `number`.
    fn card_and_place(world: &SimWorld, number: u64) -> ([u8; ASSET_ID_LEN], Vec<BundleMember>) {
        let members = world.stations.members(number).expect("members");
        let asset = match &members[0].state {
            MemberState::GdeMetadata(card) => card.asset.expect("asset").id,
            other => panic!("not a card: {other:?}"),
        };
        (asset, members[1..].to_vec())
    }

    #[test]
    fn a_raised_claim_tier_swaps_the_building_with_the_station() {
        let mut world = world_with_buildings();
        world.tick_town_stations();
        let station_place = place_state(std::iter::once(
            world.content.town_stations.slots()[0].place.as_slice(),
        ))
        .expect("the slot's place");
        let first = world.town_stations.shown[0].clone().expect("shown");
        let old = first.building.expect("the type-3 smelter's building");
        assert_eq!(
            card_and_place(&world, old),
            (
                BUILDING_3,
                vec![BundleMember {
                    component: BUILDING_PLACE_COMPONENT,
                    state: MemberState::Position(station_place),
                }]
            ),
            "a card of its slice and the station's place, on its own component"
        );
        let table = Arc::clone(&world.content);
        world
            .town_stations
            .sync(&table, &mut world.stations, |territory, upgrade| {
                u8::from(territory == 6 && upgrade == 9)
            });
        assert!(
            world.stations.members(old).is_none(),
            "the old building left the views with its station"
        );
        let new = world.town_stations.shown[0]
            .as_ref()
            .and_then(|shown| shown.building)
            .expect("the type-4 smelter's building");
        assert_ne!(new, old, "a new slot key");
        let (card, members) = card_and_place(&world, new);
        assert_eq!(card, BUILDING_4);
        let [
            BundleMember {
                component: BUILDING_PLACE_COMPONENT,
                state: MemberState::Position(placed),
            },
        ] = members.as_slice()
        else {
            panic!("only its place: {members:?}");
        };
        let (from, to) = (
            station_place.position.expect("station"),
            placed.position.expect("building"),
        );
        let moved = (to.x - from.x).hypot(to.y - from.y);
        assert!(
            (moved - BUILDING_4_OFFSET[0]).abs() < 1e-3,
            "it stands its offset from the station: {moved}"
        );
        assert_eq!(
            (to.z_raw, placed.rotation, placed.scale),
            (from.z_raw, station_place.rotation, station_place.scale),
            "with the station's height, turn and scale"
        );
    }

    #[test]
    fn a_settlement_station_stands_at_its_place_as_its_tier_s_slice() {
        let mut world = world();
        world.tick_town_stations();
        let ShownSlot {
            station: number,
            station_type,
            ..
        } = world.town_stations.shown[0].clone().expect("shown");
        assert_eq!(station_type, 3, "a new town's smelter: claim tier 0 + 3");
        let members = world.stations.members(number).expect("members");
        assert_eq!(members.len(), 5, "card, place and the three slice states");
        let hex = hex::encode(members[0].encode().expect("card"));
        assert!(
            hex.starts_with("000a01033c6f2d1aa36a5a1b8a4f2e7b9d1c0e5500000002"),
            "{hex}"
        );
        let near: Vec<u64> = world
            .stations
            .numbers_near(
                nw_sim_core::Position {
                    x: 9328.0,
                    y: 2693.0,
                    z: 57.0,
                },
                10.0,
            )
            .collect();
        assert_eq!(near, [number], "it stands at the retail smelter's place");
        world.tick_town_stations();
        assert_eq!(
            world.town_stations.shown[0]
                .as_ref()
                .map(|shown| shown.station),
            Some(number),
            "an unchanged tier keeps the station"
        );
    }

    #[test]
    fn every_sim_gives_a_settlement_station_the_same_slot_key() {
        let mut first = world();
        let mut second = world();
        let table = TownStations::parse(TABLE).expect("table");
        let (_, camp) = town_station(&table, 0, &table.slots()[0], 0).expect("station");
        second.stations.place_camp(|_| camp);
        first.tick_town_stations();
        second.tick_town_stations();
        let key = |world: &SimWorld| {
            world.town_stations.shown[0]
                .as_ref()
                .map(|shown| shown.station)
        };
        assert!(key(&first).is_some());
        assert_eq!(
            key(&first),
            key(&second),
            "a camp placed first on one sim does not move the station's key"
        );
    }

    #[test]
    fn a_shown_station_s_solids_stand_in_the_players_ground() {
        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        /// The smelter's floor: a box 0.5 m high on the station's place, as the carpentry
        /// station's floor stood 0.4 to 0.5 m above the terrain in the retail towns session.
        const FLOOR_HALF_M: f32 = 0.25;
        const SMELTER: &str = "3c6f2d1aa36a5a1b8a4f2e7b9d1c0e55";
        let table = TownStations::parse(TABLE).expect("table");
        let at = town_station(&table, 0, &table.slots()[0], 0)
            .expect("station")
            .1
            .position;
        let mut place = IDENTITY_AFFINE;
        place[2][3] = FLOOR_HALF_M;
        let mut slice = [0; 16];
        hex::decode_to_slice(SMELTER, &mut slice).expect("asset id");
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [2.0, 2.0, FLOOR_HALF_M],
            }],
            deferred: vec![DeferredSlice {
                slice,
                sub_id: DYNAMIC_SLICE_SUB_ID,
                origin: OWN_FRAME_ORIGIN,
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world();
        world.content = Arc::new(PlayerContent {
            town_stations: table,
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        join(&mut world, 1, 0.0);
        world.tick_town_stations();
        let entity = world.player_by_number(1).expect("player");
        let solids = world
            .world
            .get::<Player>(entity)
            .and_then(|player| player.solids.clone())
            .expect("the station's solids");
        let floor = solids.floor_at(at.x, at.y, at.z + 1.0).expect("its floor");
        assert!(
            (floor - (at.z + 2.0 * FLOOR_HALF_M)).abs() < 1e-3,
            "{floor}"
        );
    }

    #[test]
    fn a_trading_post_building_stands_in_the_players_ground_without_any_station_slot() {
        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        use nw_world::settlements::TRADING_POST_BUILDING;
        /// The table of [`crate::world::trading_post_cards::tests::post`].
        const TRADING_POST: &str = r#"{"slots": [], "slices": [], "trading_posts": [
            {"territory": 6, "place": "020d010344fa0000457a00008000037fff",
             "building": "010d010344fa0000457a0000800003da81"}]}"#;
        /// Half the height of the test building's floor over its own origin, m.
        const FLOOR_HALF_M: f32 = 0.33;
        let mut place = IDENTITY_AFFINE;
        place[2][3] = FLOOR_HALF_M;
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [6.0, 10.0, FLOOR_HALF_M],
            }],
            deferred: vec![DeferredSlice {
                slice: TRADING_POST_BUILDING.id,
                sub_id: TRADING_POST_BUILDING.sub_id,
                origin: [0.0; 3],
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let post = crate::world::trading_post_cards::tests::post();
        let at = place_state(std::iter::once(post.building.as_slice()))
            .and_then(|place| place.position)
            .expect("the building's place");
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            town_stations: TownStations::parse(TRADING_POST).expect("table"),
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        join(&mut world, 1, 0.0);
        world.tick_town_stations();
        let entity = world.player_by_number(1).expect("player");
        let solids = world
            .world
            .get::<Player>(entity)
            .and_then(|player| player.solids.clone())
            .expect("the trading post's solids");
        let floor = solids
            .floor_at(at.x, at.y, at.z() + 1.0)
            .expect("the building's floor");
        assert!(
            (floor - (at.z() + 2.0 * FLOOR_HALF_M)).abs() < 1e-3,
            "{floor}"
        );
    }

    /// A login saved on a trading post's floor arrives on that floor, not on the terrain under
    /// the building; so does a teleport to it (live 2026-12-25, Prydwen: saved at 112.71 m,
    /// back at 111.41 m).
    #[test]
    fn a_login_on_a_trading_post_s_floor_arrives_on_it() {
        use crate::world::tests::{NOW, SERVER_TIME, admit_at, connection};
        use nw_bus::Point;
        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        use nw_world::settlements::TRADING_POST_BUILDING;
        const TERRAIN_M: f32 = 20.0;
        const FLOOR_M: f32 = 21.3;
        const FLOOR_HALF_M: f32 = 0.1;
        const FLOOR_TOLERANCE_M: f32 = 1e-3;
        let mut place = IDENTITY_AFFINE;
        place[2][3] = FLOOR_M - FLOOR_HALF_M;
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [20.0, 20.0, FLOOR_HALF_M],
            }],
            deferred: vec![DeferredSlice {
                slice: TRADING_POST_BUILDING.id,
                sub_id: TRADING_POST_BUILDING.sub_id,
                origin: OWN_FRAME_ORIGIN,
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world();
        world.ground = Arc::new(nw_sim_core::test_support::FlatGround(TERRAIN_M));
        world.town_stations.solids =
            SliceSolids::of(&collision, &index).index(vec![Body { geometry: 0, place }]);
        let mut saved = admit_at(1, 0.0, true);
        saved.position.z = FLOOR_M;
        let (x, y) = (saved.position.x, saved.position.y);
        world.admit(&saved, NOW, SERVER_TIME).expect("admit");
        let arrived = world.leave(&connection(1)).expect("left").position.z;
        assert!((arrived - FLOOR_M).abs() < FLOOR_TOLERANCE_M, "{arrived}");
        let drop = world.teleport_drop_start(Point { x, y, z: FLOOR_M });
        assert!((drop - FLOOR_M).abs() < FLOOR_TOLERANCE_M, "{drop}");
    }

    /// A town prop's solids stand where its card's place state puts the prop's slice: moved,
    /// turned and scaled as the state says (the client puts the slice it shows there).
    #[test]
    fn a_town_prop_s_solids_stand_at_its_card_s_place_turned_and_scaled() {
        use nw_content::town_props::TownProps;
        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        /// A prop at (100, 200, 10.007) turned a quarter turn left (z of the turn 55,937 of
        /// 65,535) at twice its size (binary16 0x4000).
        const PROPS: &str = r#"{"props": [{"asset": "55555555555555555555555555555555",
            "members": ["010d010742c80000434800000d6903da81014000"]}]}"#;
        const AT: [f32; 3] = [100.0, 200.0, 10.007];
        /// The test box stands 2 m east of the slice's own origin, at twice that after the scale
        /// and north after the turn.
        const BOX_EAST_M: f32 = 2.0;
        const SCALE: f32 = 2.0;
        const TOLERANCE: f32 = 0.01;
        let props = TownProps::parse(PROPS).expect("props");
        let mut place = IDENTITY_AFFINE;
        place[0][3] = BOX_EAST_M;
        let collision = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [0.5, 0.5, 0.5],
            }],
            deferred: vec![DeferredSlice {
                slice: [0x55; 16],
                sub_id: DYNAMIC_SLICE_SUB_ID,
                origin: OWN_FRAME_ORIGIN,
                bodies: vec![Body { geometry: 0, place }],
                healthy: Vec::new(),
                depleted: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let bodies = props_solids(&props, &SliceSolids::of(&collision, &index));
        assert_eq!(bodies.len(), 1);
        let centre = nw_world::collision::transform_point(&bodies[0].place, [0.0; 3]);
        let expected = [AT[0], AT[1] + BOX_EAST_M * SCALE, AT[2]];
        for (axis, (got, want)) in centre.iter().zip(expected).enumerate() {
            assert!(
                (got - want).abs() < TOLERANCE,
                "axis {axis}: {got} against {want}"
            );
        }
        let corner = nw_world::collision::transform_point(&bodies[0].place, [1.0, 0.0, 0.0]);
        assert!(
            (corner[1] - centre[1] - SCALE).abs() < TOLERANCE,
            "one metre of the slice is two after the scale"
        );
    }

    /// The lamp of the type-4 smelter's slice comes and goes with that slice.
    #[test]
    fn a_prop_of_a_station_tier_stands_only_while_its_station_shows_that_tier() {
        const LAMP: &str = r#"{"props": [{"asset": "55555555555555555555555555555555",
            "station": {"territory": 6, "upgrade": 9, "tier": 4},
            "members": ["010d010344fa0000457a00008000037fff"]}]}"#;
        let mut world = world();
        world.content = Arc::new(PlayerContent {
            town_stations: TownStations::parse(TABLE).expect("table"),
            town_props: TownProps::parse(LAMP).expect("props"),
            ..PlayerContent::default()
        });
        world.tick_town_stations();
        let lamps = |world: &SimWorld| world.town_stations.shown[0].clone().expect("shown").props;
        assert!(lamps(&world).is_empty(), "a type-3 smelter");
        let content = Arc::clone(&world.content);
        world
            .town_stations
            .sync(&content, &mut world.stations, |_, _| 1);
        let shown = lamps(&world);
        assert_eq!(shown.len(), 1, "a type-4 smelter");
        assert!(world.stations.members(shown[0]).is_some());
        world
            .town_stations
            .sync(&content, &mut world.stations, |_, _| 0);
        assert!(lamps(&world).is_empty());
        assert!(world.stations.members(shown[0]).is_none());
    }

    #[test]
    fn a_use_of_a_settlement_station_opens_it_with_its_station_type() {
        const INTERACTION: u64 = 18_148_271_865_582_212_903;
        let mut world = world();
        world.tick_town_stations();
        let number = world.town_stations.shown[0].clone().expect("shown").station;
        let gde_ref = world
            .stations
            .members(number)
            .and_then(|members| match &members[0].state {
                nw_messages::MemberState::GdeMetadata(card) => card.gde_ref,
                _ => None,
            })
            .expect("card id");
        join(&mut world, 1, 0.0);
        let entity = world.player_by_number(1).expect("player");
        world.open_station(
            entity,
            1,
            nw_messages::client_input::InteractionRequest {
                target: gde_ref,
                target_entity: nw_messages::facet_of_raw_id(&gde_ref),
                interaction: INTERACTION,
                kind: nw_messages::client_input::CRAFTING_STATION_KIND,
                gatherable: None,
            },
        );
        let player = world
            .world
            .get::<crate::world::Player>(entity)
            .expect("player");
        assert_eq!(player.station.as_deref(), Some("Smelting3"));
        assert_eq!(player.station_interaction, Some(INTERACTION));
    }

    #[test]
    fn a_raised_claim_tier_puts_the_next_slice_in_the_old_one_s_place() {
        let mut world = world();
        world.tick_town_stations();
        let old = world.town_stations.shown[0].clone().expect("shown").station;
        let table = Arc::clone(&world.content);
        world
            .town_stations
            .sync(&table, &mut world.stations, |territory, upgrade| {
                u8::from(territory == 6 && upgrade == 9)
            });
        let ShownSlot {
            station: new,
            station_type,
            ..
        } = world.town_stations.shown[0].clone().expect("shown again");
        assert_eq!(station_type, 4, "claim tier 1: Smelting4");
        assert_ne!(new, old, "a new slot key: the old station left the views");
        assert!(world.stations.members(old).is_none());
        let card = hex::encode(
            world.stations.members(new).expect("new")[0]
                .encode()
                .expect("card"),
        );
        assert!(
            card.starts_with("000a01031170a97191f759ac97698f128ab0609a"),
            "{card}"
        );
    }
}

/// The retail table of `local-data/content` in the open world level as a live sim loads it:
/// a guard of the town stations a player used live (2026-11-14, Monarch's Bluffs: all ten
/// opened).
#[cfg(all(test, feature = "local-data"))]
mod retail_tests {
    use std::sync::Arc;

    use nw_messages::client_input::{CRAFTING_STATION_KIND, InteractionRequest};

    use crate::world::Player;
    use crate::world::tests::{NOW, connection, join};

    /// 13 settlements x 10 crafts (town crafting stations study, 2026-11-14).
    const RETAIL_SLOTS: usize = 130;

    /// The solids of the 13 trading post buildings: the building slice's 84, at each.
    const TRADING_POST_SOLIDS: usize = 13 * 84;
    /// The live client's own places on the Prydwen trading post building's floors, where it
    /// stood (patched client trace, live 2026-12-09, records 3034, 3195 and 2605). The server,
    /// on the level's master slice, held the body 0.53 m under the client at the first two
    /// (112.17 m) and on a floor 0.49 m over it at the third.
    const PRYDWEN_FEET: [[f32; 3]; 3] = [
        [7346.745, 3734.968, 112.705],
        [7347.876, 3737.624, 112.703],
        [7352.421, 3742.146, 111.680],
    ];
    /// How far over the client's feet the floor search starts, m.
    const SEARCH_ABOVE_M: f32 = 0.5;
    /// How far the server's floor may lie from the client's feet, m (the place's height is a
    /// `u16` step of 0.03 m on the wire).
    const FLOOR_TOLERANCE_M: f32 = 0.04;

    #[test]
    fn every_retail_trading_post_building_stands_in_the_players_ground() {
        let (_level, mut world) = crate::quest_walk::tests::retail_world("trading-posts");
        assert_eq!(
            super::super::trading_post_cards::solids(
                world.content.town_stations.trading_posts(),
                &world.content.slice_solids
            )
            .len(),
            TRADING_POST_SOLIDS
        );
        world.tick_town_stations();
        let solids = world.town_stations.solids.clone().expect("the solids");
        for [x, y, feet] in PRYDWEN_FEET {
            let found = solids
                .floor_at(x, y, feet + SEARCH_ABOVE_M)
                .unwrap_or_else(|| panic!("no floor at {x}, {y}"));
            assert!(
                (found - feet).abs() < FLOOR_TOLERANCE_M,
                "{x}, {y}: {found} against the client's {feet}"
            );
        }
    }

    const CRAFTS_PER_SETTLEMENT: usize = 10;
    /// Monarch's Bluffs (`12A_MSQ` story).
    const MONARCHS_BLUFFS: u16 = 12;
    const INTERACTION: u64 = 1;

    #[test]
    fn every_retail_settlement_station_stands_and_opens_with_its_station_type() {
        let (_level, mut world) = crate::quest_walk::tests::retail_world("town-stations");
        world.tick_town_stations();
        // Each shown slot's slice stands at its slot's place from the solids the level
        // collision keeps at the slice's own origin, at every tier (the t2 to t4 slices have
        // no deferred copy at the slots in the level).
        assert!(
            world.town_stations.solids.is_some(),
            "the stations stand in the ground"
        );
        let content = Arc::clone(&world.content);
        let slots = content.town_stations.slots();
        assert_eq!(slots.len(), RETAIL_SLOTS);
        assert_eq!(
            slots
                .iter()
                .filter(|slot| slot.territory == MONARCHS_BLUFFS)
                .count(),
            CRAFTS_PER_SETTLEMENT
        );
        for ((index, slot), number) in slots.iter().enumerate().zip(1..) {
            let tier = world
                .territories
                .dominion()
                .tier(slot.territory, slot.upgrade);
            let slice = content
                .town_stations
                .slice_of(slot, tier)
                .unwrap_or_else(|| panic!("slot {index}: no slice at tier {tier}"));
            let shown = world.town_stations.shown[index]
                .as_ref()
                .unwrap_or_else(|| panic!("slot {index}: not shown"))
                .station;
            let card = world
                .stations
                .members(shown)
                .and_then(|members| match &members[0].state {
                    nw_messages::MemberState::GdeMetadata(card) => card.gde_ref,
                    _ => None,
                })
                .unwrap_or_else(|| panic!("slot {index}: no card"));
            join(&mut world, number, 0.0);
            world.interact(
                &connection(number),
                InteractionRequest {
                    target: card,
                    target_entity: nw_messages::facet_of_raw_id(&card),
                    interaction: INTERACTION,
                    kind: CRAFTING_STATION_KIND,
                    gatherable: None,
                },
                b"",
                NOW,
            );
            let entity = world.player_by_number(number).expect("player");
            let opened = world
                .world
                .get::<Player>(entity)
                .and_then(|player| player.station.clone());
            assert_eq!(
                opened.as_deref(),
                Some(slice.station_type.as_str()),
                "slot {index} (territory {}, upgrade {})",
                slot.territory,
                slot.upgrade
            );
        }
    }
}
