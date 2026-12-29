// SPDX-License-Identifier: AGPL-3.0-or-later
//! The travel places of a level that slices hold (run 15 travel2 study,
//! `blighted-emu-research/notes/scratch-work/run15/travel2/REPORT.md`):
//!
//! - A house plot is a spawned slice (`slices/housing/plots/<town>/city?_house_address_NNN`)
//!   whose `HousingPlotComponent` names its house type (`m_houseTypeString`, a `HouseTypeData`
//!   id). The 208 plots of `newworld_vitaeeterna` matched all 8 retail owned houses of the
//!   captures (0.00 to 0.01 m from the replicated house position, the same house type CRC).
//! - A teleporter is a capital whose slice has an `InteractTeleportComponent`: the destination is
//!   an entity of the same slice (`m_entityToTeleportTo`), placed by its `m_localTM` up its
//!   `m_parentId` chain, then by the capital's transform. All 77 retail kind-82 interactions on
//!   capitals landed there (the camera point 1.67 m above it and behind it by its boom).
//! - A respawn point is an entity with a respawn point component (its fields in the client's
//!   reflection: `m_respawnType`, `m_respawnCooldown`, `m_nameEntity`): towns, outposts, shrines,
//!   crow's nests, inns and camps. Observed (build 25810808): all 178 home points that retail
//!   sent for the open world's shrines, towns and inns stand on one, with its kind and cooldown.

use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::home_point_kind;
use serde::{Deserialize, Serialize};

use crate::capitals::capital_id;
use crate::metadata::{
    OUTPOST_LANDMARK_TYPE, SETTLEMENT_LANDMARK_TYPE, SETTLEMENT_RESPAWN_LANDMARK_TYPE,
};
use crate::records::{Capital, Landmark, Position};
use crate::slice_data::SpawnedSlice;

/// `Javelin::HousingPlotComponent`.
const HOUSING_PLOT: [u8; UUID_LEN] = uuid(0xd578_bbb4_7e11_4c5a_8352_a95b_f5a6_cfd5);
/// `Javelin::InteractTeleportComponent`.
const INTERACT_TELEPORT: [u8; UUID_LEN] = uuid(0xa149_ec6d_cf0f_4051_a244_3e07_d7c4_b605);
/// The respawn point component (`m_respawnType`, `RespawnTypeEnum`: client `FUN_1434f8e30`).
const RESPAWN_POINT: [u8; UUID_LEN] = uuid(0xce03_091e_31ab_1c7a_d543_601b_701e_a43d);
/// `AZ::Entity`.
pub const ENTITY: [u8; UUID_LEN] = uuid(0x7565_1658_8663_478d_9090_2432_dfca_fa44);
/// Floats of a `m_localTM`: three basis columns, then the translation.
const TRANSFORM_FLOATS: usize = 12;
/// Bytes of one float.
const FLOAT_LEN: usize = 4;
/// The first float of the translation in a `m_localTM`.
pub(crate) const TRANSLATION_AT: usize = 9;
/// The first float of the +Y basis column (the facing).
const FORWARD_AT: usize = 3;
/// The landmark types that stand in a town or an outpost.
const TOWN_LANDMARK_TYPES: [u8; 3] = [
    SETTLEMENT_LANDMARK_TYPE,
    SETTLEMENT_RESPAWN_LANDMARK_TYPE,
    OUTPOST_LANDMARK_TYPE,
];
/// The first `TerritoryID` of an area within a region.
const FIRST_AREA_ID: u16 = 10_000;
/// How far from its slice's place a respawn point may be and still stand on it, metres.
const ON_ITS_SLICE_M: f32 = 0.01;
/// Most parents followed up a destination's chain (a slice is far shallower).
const MAX_CHAIN: usize = 64;
pub(crate) const UUID_LEN: usize = 16;
pub(crate) const AXES: usize = 3;

pub(crate) const fn uuid(value: u128) -> [u8; UUID_LEN] {
    value.to_be_bytes()
}

/// A house plot of the level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HousingPlot {
    /// Its GDE id (its spawned slice's).
    pub id: u64,
    /// Its spawned slice's path.
    pub slice: String,
    /// Its world position.
    pub position: Position,
    /// Its `HouseTypeData` id (`HouseTypeTier2`).
    pub house_type: String,
}

