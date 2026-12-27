// SPDX-License-Identifier: AGPL-3.0-or-later
//! The launchers: things with a tree that shoot at a place (`SpawnProjectile`). Their slice has a
//! `ProjectileSpawnerComponent`, which names the shot; the shot's slice names what comes where it
//! lands, and that slice what hurts there and for how long.
//!
//! Observed (414 retail shots of four launchers): a shot leaves from the place of the spawner's
//! entity in the slice (the invasion cannons' 7.25 m ahead and 8.85 m up), raised by
//! `m_defaultFireAngleDeg`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nw_ai::data::{
    DelayedEvent, Launcher, LauncherField, LauncherHit, LauncherImpact, LauncherShot, OwnLauncher,
    OwnLink, RangedAttack, RangedAttackStream,
};
use nw_ai::decode::TreeDecoder;
use nw_ai::value::NameId;
use nw_content::Tables;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::effect_areas::slice_areas;
use nw_world::level_script::{
    AREA_SPAWNER_TYPE, AssetRef, LevelScriptError, NETWORK_POSITION_TYPE, POINT_SPAWNER_TYPE,
    PREFAB_SPAWNER_TYPE, SPARES_DOWNED, ScriptEntity, SliceScript, Spawner, asset, slice_script,
};
use nw_world::prefab_slices::{ALC, DELAYED_EVENT, PROJECTILE_SPAWNER};
use nw_world::slice_components::{SlicePart, replicated_components, slice_parts};
use nw_world::slice_triggers::TriggerEvent;
use nw_world::stations::OWNERSHIP;

use super::{
    AiDataReport, BODY_FILTER, components_of, nw_tags, projectile_component, read_entries,
    slice_assets,
};
use crate::collision::{CollisionFilters, SliceEntities};
use crate::error::ToolError;
use crate::player_attacks::{ammo_slice, slice_flight};
use crate::slice_states::{ComponentClass, LINKED, TRANSFORM_LINK, TRANSFORM_LINK_CHILD};
use crate::source::GameSource;
use crate::war_forts::{DAMAGE_VOLUME, EXPLOSION, SPHERE_SHAPE, Slice, damage_of, index_of};

/// The launchers that the content spawns.
pub(super) const LAUNCHER_SLICES: [&str; 4] = [
    "slices/characters/cannon_minion_isabella_dynastyshipyard.dynamicslice",
    "slices/dungeon/yonascave/io_switch_yonascave_core.dynamicslice",
    "slices/structures/siege/invasion/invasion_cowlauncher.dynamicslice",
    "slices/structures/siege/invasion/invasion_firecannon.dynamicslice",
];
/// The angle of a spawner that stores none: the core of Yonas shoots level.
const LEVEL_DEG: f32 = 0.0;
/// How long an egg stands after it hatched. Observed: half of the 118 retail eggs of the cow
/// launcher went within 5.9 s of the landing, and they hatch after 4.
const HATCHED_LASTS_S: f32 = 1.9;

/// What a creature's own slice brings as the creature comes.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OwnSpawn {
    /// The slice it spawns.
    slice: AssetRef,
    /// One of its places in the creature's slice, metres.
    at: [f32; 3],
    yaw_rad: f32,
    /// as [`OwnLauncher::scale`]
    scale: Option<f32>,
    /// the joint that it hangs on
    pub(super) hook: Option<Hook>,
}

/// what the slice of a creature brings by itself
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct OwnSpawns {
    /// what comes with the creature
    pub(super) at_load: Vec<OwnSpawn>,
    /// the slices of the spawners that are off as it comes: a trigger, a timeline or a delay of its
    /// slice turns them on ([`nw_content::slice_signals`])
    pub(super) later: BTreeSet<String>,
    /// one that comes with the creature names an alias, which is not read here
    pub(super) names_alias: bool,
}

/// A joint of a creature with a slice on it (`TransformLinkComponent`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Hook {
    /// its place among the joints
    pub(super) index: u32,
    /// the attachment of the character definition
    pub(super) attachment: String,
}

