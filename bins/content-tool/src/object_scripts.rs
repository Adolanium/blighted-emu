// SPDX-License-Identifier: AGPL-3.0-or-later
//! The script a level's object runs on itself ([`object_script`]), with what the script reaches in
//! the object's slice: its volumes, its spawners, its switches and the balls the players hit.
//!
//! **Observed** (build 25810808, the slices of the Cutlass Keys raid): a script tells another one
//! something with a marker. A spawner puts an unseen ball of collision filter
//! `DungeonScripted` into the world, and each volume of filter `DungeonScriptedDetectionFilter`
//! that it touches tells its own script. A pillar's `OnSwitch` stands in the `AreaSwitch` of the
//! other pillar.

use std::collections::HashMap;
use std::sync::Arc;

use nw_content::dungeon_gates::{
    HitBall, ObjectArea, ObjectHits, ObjectMarker, ObjectScript, ObjectSwitch, SIDE_SCRIPTS,
};
use nw_content::level_scripts::SCRIPT_NUMBERS;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::{
    DAMAGEABLE_STRUCTURE_FILTER, DETECTABLE_OBJECT_TYPE, EntityScript, GAME_RIGID_BODY_TYPE,
    ScriptEntity, SliceScript, TimelineLayer, Transform,
};
use nw_world::prefab_slices::DELAYED_EVENT;
use nw_world::slice_components::{SlicePart, slice_parts};

use crate::dungeon_scripts::{
    DungeonScriptsBuildError, SliceSource, named, position_of, read_script,
};
use crate::slice_events::{ACTIVATE, EventSlice, TRIGGER, event, events, field};

/// The collision filter of a marker, and of the volumes that notice one.
const MARKER_FILTER: &str = "DungeonScripted";
const MARKER_AREA_FILTER: &str = "DungeonScriptedDetectionFilter";

/// A spawner, and the path and the script of the slice it spawns.
type Spawned<'a> = (&'a ScriptEntity, String, Arc<SliceScript>);

/// The bits of the number `element` holds: a byte or four bytes.
fn bits_of(element: &Element) -> Option<u32> {
    let number = element.as_u32();
    number.or_else(|_| element.as_u8().map(u32::from)).ok()
}

/// The radius of the marker that the slice `root`, read as `spawned`, is; `None` for another slice.
fn marker_ball(root: &Element, spawned: &SliceScript) -> Option<f32> {
    let marks = slice_parts(root).iter().any(|part| {
        part.class == DETECTABLE_OBJECT_TYPE && part.text("m_strFilter") == Some(MARKER_FILTER)
    });
    let mut balls = spawned.entities.iter();
    balls
        .find_map(|entity| entity.detectable_radius_m)
        .filter(|_| marks)
}

/// The radius of the ball that the rigid body `part` takes hits on.
fn hit_radius(part: &SlicePart<'_>) -> Option<f32> {
    let config = field(part.element, "m_configuration")?;
    if field(config, "m_strFilter")?.as_string().ok()? != DAMAGEABLE_STRUCTURE_FILTER {
        return None;
    }
    let shape = field(config, "m_collisionShape")?.children.first()?;
    field(shape, "m_radius")?.as_f32().ok()
}

/// The names of the entities above entity `id`, the nearest first.
fn above(script: &SliceScript, id: u64) -> Vec<String> {
    let parent = |id: u64| script.entity(id).and_then(|entity| entity.parent);
    std::iter::successors(parent(id), |id| parent(*id))
        // A parent chain longer than the slice is a loop.
        .take(script.entities.len())
        .filter_map(|id| Some(script.entity(id)?.name.clone()))
        .collect()
}