/// A respawn point of the level: a place a player may come back at or travel to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RespawnPoint {
    /// The GDE id of its slice's capital or spawned slice.
    pub entity: u64,
    /// Its `RespawnTypeEnum` value (the home point kind of the client).
    pub kind: u32,
    /// Its name text (`@09_InnName_2`); empty for none.
    pub name: String,
    /// Its world position.
    pub position: Position,
    /// Its cooldown, seconds.
    pub cooldown_s: f32,
}

impl RespawnPoint {
    /// Its cooldown, ns.
    pub fn cooldown_ns(&self) -> u64 {
        std::time::Duration::try_from_secs_f32(self.cooldown_s)
            .ok()
            .and_then(|cooldown| u64::try_from(cooldown.as_nanos()).ok())
            .unwrap_or_default()
    }
}

/// A town's or outpost's respawn point and the territory (`TerritoryID`) that gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct TownPoint {
    /// The territory.
    pub territory: u16,
    /// The point.
    pub point: RespawnPoint,
}

/// The town and outpost points among `points`, in territory order: each in the area of its
/// nearest landmark of a settlement, a settlement's respawn place or an outpost.
///
/// Observed (build 25810808): this names the territory of all 22 towns and outposts that retail
/// gave the point in; each of these landmarks lies in a region, a market area and the town's own
/// area, whose ids are the ones of [`FIRST_AREA_ID`] and more.
pub fn town_points(points: &[RespawnPoint], landmarks: &[Landmark]) -> Vec<TownPoint> {
    let towns = |landmark: &&Landmark| TOWN_LANDMARK_TYPES.contains(&landmark.landmark_type);
    let mut found: Vec<TownPoint> = points
        .iter()
        .filter(|point| point.kind == home_point_kind::TOWN)
        .filter_map(|point| {
            let squared = |landmark: &Landmark| -> f32 {
                landmark
                    .position
                    .iter()
                    .zip(point.position)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum()
            };
            let territory = landmarks
                .iter()
                .filter(towns)
                .min_by(|a, b| squared(a).total_cmp(&squared(b)))?
                .territory_ids
                .iter()
                .copied()
                .find(|id| *id >= FIRST_AREA_ID)?;
            Some(TownPoint {
                territory,
                point: point.clone(),
            })
        })
        .collect();
    found.sort_by_key(|town| town.territory);
    found
}

/// A teleporter of the level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Teleporter {
    /// Its capital's GUID text.
    pub capital: String,
    /// Where it puts the player.
    pub destination: Position,
    /// The facing there, radians about +z (0 faces +y).
    pub yaw_rad: f32,
    /// `m_channelDuration`: 1 in every retail teleporter answered after 1 s, 0 in every one
    /// answered after the fast travel channel (10 s).
    pub channel: u32,
}

/// The names read, as their name CRCs.
struct Names {
    house_type: u32,
    enter: u32,
    exit: u32,
    destination: u32,
    channel: u32,
    id: u32,
    local: u32,
    world: u32,
    parent: u32,
    components: u32,
    respawn_kind: u32,
    respawn_cooldown: u32,
    respawn_name_entity: u32,
    name: u32,
}

impl Names {
    fn new() -> Self {
        Self {
            house_type: lowercase_crc32("m_houseTypeString"),
            enter: lowercase_crc32("m_enterEntityId"),
            exit: lowercase_crc32("m_exitEntityId"),
            destination: lowercase_crc32("m_entityToTeleportTo"),
            channel: lowercase_crc32("m_channelDuration"),
            id: lowercase_crc32("Id"),
            local: lowercase_crc32("m_localTM"),
            world: lowercase_crc32("m_worldTM"),
            parent: lowercase_crc32("m_parentId"),
            components: lowercase_crc32("Components"),
            respawn_kind: lowercase_crc32("m_respawnType"),
            respawn_cooldown: lowercase_crc32("m_respawnCooldown"),
            respawn_name_entity: lowercase_crc32("m_nameEntity"),
            name: lowercase_crc32("m_name"),
        }
    }
}