/// What the slice `root` of a creature brings as it comes: what its area spawners
/// (`m_spawnOnEnable`) and its prefab spawners (`m_spawnOnInitialize`) spawn at each of their
/// places, and what its transform link hangs on its joints (`m_spawnChildrenOnInitialize`).
///
/// Observed (retail): the fire naga has a vent and its target with her from her card on (581, 655,
/// 917, 956 and 997), and three eyes come 34 to 82 ms after each arm of the leviathan (404, 367,
/// 744, 953 and 1028).
///
/// # Errors
///
/// Returns [`LevelScriptError`] when a slice with one of these does not read.
pub(super) fn own_spawns(root: &Element) -> Result<OwnSpawns, LevelScriptError> {
    let makers = [AREA_SPAWNER_TYPE, PREFAB_SPAWNER_TYPE, TRANSFORM_LINK];
    if makers
        .iter()
        .all(|class| components_of(root, class).is_empty())
    {
        return Ok(OwnSpawns::default());
    }
    let script = slice_script(root)?;
    let mut own = OwnSpawns::default();
    for part in &slice_parts(root) {
        let on = on_at_load(&script, part.entity_id);
        own.names_alias |= on
            && coming(&script, part)
                .is_some_and(|(_, spawner)| spawner.slice.is_none() && spawner.alias.is_some());
        let spawns = match part.class {
            AREA_SPAWNER_TYPE | PREFAB_SPAWNER_TYPE => spawned(&script, part).unwrap_or_default(),
            TRANSFORM_LINK if part.flag("m_spawnChildrenOnInitialize") => hanging(part),
            _ => Vec::new(),
        };
        if on {
            own.at_load.extend(spawns);
        } else {
            let paths = spawns.into_iter().map(|spawn| spawn.slice.path);
            own.later.extend(paths);
        }
    }
    Ok(own)
}

/// whether the entity `id` of `script`, and each one above it, is on as the slice comes
fn on_at_load(script: &SliceScript, id: u64) -> bool {
    let mut next = Some(id);
    // a parent chain longer than the slice is a loop
    for _ in 0..script.entities.len() {
        let Some(entity) = next.and_then(|id| script.entity(id)) else {
            return true;
        };
        if entity.inactive_at_load {
            return false;
        }
        next = entity.parent;
    }
    true
}

/// the spawner `part` of `script` with its entity; `None` when it is none or waits for a trigger
fn coming<'a>(
    script: &'a SliceScript,
    part: &SlicePart<'_>,
) -> Option<(&'a ScriptEntity, &'a Spawner)> {
    let entity = script.entity(part.entity_id)?;
    let spawner = entity
        .spawner
        .as_ref()
        .filter(|_| !entity.waits_for_trigger())?;
    let comes = match (part.class, entity.rules) {
        (AREA_SPAWNER_TYPE, rules) => rules.is_some_and(|rules| rules.spawn_on_enable),
        (PREFAB_SPAWNER_TYPE, _) => spawner.on_initialize,
        _ => false,
    };
    comes.then_some((entity, spawner))
}

/// what the spawner `part` of `script` brings as it comes on; `None` when it waits
fn spawned(script: &SliceScript, part: &SlicePart<'_>) -> Option<Vec<OwnSpawn>> {
    let (entity, spawner) = coming(script, part)?;
    let is_area = part.class == AREA_SPAWNER_TYPE;
    let slice = spawner.slice.as_ref()?;
    let takes_scale = part.flag("m_spawnsInheritParentScale");
    let here = [entity.id];
    let places = match spawner.locations.as_slice() {
        [] if !is_area => &here,
        places => places,
    };
    let spawn = |place: &u64| {
        let place = script.placement_of(*place);
        let [scale, ..] = metres(place.scale());
        OwnSpawn {
            slice: slice.clone(),
            at: metres(place.translation),
            yaw_rad: place.facing_rad(),
            scale: takes_scale.then_some(scale),
            hook: None,
        }
    };
    Some(places.iter().map(spawn).collect())
}

