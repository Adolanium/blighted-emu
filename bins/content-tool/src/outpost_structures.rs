// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool outpost-structures`: the structures of the Outpost Rush outposts
//! ([`nw_content::outpost_structures`]), from the game paks and the content bundle.
//!
//! - **Maps**: the spawners of each map's layout slice whose names are a structure's
//!   ([`StructureRole::of_spawner`]), with their places from the layout's root.
//! - **Foundation and built**: the buildable controller lists the entities that each state turns
//!   on or off (`m_foundationStates` at 0 percent, `m_completionStates`; type 2 on, 3 off, with
//!   the entities below it when `m_applyRecursively`). Observed in the first states retail sends:
//!   a turret and a projectile spawner are there once their entity is on; an interaction comes
//!   with the build, on when the build turned its entity on and disabled when it turned it off;
//!   the other components send their own first state ([`rest_state`]) with their entity on or off.
//! - **Built**: whole, with the health (`HP`) and the resources of its blueprint
//!   (`m_structureName`).
//! - A territory interface is left out: a match has no territory (Observed: no state of one).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::crafting::StructureCosts;
use nw_content::layout::{ContentLayout, OUTPOST_STRUCTURES};
use nw_content::outpost_structures::{
    ASSET_LEN, OutpostBlueprints, OutpostStructures, StructureMap, StructureRole, StructureSlice,
    StructureSpawner, Template,
};
use nw_content::service_table;
use nw_messages::{InteractState, MemberState};
use nw_world::camps::{POSITION, VITALS};
use nw_world::prefab_slices::PROJECTILE_SPAWNER;
use nw_world::slice_components::{ReplicatedComponent, replicated_components};
use nw_world::stations::OWNERSHIP;

use crate::collision::PakIndex;
use crate::dungeon_scripts::position_of;
use crate::error::ToolError;
use crate::slice_states::{
    BUILDABLE_CONTROLLER, INTERACT, TERRITORY_INTERFACE, member, rest_state,
};
use crate::war_forts::{
    CARD_COMPONENT, OUTPOST_FOLDER, Slice, StateEvent, TURRET, built, file_of, index_of,
    resting_turret, vitals, yaw_of,
};

/// Each map with its layout slice.
const LAYOUTS: [(&str, &str); 3] = [
    (
        "newworld_vitaeeterna",
        "slices/pois/outpostrush/outpostrush_layout_00.dynamicslice",
    ),
    (
        "nw_opr_004_trench",
        "slices/modes/opr/nw_opr_004_trench/outpostrush_layout_004_trench.dynamicslice",
    ),
    (
        "nw_opr_005_vertical",
        "slices/modes/opr/nw_opr_005_vertical/gamemode_outpostrush_005_vertical.dynamicslice",
    ),
];
/// The folder and the start of the names of the large gates.
const MODE_FOLDER: &str = "slices/modes/opr/";
const STRUCTURE_PREFIX: &str = "or_";
/// What a blueprint id has before its tier.
const TIER_MARK: &str = "_T";
/// The tier of a structure of one tier.
const ONLY_TIER: u8 = 1;

/// What `outpost-structures` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutpostStructuresReport {
    /// The file.
    pub path: PathBuf,
    /// The structure slices.
    pub kinds: usize,
    /// The spawners of each map.
    pub spawners: Vec<(String, usize)>,
}

/// Writes the outpost structure table of `layout` from the paks of `index` and the rows of
/// `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read, a layout spawns a slice that is no
/// structure, or the file cannot be written.
pub fn build_outpost_structures(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<OutpostStructuresReport, ToolError> {
    let assets: HashMap<String, [u8; ASSET_LEN]> = index
        .slice_assets(nw_formats::asset_catalog::SLICES_FOLDER)?
        .into_iter()
        .map(|(path, (guid, _))| (path, guid))
        .collect();
    let mut paths: Vec<String> = assets
        .keys()
        .filter(|path| {
            path.starts_with(OUTPOST_FOLDER)
                || (path.starts_with(MODE_FOLDER) && file_of(path).starts_with(STRUCTURE_PREFIX))
        })
        .filter(|path| index.has(path))
        .cloned()
        .collect();
    paths.sort();
    let values = Values {
        blueprints: OutpostBlueprints::from_tables(tables),
        costs: StructureCosts::from_tables(tables),
    };
    let mut kinds = Vec::new();
    for (path, slice) in index.read_each(&paths, Slice::read) {
        kinds.extend(structure_slice(&slice??, assets[&path], &values)?);
    }
    let maps = LAYOUTS
        .iter()
        .map(|(folder, path)| {
            Ok(StructureMap {
                folder: (*folder).to_owned(),
                spawners: spawners(&Slice::entry(index, path)?, &kinds)?,
            })
        })
        .collect::<Result<Vec<_>, ToolError>>()?;
    let report = OutpostStructuresReport {
        path: layout.file(OUTPOST_STRUCTURES),
        kinds: kinds.len(),
        spawners: maps
            .iter()
            .map(|map| (map.folder.clone(), map.spawners.len()))
            .collect(),
    };
    service_table::write(&OutpostStructures { kinds, maps }, &report.path)?;
    Ok(report)
}

/// The structure spawners of the layout slice `layout`, each of a slice in `kinds`.
fn spawners(layout: &Slice, kinds: &[StructureSlice]) -> Result<Vec<StructureSpawner>, ToolError> {
    layout
        .script
        .entities
        .iter()
        .filter_map(|entity| {
            let named = entity.spawner.as_ref()?.slice.as_ref()?;
            let (role, outpost, number) = StructureRole::of_spawner(&entity.name)?;
            Some((entity, named, role, outpost, number))
        })
        .map(|(entity, named, role, outpost, number)| {
            if !kinds.iter().any(|kind| kind.asset == named.guid) {
                return Err(layout.lacks("structure slice of a spawner"));
            }
            let at = layout.script.spawned_placement_of(entity.id);
            Ok(StructureSpawner {
                name: entity.name.clone(),
                outpost,
                role,
                number,
                asset: named.guid,
                place: position_of(&at),
                yaw: yaw_of(&at),
            })
        })
        .collect()
}

/// What the blueprint rows give.
struct Values {
    blueprints: OutpostBlueprints,
    costs: StructureCosts,
}

/// The state a slice is made in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Foundation,
    Built,
}