/// Every element under `root` (itself first), depth first.
pub fn descendants(root: &Element) -> Vec<&Element> {
    elements_under(root).collect()
}

/// The elements of [`descendants`], one by one.
fn elements_under(root: &Element) -> impl Iterator<Item = &Element> {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        let element = stack.pop()?;
        stack.extend(element.children.iter().rev());
        Some(element)
    })
}

/// The elements named `name` under `root` (itself first), depth first.
pub(crate) fn all_named(root: &Element, name: u32) -> impl Iterator<Item = &Element> {
    elements_under(root).filter(move |element| element.name_crc == Some(name))
}

/// The first element named `name` under `root`.
pub(crate) fn find(root: &Element, name: u32) -> Option<&Element> {
    all_named(root, name).next()
}

/// The house type of a plot's dynamic slice; `None` for a slice without a plot component.
pub fn plot_house_type(root: &Element) -> Option<String> {
    let names = Names::new();
    let plot = descendants(root)
        .into_iter()
        .find(|element| element.type_id == HOUSING_PLOT)?;
    let house_type = find(plot, names.house_type)?.as_string().ok()?;
    (!house_type.is_empty()).then(|| house_type.to_owned())
}

/// The entities of a plot's dynamic slice where its house puts a player that enters it and one
/// that leaves it (`m_enterEntityId`, `m_exitEntityId`: client tables `classes.jsonl`,
/// `HousingPlotComponent`; `In - EnterTransform` and `Out - ExitTransform` in every plot of the
/// build); `None` for a slice without a plot component or without both.
pub fn plot_door_entities(root: &Element) -> Option<[u64; 2]> {
    let names = Names::new();
    let plot = descendants(root)
        .into_iter()
        .find(|element| element.type_id == HOUSING_PLOT)?;
    Some([
        entity_id(find(plot, names.enter), &names)?,
        entity_id(find(plot, names.exit), &names)?,
    ])
}

/// A 3x4 transform: three basis columns, then the translation.
pub(crate) type Transform = [f32; TRANSFORM_FLOATS];

pub(crate) const IDENTITY: Transform = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

/// `transform` applied to point `point`.
fn apply(transform: &Transform, point: [f32; AXES]) -> [f32; AXES] {
    std::array::from_fn(|axis| {
        transform[axis] * point[0]
            + transform[AXES + axis] * point[1]
            + transform[2 * AXES + axis] * point[2]
            + transform[TRANSLATION_AT + axis]
    })
}

/// `outer` after `inner`.
pub(crate) fn compose(outer: &Transform, inner: &Transform) -> Transform {
    let linear = |column: [f32; AXES]| {
        let mut moved = apply(outer, column);
        for (axis, value) in moved.iter_mut().enumerate() {
            *value -= outer[TRANSLATION_AT + axis];
        }
        moved
    };
    let mut composed = [0.0; TRANSFORM_FLOATS];
    for column in 0..AXES {
        let at = column * AXES;
        composed[at..at + AXES].copy_from_slice(&linear([inner[at], inner[at + 1], inner[at + 2]]));
    }
    let translation = apply(
        outer,
        [
            inner[TRANSLATION_AT],
            inner[TRANSLATION_AT + 1],
            inner[TRANSLATION_AT + 2],
        ],
    );
    composed[TRANSLATION_AT..].copy_from_slice(&translation);
    composed
}

/// The `u64` of an entity id element (its inner `Id`).
fn entity_id(element: Option<&Element>, names: &Names) -> Option<u64> {
    element?.child(names.id)?.as_u64().ok()
}

/// The transform a transform element holds.
fn transform_of(element: &Element) -> Option<Transform> {
    let bytes: &[u8; TRANSFORM_FLOATS * FLOAT_LEN] = element.value.as_slice().try_into().ok()?;
    Some(std::array::from_fn(|index| {
        let at = index * FLOAT_LEN;
        f32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }))
}

/// An entity's `m_localTM` and its `m_parentId`.
fn local_transform(entity: &Element, names: &Names) -> Option<(Transform, Option<u64>)> {
    descendants(entity).into_iter().find_map(|element| {
        let transform = transform_of(element.child(names.local)?)?;
        Some((transform, entity_id(element.child(names.parent), names)))
    })
}

