// SPDX-License-Identifier: AGPL-3.0-or-later
//! what the moves and the shots of the creatures bring out: things
//! ([`nw_content::tree_things::BROUGHT_THINGS`]) and the creatures of an area spawner clip.
//!
//! a `SpawnSlice` clip names the slice and the number of one of the places of the creature's own
//! area spawner, which names no slice. a shot turns a spawner of its slice on where it lands
//! (`m_onProjectileCollisionEvent`), or names it as what comes of a hit (`m_spawnOnHitAsset`).
//!
//! Observed (retail):
//! - 968: the acid of the sandworm stood on her places 3 to 8, the master of her targets on 2.
//! - 889: the three weak points of the ice boss stood on his places 0 to 2, at his size of 0.8.
//! - 548: an unstable tissue of Fulgoris came as her shot landed (1790426828048).
//! - 893, 901, 897: each call of a damned priest brought the 2 hounds of its clip's `SpawnCount`,
//!   the arena dryad beast its 5 fiends on 5 places, Fulgoris 3 fiends on its one place.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use nw_ai::data::{
    AiData, BroughtPlace, BroughtThings, SPAWN_SLICE_AREA, SPAWN_SLICE_CLIP, SPAWN_SLICE_PARAM,
};
use nw_ai::value::NameId;
use nw_content::spell_slices::SliceMark;
use nw_content::tree_things::{SPAWNED_BY_CODE, comes_of_a_shot, is_brought_thing};
use nw_formats::mannequin::pak_path;
use nw_formats::objectstream::Element;
use nw_world::level_script::{ScriptEntity, slice_script};
use nw_world::slice_triggers::TriggerEvent;

use super::{AiDataReport, read_entries, slice_assets, slice_root};
use crate::error::ToolError;
use crate::minions::PARAM_ON;
use crate::source::GameSource;
use crate::spell_slices::spawn_marks;

/// the thing that the shot of slice `root` brings where it lands
pub(super) fn landing_thing(root: &Element) -> Option<[u8; 16]> {
    let script = slice_script(root).ok()?;
    let brought = |own: &ScriptEntity| {
        let slice = own.spawner.as_ref()?.slice.as_ref()?;
        comes_of_a_shot(&pak_path(&slice.path)).then_some(slice.guid)
    };
    let mut landings = script.entities.iter().filter_map(|own| own.collision);
    let turned_on = landings.find_map(|(entity, event)| {
        let own = script.entity(entity)?;
        brought(own).filter(|_| event == TriggerEvent::Activate)
    });
    // else the landing reaches it another way: by a trigger (the ice blast), by a delay in
    // between (Morgaine's potion) or with no entity named (the ball of Isabella)
    let waits = |own: &&ScriptEntity| own.spawner.as_ref().is_some_and(|own| own.on_trigger);
    turned_on.or_else(|| script.entities.iter().filter(waits).find_map(brought))
}

/// the thing that the slice `root` of a shot's impact brings as it comes: the pellet of the
/// sandworm
pub(super) fn comes_with(root: &Element) -> Option<[u8; 16]> {
    let script = slice_script(root).ok()?;
    let mut spawners = script
        .entities
        .iter()
        .filter_map(|own| own.spawner.as_ref());
    spawners.find_map(|own| {
        let slice = own.slice.as_ref().filter(|_| own.on_initialize)?;
        comes_of_a_shot(&pak_path(&slice.path)).then_some(slice.guid)
    })
}

/// the thing of the slice `path` of asset `guid` that a shot names as what comes of its hit
pub(super) fn hit_thing(path: &str, guid: [u8; 16]) -> Option<[u8; 16]> {
    comes_of_a_shot(&pak_path(path)).then_some(guid)
}

/// whether a clip with `params` is one of the area spawner of its creature
fn of_area_spawner(data: &AiData, params: &[(NameId, NameId)]) -> bool {
    params
        .iter()
        .any(|(name, value)| data.name(*name) == SPAWN_SLICE_AREA && data.name(*value) == PARAM_ON)
}

/// the pak paths of the slices of the creatures of `data`
fn creature_slices(data: &AiData) -> HashSet<String> {
    data.archetypes
        .iter()
        .map(|creature| pak_path(data.name(creature.slice)))
        .collect()
}

/// the things and creatures that the clips of `data` name, by the text of the clip, with their pak
/// path; `creatures` are the slices of the creatures
fn named_things(data: &AiData, creatures: &HashSet<String>) -> BTreeMap<NameId, String> {
    let (Some(clip), Some(param)) = (
        data.name_id(SPAWN_SLICE_CLIP),
        data.name_id(SPAWN_SLICE_PARAM),
    ) else {
        return BTreeMap::new();
    };
    let brought = |path: &str, area: bool| {
        is_brought_thing(path)
            || area && creatures.contains(path) && !SPAWNED_BY_CODE.contains(&path)
    };
    data.cage_actions
        .iter()
        .flat_map(|action| action.variants.iter().chain(&action.weapon_variants))
        .flat_map(|variant| &variant.windows)
        .filter(|window| window.kind == clip)
        .filter_map(|window| {
            let (_, slice) = window.params.iter().find(|(name, _)| *name == param)?;
            let path = pak_path(data.name(*slice));
            brought(&path, of_area_spawner(data, &window.params)).then_some((*slice, path))
        })
        .collect()
}

