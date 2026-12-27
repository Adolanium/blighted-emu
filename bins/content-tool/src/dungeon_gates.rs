// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool dungeon-gates`: the gates file ([`nw_content::dungeon_gates`], dungeon gates
//! note 2026-11-11) from the game paks and the content bundle.
//!
//! Each instance level script ([`placed_scripts`]: the game mode's `SlicePath` slice where a
//! capital of its level places it) is read entity by entity. A spawner is a gate when its slice
//! has a replicated gatherable or a replicated position: a door, a switch, a plate, a blocker, a
//! creature the script itself spawns. Loot containers, checkpoints, siege weapons, encounter
//! slices and mob spawner slices are left out (the dungeon script file has the encounters and
//! the chests). A gathering node (`slices/gatherables/master_*`) is one when its spawner names a
//! variant: that row of its variation table gives its look and its gatherable. Scripts wait for
//! some of them (the blight seeds of the Garden of Genesis). Each gate keeps its name, its place (the level-script
//! placement after the spawner's own transform), its slice asset and the component numbers of
//! its position, gatherable and timelines, each timeline with its entity name and length.
//!
//! A level has more than one script when an entity under its main one runs its own (a puzzle and
//! each of its pieces): each gate names the script it stands under.
//!
//! For every encounter slice the level scripts spawn, the entities with a replicated timeline,
//! delayed event or placement obstruction are listed with their component numbers: the targets
//! of the stages' entity events.
//!
//! A timeline's length is the latest clip end (field `endTime`, CRC `547e44c2`) of its
//! `.timeline` asset (Inferred: it gives the retail end bodies' play heads of the Amrine,
//! Starstone and Dynasty gates).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::Tables;
use nw_content::dungeon_gates::{
    DungeonGates, EntityComponent, Gate, GateLevel, GateVariation, ScriptOwner, ScriptPlace,
    SliceEntity,
};
use nw_content::layout::{ContentLayout, DUNGEON_GATES};
use nw_content::level_scripts::{ListKind, SCRIPT_LISTS, ScriptList};
use nw_content::variation_rows::VariationRows;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::capitals::capital_id;
use nw_world::level_script::{
    AssetRef, ReplicatedKind, ScriptEntity, SliceScript, Transform, VARIATION_DATA_TYPE, asset,
};
use nw_world::slice_components::replicated_components;
use nw_world::travel_slices::descendants;

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, SliceSource, placed_scripts, position_of, read_script,
};
use crate::gatherable_states::{gate_break, gate_parts, gate_triggers};
use crate::object_scripts::{object_encounters, object_script};
use crate::plant_gatherables::variation_gatherables;
use crate::slice_events::SliceTimelines;

/// The name CRC of a timeline clip's end, `endTime`, seconds (a big-endian `f32`; Observed: the
/// lower-case CRC-32 of the client string `endTime` in `NewWorld.exe`).
const CLIP_END_NAME: u32 = 0x547e_44c2;
/// The bytes of a clip end.
const CLIP_END_LEN: usize = size_of::<f32>();
/// The parts of a slice path that is no gate although it has a gatherable (lower case).
const NOT_GATE_PARTS: [&str; 3] = ["lootcontainer", "checkpoint", "/master_"];
/// The start of the paths of the gathering nodes' slices, and of those of the quest objects
/// beside them, which the quests give out.
const NODE_SLICES: &str = "slices/gatherables/master_";
const QUEST_OBJECT_SLICES: &str = "slices/gatherables/master_quest";
/// The field of a level's script component that holds the data of its script.
const SCRIPT_DATA_FIELD: &str = "m_scriptData";
/// What the file says it was built from.
const SOURCE: &str = "content-tool dungeon-gates (game paks)";

/// What a build wrote and left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DungeonGatesReport {
    /// Level scripts written.
    pub levels: usize,
    /// Gates written.
    pub gates: usize,
    /// Gates without a gatherable (arena blockers), of [`Self::gates`].
    pub blockers: usize,
    /// Timelines written on gates.
    pub timelines: usize,
    /// Timelines whose asset is not in the paks (length 0).
    pub unread_timelines: usize,
    /// Encounter slices with replicated entities.
    pub encounter_slices: usize,
    /// Their replicated entities.
    pub encounter_entities: usize,
    /// Game modes without a placed script.
    pub skipped_modes: Vec<String>,
    /// Slice paths named but not in the paks.
    pub missing_slices: Vec<String>,
    /// The file written.
    pub path: PathBuf,
}