/// what the transform link `part` hangs on the joints
fn hanging(part: &SlicePart<'_>) -> Vec<OwnSpawn> {
    let joints = part.field(LINKED).into_iter();
    joints
        .flat_map(|list| &list.children)
        .zip(0..)
        .filter_map(|(joint, index)| {
            let field = |name: &str| joint.child(lowercase_crc32(name));
            Some(OwnSpawn {
                slice: asset(field("m_sliceAsset")).ok()??,
                at: [0.0; 3],
                yaw_rad: 0.0,
                scale: None,
                hook: Some(Hook {
                    index,
                    attachment: field("m_childAttachmentName")?.as_string().ok()?.to_owned(),
                }),
            })
        })
        .collect()
}

#[allow(clippy::cast_possible_truncation, reason = "a place in a slice")]
pub(crate) fn metres(place: [f64; 3]) -> [f32; 3] {
    place.map(|along| along as f32)
}

/// what a slice that a creature brings is
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwnSlice {
    is_creature: bool,
    /// as [`OwnLink::stays_on_body`]
    stays_on_body: bool,
}

/// The slices of `spawns` that are things with a networked tag, or creatures that hang on a joint,
/// by path. a creature that stands by itself and the point spawner of one are none
/// (`ancientguardian_mage_named_09fl06` brings three panthers). One that does not read is listed in
/// the report.
pub(super) fn own_slices<'a>(
    source: &GameSource,
    spawns: impl Iterator<Item = &'a OwnSpawn>,
    report: &mut AiDataReport,
) -> Result<BTreeMap<String, OwnSlice>, ToolError> {
    let paths = spawns.map(|spawn| spawn.slice.path.clone()).collect();
    Ok(slices(source, paths, report)?
        .into_iter()
        .filter_map(|(path, slice)| Some((path, own_slice(&slice.root)?)))
        .collect())
}

fn own_slice(root: &Element) -> Option<OwnSlice> {
    let has = |class: ComponentClass| !components_of(root, &class).is_empty();
    let hangs = slice_parts(root)
        .into_iter()
        .find(|part| part.class == TRANSFORM_LINK_CHILD);
    let is_creature = has(ALC);
    let is_own = if is_creature {
        hangs.is_some()
    } else {
        !has(POINT_SPAWNER_TYPE) && !nw_tags(root).is_empty()
    };
    is_own.then(|| OwnSlice {
        is_creature,
        stays_on_body: hangs.is_some_and(|part| !part.flag("m_destroySelfWithParentDeath")),
    })
}

/// Those of `spawns` that are one of `launchers` or one of the slices `things`, each with the place
/// of its joint.
///
/// Observed: Isabella's slice has one area spawner that comes on with her, with three places and
/// the cannon of the dynasty shipyard, and retail (recordings 857, 957, 964) showed three cannons
/// from the start of her fight.
pub(super) fn own_launchers(
    spawns: &[(OwnSpawn, Option<[f32; 3]>)],
    launchers: &[SliceLauncher],
    things: &BTreeMap<String, OwnSlice>,
    decoder: &mut TreeDecoder,
) -> Vec<OwnLauncher> {
    spawns
        .iter()
        .filter_map(|(spawn, joint)| {
            let launcher = launchers.iter().find(|one| one.asset == spawn.slice.guid);
            let own = things.get(&spawn.slice.path);
            let is_creature = own.is_some_and(|own| own.is_creature);
            if launcher.is_none() && (own.is_none() || is_creature && joint.is_none()) {
                return None;
            }
            let link = spawn.hook.as_ref().zip(*joint);
            Some(OwnLauncher {
                slice: decoder.intern(launcher.map_or(&spawn.slice.path, |one| &one.path)),
                at: spawn.at,
                yaw_rad: spawn.yaw_rad,
                scale: spawn.scale,
                link: link.map(|(hook, body)| OwnLink {
                    index: hook.index,
                    body,
                    stays_on_body: own.is_some_and(|own| own.stays_on_body),
                }),
                creature: is_creature.then_some(spawn.slice.guid),
            })
        })
        .collect()
}