/// What the players' hits on `slice`, read as `script`, trigger and meet; `ball` places a ball.
fn hits(
    slice: &EventSlice<'_>,
    script: &SliceScript,
    ball: &dyn Fn(u64, f32) -> Option<ObjectArea>,
) -> Option<ObjectHits> {
    let parts = || {
        let entities = slice.entities.iter();
        entities.flat_map(|(id, entity)| entity.parts.iter().map(move |part| (*id, entity, part)))
    };
    let (receiver, trigger) = parts().find_map(|(.., part)| {
        let mut told = events(part, "m_onDamageEvents").into_iter();
        let told = told.find(|event| event.kind == TRIGGER)?;
        Some((part, script.entity(told.entity)?.name.clone()))
    })?;
    Some(ObjectHits {
        trigger,
        cooldown_s: receiver
            .float("m_onDamageEventsCooldownSeconds")
            .unwrap_or_default(),
        balls: parts()
            .filter(|(.., part)| part.class == GAME_RIGID_BODY_TYPE)
            .filter_map(|(id, entity, part)| {
                Some(HitBall {
                    ball: ball(id, hit_radius(part)?)?,
                    above: above(script, id),
                    off: !entity.active,
                })
            })
            .collect(),
    })
}

/// The entities of `slice` that a trigger switches on.
fn switches(slice: &EventSlice<'_>) -> Vec<ObjectSwitch> {
    let entities = slice.entities.values();
    let parts = entities.flat_map(|entity| entity.parts.iter().map(move |part| (entity, part)));
    parts
        .filter(|(_, part)| part.class == DELAYED_EVENT && part.flag("m_startDelayOnTrigger"))
        .filter_map(|(entity, part)| {
            let next = part.field("m_eventData").and_then(event)?;
            let target = slice.entities.get(&next.entity)?;
            (next.kind == ACTIVATE).then(|| ObjectSwitch {
                trigger: entity.name.clone(),
                entity: target.name.clone(),
                delay_s: part.float("m_timeDelaySeconds").unwrap_or_default(),
                off: !target.active,
            })
        })
        .collect()
}

/// The entity of `script` that runs a script of its own, and the script; `None` without one, or
/// with one of [`SIDE_SCRIPTS`].
fn own_script(script: &SliceScript) -> Option<(&ScriptEntity, &EntityScript)> {
    let owner = script.scripts().into_iter().next()?;
    let own = owner.script.as_ref()?;
    (!SIDE_SCRIPTS.contains(&own.name.as_str())).then_some((owner, own))
}

/// The spawners of `script` with the path and the script of the slice each spawns.
fn spawned_slices<'a>(
    source: &mut impl SliceSource,
    script: &'a SliceScript,
    missing: &mut Vec<String>,
) -> Result<Vec<Spawned<'a>>, DungeonScriptsBuildError> {
    let mut spawned = Vec::new();
    for entity in &script.entities {
        let spawner = entity.spawner.as_ref();
        let Some(slice) = spawner.and_then(|spawner| named(spawner.slice.as_ref())) else {
            continue;
        };
        let path = source.asset_path(&slice)?;
        let slice = read_script(source, &path, missing)?;
        spawned.extend(slice.map(|slice| (entity, path, slice)));
    }
    Ok(spawned)
}

/// The scripts that the objects spawned by the level slice `level` run themselves.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
pub(crate) fn object_script_names(
    source: &mut impl SliceSource,
    level: &SliceScript,
    missing: &mut Vec<String>,
) -> Result<Vec<String>, DungeonScriptsBuildError> {
    let spawned = spawned_slices(source, level, missing)?;
    let own = spawned.iter().filter_map(|(.., slice)| own_script(slice));
    Ok(own.map(|(_, script)| script.name.clone()).collect())
}

/// The encounters that an object spawns itself when it runs a script of its own; `script` is its
/// slice.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
pub(crate) fn object_encounters<'a>(
    source: &mut impl SliceSource,
    script: &'a SliceScript,
    missing: &mut Vec<String>,
) -> Result<Vec<Spawned<'a>>, DungeonScriptsBuildError> {
    if own_script(script).is_none() {
        return Ok(Vec::new());
    }
    let mut spawned = spawned_slices(source, script, missing)?;
    spawned.retain(|(_, _, slice)| slice.manager().is_some());
    Ok(spawned)
}