/// The components of an entity.
fn parts<'a>(entity: &'a Element, names: &Names) -> &'a [Element] {
    entity
        .child(names.components)
        .map_or(&[], |components| components.children.as_slice())
}

/// The entities of a slice by their id.
pub(crate) struct SliceEntities<'a> {
    entities: Vec<(u64, &'a Element)>,
    names: Names,
}

impl<'a> SliceEntities<'a> {
    /// The `AZ::Entity` elements among `all`.
    pub(crate) fn of(all: &[&'a Element]) -> Self {
        let names = Names::new();
        let entities = all
            .iter()
            .copied()
            .filter(|element| element.type_id == ENTITY)
            .filter_map(|entity| Some((entity_id(entity.child(names.id), &names)?, entity)))
            .collect();
        Self { entities, names }
    }

    /// The entity of id `id`.
    pub(crate) fn get(&self, id: u64) -> Option<&'a Element> {
        self.entities
            .iter()
            .find(|(entity_id, _)| *entity_id == id)
            .map(|(_, entity)| *entity)
    }

    /// Every entity with its id.
    pub(crate) fn all(&self) -> impl Iterator<Item = (u64, &'a Element)> + '_ {
        self.entities.iter().copied()
    }

    /// The transform of entity `id` in the slice's frame: its `m_localTM` up its `m_parentId`
    /// chain.
    pub(crate) fn placed(&self, id: u64) -> Transform {
        let mut placed = IDENTITY;
        let mut next = Some(id);
        for _ in 0..MAX_CHAIN {
            let Some((transform, parent)) = next
                .and_then(|id| self.get(id))
                .and_then(|entity| local_transform(entity, &self.names))
            else {
                break;
            };
            placed = compose(&transform, &placed);
            next = parent.filter(|parent| Some(*parent) != next);
        }
        placed
    }

    /// The transform of entity `id` in the slice's frame: its `m_worldTM` when it has one, as
    /// the level script's entities have it ([`crate::level_script`]), else [`Self::placed`].
    fn standing(&self, id: u64) -> Transform {
        self.get(id)
            .and_then(|entity| {
                parts(entity, &self.names)
                    .iter()
                    .find_map(|part| transform_of(part.child(self.names.world)?))
            })
            .unwrap_or_else(|| self.placed(id))
    }
}

/// The point `local` of a slice placed at `capital` (its scale, rotation and position).
pub(crate) fn capital_point(capital: &Capital, local: [f32; AXES]) -> [f32; AXES] {
    let scale = capital.scale.unwrap_or(1.0);
    let moved = rotate(capital.rotation, local.map(|value| value * scale));
    std::array::from_fn(|axis| capital.position[axis] + moved[axis])
}

/// What a teleporter's dynamic slice gives: its channel and its destination in the slice's
/// frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeleporterSlice {
    /// `m_channelDuration`.
    pub channel: u32,
    /// The destination entity's transform in the slice's frame.
    pub destination: [f32; TRANSFORM_FLOATS],
}

impl TeleporterSlice {
    /// The teleporter of the dynamic slice whose root element is `root`; `None` for a slice
    /// without an `InteractTeleportComponent` or whose destination entity is missing.
    pub fn of(root: &Element) -> Option<Self> {
        let names = Names::new();
        let all = descendants(root);
        let component = all
            .iter()
            .copied()
            .find(|element| element.type_id == INTERACT_TELEPORT)?;
        let channel = find(component, names.channel)
            .and_then(|channel| channel.as_u32().ok())
            .unwrap_or_default();
        let target = entity_id(find(component, names.destination), &names)?;
        let entities = SliceEntities::of(&all);
        entities.get(target)?;
        Some(Self {
            channel,
            destination: entities.placed(target),
        })
    }

    /// The teleporter this slice makes at `capital`.
    pub fn at(&self, capital: &Capital) -> Teleporter {
        let destination = capital_point(
            capital,
            [
                self.destination[TRANSLATION_AT],
                self.destination[TRANSLATION_AT + 1],
                self.destination[TRANSLATION_AT + 2],
            ],
        );
        let forward = rotate(
            capital.rotation,
            [
                self.destination[FORWARD_AT],
                self.destination[FORWARD_AT + 1],
                self.destination[FORWARD_AT + 2],
            ],
        );
        Teleporter {
            capital: capital.id.clone(),
            destination,
            yaw_rad: (-forward[0]).atan2(forward[1]),
            channel: self.channel,
        }
    }
}