/// The latest clip end under `element`, seconds; `None` when it has none.
pub(crate) fn latest_clip_end(element: &Element) -> Option<f32> {
    let own = (element.name_crc == Some(CLIP_END_NAME) && element.value.len() == CLIP_END_LEN)
        .then(|| element.as_f32().ok())
        .flatten();
    element
        .children
        .iter()
        .filter_map(latest_clip_end)
        .chain(own)
        .reduce(f32::max)
}

/// how near 1 a scale is that changes nothing
const OWN_SIZE: f32 = 1e-3;

/// A spawner of a level script.
struct Spawns<'a> {
    name: &'a str,
    entity: u64,
    placed: &'a Transform,
    /// The script it belongs to, by its place in [`GateLevel::scripts`].
    script: usize,
    /// The variant it spawns its slice in.
    variant: Option<&'a str>,
    /// It spawns when the level starts.
    stands: bool,
}

impl Spawns<'_> {
    /// Its gate, without a slice.
    fn gate(&self) -> Gate {
        // Degrees of a yaw.
        #[allow(clippy::cast_possible_truncation, reason = "degrees")]
        let yaw_deg = self.placed.yaw_degrees() as f32;
        // each spawner's scale is the same on every axis
        #[allow(clippy::cast_possible_truncation, reason = "a scale")]
        let scale = self.placed.scale()[0] as f32;
        Gate {
            name: self.name.to_owned(),
            entity: self.entity,
            position: position_of(self.placed),
            yaw_deg,
            scale: Some(scale).filter(|scale| (scale - 1.0).abs() > OWN_SIZE),
            script: self.script,
            stands: self.stands,
            ..Gate::default()
        }
    }
}

/// Reads slices and timeline lengths once each.
struct Reader<'a> {
    assets: SliceTimelines<'a>,
    /// The rows of the variation tables.
    rows: VariationRows,
    /// The gatherable of each variation row, by lower-case table id and variant id.
    gatherables: HashMap<(String, String), String>,
    report: DungeonGatesReport,
}

