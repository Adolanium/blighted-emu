// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vitals rows of the creature slices that other creatures summon ([`minion_rows`]).
//!
//! A vitals row names the row of its minions (`MinionVitalsId`). Which slice such a minion shows
//! stands in the caster's animation database: a fragment of its actions spawns the slice, or
//! casts a spell whose prefab holds spawners that name the slice and no vitals row. Observed:
//! `Damned_Priest` names `Damned_Priest_Hound_65`, and its action `PRIEST_Summon_Hounds` spawns
//! `priest_lesser_damned_hound`; `Swamp_Dryad_Beast_Arena_Boss` names `Swamp_Fiend_Arena`, and
//! its fragment `Attack_Summon_Minion` casts `AI_Swamp_Dryad_Beast_Summon_Fiends`, whose prefab
//! `swamp_beast_boss_minion_offset` holds three spawners of `unstable_swamp_fiend_minion`. The
//! prefab of such a spell can be the creature slice itself: `Hercyne_Reindeer_Briar_Turret_Raid_`
//! `CutlassKeys_00` names the minion row `Hercyne_Reindeer_Briar_Tangle_Raid_CutlassKeys_00`, and
//! its action `Combat_Briar_Tangle` casts `AI_HercyneReindeer_Briar_Tangle` with the prefab
//! `hercyne_reindeer_briartangle`, which retail showed with that row 9 times. It keeps a row of
//! another creature: `priest_rolling_death_3`, the prefab of a spell of a priest with the minion
//! row `Damned_Priest_Hound_65`, was 34 times the `Wolf` that it names. The slices that a
//! creature's behaviour tree summons are in no client file ([`TREE_SUMMONS`]).
//! Inferred: a spawned minion takes the row of its caster, whatever row its slice names itself; a
//! spell prefab takes it when it is a variant of the prefab's own row ([`is_variant`]).

use std::collections::{BTreeSet, HashMap, HashSet};

use nw_content::Tables;
use nw_content::measured::prefabs::TREE_SUMMONS;
use nw_content::mob_prefabs::minion_vitals;
use nw_formats::mannequin::{ActionList, AnimDatabase, GridList, pak_path};
use nw_formats::objectstream::Element;
use nw_world::prefab_slices::PrefabSlice;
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
/// What parts the words of a vitals row name.
const NAME_SEPARATOR: char = '_';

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
    let minions = minion_vitals(tables);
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
        assets,
    )?;
    let mut rows: HashMap<AssetId, BTreeSet<String>> = HashMap::new();
    for (minions, own) in &summoned {
        let of_spells: Vec<&SpellMobs> = own
            .spells
            .iter()
            .filter_map(|spell| spells.get(spell))
            .collect();
        let slices = own.slices.iter().filter_map(|path| assets.get(path));
        for asset in slices.chain(of_spells.iter().flat_map(|mobs| &mobs.spawned)) {
            rows.entry(*asset)
                .or_default()
                .extend(minions.iter().map(|row| (*row).to_owned()));
        }
        for (asset, own_row) in of_spells.iter().filter_map(|mobs| mobs.own.as_ref()) {
            let variants = minions.iter().filter(|row| is_variant(row, own_row));
            rows.entry(*asset)
                .or_default()
                .extend(variants.map(|row| (*row).to_owned()));
        }
    }
    for (asset, minions) in tree_minions(&of_casters, assets) {
        rows.entry(asset).or_default().extend(minions);
    }
    Ok(rows)
}

/// The minion rows of the slices that the behaviour trees of the creatures `casters` (the minion
/// rows of each slice asset) summon ([`TREE_SUMMONS`]), by slice asset.
fn tree_minions(
    casters: &HashMap<AssetId, BTreeSet<&str>>,
    assets: &HashMap<String, AssetId>,
) -> Vec<(AssetId, BTreeSet<String>)> {
    TREE_SUMMONS
        .iter()
        .filter_map(|(caster, summoned)| {
            let minions = casters.get(assets.get(*caster)?)?;
            Some((
                *assets.get(*summoned)?,
                minions.iter().map(|row| (*row).to_owned()).collect(),
            ))
        })
        .collect()
}

/// The creature slices that a spell makes.
#[derive(Debug, Default)]
struct SpellMobs {
    /// What its prefab spawns without a vitals row.
    spawned: BTreeSet<AssetId>,
    /// The prefab itself with its own vitals row, when it is a mob's slice.
    own: Option<(AssetId, String)>,
}

/// Whether vitals row `row` is a variant of row `base`: its name is that of `base` and more
/// (`Hercyne_Reindeer_Briar_Tangle_Raid_CutlassKeys_00` of `Hercyne_Reindeer_Briar_Tangle`).
fn is_variant(row: &str, base: &str) -> bool {
    row.to_lowercase()
        .strip_prefix(&base.to_lowercase())
        .is_some_and(|rest| rest.starts_with(NAME_SEPARATOR))
}

