// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vitals rows of the creature slices that other creatures summon ([`minion_rows`]).
//!
//! A vitals row names the row of its minions (`MinionVitalsId`). Which slice such a minion shows
//! stands in the caster's animation database: a fragment of its actions spawns the slice, or
//! casts a spell whose prefab holds spawners that name the slice and no vitals row. Observed:
//! `Damned_Priest` names `Damned_Priest_Hound_65`, and its action `PRIEST_Summon_Hounds` spawns
//! `priest_lesser_damned_hound`; `Swamp_Dryad_Beast_Arena_Boss` names `Swamp_Fiend_Arena`, and
//! its fragment `Attack_Summon_Minion` casts `AI_Swamp_Dryad_Beast_Summon_Fiends`, whose prefab
//! `swamp_beast_boss_minion_offset` holds three spawners of `unstable_swamp_fiend_minion`.
//! Inferred: the minion takes the row of its caster, whatever row its slice names itself.

use std::collections::{BTreeSet, HashMap, HashSet};

use nw_content::Tables;
use nw_formats::mannequin::{ActionList, AnimDatabase, GridList, pak_path};
use nw_formats::objectstream::lowercase_crc32;
use nw_world::spawner_slices::{SpawnedAssets, spawners_without_a_row};

use crate::creature_animations::{
    AssetId, CreatureFiles, alias_entries, object_root, read_entries, slices_of,
};
use crate::error::ToolError;
use crate::player_attacks::{CAST_CLIP, SPELL_NAME};
use crate::source::GameSource;
use crate::spell_slices::prefab_slice;

/// The fragment clip that spawns a slice, its slice parameter, and the flag of a clip whose
/// slice comes from an area spawner: a mob, not an aura or a shot (Observed: every summoned
/// creature of the damned, brute, wolf and reindeer databases has it, no aura, shield or orb).
const SPAWN_SLICE_CLIP: &str = "SpawnSlice";
const SPAWN_SLICE_PARAM: &str = "SliceToSpawn";
const AREA_SPAWNER_PARAM: &str = "UseAreaSpawner";
const PARAM_ON: &str = "true";

/// What the fragments of a creature summon.
#[derive(Debug, Default, PartialEq, Eq)]
struct Summons {
    /// The slices (pak paths) they spawn themselves.
    slices: BTreeSet<String>,
    /// The spells (lower case) they cast.
    spells: BTreeSet<String>,
}

/// The mobs that a creature of tags `tags` summons: the slices of the [`SPAWN_SLICE_CLIP`] clips
/// with an area spawner, and the spells of the [`CAST_CLIP`] clips, of the fragments that the
/// actions of `lists` play in `database`, only the actions the creature's grid names.
fn summons<'a>(
    database: &AnimDatabase,
    lists: impl IntoIterator<Item = (&'a GridList, &'a ActionList)>,
    tags: &[String],
) -> Summons {
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let fragments: BTreeSet<&str> = lists
        .into_iter()
        .flat_map(|(grid, list)| {
            list.actions
                .iter()
                .filter(|action| grid.names(&action.name))
        })
        .map(|action| action.fragment.as_str())
        .collect();
    let options: Vec<_> = fragments
        .into_iter()
        .flat_map(|fragment| database.options(fragment, &tags))
        .collect();
    Summons {
        slices: options
            .iter()
            .flat_map(|option| option.clips_of(SPAWN_SLICE_CLIP))
            .filter(|clip| clip.param(AREA_SPAWNER_PARAM) == Some(PARAM_ON))
            .filter_map(|clip| clip.param(SPAWN_SLICE_PARAM))
            .map(pak_path)
            .collect(),
        spells: options
            .iter()
            .flat_map(|option| option.clips_of(CAST_CLIP))
            .filter_map(|clip| clip.param(SPELL_NAME))
            .map(str::to_lowercase)
            .collect(),
    }
}

