// SPDX-License-Identifier: AGPL-3.0-or-later
//! the refresh zones of a level: which dead mobs come back together, and when
//!
//! **Observed** (game paks): 1,551 capitals place a slice whose entity has a
//! [`ZONE_MANAGER_TYPE`] component (`POIManagerComponent`) that names a refresh config
//! (`Config name`), next to two detectors (`HubLocalCacheComponent`): `SpawnerDetector` holds the
//! spawners of the zone, `PlayerDetector` its players. the configs stand in [`CONFIGS_ENTRY`].
//! the slice's file name is no proof of its config: `refreshbound_a_configc_1977543591` names
//! `ConfigB`
//!
//! **Observed** (retail captures): a dead mob is back once its config's respawn time is over, or
//! sooner, once no player was in the zone for `ShortCircuitDuration`. all dead mobs of the zone
//! come back in that moment
//!
//! a detector's shape is the polygon prism of the entity it names, also when `DetectorShape` is
//! 0 (six returns in such zones fit the prism, none the box); its `Bounds` box without one

use std::collections::HashMap;

use nw_formats::objectstream::{Element, UUID_SIZE, lowercase_crc32};
use serde::{Deserialize, Serialize};

use crate::collision_index::Bounds;
use crate::effect_areas::MIN_CORNERS;
use crate::level_script::{LevelScriptError, SliceScript, Transform, slice_script};
use crate::records::{Position, VitalsSpawn};
use crate::slice_components::{SlicePart, entity_ref, slice_parts};
use crate::territory_areas::polygon_holds;
use crate::travel_slices::{descendants, uuid};

/// the pak entry with every refresh config
pub const CONFIGS_ENTRY: &str = "sharedassets/ai/default.refreshzoneconfigs";
/// the parts of a slice path that name a zone slice: every slice of the paks with a zone manager
/// has one of them (1,548 slices)
pub const ZONE_SLICE_NAMES: [&str; 2] = ["refreshbound", "scalingbound"];

/// `RefreshZoneConfiguration`
const CONFIG_TYPE: [u8; UUID_SIZE] = uuid(0xed6d_cecc_3dcf_4d49_92dc_f20f_d39d_1a20);
/// `POIManagerComponent`
const ZONE_MANAGER_TYPE: [u8; UUID_SIZE] = uuid(0xbda8_5e4f_2182_45c9_9992_0559_2b5e_7efc);
/// a detector of a `HubLocalCacheComponent`
const DETECTOR_TYPE: [u8; UUID_SIZE] = uuid(0x8100_453d_52da_4ad0_ae1e_2caf_cc8a_b22a);

const CONFIG_NAME_FIELD: &str = "Config name";
const NAME_FIELD: &str = "Name";
const SHORT_CIRCUIT_FIELD: &str = "ShortCircuitDuration";
const RESPAWN_FIELD: &str = "OverrideMaxRespawnDuration";
const LIMITED_RESPAWN_FIELD: &str = "OverrideMaxLimitedRespawnDuration";
const SPAWNER_DETECTOR: &str = "SpawnerDetector";
const PLAYER_DETECTOR: &str = "PlayerDetector";
const BOUNDS_FIELD: &str = "Bounds";
const BOUNDS_OFFSET_FIELD: &str = "BoundsOffset";
const BOUNDS_ENTITY_FIELD: &str = "BoundsEntityId";
const IGNORE_HEIGHT_FIELD: &str = "IgnoreHeight";

const ZONE: &str = "refresh zone";
const CONFIG: &str = "refresh config";

/// the agent type of a spawner that the `SpawnerDetector`s look for (their `ObserverFilter`)
const SPAWNER_AGENT: &str = "Spawner";
const AGENT_FIELD: &str = "ObservableFilter";
const TAGS_FIELD: &str = "Tags";
/// the tag of a spawner that no zone counts
const IGNORE_TAG: &str = "BackfillIgnore";
/// the tag of a spawner with the config's limited times
const LIMITED_TAG: &str = "BackfillLimited";
const OWN_COOLDOWN_FIELD: &str = "m_ignoreCooldownOverride";