/// The script that the slice `root`, read as `script`, runs on an object that stands at `placed`;
/// `None` without one, or with one of [`SIDE_SCRIPTS`]. `layers` holds the layers of its
/// timelines' assets, and `source` gives the slices it spawns.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
pub(crate) fn object_script(
    source: &mut impl SliceSource,
    missing: &mut Vec<String>,
    (root, script): (&Element, &SliceScript),
    layers: &HashMap<String, Vec<TimelineLayer>>,
    placed: &Transform,
) -> Result<Option<ObjectScript>, DungeonScriptsBuildError> {
    let Some((owner, own)) = own_script(script) else {
        return Ok(None);
    };
    let slice = EventSlice::new(root, script, layers);
    let ball = |id: u64, radius_m: f32| {
        Some(ObjectArea {
            name: script.entity(id)?.name.clone(),
            centre: position_of(&placed.then(&script.placement_of(id))),
            radius_m,
        })
    };
    let mut made = ObjectScript {
        script: own.name.clone(),
        entity: owner.name.clone(),
        component: own.component.map(u64::from),
        switches: switches(&slice),
        hits: hits(&slice, script, &ball),
        ..ObjectScript::default()
    };
    let parts = slice.entities.get(&owner.id).into_iter();
    for data in parts
        .flat_map(|entity| &entity.parts)
        .filter_map(|part| part.field("m_scriptData"))
        .flat_map(|data| &data.children)
    {
        let numbers = SCRIPT_NUMBERS.iter();
        made.numbers.extend(
            numbers
                .filter(|number| number.script == own.name)
                .filter_map(|number| {
                    let held = data.child(lowercase_crc32(number.field))?;
                    Some((number.field.to_owned(), bits_of(held)?))
                }),
        );
    }
    for entity in &script.entities {
        if entity.detection_filter == MARKER_AREA_FILTER {
            let area = entity.detection_radius_m;
            made.areas
                .extend(area.and_then(|radius_m| ball(entity.id, radius_m)));
        }
    }
    for (entity, path, spawned) in spawned_slices(source, script, missing)? {
        if spawned.manager().is_some() {
            made.encounters.push(entity.name.clone());
            continue;
        }
        let radius_m = source
            .root(&path)?
            .and_then(|root| marker_ball(&root, &spawned));
        let Some(ball) = radius_m.and_then(|radius_m| ball(entity.id, radius_m)) else {
            continue;
        };
        let held = slice.entities.get(&entity.id).into_iter();
        let mut held = held.flat_map(|entity| &entity.parts);
        made.markers.push(ObjectMarker {
            ball,
            seconds: spawned.lifetime_s(),
            on_trigger: entity.spawner.as_ref().is_some_and(|own| own.on_trigger),
            alone: held.any(|part| part.flag("m_spawnOnlyOnce")),
        });
    }
    Ok(Some(made))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_world::level_script::{
        DESTROY_GDE_TYPE, DETECTION_VOLUME_TYPE, PREFAB_SPAWNER_TYPE, SLAYER_SCRIPT_TYPE,
        slice_script,
    };
    use nw_world::travel_slices::ENTITY;

    use super::*;
    use crate::slice_events::tests::triggers;
    use crate::slice_states::tests::{component, element};

    const OBJECT: &str = "slices/test/object.dynamicslice";
    const MARKER: &str = "slices/test/marker.dynamicslice";
    const SCRIPT: &str = "RaidCutlassKeys00Fountain";
    const ROOT: u64 = 1;
    const AREA: u64 = 2;
    const SPAWNER: u64 = 3;
    const LATER: u64 = 4;
    const LOOK: u64 = 5;
    const BALL: u64 = 6;
    const DESTROY: u64 = 7;
    const USES: u32 = 3;
    const MARKER_M: f32 = 2.0;
    const AREA_M: f32 = 1.0;
    const BALL_M: f32 = 0.5;
    const DELAY_S: f32 = 0.25;
    const LIFE_S: f32 = 3.0;
    const COOLDOWN_S: f32 = 1.5;
    const PLACE: [f32; 3] = [10.0, 20.0, 30.0];
    /// The turn, column by column, and the place of an entity that stands at its parent.
    const SAME_PLACE: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    /// The bytes of an asset reference before the length of its path.
    const ASSET_IDS: usize = 48;

    struct Slices(HashMap<String, Arc<Element>>);

    impl SliceSource for Slices {
        fn root(&mut self, path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
            Ok(self.0.get(path).cloned())
        }
    }

    fn leaf(name: &str, value: &[u8]) -> Element {
        element(name, value, Vec::new())
    }

    fn id(name: &str, id: u64) -> Element {
        element(name, &[], vec![leaf("id", &id.to_be_bytes())])
    }

    /// An entity under `parent`.
    fn entity(own: u64, name: &str, parent: u64, on: bool, mut parts: Vec<Element>) -> Element {
        if own != parent {
            let place = SAME_PLACE.map(f32::to_be_bytes).concat();
            let fields = vec![leaf("m_localTM", &place), id("m_parentId", parent)];
            parts.push(component([1; 16], 0, fields));
        }
        Element {
            type_id: ENTITY,
            ..element(
                "element",
                &[],
                vec![
                    id("Id", own),
                    leaf("Name", name.as_bytes()),
                    leaf("IsRuntimeActive", &[u8::from(on)]),
                    element("Components", &[], parts),
                ],
            )
        }
    }

    fn slice(entities: Vec<Element>) -> Element {
        let entities = element("Entities", &[], entities);
        let own = element("element", &[], vec![entities]);
        element("", &[], vec![element("Components", &[], vec![own])])
    }

    /// A component of class `class` with a ball of `radius_m` and the filter `filter`.
    fn round(class: [u8; 16], filter: &str, radius_m: f32) -> Element {
        let radius = leaf("m_radius", &radius_m.to_be_bytes());
        let shape = element("m_shape", &[], vec![element("element", &[], vec![radius])]);
        component(
            class,
            0,
            vec![shape, leaf("m_strFilter", filter.as_bytes())],
        )
    }

    /// A delayed event that starts by `start` and sends `kind` to `to` after `delay_s`.
    fn later(start: &str, delay_s: f32, (to, kind): (u64, u32)) -> Element {
        let mut sent = triggers("m_eventData", to);
        sent.children.push(leaf("m_type", &kind.to_be_bytes()));
        let delay = leaf("m_timeDelaySeconds", &delay_s.to_be_bytes());
        component(DELAYED_EVENT, 1, vec![delay, leaf(start, &[1]), sent])
    }

    /// A spawner that puts one copy of the slice `path` at a time when it gets a trigger.
    fn spawner(path: &str) -> Element {
        let mut asset = vec![1; ASSET_IDS];
        asset.extend(u64::try_from(path.len()).expect("a length").to_be_bytes());
        asset.extend(path.as_bytes());
        let fields = vec![
            leaf("m_sliceAsset", &asset),
            leaf("m_spawnOnTrigger", &[1]),
            leaf("m_spawnOnlyOnce", &[1]),
        ];
        component(PREFAB_SPAWNER_TYPE, 0, fields)
    }

    fn source() -> Slices {
        let numbers = vec![
            leaf("numUses", &USES.to_be_bytes()),
            leaf("isLockable", &[1]),
            leaf("other", &[1]),
        ];
        let script = component(
            SLAYER_SCRIPT_TYPE,
            0,
            vec![element(
                "m_scriptDataContainer",
                &[],
                vec![
                    leaf("m_scriptName", SCRIPT.as_bytes()),
                    element("m_scriptData", &[], vec![element("element", &[], numbers)]),
                ],
            )],
        );
        let mut hit = triggers("element", SPAWNER);
        hit.children.push(leaf("m_type", &TRIGGER.to_be_bytes()));
        let receiver = component(
            [2; 16],
            0,
            vec![
                element("m_onDamageEvents", &[], vec![hit]),
                leaf("m_onDamageEventsCooldownSeconds", &COOLDOWN_S.to_be_bytes()),
            ],
        );
        let wait = later("m_startDelayOnTrigger", DELAY_S, (LATER, ACTIVATE));
        let radius = leaf("m_radius", &BALL_M.to_be_bytes());
        let shapes = vec![element("element", &[], vec![radius])];
        let config = vec![
            leaf("m_strFilter", DAMAGEABLE_STRUCTURE_FILTER.as_bytes()),
            element("m_collisionShape", &[], shapes),
        ];
        let config = element("m_configuration", &[], config);
        let body = component(GAME_RIGID_BODY_TYPE, 0, vec![config]);
        let area = round(DETECTION_VOLUME_TYPE, MARKER_AREA_FILTER, AREA_M);
        let object = slice(vec![
            entity(ROOT, "Object", ROOT, true, vec![script, receiver, wait]),
            entity(AREA, "Area", ROOT, true, vec![area]),
            entity(SPAWNER, "OnHit", ROOT, true, vec![spawner(MARKER)]),
            entity(LATER, "Later", ROOT, false, Vec::new()),
            entity(LOOK, "Active", ROOT, false, Vec::new()),
            entity(BALL, "Ball", LOOK, false, vec![body]),
        ]);
        let seen = round(DETECTABLE_OBJECT_TYPE, MARKER_FILTER, MARKER_M);
        let ends = later("m_startDelayOnInit", LIFE_S, (DESTROY, TRIGGER));
        let destroy = component(DESTROY_GDE_TYPE, 0, Vec::new());
        let marker = slice(vec![
            entity(ROOT, "Marker", ROOT, true, vec![seen, ends]),
            entity(DESTROY, "Destroy", ROOT, true, vec![destroy]),
        ]);
        Slices(HashMap::from([
            (OBJECT.to_owned(), Arc::new(object)),
            (MARKER.to_owned(), Arc::new(marker)),
        ]))
    }

    #[test]
    fn an_object_script_has_its_numbers_markers_switches_and_hits() {
        let mut source = source();
        let root = source.root(OBJECT).expect("a slice").expect("the object");
        let script = slice_script(&root).expect("a script");
        let placed = Transform::placed(PLACE, [0.0, 0.0, 0.0, 1.0], 1.0);
        let made = object_script(
            &mut source,
            &mut Vec::new(),
            (&root, &script),
            &HashMap::new(),
            &placed,
        );
        let made = made.expect("the slices").expect("a script");
        let ball = |name: &str, radius_m| ObjectArea {
            name: name.to_owned(),
            centre: PLACE,
            radius_m,
        };
        let wanted = ObjectScript {
            script: SCRIPT.to_owned(),
            entity: "Object".to_owned(),
            component: None,
            numbers: [("numUses".to_owned(), USES), ("isLockable".to_owned(), 1)].into(),
            areas: vec![ball("Area", AREA_M)],
            markers: vec![ObjectMarker {
                ball: ball("OnHit", MARKER_M),
                seconds: Some(LIFE_S),
                on_trigger: true,
                alone: true,
            }],
            encounters: Vec::new(),
            switches: vec![ObjectSwitch {
                trigger: "Object".to_owned(),
                entity: "Later".to_owned(),
                delay_s: DELAY_S,
                off: true,
            }],
            hits: Some(ObjectHits {
                trigger: "OnHit".to_owned(),
                cooldown_s: COOLDOWN_S,
                balls: vec![HitBall {
                    ball: ball("Ball", BALL_M),
                    above: vec!["Active".to_owned(), "Object".to_owned()],
                    off: true,
                }],
            }),
        };
        assert_eq!(made, wanted);
    }

    #[test]
    fn a_level_names_the_scripts_of_the_objects_it_spawns() {
        let mut source = source();
        let level = slice(vec![
            entity(ROOT, "Level", ROOT, true, Vec::new()),
            entity(SPAWNER, "Door", ROOT, true, vec![spawner(OBJECT)]),
        ]);
        let level = slice_script(&level).expect("a script");
        let names = object_script_names(&mut source, &level, &mut Vec::new());
        assert_eq!(names.expect("the slices"), [SCRIPT]);
    }
}