/// what the clips of each creature of `data` bring, and its numbered places
pub(super) fn brought_things(
    source: &GameSource,
    data: &AiData,
    report: &mut AiDataReport,
) -> Result<Vec<BroughtThings>, ToolError> {
    let things = named_things(data, &creature_slices(data));
    let paths: BTreeSet<String> = things.values().cloned().collect();
    let assets = slice_assets(source, &paths, report)?;
    let slices_of = |grid: u32| -> Vec<(NameId, [u8; 16])> {
        let actions = &data.grids[grid as usize].actions;
        let named: BTreeSet<NameId> = actions
            .iter()
            .map(|(_, action)| &data.cage_actions[*action as usize])
            .flat_map(|action| action.variants.iter().chain(&action.weapon_variants))
            .flat_map(|variant| &variant.windows)
            .flat_map(|window| window.params.iter().map(|(_, value)| *value))
            .collect();
        let known = things.iter().filter(|(name, _)| named.contains(name));
        known
            .filter_map(|(name, path)| Some((*name, *assets.get(path)?)))
            .collect()
    };
    let mut brought: Vec<BroughtThings> = Vec::new();
    for (archetype, creature) in (0_u32..).zip(&data.archetypes) {
        let slices = creature.grid.map(slices_of).unwrap_or_default();
        if !slices.is_empty() {
            brought.push(BroughtThings {
                archetype,
                slices,
                places: Vec::new(),
            });
        }
    }
    let slice_of = |own: &BroughtThings| {
        let creature = &data.archetypes[own.archetype as usize];
        data.name(creature.slice).to_owned()
    };
    let creatures: HashSet<String> = brought.iter().map(slice_of).collect();
    let bytes = read_entries(source, &creatures)?;
    for own in &mut brought {
        let path = slice_of(own);
        let root = bytes
            .get(&path)
            .ok_or_else(|| "not in the paks".to_owned())
            .and_then(|bytes| slice_root(bytes));
        match root {
            Ok(root) => {
                let marks = spawn_marks(&root).into_iter();
                let place = |mark: SliceMark| BroughtPlace {
                    at: mark.at,
                    yaw_rad: mark.yaw_rad,
                };
                own.places = marks.map(place).collect();
                if own.places.is_empty() {
                    let reason = "its clips bring things and it has no numbered place".to_owned();
                    report.skipped.insert(format!("{path}: places"), reason);
                }
            }
            Err(reason) => {
                report.skipped.insert(format!("{path}: places"), reason);
            }
        }
    }
    Ok(brought)
}

#[cfg(test)]
mod tests {
    use nw_ai::build::Build;
    use nw_ai::data::{FragmentLength, ProcWindow};
    use nw_world::level_script::{PREFAB_SPAWNER_TYPE, PROJECTILE_COMPONENT_TYPE};

    use super::super::tests::asset_value;
    use super::*;
    use crate::slice_states::tests::{component, element, slice_of};

    const TISSUE: &str = "slices/characters/spellslices/fulgoris_unstable_tissue.dynamicslice";
    const ASSET: [u8; 16] = [7; 16];
    /// `Activate` of an event
    const ACTIVATE: u32 = 2;

    /// a shot whose landing does `event` to its spawner of `slice`
    fn shot(slice: &str, event: u32) -> Element {
        const SHOT: u64 = 1;
        const SPAWNER: u64 = 2;
        let entity = element("id", &SPAWNER.to_be_bytes(), Vec::new());
        let lands = element(
            "m_onProjectileCollisionEvent",
            &[],
            vec![
                element("m_entityRef", &[], vec![entity]),
                element("m_type", &event.to_be_bytes(), Vec::new()),
            ],
        );
        let names = asset_value("m_sliceAsset", ASSET, slice);
        slice_of(vec![
            (
                SHOT,
                true,
                vec![component(PROJECTILE_COMPONENT_TYPE, 1, vec![lands])],
            ),
            (
                SPAWNER,
                false,
                vec![component(PREFAB_SPAWNER_TYPE, 0, vec![names])],
            ),
        ])
    }

    /// `fulgoris_tissue_projectile`
    #[test]
    fn a_shot_brings_its_thing_where_it_lands() {
        assert_eq!(landing_thing(&shot(TISSUE, ACTIVATE)), Some(ASSET));
        assert_eq!(landing_thing(&shot(TISSUE, ACTIVATE + 1)), None);
        let other = "slices/characters/swamp_fiend.dynamicslice";
        assert_eq!(landing_thing(&shot(other, ACTIVATE)), None);
    }