/// the times of a refresh config, seconds
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RefreshTimes {
    /// `OverrideMaxRespawnDuration`; each config of the game has the same least and most time
    pub respawn_s: f32,
    /// `OverrideMaxLimitedRespawnDuration`
    pub limited_s: f32,
    /// `ShortCircuitDuration`: how long the zone has no player before its dead come back
    pub empty_s: f32,
}

/// the shape of a zone's detector in the world
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ZoneShape {
    /// its corners on the ground, x and y
    pub corners: Vec<[f32; 2]>,
    /// its lowest and its highest height
    pub heights: [f32; 2],
    /// `IgnoreHeight`: it holds what is over or under it too
    pub ignores_height: bool,
}

impl ZoneShape {
    fn spans(&self, z: f32) -> bool {
        let [low, high] = self.heights;
        (low..=high).contains(&z)
    }

    /// whether the detector finds something at `position`
    pub fn holds(&self, position: Position) -> bool {
        let [x, y, z] = position;
        (self.ignores_height || self.spans(z)) && polygon_holds(&self.corners, x, y)
    }

    /// the box around it, with its own heights also when it ignores height
    pub fn bounds(&self) -> Bounds {
        let points = self
            .corners
            .iter()
            .flat_map(|[x, y]| self.heights.map(|z| [*x, *y, z]));
        Bounds::around(points)
    }
}

/// a refresh zone in the world ([`SliceZone::placed_at`])
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RefreshZone {
    /// the name of its config
    pub config: String,
    /// its config's times
    pub times: RefreshTimes,
    /// where a spawner belongs to it
    pub spawners: ZoneShape,
    /// where a player keeps it from its early refresh
    pub players: ZoneShape,
}

/// what the refresh zones do to a point spawner
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoneUse {
    /// nothing: no zone finds it (no [`SPAWNER_AGENT`]) or counts it ([`IGNORE_TAG`])
    #[default]
    None,
    /// the config's respawn time
    Refresh,
    /// the config's limited respawn time ([`LIMITED_TAG`])
    Limited,
    /// its own cooldown and the zone's early refresh ([`OWN_COOLDOWN_FIELD`])
    OwnTime,
}

/// what the zones do to the spawner of each entity of the slice whose root is `root`; an entity
/// that is not there has [`ZoneUse::None`]
pub fn zone_uses(root: &Element) -> HashMap<u64, ZoneUse> {
    #[derive(Default)]
    struct Marks {
        agent: bool,
        ignored: bool,
        limited: bool,
        own_time: bool,
    }
    let tags_name = lowercase_crc32(TAGS_FIELD);
    let mut marks: HashMap<u64, Marks> = HashMap::new();
    for part in slice_parts(root) {
        let entity = marks.entry(part.entity_id).or_default();
        entity.agent |= part.text(AGENT_FIELD) == Some(SPAWNER_AGENT);
        entity.own_time |= part.flag(OWN_COOLDOWN_FIELD);
        let tagged = |tag| {
            descendants(part.element)
                .into_iter()
                .filter(|element| element.name_crc == Some(tags_name))
                .flat_map(descendants)
                .any(|element| element.as_string() == Ok(tag))
        };
        entity.ignored |= tagged(IGNORE_TAG);
        entity.limited |= tagged(LIMITED_TAG);
    }
    marks
        .into_iter()
        .filter(|(_, marks)| marks.agent && !marks.ignored)
        .map(|(entity, marks)| {
            let zone_use = if marks.own_time {
                ZoneUse::OwnTime
            } else if marks.limited {
                ZoneUse::Limited
            } else {
                ZoneUse::Refresh
            };
            (entity, zone_use)
        })
        .collect()
}

fn field<'a>(element: &'a Element, name: &'static str) -> Option<&'a Element> {
    element.child(lowercase_crc32(name))
}

fn needed<'a>(
    element: &'a Element,
    owner: &'static str,
    name: &'static str,
) -> Result<&'a Element, LevelScriptError> {
    field(element, name).ok_or(LevelScriptError::Missing(owner, name))
}