/// The vitals row of the slice whose root element is `root` when it is a mob: a creature slice
/// that is no object (a shield or a hazard that carries a vitals row).
fn mob_row(root: &Element) -> Option<String> {
    PrefabSlice::of(root)
        .filter(|slice| !slice.stands() || slice.has_damage_receiver())
        .map(|slice| slice.vitals_row.to_owned())
}

/// The creature slices that each of `spells` (lower case) makes, by spell; `assets` names the
/// asset of each slice path.
fn spell_spawns(
    source: &GameSource,
    tables: &Tables,
    spells: &BTreeSet<&String>,
    assets: &HashMap<String, AssetId>,
) -> Result<HashMap<String, SpellMobs>, ToolError> {
    let prefabs: HashMap<String, String> = tables
        .spell_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.spell_id.to_lowercase(), row))
        .filter(|(spell, _)| spells.contains(spell))
        .filter_map(|(spell, row)| Some((spell, prefab_slice(row.spell_prefab_path.as_deref())?)))
        .collect();
    let made: HashMap<String, (Vec<SpawnedAssets>, Option<String>)> =
        read_entries(source, &prefabs.values().cloned().collect())?
            .into_iter()
            .filter_map(|(path, bytes)| {
                let root = object_root(&bytes)?;
                Some((path, (spawners_without_a_row(&root), mob_row(&root))))
            })
            .collect();
    let aliases = alias_entries(
        source,
        made.values()
            .flat_map(|(spawners, _)| spawners)
            .filter_map(|(_, alias)| alias.as_ref()),
    )?;
    Ok(prefabs
        .into_iter()
        .filter_map(|(spell, prefab)| {
            let (spawners, own_row) = made.get(&prefab)?;
            let spawned = spawners
                .iter()
                .flat_map(|(slice, alias)| slices_of(slice, alias, &aliases))
                .collect();
            let own = assets.get(&prefab).copied().zip(own_row.clone());
            Some((spell, SpellMobs { spawned, own }))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use nw_formats::mannequin::GridAction;

    use nw_world::prefab_slices::{ALC, DAMAGE_RECEIVER, POSITION, VITALS};

    use super::*;
    use crate::slice_states::tests::{component, slice};

    /// `m_rowReference` of a vitals component.
    const VITALS_ROW: u32 = 0x9304_da38;

    #[test]
    fn a_tree_summons_its_slice_with_the_minion_rows_of_its_caster() {
        const CASTER: AssetId = [1; 16];
        const SUMMONED: AssetId = [2; 16];
        const MINION: &str = "Test_Minion";
        let (caster, summoned) = TREE_SUMMONS[0];
        let assets = HashMap::from([(caster.to_owned(), CASTER), (summoned.to_owned(), SUMMONED)]);
        let casters = HashMap::from([(CASTER, BTreeSet::from([MINION]))]);
        assert_eq!(
            tree_minions(&casters, &assets),
            [(SUMMONED, BTreeSet::from([MINION.to_owned()]))]
        );
        assert!(tree_minions(&HashMap::new(), &assets).is_empty());
    }

    #[test]
    fn a_spell_prefab_takes_a_variant_of_its_own_row_alone() {
        const TANGLE: &str = "Hercyne_Reindeer_Briar_Tangle";
        assert!(is_variant(
            "Hercyne_Reindeer_Briar_Tangle_Raid_CutlassKeys_00",
            TANGLE
        ));
        assert!(!is_variant("Damned_Priest_Hound_65", "Wolf"));
        assert!(!is_variant("Hercyne_Reindeer_Briar_Tangles", TANGLE));
        assert!(!is_variant(TANGLE, TANGLE), "its own row");
    }

    #[test]
    fn a_spell_prefab_that_is_a_creature_is_a_mob_and_an_object_is_none() {
        let mob = Some("Test_Minion".to_owned());
        let vitals_row = Element::with_value(VITALS_ROW, b"Test_Minion".to_vec());
        let prefab = |place, others: Vec<Element>| {
            let mut components = vec![
                component(place, 1, Vec::new()),
                component(VITALS, 2, vec![vitals_row.clone()]),
            ];
            components.extend(others);
            slice(true, components)
        };
        assert_eq!(mob_row(&prefab(ALC, Vec::new())), mob);
        assert_eq!(
            mob_row(&prefab(
                POSITION,
                vec![component(DAMAGE_RECEIVER, 3, Vec::new())]
            )),
            mob
        );
        assert_eq!(mob_row(&prefab(POSITION, Vec::new())), None);
        assert_eq!(
            mob_row(&slice(true, vec![component(ALC, 1, Vec::new())])),
            None
        );
    }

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
