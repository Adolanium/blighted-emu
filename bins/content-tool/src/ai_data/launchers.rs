// SPDX-License-Identifier: AGPL-3.0-or-later
//! The launchers: things with a tree that shoot at a place (`SpawnProjectile`). Their slice has a
//! `ProjectileSpawnerComponent`, which names the shot; the shot's slice names what comes where it
//! lands, and that slice what hurts there and for how long.
//!
//! Observed (414 retail shots of four launchers): a shot leaves from the place of the spawner's
//! entity in the slice (the invasion cannons' 7.25 m ahead and 8.85 m up), raised by
//! `m_defaultFireAngleDeg`.

use std::collections::{BTreeSet, HashMap, HashSet};

use nw_ai::data::{
    DelayedEvent, Launcher, LauncherField, LauncherHit, LauncherImpact, LauncherShot, OwnLauncher,
    RangedAttack, RangedAttackStream,
};
use nw_ai::decode::TreeDecoder;
use nw_ai::value::NameId;
use nw_content::Tables;
use nw_formats::objectstream::Element;
use nw_world::effect_areas::slice_areas;
use nw_world::level_script::{
    AREA_SPAWNER_TYPE, NETWORK_POSITION_TYPE, SPARES_DOWNED, SliceScript, SpawnerKind, slice_script,
};
use nw_world::prefab_slices::{DELAYED_EVENT, PROJECTILE_SPAWNER};
use nw_world::slice_components::{SlicePart, replicated_components};
use nw_world::slice_triggers::TriggerEvent;
use nw_world::stations::OWNERSHIP;

use super::{
    AiDataReport, BODY_FILTER, components_of, projectile_component, read_entries, slice_assets,
};
use crate::collision::{CollisionFilters, SliceEntities};
use crate::error::ToolError;
use crate::player_attacks::{ammo_slice, slice_flight};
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

/// What an area spawner of a creature's own slice spawns as the creature comes.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OwnSpawn {
    /// The asset GUID of the slice it spawns.
    asset: [u8; 16],
    /// One of its places in the creature's slice, metres.
    at: [f32; 3],
    yaw_rad: f32,
}

/// What the area spawners of the slice `root` that spawn as they come on (`m_spawnOnEnable`)
/// spawn, at each of their places.
pub(super) fn own_spawns(root: &Element) -> Vec<OwnSpawn> {
    if components_of(root, &AREA_SPAWNER_TYPE).is_empty() {
        return Vec::new();
    }
    let Ok(script) = slice_script(root) else {
        return Vec::new();
    };
    script
        .entities
        .iter()
        .filter(|entity| {
            entity
                .rules
                .is_some_and(|rules| rules.kind == SpawnerKind::Area && rules.spawn_on_enable)
        })
        .filter(|entity| !entity.waits_for_trigger())
        .filter_map(|entity| entity.spawner.as_ref())
        .filter_map(|spawner| Some((spawner.slice.as_ref()?.guid, &spawner.locations)))
        .flat_map(|(asset, places)| places.iter().map(move |place| (asset, *place)))
        .map(|(asset, place)| {
            let place = script.placement_of(place);
            OwnSpawn {
                asset,
                at: metres(place.translation),
                yaw_rad: place.facing_rad(),
            }
        })
        .collect()
}

#[allow(clippy::cast_possible_truncation, reason = "a place in a slice")]
pub(crate) fn metres(place: [f64; 3]) -> [f32; 3] {
    place.map(|along| along as f32)
}

/// Those of `spawns` that are one of `launchers`.
///
/// Observed: Isabella's slice has one area spawner that comes on with her, with three places and
/// the cannon of the dynasty shipyard, and retail (recordings 857, 957, 964) showed three cannons
/// from the start of her fight.
pub(super) fn own_launchers(
    spawns: &[OwnSpawn],
    launchers: &[SliceLauncher],
    decoder: &mut TreeDecoder,
) -> Vec<OwnLauncher> {
    spawns
        .iter()
        .filter_map(|spawn| {
            let launcher = launchers.iter().find(|one| one.asset == spawn.asset)?;
            Some(OwnLauncher {
                slice: decoder.intern(&launcher.path),
                at: spawn.at,
                yaw_rad: spawn.yaw_rad,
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