/// The status effect areas of the impact slice `slice`, which stands for `lasts_s`.
fn fields(slice: &Slice, lasts_s: f32, decoder: &mut TreeDecoder) -> Option<Vec<LauncherField>> {
    let parts = slice.parts();
    slice_areas(&slice.root)
        .ok()?
        .into_iter()
        .map(|area| {
            let radius_m = parts
                .iter()
                .filter(|part| part.entity_id == area.detection_entity)
                .find_map(|part| part.float("m_radius"))?;
            let (from_s, until_s) = slice.time_on(area.detection_entity)?;
            Some(LauncherField {
                effects: area
                    .effects
                    .iter()
                    .map(|effect| decoder.intern(effect))
                    .collect(),
                radius_m,
                remove_on_exit: area.rules.remove_on_exit,
                initial_delay_ms: area.rules.initial_delay_ms,
                reapply_ms: area.rules.reapply_ms,
                from_s,
                until_s: until_s.unwrap_or(lasts_s),
            })
        })
        .collect()
}

/// A launcher with its slice.
pub(super) struct SliceLauncher {
    /// The slice (lower-case pak path).
    pub(super) path: String,
    pub(super) asset: [u8; 16],
    pub(super) launcher: Launcher,
}

/// What names a launcher's shot: the tables, and the attacks of the ranged attack database.
pub(super) struct ShotNames<'a> {
    pub(super) tables: &'a Tables,
    pub(super) attacks: &'a [RangedAttack],
    pub(super) streams: &'a [RangedAttackStream],
}

impl ShotNames<'_> {
    /// The place of row `row` in the damage table `table`.
    fn row_index(&self, table: &str, row: &str) -> Option<u16> {
        let index = self
            .tables
            .damage_data
            .iter()
            .find(|known| known.unique_id.eq_ignore_ascii_case(table))?
            .rows
            .iter()
            .position(|known| known.damage_id.eq_ignore_ascii_case(row))?;
        u16::try_from(index).ok()
    }

    /// The index and the radius of the ranged attack that `spawner` fires.
    fn attack(&self, decoder: &TreeDecoder, spawner: &SlicePart) -> Option<(u64, f32)> {
        let profile = spawner.text("m_rangedAttackProfile")?;
        let attack = spawner.text("m_rangedAttackName")?;
        let is = |known: (NameId, NameId)| {
            decoder.name(known.0) == profile && decoder.name(known.1) == attack
        };
        let stream = self
            .streams
            .iter()
            .find(|one| is((one.profile, one.attack)))?;
        let shape = self
            .attacks
            .iter()
            .find(|one| is((one.profile, one.attack)))?;
        Some((stream.index, shape.radius_m))
    }
}

/// The spawner of the launcher slice `slice`.
pub(crate) fn spawner(slice: &Slice) -> Option<SlicePart<'_>> {
    slice
        .parts()
        .into_iter()
        .find(|part| part.class == PROJECTILE_SPAWNER)
}

/// The slices `paths` of the paks; one that does not read is listed in the report.
fn slices(
    source: &GameSource,
    paths: HashSet<String>,
    report: &mut AiDataReport,
) -> Result<HashMap<String, Slice>, ToolError> {
    let mut bytes = read_entries(source, &paths)?;
    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let read = bytes
                .remove(&path)
                .ok_or_else(|| "not in the paks".to_owned())
                .and_then(|bytes| Slice::read(&path, bytes).map_err(|error| error.to_string()));
            match read {
                Ok(slice) => Some((path, slice)),
                Err(reason) => {
                    report.skipped.insert(path, reason);
                    None
                }
            }
        })
        .collect())
}