    /// `isabella_phase1_shattering_spell_ball`: its collision names no entity
    #[test]
    fn a_shot_without_a_target_brings_what_waits_for_a_trigger() {
        const MOUND: &str = "slices/characters/bt/test_corruption_mound.dynamicslice";
        let names = asset_value("m_sliceAsset", ASSET, MOUND);
        let waits = element("m_spawnOnTrigger", &[1], Vec::new());
        let spawner = component(PREFAB_SPAWNER_TYPE, 0, vec![names, waits]);
        let ball = slice_of(vec![(1, true, vec![spawner])]);
        assert_eq!(landing_thing(&ball), Some(ASSET));
    }

    /// `sandworm_arenaencounter_wormpellet_projectile_rapid_aoe`
    #[test]
    fn an_impact_brings_what_its_spawner_makes_as_it_comes() {
        const PELLET: &str =
            "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_wormpellet.dynamicslice";
        let names = asset_value("m_sliceAsset", ASSET, PELLET);
        let at_once = element("m_spawnOnInitialize", &[1], Vec::new());
        let spawner = component(PREFAB_SPAWNER_TYPE, 0, vec![names, at_once]);
        let aoe = slice_of(vec![(1, true, vec![spawner])]);
        assert_eq!(comes_with(&aoe), Some(ASSET));
        assert_eq!(comes_with(&shot(PELLET, ACTIVATE)), None);
    }

    /// `m_spawnOnHitAsset` of the fireball of the fire champion
    #[test]
    fn a_hit_picture_comes_as_a_thing() {
        const IMPACT: &str = "slices/characters/spellslices/evilknight_firechampion/evil_knight_fire_champion_fireball_impact.dynamicslice";
        assert_eq!(hit_thing(IMPACT, ASSET), Some(ASSET));
        assert_eq!(hit_thing(TISSUE, ASSET), Some(ASSET));
        // the pearl of the empress names a creature
        let pedestal = nw_content::tree_things::LANDING_CREATURES[0];
        assert_eq!(hit_thing(pedestal, ASSET), Some(ASSET));
        assert_eq!(hit_thing("slices/a.dynamicslice", ASSET), None);
    }

    /// `Attack_EmpowerSpell_Intro` of the ice boss writes the name with backslashes
    #[test]
    fn a_clip_names_a_thing_in_the_text_of_the_game() {
        const NAME: &str = "slices\\Characters\\SpellSlices\\Ice_Torso_Boss_Weakpoint.dynamicslice";
        const HOUND: &str = "slices/characters/priest_lesser_damned_hound.dynamicslice";
        let mut build = Build::default();
        let (clip, param) = (build.name(SPAWN_SLICE_CLIP), build.name(SPAWN_SLICE_PARAM));
        let (own, hound) = (build.name(NAME), build.name(HOUND));
        let window = |slice| ProcWindow {
            kind: clip,
            start_s: 0.0,
            end_s: None,
            params: vec![(param, slice)],
            shapes: Vec::new(),
        };
        let windows = vec![window(own), window(hound)];
        let length = FragmentLength::Seconds(1.0);
        build.action("Attack_EmpowerSpell_Intro", length, Vec::new(), windows);
        let path = "slices/characters/spellslices/ice_torso_boss_weakpoint.dynamicslice";
        let things = BTreeMap::from([(own, path.to_owned())]);
        assert_eq!(named_things(&build.data, &HashSet::new()), things);
    }

    /// `PRIEST_Summon_Hounds` names its hound with `UseAreaSpawner`; our own code brings the
    /// beetle of `Swarmancer_CommandMinion`
    #[test]
    fn a_clip_of_an_area_spawner_names_a_creature() {
        const HOUND: &str = "slices/characters/priest_lesser_damned_hound.dynamicslice";
        const BEETLE: &str = "slices/characters/withered_beetle_minion.dynamicslice";
        let mut build = Build::default();
        let (clip, param) = (build.name(SPAWN_SLICE_CLIP), build.name(SPAWN_SLICE_PARAM));
        let (area, on) = (build.name(SPAWN_SLICE_AREA), build.name(PARAM_ON));
        let (hound, beetle) = (build.name(HOUND), build.name(BEETLE));
        let window = |slice| ProcWindow {
            kind: clip,
            start_s: 0.0,
            end_s: None,
            params: vec![(param, slice), (area, on)],
            shapes: Vec::new(),
        };
        let windows = vec![window(hound), window(beetle)];
        let length = FragmentLength::Seconds(1.0);
        build.action("PRIEST_Summon_Hounds", length, Vec::new(), windows);
        let creatures = HashSet::from([HOUND.to_owned(), BEETLE.to_owned()]);
        let named = BTreeMap::from([(hound, HOUND.to_owned())]);
        assert_eq!(named_things(&build.data, &creatures), named);
    }
}