/// the refresh configs of the ObjectStream root `root` of [`CONFIGS_ENTRY`], by name
///
/// # Errors
///
/// a config without one of its fields, or with one of another form
pub fn refresh_configs(root: &Element) -> Result<HashMap<String, RefreshTimes>, LevelScriptError> {
    descendants(root)
        .into_iter()
        .filter(|element| element.type_id == CONFIG_TYPE)
        .map(|config| {
            let name = needed(config, CONFIG, NAME_FIELD)?.as_string()?.to_owned();
            let seconds = |name| -> Result<f32, LevelScriptError> {
                Ok(needed(config, CONFIG, name)?.as_f32()?)
            };
            #[allow(clippy::cast_precision_loss, reason = "a few hundred seconds")]
            let empty_s = needed(config, CONFIG, SHORT_CIRCUIT_FIELD)?.as_u64()? as f32;
            Ok((
                name,
                RefreshTimes {
                    respawn_s: seconds(RESPAWN_FIELD)?,
                    limited_s: seconds(LIMITED_RESPAWN_FIELD)?,
                    empty_s,
                },
            ))
        })
        .collect()
}

/// a detector of a zone slice
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SliceShape {
    /// its corners at its lowest height, in the slice
    pub floor: Vec<[f64; 3]>,
    /// metres up from its floor
    pub height: f32,
    /// `IgnoreHeight`
    pub ignores_height: bool,
}

/// the place of the point `at` of `place`
fn point(place: &Transform, at: [f64; 3]) -> [f64; 3] {
    place
        .then(&Transform {
            translation: at,
            ..Transform::default()
        })
        .translation
}

impl SliceShape {
    fn of(detector: &Element, owner: u64, script: &SliceScript) -> Result<Self, LevelScriptError> {
        let prism = field(detector, BOUNDS_ENTITY_FIELD)
            .and_then(entity_ref)
            .and_then(|entity| script.entities.iter().find(|other| other.id == entity))
            .and_then(|entity| Some((entity.id, entity.prism.as_ref()?)))
            .filter(|(_, prism)| prism.corners.len() >= MIN_CORNERS);
        let ignores_height = needed(detector, ZONE, IGNORE_HEIGHT_FIELD)?.as_bool()?;
        if let Some((entity, prism)) = prism {
            let place = script.placement_of(entity);
            return Ok(Self {
                floor: prism
                    .corners
                    .iter()
                    .map(|[x, y]| point(&place, [f64::from(*x), f64::from(*y), 0.0]))
                    .collect(),
                height: prism.height,
                ignores_height,
            });
        }
        let [length, width, height] = needed(detector, ZONE, BOUNDS_FIELD)?.as_vec3()?;
        let [x, y, z] = needed(detector, ZONE, BOUNDS_OFFSET_FIELD)?.as_vec3()?;
        let place = script.placement_of(owner);
        let (half_length, half_width) = (length / 2.0, width / 2.0);
        Ok(Self {
            floor: [
                [x - half_length, y - half_width],
                [x + half_length, y - half_width],
                [x + half_length, y + half_width],
                [x - half_length, y + half_width],
            ]
            .map(|[x, y]| point(&place, [x, y, z - height / 2.0].map(f64::from)))
            .to_vec(),
            height,
            ignores_height,
        })
    }

    #[allow(clippy::cast_possible_truncation, reason = "world places are f32")]
    fn placed_at(&self, place: &Transform) -> ZoneShape {
        let floor: Vec<[f64; 3]> = self.floor.iter().map(|at| point(place, *at)).collect();
        let low = floor.first().map_or(0.0, |[_, _, z]| *z as f32);
        ZoneShape {
            corners: floor
                .iter()
                .map(|[x, y, _]| [*x as f32, *y as f32])
                .collect(),
            heights: [low, low + self.height],
            ignores_height: self.ignores_height,
        }
    }
}

/// a refresh zone in its slice
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SliceZone {
    /// the name of its config
    pub config: String,
    /// its `SpawnerDetector`
    pub spawners: SliceShape,
    /// its `PlayerDetector`
    pub players: SliceShape,
}