/// When the slice `script` switches on its spawner, seconds after it came: the egg of the cow
/// launcher hatches.
pub(crate) fn hatch_s(script: &SliceScript) -> Option<f32> {
    script
        .own_events()
        .into_iter()
        .find(|(_, target, event)| {
            *event == TriggerEvent::Activate
                && script
                    .entity(*target)
                    .is_some_and(|entity| entity.spawner.is_some())
        })
        .map(|(after_s, ..)| after_s)
}

/// What `part` of the impact slice `slice` does, which stands for `lasts_s`; `None` when it hurts
/// nobody.
fn hit(
    slice: &Slice,
    part: &SlicePart,
    lasts_s: f32,
    filters: &CollisionFilters,
    decoder: &mut TreeDecoder,
) -> Option<LauncherHit> {
    let parts = slice.parts();
    let mut beside = parts
        .iter()
        .filter(|other| other.entity_id == part.entity_id);
    let (radius_m, every_s) = match part.class {
        EXPLOSION => (part.float("m_radius")?, None),
        DAMAGE_VOLUME => {
            let sphere = beside.clone().find(|other| other.class == SPHERE_SHAPE)?;
            (sphere.float("radius")?, Some(part.float("m_damageRate")?))
        }
        _ => return None,
    };
    let (table, row) = damage_of(part).filter(|(_, row)| !row.is_empty())?;
    let (from_s, until_s) = slice.time_on(part.entity_id)?;
    let filter = beside.find_map(|other| other.text(BODY_FILTER))?;
    Some(LauncherHit {
        table: decoder.intern(table),
        row: decoder.intern(row),
        base_damage: if part.flag("m_inheritVitalsBaseDamage") {
            None
        } else {
            Some(part.number("m_baseDamage")?)
        },
        radius_m,
        every_s,
        from_s,
        until_s: until_s.unwrap_or(lasts_s),
        structures: filters.meets_structures(filter),
        spares_downed: part.flag(SPARES_DOWNED),
    })
}

/// The impact slice `slice` of asset `asset`; `None` when it stays for ever.
fn impact(
    slice: &Slice,
    asset: [u8; 16],
    filters: &CollisionFilters,
    decoder: &mut TreeDecoder,
) -> Option<LauncherImpact> {
    let components = replicated_components(&slice.root);
    let script = &slice.script;
    let lasts_s = script
        .removal_s()
        .or_else(|| Some(hatch_s(script)? + HATCHED_LASTS_S))?;
    Some(LauncherImpact {
        asset,
        ownership_component: index_of(&components, OWNERSHIP),
        position_component: index_of(&components, NETWORK_POSITION_TYPE),
        delayed_events: components
            .iter()
            .filter(|component| component.class == DELAYED_EVENT)
            .filter_map(|component| {
                let starts = component.flag("m_startDelayOnInit");
                Some(DelayedEvent {
                    component: u64::from(component.index),
                    delay_s: if starts {
                        component.float("m_timeDelaySeconds")?
                    } else {
                        0.0
                    },
                })
            })
            .collect(),
        lasts_s,
        hits: slice
            .parts()
            .iter()
            .filter_map(|part| hit(slice, part, lasts_s, filters, decoder))
            .collect(),
        fields: fields(slice, lasts_s, decoder)?,
    })
}

/// The launcher slice `slice` with its shot `shot`.
fn launcher(slice: &Slice, shot: LauncherShot) -> Option<Launcher> {
    let spawner = spawner(slice)?;
    let place = SliceEntities::of(slice.root.clone()).place_of(spawner.entity_id)?;
    Some(Launcher {
        child: slice.main_entity().ok()? ^ spawner.entity_id,
        component: spawner.component_id()?,
        muzzle: place.map(|row| row[3]),
        angle_deg: spawner.float("m_defaultFireAngleDeg").unwrap_or(LEVEL_DEG),
        gravity_mps2: spawner.float("m_projectileGravity")?,
        accuracy_m: spawner.float("m_accuracyRadius")?,
        target_offset: spawner.field("m_targetOffset")?.as_vec3().ok()?,
        shot,
    })
}