/// A respawn point of a dynamic slice, in the slice's frame.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceRespawnPoint {
    kind: u32,
    name: String,
    cooldown_s: f32,
    offset: [f32; AXES],
}

impl SliceRespawnPoint {
    /// The respawn points of the dynamic slice whose root element is `root`.
    pub fn of(root: &Element) -> Vec<Self> {
        let all = descendants(root);
        if !all.iter().any(|element| element.type_id == RESPAWN_POINT) {
            return Vec::new();
        }
        let entities = SliceEntities::of(&all);
        let names = &entities.names;
        let name_of = |id| {
            parts(entities.get(id)?, names)
                .iter()
                .find_map(|part| part.child(names.name)?.as_string().ok().map(str::to_owned))
        };
        entities
            .all()
            .flat_map(|(id, entity)| parts(entity, names).iter().map(move |part| (id, part)))
            .filter(|(_, part)| part.type_id == RESPAWN_POINT)
            .filter_map(|(id, part)| {
                let standing = entities.standing(id);
                Some(Self {
                    kind: part.child(names.respawn_kind)?.as_u32().ok()?,
                    name: part
                        .child(names.respawn_name_entity)
                        .and_then(|reference| find(reference, names.id)?.as_u64().ok())
                        .and_then(name_of)
                        .unwrap_or_default(),
                    cooldown_s: part.child(names.respawn_cooldown)?.as_f32().ok()?,
                    offset: std::array::from_fn(|axis| standing[TRANSLATION_AT + axis]),
                })
            })
            .collect()
    }

    /// The point this slice makes at `capital`; `None` for a capital whose GUID does not read.
    pub fn at_capital(&self, capital: &Capital) -> Option<RespawnPoint> {
        Some(self.placed(
            capital_id(&capital.id)?,
            capital_point(capital, self.offset),
        ))
    }

    /// The point this slice makes as the spawned slice `spawned`; `None` for a point off the
    /// slice's own place, as the level's spawn list gives no turn.
    pub fn at_spawned(&self, spawned: &SpawnedSlice) -> Option<RespawnPoint> {
        self.offset
            .iter()
            .all(|metres| metres.abs() < ON_ITS_SLICE_M)
            .then(|| self.placed(spawned.id, spawned.position))
    }

    fn placed(&self, entity: u64, position: Position) -> RespawnPoint {
        RespawnPoint {
            entity,
            kind: self.kind,
            name: self.name.clone(),
            position,
            cooldown_s: self.cooldown_s,
        }
    }
}