impl SliceZone {
    /// the zone with the config times `times`, its slice placed at `place`
    pub fn placed_at(&self, place: &Transform, times: RefreshTimes) -> RefreshZone {
        RefreshZone {
            config: self.config.clone(),
            times,
            spawners: self.spawners.placed_at(place),
            players: self.players.placed_at(place),
        }
    }
}

/// the zone of the slice whose root is `root`; `None` for a slice without a zone manager
///
/// # Errors
///
/// a zone without its config name or one of its detectors, or a slice that does not read
pub fn zone_of_slice(root: &Element) -> Result<Option<SliceZone>, LevelScriptError> {
    let parts = slice_parts(root);
    let Some(manager) = parts.iter().find(|part| part.class == ZONE_MANAGER_TYPE) else {
        return Ok(None);
    };
    let config = manager
        .text(CONFIG_NAME_FIELD)
        .ok_or(LevelScriptError::Missing(ZONE, CONFIG_NAME_FIELD))?
        .to_owned();
    let script = slice_script(root)?;
    let shape = |name: &'static str| {
        let detector = parts
            .iter()
            .filter(|part: &&SlicePart<'_>| part.entity_id == manager.entity_id)
            .flat_map(|part| descendants(part.element))
            .filter(|element| element.type_id == DETECTOR_TYPE)
            .find(|detector| {
                field(detector, NAME_FIELD).is_some_and(|field| field.as_string() == Ok(name))
            })
            .ok_or(LevelScriptError::Missing(ZONE, name))?;
        SliceShape::of(detector, manager.entity_id, &script)
    };
    Ok(Some(SliceZone {
        config,
        spawners: shape(SPAWNER_DETECTOR)?,
        players: shape(PLAYER_DETECTOR)?,
    }))
}

/// the zones of `zones` that a spawner at `position` belongs to, by index. a zone that ignores
/// height counts on every floor (retail: 5 more of 780 returns fit than with only the zones that
/// span the spawner's height, none fewer)
pub fn zones_at(zones: &[RefreshZone], position: Position) -> Vec<u32> {
    (0..)
        .zip(zones)
        .filter(|(_, zone)| zone.spawners.holds(position))
        .map(|(index, _)| index)
        .collect()
}