/// The row of the slice `slice` with asset `asset`; `None` for one the server cannot place (it
/// has no position component).
fn structure_slice(
    slice: &Slice,
    asset: [u8; ASSET_LEN],
    values: &Values,
) -> Result<Option<StructureSlice>, ToolError> {
    let components = replicated_components(&slice.root);
    let Some(place_component) = index_of(&components, POSITION) else {
        return Ok(None);
    };
    let blueprint = components
        .iter()
        .find_map(|component| component.text("m_structureName"));
    let template = |stage| -> Result<Template, ToolError> {
        Ok(Template {
            card_component: CARD_COMPONENT,
            place_component,
            ownership_component: index_of(&components, OWNERSHIP),
            members: members(slice, &components, blueprint, values, stage)?,
        })
    };
    let buildable = index_of(&components, BUILDABLE_CONTROLLER).is_some();
    Ok(Some(StructureSlice {
        asset,
        slice: slice.path.clone(),
        blueprint: blueprint.map(str::to_owned),
        tier: blueprint.and_then(tier_of).unwrap_or(ONLY_TIER),
        foundation: template(Stage::Foundation)?,
        built: buildable.then(|| template(Stage::Built)).transpose()?,
    }))
}

/// The tier that a blueprint id ends with (`OR_Armory_T2`: 2).
fn tier_of(blueprint: &str) -> Option<u8> {
    blueprint.rsplit_once(TIER_MARK)?.1.parse().ok()
}

/// The entities of `slice` that are on after `events`, from the ones in `on`.
fn after(slice: &Slice, mut on: HashSet<u64>, events: &[StateEvent]) -> HashSet<u64> {
    for event in events {
        for entity in slice.script.entities.iter().map(|entity| entity.id) {
            let hit = entity == event.entity
                || (event.recursive && slice.hangs_on(entity, &HashSet::from([event.entity])));
            if hit && event.turns_on {
                on.insert(entity);
            } else if hit {
                on.remove(&entity);
            }
        }
    }
    on
}

fn members(
    slice: &Slice,
    components: &[ReplicatedComponent],
    blueprint: Option<&str>,
    values: &Values,
    stage: Stage,
) -> Result<Vec<Vec<u8>>, ToolError> {
    let buildable = index_of(components, BUILDABLE_CONTROLLER).is_some();
    let start = components
        .iter()
        .filter(|component| component.active)
        .map(|component| component.entity_id)
        .collect();
    let foundation = after(slice, start, &slice.foundation_events());
    let on = match stage {
        Stage::Foundation => foundation,
        Stage::Built => after(slice, foundation, &slice.completion_events()),
    };
    let turned_off = slice.turned_off();
    let health = blueprint
        .and_then(|id| values.blueprints.of(id))
        .map(|row| row.health);
    let mut members = Vec::new();
    for component in components {
        let mut component = *component;
        component.part.active = on.contains(&component.entity_id);
        let state = match (component.class, stage) {
            (POSITION | OWNERSHIP | TERRITORY_INTERFACE, _) => None,
            (VITALS, _) => vitals(&component, health, None),
            (BUILDABLE_CONTROLLER, Stage::Built) => Some(MemberState::BuildableController(built(
                blueprint.map_or(&[], |id| values.costs.of(id)),
            ))),
            (TURRET | PROJECTILE_SPAWNER, _) if !component.active => None,
            (TURRET, _) => Some(MemberState::Turret(resting_turret(0.0))),
            (INTERACT, Stage::Foundation) if buildable => None,
            (INTERACT, Stage::Built) => {
                let off = slice.hangs_on(component.entity_id, &turned_off);
                (component.active || off).then(|| {
                    MemberState::Interact(InteractState {
                        enabled: Some(component.active),
                        has_interactors: None,
                    })
                })
            }
            _ => rest_state(&component),
        };
        if let Some(state) = state {
            members.push(member(&component, state).encode()?);
        }
    }
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blueprint_ends_with_its_tier() {
        assert_eq!(tier_of("OR_Outpost_Gate_T3"), Some(3));
        assert_eq!(tier_of("OR_TurretFire"), None);
        assert_eq!(tier_of("OR_Protection_Ward"), None);
    }
}