impl Reader<'_> {
    fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
        read_script(
            &mut self.assets.slices,
            path,
            &mut self.report.missing_slices,
        )
    }

    /// The length of a timeline component of `kind`.
    fn timeline_length(&mut self, kind: &ReplicatedKind) -> Result<f32, DungeonScriptsBuildError> {
        match kind {
            ReplicatedKind::Timeline {
                asset: Some(asset), ..
            } => self.assets.length(&asset.path),
            _ => Ok(0.0),
        }
    }

    /// The slices that the references `list` of level script `script` name, each as a gate at the
    /// origin.
    fn listed_slices(
        &mut self,
        slices: Vec<AssetRef>,
    ) -> Result<Vec<Gate>, DungeonScriptsBuildError> {
        let mut gates = Vec::new();
        for slice in slices {
            let at_origin = Spawns {
                name: "",
                entity: 0,
                placed: &Transform::default(),
                script: 0,
                variant: None,
                stands: false,
            };
            let gate = match self.script(&slice.path)? {
                // The level's encounters hold it ([`listed_encounters`]).
                Some(spawned) if spawned.manager().is_some() => Some(Gate {
                    asset: slice.guid,
                    ..at_origin.gate()
                }),
                Some(spawned) => self.gate(&at_origin, &slice, &spawned)?,
                None => None,
            };
            // A slice that is no gate keeps its place in the list.
            gates.push(gate.unwrap_or_else(|| Gate {
                slice: slice.path.clone(),
                asset: slice.guid,
                ..at_origin.gate()
            }));
        }
        Ok(gates)
    }

    /// Notes in `noted` the replicated entities of the encounter slice `spawned` at `path`, once.
    fn note_encounter(
        &mut self,
        noted: &mut BTreeMap<String, Vec<SliceEntity>>,
        path: &str,
        spawned: &SliceScript,
    ) -> Result<(), DungeonScriptsBuildError> {
        if noted.contains_key(path) {
            return Ok(());
        }
        let entities = self.slice_entities(spawned)?;
        if !entities.is_empty() {
            self.report.encounter_slices += 1;
            self.report.encounter_entities += entities.len();
            noted.insert(path.to_owned(), entities);
        }
        Ok(())
    }

    /// The gate that `spawns` makes of `slice`, read as `spawned`, when the slice is gate-like.
    fn gate(
        &mut self,
        spawns: &Spawns<'_>,
        slice: &AssetRef,
        spawned: &SliceScript,
    ) -> Result<Option<Gate>, DungeonScriptsBuildError> {
        let position_component = spawned
            .entities
            .iter()
            .flat_map(|entity| &entity.replicated)
            .find(|component| matches!(component.kind, ReplicatedKind::Position))
            .map(|component| u64::from(component.index));
        let path = slice.path.to_lowercase();
        let gatherable = spawned.gatherable_component().is_some();
        let node = self.node(&path, spawns, slice)?;
        let interact_component = spawned.interact_component();
        let vitals = spawned.creature_vitals();
        let siege_weapon = !gatherable && vitals.is_some() && interact_component.is_some();
        if (!gatherable && position_component.is_none())
            || siege_weapon
            || spawned.loot_table().is_some()
            || (node.is_none() && NOT_GATE_PARTS.iter().any(|part| path.contains(part)))
        {
            return Ok(None);
        }
        let acts = spawned.entities.iter().any(|entity| entity.acts);
        let timelines = self.assets.timelines(spawned)?;
        let root = self.assets.slices.root(&slice.path)?;
        let object = match &root {
            Some(root) => object_script(
                &mut self.assets.slices,
                &mut self.report.missing_slices,
                (root, spawned),
                &self.assets.layers,
                spawns.placed,
            )?,
            None => None,
        };
        let (mut parts, breaks, triggers) = root.map_or_else(Default::default, |root| {
            (
                gate_parts(&root, spawned, &self.assets.layers, spawns.placed),
                gate_break(&root, spawned, &self.assets.layers, spawns.placed).filter(|_| !acts),
                gate_triggers(&root, spawned, &self.assets.layers),
            )
        });
        let variation = node.map(|(variation, gatherable)| {
            for part in &mut parts {
                part.gatherable = Some(gatherable.clone());
            }
            variation
        });
        self.report.gates += 1;
        self.report.blockers += usize::from(!gatherable);
        self.report.timelines += timelines.len();
        Ok(Some(Gate {
            slice: slice.path.clone(),
            asset: slice.guid,
            position_component,
            timelines,
            interact_component,
            parts,
            breaks,
            triggers,
            variation,
            creature: vitals.filter(|_| acts).map(str::to_owned),
            object: object.map(Box::new),
            ..spawns.gate()
        }))
    }

    /// The variant and the gatherable of the gathering node that `spawns` makes of `slice` at
    /// `path`; `None` for another slice, or a variant without a gatherable.
    fn node(
        &mut self,
        path: &str,
        spawns: &Spawns<'_>,
        slice: &AssetRef,
    ) -> Result<Option<(GateVariation, String)>, DungeonScriptsBuildError> {
        let is_node = path.starts_with(NODE_SLICES) && !path.starts_with(QUEST_OBJECT_SLICES);
        let Some(variant) = spawns.variant.filter(|_| is_node) else {
            return Ok(None);
        };
        let root = self.assets.slices.root(&slice.path)?;
        Ok(root.and_then(|root| node_look(&root, variant, &self.rows, &self.gatherables)))
    }

    /// The replicated entities of the encounter slice `script`.
    fn slice_entities(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<SliceEntity>, DungeonScriptsBuildError> {
        let mut entities = Vec::new();
        for entity in &script.entities {
            let mut components = Vec::new();
            for component in &entity.replicated {
                let index = u64::from(component.index);
                components.push(match &component.kind {
                    ReplicatedKind::Timeline { loops, .. } => EntityComponent::Timeline {
                        component: index,
                        loops: *loops,
                        length_s: self.timeline_length(&component.kind)?,
                    },
                    ReplicatedKind::DelayedEvent { delay_s, .. } => EntityComponent::DelayedEvent {
                        component: index,
                        delay_s: *delay_s,
                    },
                    ReplicatedKind::PlacementObstruction => {
                        EntityComponent::PlacementObstruction { component: index }
                    }
                    ReplicatedKind::Position
                    | ReplicatedKind::Gatherable
                    | ReplicatedKind::Interact
                    | ReplicatedKind::Manager
                    | ReplicatedKind::Stage
                    | ReplicatedKind::Arena => continue,
                });
            }
            if !components.is_empty() {
                entities.push(SliceEntity {
                    entity: entity.id,
                    name: entity.name.clone(),
                    components,
                });
            }
        }
        Ok(entities)
    }
}

