// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spawn groups of the settlement and fort props ([`nw_content::town_props`]): each prop
//! is an entity with a card of its slice and the states retail sent with it, at the place its
//! place state names. A prop comes into a view as a crafting station does; it has no station
//! type, so no recipe names it. A station building ([`nw_world::station_buildings`]) is not
//! spawned here: it comes and goes with its station, at the station's tier
//! ([`super::town_stations`]).

use nw_content::town_props::{TownProp, TownProps};
use nw_messages::{
    AssetId, BundleMember, DYNAMIC_SLICE_SUB_ID, GdeMetadataReplicatedState, MemberState,
};
use nw_sim_core::Position;
use nw_world::station_buildings::StationBuildings;

use super::crafting::{CARD_COMPONENT, Station, dynamic_ref};

/// Names the ids this server makes for props.
const PROP_NAMESPACE: u64 = 0x746f_776e_7072_6f70;

/// The props of `props` as stations, but the buildings of `buildings`. A prop whose states do
/// not read or name no place is left out: without a place it is in no view.
pub(super) fn stations(props: &TownProps, buildings: &StationBuildings) -> Vec<Station> {
    standing(props, buildings)
        .filter_map(|(index, prop)| station(index, prop))
        .collect()
}

/// The props of `props` that always stand, with their place in the table: all but the
/// buildings of `buildings`.
pub(super) fn standing<'a>(
    props: &'a TownProps,
    buildings: &'a StationBuildings,
) -> impl Iterator<Item = (usize, &'a TownProp)> {
    props
        .iter()
        .enumerate()
        .filter(|(_, prop)| !buildings.is_building(prop.asset))
}

fn station(index: usize, prop: &TownProp) -> Option<Station> {
    spawned_station(
        dynamic_ref(PROP_NAMESPACE, index),
        prop.asset,
        prop.members.iter().map(Vec::as_slice),
        String::new(),
        Vec::new(),
    )
}

/// The station that the server spawns as a card of the slice asset `asset` with the id
/// `gde_ref`, then the retail states `members` (each the bytes of one bundle member), with the
/// station type `station_type` and the interaction name `name` ([`station_of`]); `None` when a
/// state does not read or none names a place.
pub(super) fn spawned_station<'a>(
    gde_ref: [u8; nw_messages::wire::RAW_ID_LEN],
    asset: [u8; nw_content::town_props::ASSET_ID_LEN],
    members: impl IntoIterator<Item = &'a [u8]>,
    station_type: String,
    name: Vec<u8>,
) -> Option<Station> {
    let states = members
        .into_iter()
        .map(|bytes| BundleMember::read_from(bytes).map(|(member, _)| member))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    station_of(gde_ref, asset, states, station_type, name)
}

/// The station that the server spawns as a card of the slice asset `asset` with the id
/// `gde_ref`, then the states `states`, with the station type `station_type` and the
/// interaction name `name`. It stands at the place its place state names; `None` when none
/// names a place (without a place it is in no view).
pub(super) fn station_of(
    gde_ref: [u8; nw_messages::wire::RAW_ID_LEN],
    asset: [u8; nw_content::town_props::ASSET_ID_LEN],
    states: Vec<BundleMember>,
    station_type: String,
    name: Vec<u8>,
) -> Option<Station> {
    let position = states.iter().find_map(|member| match &member.state {
        MemberState::Position(place) => place.position.map(|at| Position {
            x: at.x,
            y: at.y,
            z: at.z(),
        }),
        _ => None,
    })?;
    let card = BundleMember {
        component: CARD_COMPONENT,
        state: MemberState::GdeMetadata(GdeMetadataReplicatedState {
            asset: Some(AssetId {
                id: asset,
                sub_id: DYNAMIC_SLICE_SUB_ID,
            }),
            gde_ref: Some(gde_ref),
        }),
    };
    Some(Station {
        gde_ref,
        position,
        station_type,
        name,
        members: std::iter::once(card).chain(states).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The carpentry building of a retail settlement and a prop without a place state.
    const TABLE: &str = r#"{"props": [
        {"asset": "007cf140474555d9aa1af9a817fc5443",
         "members": ["010d01034599065345d8bbc91f74037fff"]},
        {"asset": "007cf140474555d9aa1af9a817fc5443", "members": []}
    ]}"#;

    #[test]
    fn a_prop_is_a_card_of_its_slice_and_its_retail_states_at_its_place() {
        let props = TownProps::parse(TABLE).expect("table");
        let stations = stations(&props, &StationBuildings::default());
        assert_eq!(stations.len(), 1, "the prop without a place is left out");
        let prop = &stations[0];
        assert!((prop.position.x - 4896.79).abs() < 0.01);
        assert!((prop.position.y - 6935.47).abs() < 0.01);
        let hex: Vec<String> = prop
            .members
            .iter()
            .map(|member| hex::encode(member.encode().expect("encode")))
            .collect();
        assert!(hex[0].starts_with("000a0103007cf140474555d9aa1af9a817fc544300000002"));
        assert_eq!(hex[1], "010d01034599065345d8bbc91f74037fff");
        assert_eq!(nw_messages::as_dynamic_raw_id(prop.gde_ref), prop.gde_ref);
    }

    #[test]
    fn a_station_building_prop_is_left_to_its_station() {
        use nw_world::station_buildings::StationBuilding;
        /// The carpentry building's asset of [`TABLE`].
        const CARPENTRY: [u8; 16] = [
            0x00, 0x7c, 0xf1, 0x40, 0x47, 0x45, 0x55, 0xd9, 0xaa, 0x1a, 0xf9, 0xa8, 0x17, 0xfc,
            0x54, 0x43,
        ];
        let props = TownProps::parse(TABLE).expect("table");
        let buildings = StationBuildings::of([StationBuilding {
            asset: CARPENTRY,
            ..StationBuilding::default()
        }]);
        assert!(stations(&props, &buildings).is_empty());
        assert_eq!(standing(&props, &buildings).count(), 0);
        assert_eq!(
            standing(&props, &StationBuildings::default()).count(),
            2,
            "without a building table every prop stands"
        );
    }
}