/// The launchers of [`LAUNCHER_SLICES`]; one that does not read is listed in the report.
pub(super) fn launchers(
    source: &GameSource,
    names: &ShotNames<'_>,
    filters: &CollisionFilters,
    decoder: &mut TreeDecoder,
    report: &mut AiDataReport,
) -> Result<Vec<SliceLauncher>, ToolError> {
    let launchers = slices(source, LAUNCHER_SLICES.map(str::to_owned).into(), report)?;
    let shot_paths: HashMap<&str, String> = launchers
        .iter()
        .filter_map(|(path, slice)| {
            let ammo = spawner(slice)?.text("m_ammoId")?;
            Some((path.as_str(), ammo_slice(names.tables, ammo)?))
        })
        .collect();
    let shots = slices(source, shot_paths.values().cloned().collect(), report)?;
    let impacts: HashMap<&String, _> = shots
        .iter()
        .filter_map(|(path, slice)| Some((path, projectile_component(&slice.root)?.2?)))
        .collect();
    let areas = slices(
        source,
        impacts.values().map(|area| area.path.clone()).collect(),
        report,
    )?;
    let paths: BTreeSet<String> = launchers.keys().chain(shots.keys()).cloned().collect();
    let assets = slice_assets(source, &paths, report)?;
    let mut found = Vec::new();
    for path in LAUNCHER_SLICES {
        let mut read = || {
            let slice = launchers.get(path)?;
            let spawner = spawner(slice)?;
            let (table, row) = damage_of(&spawner)?;
            let shot_path = shot_paths.get(path)?;
            let shot = shots.get(shot_path)?;
            let flight = slice_flight(&shot.root)?;
            let (component, stuck_s, _) = projectile_component(&shot.root)?;
            let impact = impacts
                .get(shot_path)
                .and_then(|area| impact(areas.get(&area.path)?, area.guid, filters, decoder));
            let (ranged_attack, radius_m) = names.attack(decoder, &spawner)?;
            let shot = LauncherShot {
                asset: *assets.get(shot_path)?,
                component,
                ownership_component: index_of(&replicated_components(&shot.root), OWNERSHIP),
                fall_mps2: flight.gravity_mps2,
                flying_s: flight.lifetime_s,
                stuck_s,
                ranged_attack,
                radius_m,
                table: decoder.intern(table),
                row: decoder.intern(row),
                row_index: names.row_index(table, row)?,
                spares_downed: spawner.flag(SPARES_DOWNED),
                impact,
            };
            Some(SliceLauncher {
                path: path.to_owned(),
                asset: *assets.get(path)?,
                launcher: launcher(slice, shot)?,
            })
        };
        match read() {
            Some(launcher) => found.push(launcher),
            None => {
                report
                    .skipped
                    .insert(format!("{path}: launcher"), "does not read".to_owned());
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use nw_world::slice_data::GUID_LEN;

    use super::super::{NW_TAG_COMPONENT_TYPE, NW_TAGS};
    use super::*;
    use crate::slice_states::tests::{component, element, slice_of};

    const ROOT: u64 = 1;
    const SPAWNER: u64 = 2;
    const VENT: &str = "slices/vent.dynamicslice";
    const VENT_ASSET: [u8; GUID_LEN] = [7; GUID_LEN];
    /// where the length of the path of an asset stands
    const PATH_LENGTH_AT: usize = 48;
    /// the size of the target of the fire naga in her slice
    const TARGET_SCALE: f32 = 0.667;

    fn asset_field(name: &str) -> Element {
        let mut value = VENT_ASSET.to_vec();
        value.resize(PATH_LENGTH_AT, 0);
        value.extend((VENT.len() as u64).to_be_bytes());
        value.extend(VENT.as_bytes());
        element(name, &value, Vec::new())
    }

    fn flag(name: &str, on: bool) -> Element {
        element(name, &[u8::from(on)], Vec::new())
    }

    /// the place `at` under `parent`, `scale` as large
    fn stands(parent: u64, at: [f32; 3], scale: f32) -> Element {
        let columns = [[scale, 0.0, 0.0], [0.0, scale, 0.0], [0.0, 0.0, scale], at];
        let floats = columns.iter().flatten().copied();
        let place: Vec<u8> = floats.flat_map(f32::to_be_bytes).collect();
        let parent = element("Id", &parent.to_be_bytes(), Vec::new());
        component(
            [9; GUID_LEN],
            0,
            vec![
                element("m_localTM", &place, Vec::new()),
                element("m_parentId", &[], vec![parent]),
            ],
        )
    }

    fn prefab_spawner(on_initialize: bool) -> Element {
        component(
            PREFAB_SPAWNER_TYPE,
            0,
            vec![
                asset_field("m_sliceAsset"),
                flag("m_spawnOnInitialize", on_initialize),
                flag("m_spawnOnTrigger", !on_initialize),
                flag("m_spawnsInheritParentScale", true),
            ],
        )
    }

    /// the slice of a creature with `spawner` in an entity of its own; that and the one above it
    /// are on or off
    fn creature(root_on: bool, on: bool, spawner: Element) -> OwnSpawns {
        const AT: [f32; 3] = [-2.36, 2.36, -1.7];
        own_spawns(&slice_of(vec![
            (ROOT, root_on, vec![component([8; GUID_LEN], 0, Vec::new())]),
            (SPAWNER, on, vec![stands(ROOT, AT, TARGET_SCALE), spawner]),
        ]))
        .expect("a slice")
    }

    /// the fire naga (581, 655, 917): the target of her vent has 0.83 of its size, 0.667 of her 1.25
    #[test]
    fn a_spawner_that_starts_with_the_creature_brings_its_thing_in_the_size_of_its_place() {
        let spawns = creature(true, true, prefab_spawner(true)).at_load;
        let [vent] = spawns.as_slice() else {
            panic!("one thing: {spawns:?}");
        };
        assert_eq!(
            (vent.slice.path.as_str(), vent.slice.guid),
            (VENT, VENT_ASSET)
        );
        assert!((vent.at[0] + 2.36).abs() < 1e-3 && (vent.at[2] + 1.7).abs() < 1e-3);
        let scale = vent.scale.expect("a size of its place");
        assert!((scale - TARGET_SCALE).abs() < 1e-3, "{scale}");
        assert_eq!(vent.hook, None);
    }

    #[test]
    fn a_spawner_that_waits_or_is_off_brings_nothing_with_the_creature() {
        let later = |root_on, on, comes_on| {
            let own = creature(root_on, on, prefab_spawner(comes_on));
            assert_eq!(own.at_load, []);
            own.later.into_iter().collect::<Vec<_>>()
        };
        assert_eq!(later(true, true, false), [""; 0]);
        assert_eq!(later(true, false, true), [""; 0], "nothing turns it on");
        assert_eq!(later(false, true, true), [VENT]);
    }

    /// no creature of build 25810808 has one: a new one must not get lost without a word
    #[test]
    fn a_spawner_of_an_alias_that_comes_with_the_creature_is_told() {
        let spawner = |field: &str| {
            component(
                PREFAB_SPAWNER_TYPE,
                0,
                vec![asset_field(field), flag("m_spawnOnInitialize", true)],
            )
        };
        assert!(creature(true, true, spawner("m_aliasAsset")).names_alias);
        assert!(!creature(true, false, spawner("m_aliasAsset")).names_alias);
        assert!(!creature(true, true, spawner("m_sliceAsset")).names_alias);
    }

    /// the arms of the leviathan (404): the slices of the joints in their order
    #[test]
    fn a_transform_link_hangs_its_slices_on_the_joints() {
        const EYES: [&str; 2] = ["Eyeball_1", "Eyeball_2"];
        let joints = EYES.map(|name| {
            let attachment = element("m_childAttachmentName", name.as_bytes(), Vec::new());
            element(
                "element",
                &[],
                vec![asset_field("m_sliceAsset"), attachment],
            )
        });
        let link = |on: bool| {
            let fields = vec![
                element(LINKED, &[], joints.to_vec()),
                flag("m_spawnChildrenOnInitialize", on),
            ];
            own_spawns(&slice_of(vec![(
                ROOT,
                true,
                vec![component(TRANSFORM_LINK, 22, fields)],
            )]))
            .expect("a slice")
            .at_load
        };
        let hooks: Vec<_> = link(true).into_iter().map(|spawn| spawn.hook).collect();
        let hook = |(attachment, index): (&str, u32)| {
            Some(Hook {
                index,
                attachment: attachment.to_owned(),
            })
        };
        let expected: Vec<_> = EYES.into_iter().zip(0..).map(hook).collect();
        assert_eq!(hooks, expected);
        assert!(link(false).is_empty());
    }

    /// a slice with a tag and with the component `class` when there is one; `dies_with_owner` of one
    /// that hangs on a joint
    fn tagged(class: Option<[u8; GUID_LEN]>, dies_with_owner: Option<bool>) -> Element {
        let tag = element("element", b"FireNaga_Target", Vec::new());
        let tags = element(NW_TAGS, &[], vec![tag]);
        let own = class.map(|class| component(class, 0, Vec::new()));
        let hangs = dies_with_owner.map(|dies| {
            let field = flag("m_destroySelfWithParentDeath", dies);
            component(TRANSFORM_LINK_CHILD, 0, vec![field])
        });
        let parts = [component(NW_TAG_COMPONENT_TYPE, 0, vec![tags])];
        slice_of(vec![(
            ROOT,
            true,
            parts.into_iter().chain(own).chain(hangs).collect(),
        )])
    }

    #[test]
    fn a_creature_that_stands_and_a_spawner_of_one_are_no_own_things() {
        let thing = own_slice(&tagged(None, None)).expect("a thing");
        assert!(!thing.is_creature && !thing.stays_on_body);
        assert_eq!(own_slice(&tagged(Some(ALC), None)), None);
        assert_eq!(own_slice(&tagged(Some(POINT_SPAWNER_TYPE), None)), None);
    }

    /// the focus of the mammoth goes as he dies (937, 971), the flower of the broodmother stays on
    /// her body (981, 999, 1018), and so do the eyes of the leviathan (404, 1028)
    #[test]
    fn a_creature_on_a_joint_comes_with_its_owner() {
        const PLACE: [f32; 3] = [0.0, 0.34, 7.24];
        let own = |class, dies| own_slice(&tagged(class, Some(dies))).expect("it hangs");
        let (focus, flower) = (own(Some(ALC), true), own(Some(ALC), false));
        assert!(focus.is_creature && !focus.stays_on_body);
        assert!(flower.is_creature && flower.stays_on_body);
        let eye = own(None, false);
        assert!(!eye.is_creature && eye.stays_on_body);

        let spawn = OwnSpawn {
            slice: AssetRef {
                guid: VENT_ASSET,
                path: VENT.to_owned(),
            },
            at: [0.0; 3],
            yaw_rad: 0.0,
            scale: None,
            hook: Some(Hook {
                index: 0,
                attachment: "FocusAttach".to_owned(),
            }),
        };
        let things = BTreeMap::from([(VENT.to_owned(), focus)]);
        let brings = |spawn: OwnSpawn, joint| {
            own_launchers(&[(spawn, joint)], &[], &things, &mut TreeDecoder::default())
        };
        let hung = brings(spawn.clone(), Some(PLACE));
        let [hung] = hung.as_slice() else {
            panic!("one creature: {hung:?}");
        };
        assert_eq!(hung.creature, Some(VENT_ASSET));
        assert_eq!(
            hung.link,
            Some(OwnLink {
                index: 0,
                body: PLACE,
                stays_on_body: false,
            })
        );
        assert_eq!(
            brings(
                OwnSpawn {
                    hook: None,
                    ..spawn
                },
                None
            ),
            []
        );
    }
}