/// The lists the level slice `root` gives the script `scripts` name (`m_scriptData`), each with
/// its element.
fn script_lists<'a>(
    root: &'a Element,
    scripts: &[&ScriptEntity],
) -> Vec<(&'static ScriptList, &'a Element)> {
    let data = lowercase_crc32(SCRIPT_DATA_FIELD);
    let fields: Vec<&Element> = descendants(root)
        .into_iter()
        .filter(|element| element.name_crc == Some(data))
        .flat_map(descendants)
        .collect();
    SCRIPT_LISTS
        .iter()
        .filter(|list| {
            let mut names = scripts.iter().filter_map(|owner| owner.script.as_ref());
            names.any(|own| own.name == list.script)
        })
        .filter_map(|list| {
            let crc = lowercase_crc32(list.field);
            let element = fields.iter().find(|field| field.name_crc == Some(crc))?;
            Some((list, *element))
        })
        .collect()
}

/// The slices that `element`, a list of kind `kind` of the slice at `path`, holds.
fn listed_assets(
    kind: ListKind,
    element: &Element,
    path: &str,
) -> Result<Vec<AssetRef>, DungeonScriptsBuildError> {
    let references = match kind {
        ListKind::Names => &[],
        ListKind::Slice => std::slice::from_ref(element),
        ListKind::Slices => element.children.as_slice(),
    };
    let assets = references.iter().filter_map(|reference| {
        let slice = asset(Some(reference));
        slice
            .map_err(|source| DungeonScriptsBuildError::Script {
                path: path.to_owned(),
                source,
            })
            .transpose()
    });
    assets.collect()
}

/// The encounter slices of `source` that the level slice at `path` gives its scripts `scripts`:
/// a script puts one at a spawner that has no slice of its own (Observed: `FUN_14116e180` puts
/// the one of `statueAssets` at two of the `Statue_Random_` places of the Monarch's Bluffs raid
/// and that of `propstatueAssets` at the others).
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
pub(crate) fn listed_encounters(
    source: &mut impl SliceSource,
    path: &str,
    scripts: &[&ScriptEntity],
    missing: &mut Vec<String>,
) -> Result<Vec<(AssetRef, Arc<SliceScript>)>, DungeonScriptsBuildError> {
    let Some(root) = source.root(path)? else {
        return Ok(Vec::new());
    };
    let mut encounters = Vec::new();
    for (list, element) in script_lists(&root, scripts) {
        for slice in listed_assets(list.kind, element, path)? {
            let spawned = read_script(source, &slice.path, missing)?;
            encounters.extend(
                spawned
                    .filter(|spawned| spawned.manager().is_some())
                    .map(|spawned| (slice, spawned)),
            );
        }
    }
    Ok(encounters)
}

/// The names of the spawners of `script` under its entity `group`, at any depth.
fn spawners_under(script: &SliceScript, group: u64) -> Vec<String> {
    let above = |entity: &ScriptEntity| entity.parent.and_then(|parent| script.entity(parent));
    let spawners = script.entities.iter().filter(|own| own.spawner.is_some());
    spawners
        .filter(|own| {
            std::iter::successors(above(own), |entity| above(entity))
                // A parent chain longer than the slice is a loop.
                .take(script.entities.len())
                .any(|entity| entity.id == group)
        })
        .map(|own| own.name.clone())
        .collect()
}