/// `vector` rotated by the unit quaternion `rotation` (x, y, z, w).
pub fn rotate(rotation: [f32; 4], vector: [f32; AXES]) -> [f32; AXES] {
    let [x, y, z, w] = rotation;
    let [ux, uy, uz] = vector;
    let (tx, ty, tz) = (
        2.0 * (y * uz - z * uy),
        2.0 * (z * ux - x * uz),
        2.0 * (x * uy - y * ux),
    );
    [
        ux + w * tx + y * tz - z * ty,
        uy + w * ty + z * tx - x * tz,
        uz + w * tz + x * ty - y * tx,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPSILON: f32 = 1e-4;

    fn named(name: &str, value: Vec<u8>) -> Element {
        Element::with_value(lowercase_crc32(name), value)
    }

    fn typed(type_id: [u8; UUID_LEN], children: Vec<Element>) -> Element {
        Element {
            type_id,
            ..Element::with_children(0, children)
        }
    }

    fn id_element(name: &str, id: u64) -> Element {
        Element::with_children(
            lowercase_crc32(name),
            vec![named("Id", id.to_be_bytes().to_vec())],
        )
    }

    fn transform(local: Transform, parent: Option<u64>) -> Element {
        let bytes = local.iter().flat_map(|value| value.to_be_bytes()).collect();
        let mut children = vec![named("m_localTM", bytes)];
        children.extend(parent.map(|parent| id_element("m_parentId", parent)));
        Element::with_children(0, children)
    }

    fn entity(id: u64, local: Transform, parent: Option<u64>) -> Element {
        typed(ENTITY, vec![id_element("Id", id), transform(local, parent)])
    }

    /// A translation by `at`.
    fn moved(at: [f32; AXES]) -> Transform {
        let mut transform = IDENTITY;
        transform[TRANSLATION_AT..].copy_from_slice(&at);
        transform
    }

    #[test]
    fn a_plot_names_its_house_type() {
        let root = Element::with_children(
            0,
            vec![typed(
                HOUSING_PLOT,
                vec![named("m_houseTypeString", b"HouseTypeTier2".to_vec())],
            )],
        );
        assert_eq!(plot_house_type(&root).as_deref(), Some("HouseTypeTier2"));
        assert_eq!(
            plot_house_type(&Element::with_children(0, Vec::new())),
            None
        );
    }

    #[test]
    fn a_plot_names_its_enter_and_exit_entities() {
        const ENTER: u64 = 0x9bf0_87c8_83b6_b062;
        const EXIT: u64 = 0x9bf0_87ca_83b6_b062;
        let plot = |fields| Element::with_children(0, vec![typed(HOUSING_PLOT, fields)]);
        assert_eq!(
            plot_door_entities(&plot(vec![
                id_element("m_enterEntityId", ENTER),
                id_element("m_exitEntityId", EXIT),
            ])),
            Some([ENTER, EXIT])
        );
        assert_eq!(
            plot_door_entities(&plot(vec![id_element("m_enterEntityId", ENTER)])),
            None,
            "no exit"
        );
        assert_eq!(
            plot_door_entities(&Element::with_children(0, Vec::new())),
            None
        );
    }

    #[test]
    fn a_respawn_point_has_its_kind_name_cooldown_and_place() {
        const POINT: u64 = 2;
        const NAME: u64 = 3;
        const SETTLEMENT: u32 = 7;
        const COOLDOWN_S: f32 = 30.0;
        let part = typed(
            RESPAWN_POINT,
            vec![
                named("m_respawnType", SETTLEMENT.to_be_bytes().to_vec()),
                named("m_respawnCooldown", COOLDOWN_S.to_be_bytes().to_vec()),
                Element::with_children(
                    lowercase_crc32("m_nameEntity"),
                    vec![id_element("m_entityId", NAME)],
                ),
            ],
        );
        let label = Element::with_children(0, vec![named("m_name", b"@Town".to_vec())]);
        let entity = |id, parts: Vec<Element>| {
            typed(
                ENTITY,
                vec![
                    id_element("Id", id),
                    named("Name", b"Point".to_vec()),
                    Element::with_children(lowercase_crc32("Components"), parts),
                ],
            )
        };
        let slice = |at| {
            Element::with_children(
                0,
                vec![
                    entity(POINT, vec![transform(moved(at), None), part.clone()]),
                    entity(NAME, vec![label.clone()]),
                ],
            )
        };
        let found = SliceRespawnPoint::of(&slice([2.0, 0.0, 1.0]));
        assert_eq!(found.len(), 1);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let capital = Capital {
            id: "95e1bfbb-0590-7cd2-cdf7-3f8c5b976652".to_owned(),
            position: [100.0, 200.0, 10.0],
            rotation: [0.0, 0.0, half, half],
            scale: None,
            slice_name: String::new(),
            variant_name: None,
            slice_asset_id: String::new(),
        };
        let point = found[0].at_capital(&capital).expect("a point");
        assert_eq!(point.entity, capital_id(&capital.id).expect("an id"));
        assert_eq!((point.kind, point.name.as_str()), (SETTLEMENT, "@Town"));
        assert!((point.cooldown_s - COOLDOWN_S).abs() < EPSILON);
        for (found, wanted) in point.position.iter().zip([100.0, 202.0, 11.0]) {
            assert!((found - wanted).abs() < EPSILON);
        }
        let spawned = SpawnedSlice {
            id: 9,
            slice: String::new(),
            variant: String::new(),
            position: [5.0, 6.0, 7.0],
        };
        assert_eq!(found[0].at_spawned(&spawned), None, "no turn is known");
        let on_it = SliceRespawnPoint::of(&slice([0.0; AXES]));
        assert_eq!(
            on_it[0]
                .at_spawned(&spawned)
                .map(|point| (point.entity, point.position)),
            Some((9, spawned.position))
        );
        let without = Element::with_children(0, vec![entity(POINT, Vec::new())]);
        assert_eq!(SliceRespawnPoint::of(&without), []);
        // The place in the slice wins over the local one.
        let mut stands = transform(IDENTITY, None);
        let at = moved([3.0, 0.0, 0.0]);
        stands.children.push(named(
            "m_worldTM",
            at.iter().flat_map(|value| value.to_be_bytes()).collect(),
        ));
        let placed = Element::with_children(0, vec![entity(POINT, vec![stands, part.clone()])]);
        assert_eq!(SliceRespawnPoint::of(&placed)[0].offset, [3.0, 0.0, 0.0]);
    }

    #[test]
    fn a_town_point_is_in_the_area_of_its_nearest_town_landmark() {
        const AREA: u16 = 40_406;
        let landmark = |landmark_type, east, territory_ids| Landmark {
            landmark_type,
            position: [east, 0.0, 0.0],
            territory_ids,
            ..Landmark::default()
        };
        let landmarks = [
            landmark(SETTLEMENT_LANDMARK_TYPE, 500.0, vec![2, 10_330]),
            landmark(OUTPOST_LANDMARK_TYPE, 40.0, vec![17, 9_210, AREA]),
            landmark(0, 1.0, vec![50_000]),
        ];
        let town = RespawnPoint {
            kind: home_point_kind::TOWN,
            cooldown_s: 30.0,
            ..RespawnPoint::default()
        };
        let shrine = RespawnPoint {
            kind: home_point_kind::SPIRIT_SHRINE,
            ..RespawnPoint::default()
        };
        let found = town_points(&[shrine, town.clone()], &landmarks);
        assert_eq!(
            found,
            [TownPoint {
                territory: AREA,
                point: town
            }]
        );
        assert_eq!(found[0].point.cooldown_ns(), 30_000_000_000);
    }

    #[test]
    fn a_teleporter_goes_to_its_destination_up_the_parent_chain_and_the_capital() {
        const ROOT: u64 = 1;
        const SPAWN: u64 = 2;
        // The retail reekwater teleporter's spawn point offset (teleport study).
        let offset = [-1.947, 0.317, -27.503];
        let root = Element::with_children(
            0,
            vec![
                entity(ROOT, moved([10.0, 0.0, 0.0]), None),
                entity(SPAWN, moved(offset), Some(ROOT)),
                typed(
                    INTERACT_TELEPORT,
                    vec![
                        named("m_channelDuration", 1_u32.to_be_bytes().to_vec()),
                        Element::with_children(
                            lowercase_crc32("m_serverFacetPtr"),
                            vec![id_element("m_entityToTeleportTo", SPAWN)],
                        ),
                    ],
                ),
            ],
        );
        let slice = TeleporterSlice::of(&root).expect("a teleporter");
        assert_eq!(slice.channel, 1);
        // A quarter turn about +z: +x goes to +y.
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let capital = Capital {
            id: "95e1bfbb-0590-7cd2-cdf7-3f8c5b976652".to_owned(),
            position: [3_000.0, 6_000.0, 100.0],
            rotation: [0.0, 0.0, half, half],
            scale: None,
            slice_name: String::new(),
            variant_name: None,
            slice_asset_id: String::new(),
        };
        let teleporter = slice.at(&capital);
        let expected = [
            3_000.0 - offset[1],
            6_000.0 + 10.0 + offset[0],
            100.0 + offset[2],
        ];
        for (found, wanted) in teleporter.destination.iter().zip(expected) {
            assert!((found - wanted).abs() < EPSILON);
        }
        assert!((teleporter.yaw_rad - std::f32::consts::FRAC_PI_2).abs() < EPSILON);
        assert_eq!(teleporter.capital, capital.id);
        let without = Element::with_children(0, vec![entity(ROOT, IDENTITY, None)]);
        assert!(TeleporterSlice::of(&without).is_none());
    }
}