/// The minion rows of the slices that the creatures `casters` (the vitals rows of each slice
/// asset, by id) summon, by slice asset; `assets` names the asset of each slice path.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub(crate) fn minion_rows(
    source: &GameSource,
    tables: &Tables,
    casters: &HashMap<AssetId, BTreeSet<u32>>,
    assets: &HashMap<String, AssetId>,
) -> Result<HashMap<AssetId, BTreeSet<String>>, ToolError> {
    let minions: HashMap<u32, &str> = tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                lowercase_crc32(&row.vitals_id),
                row.minion_vitals_id.as_deref()?,
            ))
        })
        .collect();
    let of_casters: HashMap<AssetId, BTreeSet<&str>> = casters
        .iter()
        .map(|(asset, rows)| {
            let own = rows.iter().filter_map(|row| minions.get(row).copied());
            (*asset, own.collect::<BTreeSet<_>>())
        })
        .filter(|(_, rows)| !rows.is_empty())
        .collect();
    let wanted: HashSet<AssetId> = of_casters.keys().copied().collect();
    let files = CreatureFiles::read(source, tables, &wanted)?;
    let summoned: Vec<(&BTreeSet<&str>, Summons)> = files
        .mannequins
        .iter()
        .filter_map(|(asset, mannequin)| {
            let database = files.database(mannequin)?;
            let own = summons(database, files.lists(mannequin), &files.tags_of(mannequin));
            Some((of_casters.get(asset)?, own))
        })
        .collect();
    let spells = spell_spawns(
        source,
        tables,
        &summoned.iter().flat_map(|(_, own)| &own.spells).collect(),
    )?;
    let mut rows: HashMap<AssetId, BTreeSet<String>> = HashMap::new();
    for (minions, own) in &summoned {
        let slices = own.slices.iter().filter_map(|path| assets.get(path));
        let of_spells = own.spells.iter().filter_map(|spell| spells.get(spell));
        for asset in slices.chain(of_spells.flatten()) {
            rows.entry(*asset)
                .or_default()
                .extend(minions.iter().map(|row| (*row).to_owned()));
        }
    }
    Ok(rows)
}

/// The slices that the prefab of each of `spells` (lower case) spawns without a vitals row, by
/// spell.
fn spell_spawns(
    source: &GameSource,
    tables: &Tables,
    spells: &BTreeSet<&String>,
) -> Result<HashMap<String, BTreeSet<AssetId>>, ToolError> {
    let prefabs: HashMap<String, String> = tables
        .spell_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.spell_id.to_lowercase(), row))
        .filter(|(spell, _)| spells.contains(spell))
        .filter_map(|(spell, row)| Some((spell, prefab_slice(row.spell_prefab_path.as_deref())?)))
        .collect();
    let spawners: HashMap<String, Vec<SpawnedAssets>> =
        read_entries(source, &prefabs.values().cloned().collect())?
            .into_iter()
            .filter_map(|(path, bytes)| Some((path, spawners_without_a_row(&object_root(&bytes)?))))
            .collect();
    let aliases = alias_entries(
        source,
        spawners
            .values()
            .flatten()
            .filter_map(|(_, alias)| alias.as_ref()),
    )?;
    Ok(prefabs
        .into_iter()
        .filter_map(|(spell, prefab)| {
            let slices = spawners
                .get(&prefab)?
                .iter()
                .flat_map(|(slice, alias)| slices_of(slice, alias, &aliases))
                .collect();
            Some((spell, slices))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use nw_formats::mannequin::GridAction;

    use super::*;

    #[test]
    fn a_creature_summons_the_mobs_of_the_actions_its_grid_names() {
        let clip = |slice: &str, area_spawner: bool| {
            format!(
                r#"<Fragment Tags="Staff"><ProcLayer><Blend ExitTime="0"/>
                  <Procedural type="SpawnSlice"><ProceduralParams>
                    <SliceToSpawn value="slices/Characters/{slice}.dynamicslice"/>
                    <UseAreaSpawner value="{area_spawner}"/>
                  </ProceduralParams></Procedural></ProcLayer></Fragment>"#
            )
        };
        let database = AnimDatabase::parse(&format!(
            "<AnimDB><FragmentList><Hounds>{}</Hounds><Shield>{}</Shield><Trap>{}</Trap>\
             <Cast><Fragment Tags=\"Staff\"><ProcLayer><Blend ExitTime=\"0\"/>\
             <Procedural type=\"CAGE-CastSpell\"><ProceduralParams>\
             <SpellName value=\"Summon_Fiends\"/></ProceduralParams></Procedural></ProcLayer>\
             </Fragment></Cast></FragmentList></AnimDB>",
            clip("Hound", true),
            clip("Shield", false),
            clip("Mine", true),
        ))
        .expect("database");
        let list = ActionList::parse(
            r#"<ActionList><Actions><Action Name="Hounds" FragmentName="Hounds"/>
               <Action Name="Shield" FragmentName="Shield"/>
               <Action Name="Trap" FragmentName="Trap"/>
               <Action Name="Cast" FragmentName="Cast"/></Actions></ActionList>"#,
        )
        .expect("list");
        let grid = GridList {
            aliased: ["Hounds", "Shield", "Cast"]
                .map(|name| GridAction {
                    name: name.to_owned(),
                    ..GridAction::default()
                })
                .to_vec(),
            ..GridList::default()
        };
        let summoned = |tag: &str| summons(&database, [(&grid, &list)], &[tag.to_owned()]);
        assert_eq!(
            summoned("Staff"),
            Summons {
                slices: BTreeSet::from(["slices/characters/hound.dynamicslice".to_owned()]),
                spells: BTreeSet::from(["summon_fiends".to_owned()]),
            },
            "not the shield, and not the trap of another creature's grid"
        );
        assert_eq!(summoned("Bow"), Summons::default());
    }
}