/// gives each spawn of `vitals` whose spawner the zones use its zones of `zones`
pub fn set_refresh_zones(vitals: &mut [VitalsSpawn], zones: &[RefreshZone]) {
    for spawn in vitals {
        if let Some(respawn) = &mut spawn.respawn
            && respawn.zone_use != ZoneUse::None
        {
            respawn.zones = zones_at(zones, spawn.position);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect_areas::{POLYGON_PRISM_TYPE, VECTOR2_TYPE};
    use crate::level_script::SpawnerKind;
    use crate::records::SpawnerRespawn;
    use crate::travel_slices::ENTITY;

    const HUB: u64 = 11;
    const BOUNDS: u64 = 12;
    const TIMES: RefreshTimes = RefreshTimes {
        respawn_s: 300.0,
        limited_s: 90.0,
        empty_s: 120.0,
    };

    fn node(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn typed(type_id: [u8; UUID_SIZE], children: Vec<Element>) -> Element {
        Element {
            type_id,
            ..node("element", children)
        }
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    fn entity(id: u64, components: Vec<Element>) -> Element {
        typed(
            ENTITY,
            vec![
                node("Id", vec![value("Id", &id.to_be_bytes())]),
                value("Name", b"part"),
                node("Components", components),
            ],
        )
    }

    fn slice(entities: Vec<Element>) -> Element {
        node(
            "root",
            vec![node(
                "Components",
                vec![node("element", vec![node("Entities", entities)])],
            )],
        )
    }

    fn detector(name: &str, bounds: [f32; 3], entity: u64, ignores_height: bool) -> Element {
        typed(
            DETECTOR_TYPE,
            vec![
                value(NAME_FIELD, name.as_bytes()),
                node(
                    BOUNDS_ENTITY_FIELD,
                    vec![value("id", &entity.to_be_bytes())],
                ),
                value(BOUNDS_FIELD, &floats(&bounds)),
                value(IGNORE_HEIGHT_FIELD, &[u8::from(ignores_height)]),
                value(BOUNDS_OFFSET_FIELD, &floats(&[0.0; 3])),
            ],
        )
    }

    /// a zone slice whose detectors name entity `bounds`
    fn zone_slice(config: &str, bounds: u64, ignores_height: bool, more: Vec<Element>) -> Element {
        let mut entities = vec![entity(
            HUB,
            vec![
                node(
                    "element",
                    vec![
                        detector(SPAWNER_DETECTOR, [50.0, 50.0, 60.0], bounds, ignores_height),
                        detector(
                            PLAYER_DETECTOR,
                            [150.0, 150.0, 80.0],
                            bounds,
                            ignores_height,
                        ),
                    ],
                ),
                typed(
                    ZONE_MANAGER_TYPE,
                    vec![value(CONFIG_NAME_FIELD, config.as_bytes())],
                ),
            ],
        )];
        entities.extend(more);
        slice(entities)
    }

    fn at(position: [f32; 3]) -> Transform {
        Transform::placed(position, [0.0, 0.0, 0.0, 1.0], 1.0)
    }

    /// `coatgen/36464544/refreshbound_a_configc_1977543591` and its capital: a box of 50 m for
    /// the spawners and one of 150 m for the players
    #[test]
    fn a_zone_without_a_prism_has_the_boxes_of_its_detectors() {
        const NO_ENTITY: u64 = 0xffff_ffff;
        const RIFLEMAN: Position = [9_597.9, 8_288.0, 433.8];
        let root = zone_slice("ConfigB", NO_ENTITY, false, Vec::new());
        let zone = zone_of_slice(&root).expect("reads").expect("a zone");
        assert_eq!(zone.config, "ConfigB");

        let zone = zone.placed_at(&at([9_605.0, 8_301.0, 436.6]), TIMES);
        assert_eq!(zone.times, TIMES);
        assert!(zone.spawners.holds(RIFLEMAN));
        assert!(!zone.spawners.holds([9_575.0, 8_301.0, 436.6]), "30 m off");
        assert!(zone.players.holds([9_575.0, 8_301.0, 436.6]));
        assert!(!zone.players.holds([9_605.0, 8_301.0, 480.0]), "over it");
    }

    /// `coatgen/f13b0bc7/spawnscalingbound_configf_83842547` names `ConfigD_SpawnScaling` and
    /// its prism, 100 m high, stands 25 m under the capital
    #[test]
    fn a_zone_takes_the_prism_of_the_entity_it_names() {
        const CORNERS: [[f32; 2]; 3] = [[0.0, 0.0], [80.0, 0.0], [0.0, 80.0]];
        let corners = CORNERS
            .iter()
            .map(|corner| Element {
                type_id: VECTOR2_TYPE,
                ..value("element", &floats(corner))
            })
            .collect();
        let prism = entity(
            BOUNDS,
            vec![
                node(
                    "element",
                    vec![
                        value(
                            "m_worldTM",
                            &floats(&[
                                1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, -10.0, 37.0, -25.0,
                            ]),
                        ),
                        value(
                            "m_localTM",
                            &floats(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
                        ),
                        node("m_parentId", vec![value("Id", &HUB.to_be_bytes())]),
                    ],
                ),
                typed(
                    POLYGON_PRISM_TYPE,
                    vec![
                        value("Height", &floats(&[100.0])),
                        node("Vertices", corners),
                    ],
                ),
            ],
        );
        let root = zone_slice("ConfigD_SpawnScaling", BOUNDS, true, vec![prism]);
        let zone = zone_of_slice(&root)
            .expect("reads")
            .expect("a zone")
            .placed_at(&at([1_000.0, 2_000.0, 200.0]), TIMES);
        assert_eq!(
            zone.players.corners,
            [[990.0, 2_037.0], [1_070.0, 2_037.0], [990.0, 2_117.0]]
        );
        assert_eq!(zone.players.heights, [175.0, 275.0]);
        assert!(zone.players.holds([1_000.0, 2_050.0, 900.0]), "any height");
        assert!(
            !zone.players.holds([1_060.0, 2_110.0, 200.0]),
            "past its edge"
        );
    }

    #[test]
    fn a_slice_without_a_zone_manager_is_no_zone() {
        assert_eq!(
            zone_of_slice(&slice(vec![entity(HUB, Vec::new())])),
            Ok(None)
        );
    }

    #[test]
    fn a_zone_without_a_detector_is_an_error() {
        let root = slice(vec![entity(
            HUB,
            vec![typed(
                ZONE_MANAGER_TYPE,
                vec![value(CONFIG_NAME_FIELD, b"ConfigA")],
            )],
        )]);
        assert_eq!(
            zone_of_slice(&root),
            Err(LevelScriptError::Missing(ZONE, SPAWNER_DETECTOR))
        );
    }

    /// `ConfigF_SpawnScaling` of [`CONFIGS_ENTRY`]
    #[test]
    fn a_config_gives_its_greatest_times() {
        let config = typed(
            CONFIG_TYPE,
            vec![
                value(NAME_FIELD, b"ConfigF_SpawnScaling"),
                value(SHORT_CIRCUIT_FIELD, &120_u64.to_be_bytes()),
                value(RESPAWN_FIELD, &floats(&[300.0])),
                value(LIMITED_RESPAWN_FIELD, &floats(&[90.0])),
            ],
        );
        assert_eq!(
            refresh_configs(&node("root", vec![node("Configs", vec![config])])),
            Ok(HashMap::from([("ConfigF_SpawnScaling".to_owned(), TIMES)]))
        );
    }

    #[test]
    fn the_agent_and_the_tags_of_a_spawner_say_what_a_zone_does_to_it() {
        let spawner = |id: u64, agent: &str, tags: &[&str], own_time: bool| {
            let tags = tags
                .iter()
                .map(|tag| value("element", tag.as_bytes()))
                .collect();
            entity(
                id,
                vec![
                    node("element", vec![value(AGENT_FIELD, agent.as_bytes())]),
                    node("element", vec![node(TAGS_FIELD, tags)]),
                    node(
                        "element",
                        vec![value(OWN_COOLDOWN_FIELD, &[u8::from(own_time)])],
                    ),
                ],
            )
        };
        let root = slice(vec![
            spawner(1, SPAWNER_AGENT, &[], false),
            spawner(2, SPAWNER_AGENT, &[LIMITED_TAG], false),
            spawner(3, SPAWNER_AGENT, &[LIMITED_TAG], true),
            spawner(4, SPAWNER_AGENT, &[IGNORE_TAG], false),
            spawner(5, "Water", &[], false),
        ]);
        assert_eq!(
            zone_uses(&root),
            HashMap::from([
                (1, ZoneUse::Refresh),
                (2, ZoneUse::Limited),
                (3, ZoneUse::OwnTime),
            ])
        );
    }

    #[test]
    fn a_spawner_takes_the_zones_on_every_floor_that_ignore_height() {
        const PLACE: Position = [5.0, 5.0, 12.0];
        let zone = |low: f32, ignores_height: bool| {
            let shape = ZoneShape {
                corners: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                heights: [low, low + 10.0],
                ignores_height,
            };
            RefreshZone {
                config: String::new(),
                times: TIMES,
                spawners: shape.clone(),
                players: shape,
            }
        };
        let (cellar, floor) = (zone(-20.0, true), zone(8.0, true));
        let zones = [cellar.clone(), floor.clone(), zone(-20.0, false)];
        assert_eq!(zones_at(&zones, PLACE), [0, 1]);

        let spawn = |zone_use| VitalsSpawn {
            position: PLACE,
            respawn: Some(SpawnerRespawn {
                kind: SpawnerKind::Point,
                range_s: [360.0, 0.0],
                zone_use,
                zones: Vec::new(),
            }),
            ..VitalsSpawn::default()
        };
        let mut vitals = [spawn(ZoneUse::Refresh), spawn(ZoneUse::None)];
        set_refresh_zones(&mut vitals, &[cellar, floor]);
        let zones = vitals.map(|spawn| spawn.respawn.expect("times").zones);
        assert_eq!(zones, [vec![0, 1], Vec::new()]);
    }
}