/// The scripts of the level slice `script` that stands at `placed`, the main one first.
fn script_owners(script: &SliceScript, placed: &Transform) -> Vec<ScriptOwner> {
    let scripts = script.scripts();
    let owner = |(index, entity): (usize, &&ScriptEntity)| {
        let own = entity.script.as_ref()?;
        let mut replicated = entity.replicated.iter();
        let interact = replicated.find(|held| matches!(held.kind, ReplicatedKind::Interact));
        Some(ScriptOwner {
            script: own.name.clone(),
            name: entity.name.clone(),
            parent: script.script_parent(&scripts, index),
            component: own.component.map(u64::from),
            interact_component: interact.map(|held| u64::from(held.index)),
            position: position_of(&placed.then(&script.placement_of(entity.id))),
        })
    };
    scripts.iter().enumerate().filter_map(owner).collect()
}

/// Builds the gates file of `tables` from the paks of `index` into `layout`.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a pak entry cannot be read or decoded, or the file
/// cannot be written or reads back other.
pub fn build_dungeon_gates(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<DungeonGatesReport, DungeonScriptsBuildError> {
    let mut reader = Reader {
        assets: SliceTimelines::new(PakSlices::new(index)),
        rows: VariationRows::from_tables(tables),
        gatherables: variation_gatherables(tables)
            .map(|(table, variant, gatherable)| {
                let row = (table.to_lowercase(), variant.to_lowercase());
                (row, gatherable.to_owned())
            })
            .collect(),
        report: DungeonGatesReport::default(),
    };
    let placed = placed_scripts(index, tables, &mut reader.report.skipped_modes)?;
    let mut levels = Vec::new();
    let mut encounter_entities: BTreeMap<String, Vec<SliceEntity>> = BTreeMap::new();
    for script in placed {
        let Some(level_script) = reader.script(&script.script)? else {
            reader.report.skipped_modes.extend(script.modes);
            continue;
        };
        let mut level = GateLevel {
            script_slice: script.script.clone(),
            level: script.folder.clone(),
            game_modes: script.modes,
            capital: capital_id(&script.capital).unwrap_or_default(),
            scripts: script_owners(&level_script, &script.placement),
            ..GateLevel::default()
        };
        let scripts = level_script.scripts();
        let missing = &mut Vec::new();
        let given =
            listed_encounters(&mut reader.assets.slices, &script.script, &scripts, missing)?;
        for (slice, spawned) in given {
            reader.note_encounter(&mut encounter_entities, &slice.path, &spawned)?;
        }
        if let Some(root) = reader.assets.slices.root(&script.script)? {
            for (list, element) in script_lists(&root, &scripts) {
                match list.kind {
                    ListKind::Names => {
                        let names = element.children.iter();
                        let names = names.filter_map(|text| text.as_string().ok());
                        level
                            .script_names
                            .insert(list.field.to_owned(), names.map(str::to_owned).collect());
                    }
                    ListKind::Slices | ListKind::Slice => {
                        level.script_slices.insert(
                            list.field.to_owned(),
                            reader.listed_slices(listed_assets(
                                list.kind,
                                element,
                                &script.script,
                            )?)?,
                        );
                    }
                }
            }
        }
        for entity in &level_script.entities {
            let placed = script.placement.then(&level_script.placement_of(entity.id));
            let Some(spawner) = &entity.spawner else {
                if entity.script.is_none() && !entity.name.is_empty() {
                    level.places.push(ScriptPlace {
                        script: level_script.script_of(&scripts, entity.id),
                        name: entity.name.clone(),
                        position: position_of(&placed),
                        group: spawners_under(&level_script, entity.id),
                    });
                }
                continue;
            };
            let spawns = Spawns {
                name: &entity.name,
                entity: entity.id,
                placed: &placed,
                script: level_script.script_of(&scripts, entity.id),
                variant: spawner.variant.as_deref(),
                stands: !entity.stays_inactive
                    && (spawner.on_initialize
                        || entity.rules.is_some_and(|rules| rules.spawn_on_enable)),
            };
            let Some(slice) = &spawner.slice else {
                // The script gives this spawner a slice of its lists.
                if !level.script_slices.is_empty() && spawner.alias.is_none() {
                    level.gates.push(spawns.gate());
                }
                continue;
            };
            let Some(spawned) = reader.script(&slice.path)? else {
                continue;
            };
            if spawned.manager().is_some() {
                reader.note_encounter(&mut encounter_entities, &slice.path, &spawned)?;
                continue;
            }
            if spawned.loot_table().is_some() || spawned.variant().is_some() {
                continue;
            }
            for (_, path, encounter) in object_encounters(
                &mut reader.assets.slices,
                &spawned,
                &mut reader.report.missing_slices,
            )? {
                reader.note_encounter(&mut encounter_entities, &path, &encounter)?;
            }
            level.gates.extend(reader.gate(&spawns, slice, &spawned)?);
        }
        reader.report.levels += 1;
        levels.push(level);
    }
    let gates = DungeonGates::new(SOURCE.to_owned(), levels, encounter_entities);
    let path = layout.file(DUNGEON_GATES);
    gates.write(&path)?;
    if DungeonGates::load(layout)? != gates {
        return Err(DungeonScriptsBuildError::Reload(path));
    }
    reader.report.path = path;
    reader.report.unread_timelines = reader.assets.unread;
    Ok(reader.report)
}

/// The look and the gatherable of the gathering node `root` in variant `variant`: the row of
/// its variation table in `rows`, and what the row gathers in `gatherables`.
fn node_look(
    root: &Element,
    variant: &str,
    rows: &VariationRows,
    gatherables: &HashMap<(String, String), String>,
) -> Option<(GateVariation, String)> {
    let components = replicated_components(root);
    let own = components
        .iter()
        .find(|component| component.class == VARIATION_DATA_TYPE)?;
    let table = own.text("m_variationTableUniqueName")?;
    let row = rows.row(table, variant)?;
    let gatherable = gatherables.get(&(table.to_lowercase(), variant.to_lowercase()))?;
    let component = u64::from(own.index);
    Some((GateVariation { component, row }, gatherable.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_content::table::Table;

    use crate::slice_states::tests::{component, element, slice};

    fn clip_end(seconds: f32) -> Element {
        Element::with_value(CLIP_END_NAME, seconds.to_be_bytes().to_vec())
    }

    /// The clip end field is the lower-case CRC-32 of the client string `endTime`.
    #[test]
    fn the_clip_end_crc_is_the_client_field_name() {
        assert_eq!(
            CLIP_END_NAME,
            nw_formats::objectstream::lowercase_crc32("endTime")
        );
    }

    #[test]
    fn a_timeline_lasts_until_its_latest_clip_end() {
        const TRACK: u32 = 0x10;
        const CLIP: u32 = 0x11;
        let root = Element::with_children(
            TRACK,
            vec![
                Element::with_children(CLIP, vec![clip_end(6.0)]),
                Element::with_children(CLIP, vec![clip_end(8.0), clip_end(2.0)]),
            ],
        );
        assert_eq!(latest_clip_end(&root), Some(8.0));
        assert_eq!(
            latest_clip_end(&Element::with_children(TRACK, Vec::new())),
            None
        );
    }
    #[test]
    fn a_gathering_node_has_the_look_and_the_gatherable_of_its_variant() {
        const COMPONENT: u32 = 1;
        let variant = |id: &str| {
            serde_json::from_value(serde_json::json!({ "variant_id": id })).expect("a row")
        };
        let tables = Tables {
            variation_data: vec![Table {
                source_path: String::new(),
                unique_id: "Ores".to_owned(),
                rows: vec![variant("Vein_a"), variant("Vein_b")],
            }],
            ..Tables::default()
        };
        let rows = VariationRows::from_tables(&tables);
        let gatherables =
            HashMap::from([(("ores".to_owned(), "vein_b".to_owned()), "Gold".to_owned())]);
        let node = slice(
            true,
            vec![component(
                VARIATION_DATA_TYPE,
                COMPONENT,
                vec![element("m_variationTableUniqueName", b"Ores", Vec::new())],
            )],
        );
        let look = |variant| node_look(&node, variant, &rows, &gatherables);
        let variation = GateVariation {
            component: u64::from(COMPONENT),
            row: 1,
        };
        assert_eq!(look("Vein_B"), Some((variation, "Gold".to_owned())));
        assert_eq!(look("Vein_a"), None);
    }
}
