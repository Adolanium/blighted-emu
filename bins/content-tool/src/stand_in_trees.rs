// SPDX-License-Identifier: AGPL-3.0-or-later
//! Trees that neither Server.pak nor the client holds, built from held trees.
//!
//! `damned_firstmate_2h_anchor_basebehavior` (First Mate Janszoon,
//! `Corrupted_Sailor_StarterBeach_Named_00`) is missing. In the retail new-character run he
//! attacks with `Attack_Far_2H_Axe_01`, `Attack_Close_2H_Axe_04` and once with
//! `Officer_AnchorToss` (capture 1246273 ms, the player 8.7 m away, right after
//! `Attack_Close_2H_Axe_04`). No held tree holds all three. His tree is built from two (Inferred,
//! the base chosen by the user 2026-09-26, the toss added on the user's request 2026-10-30):
//!
//! - the damned great axeman's `damned_2h_melee_basebehavior`, which holds the two axe attacks;
//! - with, first in its combat selector, the toss of the undead officer's `FarRange` branch
//!   (target at 6 to 10 m and visible: lock the target and throw the anchor, a 6 to 9 s
//!   cooldown), the only toss of the held trees whose range holds the retail 8.7 m. The branch's
//!   other choices (the officer's ocean shield, anchor dash and run attack) are left out: the
//!   retail Janszoon showed none of them. The officer throws only at difficulty tier 2 or more;
//!   Janszoon's slice sets tier 1 and he threw in retail, so that one condition is left out too;
//! - with, first in the close range selector, the officer's close `SpellCDCheck` branch: the
//!   anchor slam behind its `SpellCD` cooldown (10 to 14 s at his tier). A second retail fight
//!   (the Linux main quest playthrough, part 1, 819480 ms) shows `Officer_AnchorSlam` right after
//!   `Attack_Combo_GreatAxeman_3`. The branch's ocean shield is left out (no retail fight shows
//!   it). Its place in the selector is Inferred. The branch stays inside the officer's own
//!   `CloseRange` condition (target within 3 m): the slam does not move him in.

use std::collections::{BTreeMap, HashMap, HashSet};

use nw_ai::classes::{Class, class_of};
use nw_ai::data::{Archetype, CageAction, DamageTableRows, Grid, ProcWindow};
use nw_ai::decode::{DecodeError, TreeDecoder};
use nw_ai::node::{
    ActionTarget, AssetRef, CageParams, CooldownOverride, CooldownSpec, FactOp, Gates, Motion,
    NavRayCast, NavigationParams, Node, NodeId, NodeKind, SelectionMethod, StrafeParams,
    TargetLimits, TrackerParams,
};
use nw_ai::value::{CompareOp, Condition, ConditionGroup, KeyId, NameId, Param, Value};
use nw_formats::objectstream::{Element, lowercase_crc32, parse_object_stream};

use crate::fight_report::{Removal, RemovedMoves, strikes};
use crate::measured_fights::{
    AtRandomPlayer, FightPhase, Interlude, Mark, MeasuredAttack, MeasuredFight, MeasuredRound,
    interlude, measured_fight, timed_rounds,
};
use crate::player_attacks::CAST_CLIP;
use crate::unseen_moves::never_picked;
use crate::wipes::{Wipes, windows_of};

mod meal;

use self::meal::{CALL_TASK, Meal, called_meatbag, vampire_meal};

/// Janszoon's missing tree.
pub const JANSZOON_TREE: &str =
    "sharedassets/ai/behaviortrees/damned/damned_firstmate_2h_anchor_basebehavior.behaviortree";
/// The damned great axeman's base behavior.
const GREAT_AXEMAN_TREE: &str =
    "sharedassets/ai/behaviortrees/damned/damned_2h_melee_basebehavior.behaviortree";
/// The undead officer's combat behavior, which holds the anchor toss.
const OFFICER_COMBAT_TREE: &str =
    "sharedassets/ai/behaviortrees/undead/undead_officer_combatbehavior.behaviortree";
/// The great axeman's combat sub-tree (its `Tree` name, lower case).
const GREAT_AXEMAN_COMBAT: &str = "damnedgreataxeman_combatbehavior";
/// The selector of the combat sub-tree that picks the range branch.
const COMBAT_SELECTOR: &str = "Combat";
/// The officer's branch for a target at 6 to 10 m.
const TOSS_BRANCH: &str = "FarRange";
/// The selector of [`TOSS_BRANCH`].
const TOSS_SELECTOR: &str = "FarSelector";
/// The officer's tier check inside [`TOSS_SELECTOR`], above the toss.
const TIER_CHECK: &str = "MediumDifficultyCheck";
/// The key of the tier condition.
const TIER_KEY: &str = "Difficulty_Tier";
/// The officer's branch for a target within 3 m (`Target_Dist <= 3.0`), which holds
/// [`SLAM_BRANCH`].
const SLAM_RANGE: &str = "CloseRange";
/// The officer's close range branch that slams behind `SpellCD`.
const SLAM_BRANCH: &str = "SpellCDCheck";
/// The selector of [`SLAM_BRANCH`] that picks the shield or the slam.
const SLAM_SELECTOR: &str = "SpellSelector";
/// The slam's CAGE task.
const SLAM_TASK: &str = "Officer_AnchorSlam_CAGE_Task";
/// The great axeman's close range branch of its combat selector.
const CLOSE_RANGE: &str = "CloseMeleeRange";
/// The selector of [`CLOSE_RANGE`].
const CLOSE_SELECTOR: &str = "CloseAttackSel";

pub(crate) const NAME: &str = "Name";
const ROOT: &str = "Root";
pub(crate) const CHILDREN: &str = "Children";
const CHILD: &str = "Child";
pub(crate) const ENTRY_CONDITIONS: &str = "EntryConditions";
const CONDITIONS: &str = "Conditions";
const BASE_CLASS: &str = "BaseClass1";

/// Why a stand-in tree cannot be built.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StandInError {
    /// A tree it is built from is not in Server.pak.
    #[error("stand-in tree {tree}: {from} is not in Server.pak")]
    MissingSource {
        /// The tree to build.
        tree: &'static str,
        /// The missing source tree.
        from: &'static str,
    },
    /// A source tree does not parse.
    #[error("stand-in tree {tree}: {from} does not parse: {reason}")]
    Parse {
        /// The tree to build.
        tree: &'static str,
        /// The source tree.
        from: &'static str,
        /// Why.
        reason: String,
    },
    /// A node it edits is not where the source trees had it.
    #[error("stand-in tree {tree}: {what} not found")]
    Shape {
        /// The tree to build.
        tree: &'static str,
        /// The node or field.
        what: &'static str,
    },
}

/// The stand-in trees (path and `Tree` root) built from the Server.pak tree `entries` (path
/// and ObjectStream bytes).
///
/// # Errors
///
/// Returns [`StandInError`] when a source tree is missing or not in its known shape.
pub fn stand_in_trees(
    entries: &[(String, Vec<u8>)],
) -> Result<Vec<(&'static str, Element)>, StandInError> {
    Ok(vec![(JANSZOON_TREE, janszoon_tree(entries)?)])
}

fn janszoon_tree(entries: &[(String, Vec<u8>)]) -> Result<Element, StandInError> {
    let shape = |what| StandInError::Shape {
        tree: JANSZOON_TREE,
        what,
    };
    let mut root = source(entries, GREAT_AXEMAN_TREE)?;
    let officer = source(entries, OFFICER_COMBAT_TREE)?;
    let mut toss = branch(&officer, TOSS_BRANCH, None).ok_or_else(|| shape(TOSS_BRANCH))?;
    if keep_one_choice(&mut toss, TOSS_SELECTOR, &|node| {
        node_name(node) == Some(TIER_CHECK)
    }) != 1
    {
        return Err(shape(TOSS_SELECTOR));
    }
    let mut slam =
        branch(&officer, SLAM_BRANCH, Some(SLAM_TASK)).ok_or_else(|| shape(SLAM_BRANCH))?;
    if keep_one_choice(&mut slam, SLAM_SELECTOR, &|node| {
        holds_text(node, SLAM_TASK)
    }) != 1
    {
        return Err(shape(SLAM_SELECTOR));
    }
    // The slam keeps the officer's own range: the great axeman's close range is 4 m, and the
    // slam does not move him in (its homing clip: `MoveToTarget` false). Picked at up to 4 m it
    // did not reach a player 2.6 to 3.9 m away (live 2026-11-26 00:21 to 00:23).
    let mut slam_in_range =
        branch(&officer, SLAM_RANGE, Some(SLAM_TASK)).ok_or_else(|| shape(SLAM_RANGE))?;
    slam_in_range
        .children
        .first_mut()
        .and_then(|node| field_mut(node, CHILD))
        .ok_or_else(|| shape(SLAM_RANGE))?
        .children
        .clone_from(&slam.children);
    let slam = slam_in_range;
    let mut tier_conditions = 0;
    for_each_mut(&mut toss, &mut |element| {
        if node_name(element) != Some(TIER_CHECK) {
            return;
        }
        let Some(list) =
            field_mut(element, ENTRY_CONDITIONS).and_then(|group| field_mut(group, CONDITIONS))
        else {
            return;
        };
        let before = list.children.len();
        list.children
            .retain(|condition| !holds_text(condition, TIER_KEY));
        tier_conditions += before - list.children.len();
    });
    if tier_conditions != 1 {
        return Err(shape(TIER_KEY));
    }
    let mut grafts = 0;
    let mut slams = 0;
    for_each_mut(&mut root, &mut |element| {
        let is_combat_tree = class_of(&element.type_id) == Some(Class::Tree)
            && field(element, NAME)
                .and_then(text)
                .is_some_and(|name| name.to_lowercase().contains(GREAT_AXEMAN_COMBAT));
        if !is_combat_tree {
            return;
        }
        let Some(list) = field_mut(element, ROOT)
            .and_then(|pointer| pointer.children.first_mut())
            .filter(|node| node_name(node) == Some(COMBAT_SELECTOR))
            .and_then(|selector| field_mut(selector, CHILDREN))
        else {
            return;
        };
        list.children.insert(0, toss.clone());
        grafts += 1;
        let close_choices = list
            .children
            .iter_mut()
            .filter_map(|pointer| pointer.children.first_mut())
            .filter(|node| node_name(node) == Some(CLOSE_RANGE))
            .filter_map(|node| field_mut(node, CHILD))
            .filter_map(|pointer| pointer.children.first_mut())
            .filter(|node| node_name(node) == Some(CLOSE_SELECTOR))
            .filter_map(|selector| field_mut(selector, CHILDREN));
        for choices in close_choices {
            choices.children.insert(0, slam.clone());
            slams += 1;
        }
    });
    if grafts == 0 {
        return Err(shape(GREAT_AXEMAN_COMBAT));
    }
    if slams != grafts {
        return Err(shape(CLOSE_SELECTOR));
    }
    Ok(root)
}

/// A copy of the first node pointer under `tree` whose node is named `name` and, with `task`,
/// holds that CAGE task.
fn branch(tree: &Element, name: &str, task: Option<&str>) -> Option<Element> {
    find(tree, &|element| {
        class_of(&element.type_id) == Some(Class::NodePtr)
            && element.children.first().is_some_and(|node| {
                node_name(node) == Some(name) && task.is_none_or(|task| holds_text(node, task))
            })
    })
    .cloned()
}

/// Keeps, in every selector named `selector` under `branch`, only the choices whose node `keep`
/// accepts; the number of choices kept.
fn keep_one_choice(branch: &mut Element, selector: &str, keep: &dyn Fn(&Element) -> bool) -> usize {
    let mut kept = 0;
    for_each_mut(branch, &mut |element| {
        if node_name(element) != Some(selector) {
            return;
        }
        if let Some(list) = field_mut(element, CHILDREN) {
            list.children
                .retain(|pointer| pointer.children.first().is_some_and(keep));
            kept += list.children.len();
        }
    });
    kept
}

/// The parsed `Tree` root of the Server.pak tree `path`.
fn source(entries: &[(String, Vec<u8>)], path: &'static str) -> Result<Element, StandInError> {
    let (_, bytes) =
        entries
            .iter()
            .find(|(known, _)| known == path)
            .ok_or(StandInError::MissingSource {
                tree: JANSZOON_TREE,
                from: path,
            })?;
    parse_object_stream(bytes).map_err(|error| StandInError::Parse {
        tree: JANSZOON_TREE,
        from: path,
        reason: error.to_string(),
    })
}

/// The field `name` of `element`, its base classes included.
pub(crate) fn field<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    let crc = lowercase_crc32(name);
    let base = lowercase_crc32(BASE_CLASS);
    element
        .children
        .iter()
        .find_map(|child| match child.name_crc {
            Some(known) if known == crc => Some(child),
            Some(known) if known == base => field(child, name),
            _ => None,
        })
}

/// The field `name` of `element`, its base classes included, to change.
pub(crate) fn field_mut<'a>(element: &'a mut Element, name: &str) -> Option<&'a mut Element> {
    let crc = lowercase_crc32(name);
    let base = lowercase_crc32(BASE_CLASS);
    let index = element.children.iter().position(|child| {
        child.name_crc == Some(crc)
            || (child.name_crc == Some(base) && field(child, name).is_some())
    })?;
    let child = &mut element.children[index];
    if child.name_crc == Some(crc) {
        Some(child)
    } else {
        field_mut(child, name)
    }
}

/// The text of a string element.
pub(crate) fn text(element: &Element) -> Option<&str> {
    (class_of(&element.type_id) == Some(Class::String))
        .then(|| std::str::from_utf8(&element.value).ok())
        .flatten()
}

/// The `Name` of a node class element; `None` for the base class parts inside one.
pub(crate) fn node_name(node: &Element) -> Option<&str> {
    if node.name_crc == Some(lowercase_crc32(BASE_CLASS)) {
        return None;
    }
    field(node, NAME).and_then(text)
}

/// Whether a string element under `element` holds `wanted`.
pub(crate) fn holds_text(element: &Element, wanted: &str) -> bool {
    text(element) == Some(wanted)
        || element
            .children
            .iter()
            .any(|child| holds_text(child, wanted))
}

/// The first element under `element` (itself included, depth first) that `test` accepts.
fn find<'a>(element: &'a Element, test: &dyn Fn(&Element) -> bool) -> Option<&'a Element> {
    if test(element) {
        return Some(element);
    }
    element.children.iter().find_map(|child| find(child, test))
}

/// Calls `visit` on `element` and every element under it, parents first.
pub(crate) fn for_each_mut(element: &mut Element, visit: &mut dyn FnMut(&mut Element)) {
    visit(element);
    for child in &mut element.children {
        for_each_mut(child, visit);
    }
}

/// Tutorial trees whose mobs run their measured retail script (`nw_sim_core::ChaseBrain`):
/// never bind a stand-in tree for them, or the tutorial script would be replaced.
const FTUE_SCRIPTED_TREES: [&str; 3] = [
    "sharedassets/ai/behaviortrees/drowned/ftue/drowned_qte_basebehavior.behaviortree",
    "sharedassets/ai/behaviortrees/legion/legion_ftue/legion_ftue_basebehavior.behaviortree",
    "sharedassets/ai/behaviortrees/quest_npcs/ftue_thorpe_v2/ftue_thorpe_v2_basebehavior.behaviortree",
];

/// Missing trees whose exact sibling base tree exists in `Server.pak` (Inferred: newer
/// parameter-override or solo variants of a creature family whose base tree Server.pak holds).
///
/// A tree is a sibling only when it picks the creature's own attacks. The Hercyne gorilla and
/// the catacombs elemental gorilla are not here: the held gorilla trees pick none of the first
/// one's Hercyne attacks (its base tree waits for an elemental phase), and the elemental one
/// only runs at the target and destroys itself. In 16 retail fights they attacked 73 times
/// (Observed); in play with these trees they never did.
const SIBLING_TREES: [(&str, &str); 17] = [
    (
        "sharedassets/ai/behaviortrees/rat/rat_plaguerat_base_overrides.behaviortree",
        "sharedassets/ai/behaviortrees/rat/rat_plaguerat_base.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/prey/fox/fox_base.behaviortree",
        "sharedassets/ai/behaviortrees/prey/prey_base.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/predator/lion/lion_diver.behaviortree",
        "sharedassets/ai/behaviortrees/predator/lion/lion_base.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/catacombs/ancientguardianheavy_boss/catacombs_ancientguardianheavyboss_base_overrides.behaviortree",
        "sharedassets/ai/behaviortrees/ancientguardian/ancientguardian_heavyboss_basebehavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/catacombs/dryadsiren_boss/catacombs_dryadsirenboss_base_overrides.behaviortree",
        "sharedassets/ai/behaviortrees/dryad_siren/dryadsiren_basebehavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/catacombs/nagacorrupted_boss/catacombs_naga_corrupted_base_overrides.behaviortree",
        "sharedassets/ai/behaviortrees/naga/naga_basebehavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/dynasty_empress/soultrialversion/empress_solo_base_behavior.behaviortree",
        "sharedassets/ai/behaviortrees/dynasty_empress/empress_base_behavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/isabella/isabella_solo_msq2.3/isabella_solomsq2_base_behavior.behaviortree",
        "sharedassets/ai/behaviortrees/isabella/isabella_base_behavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/medea/medea_console_basebehavior.behaviortree",
        "sharedassets/ai/behaviortrees/medea/medea_basebehavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/medusa/medusa_maze_basebehavior.behaviortree",
        "sharedassets/ai/behaviortrees/medusa/medusa_basebehavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/hercyne/hercyne_pounce_base_behavior.behaviortree",
        "sharedassets/ai/behaviortrees/hercyne/hercyne_base_behavior.behaviortree",
    ),
    // The Lost Legacy trial boss (`Lost_Monarch`): its base tree's
    // `Lost_Monarch_EncounterBehavior` picks its branch from `$Boss_Phase` 0 to 4, the five
    // `Boss_Phase` entries of the boss's phase data.
    (
        "sharedassets/ai/behaviortrees/lostknight/lost_monarch_instance_basebehavior.behaviortree",
        "sharedassets/ai/behaviortrees/lostknight/lost_monarch_basebehavior.behaviortree",
    ),
    // The two turrets of the season trial's Ice Guardian: Server.pak holds the files of these very
    // names one folder deeper (Observed). The boss's own file lies there too, but its tree starts
    // no attack until it finds the `RuneInteraction` object of its encounter, and trees see mobs
    // only.
    (
        "sharedassets/ai/behaviortrees/seasons/season_04/season_04_ag_iceguardian_cturret.behaviortree",
        "sharedassets/ai/behaviortrees/seasons/season_04/season_04_ag_iceguardian/season_04_ag_iceguardian_cturret.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/seasons/season_04/season_04_ag_iceguardian_rturret.behaviortree",
        "sharedassets/ai/behaviortrees/seasons/season_04/season_04_ag_iceguardian/season_04_ag_iceguardian_rturret.behaviortree",
    ),
    // the sleep cloud of the broodmother walks to its target, and nothing else (Observed: 121 cards
    // in 981, 999 and 1018, 1.76 m/s; the `RunToTarget` of its slice is 1.75)
    (
        "sharedassets/ai/behaviortrees/hercyne/broodmother/hercyne_broodmothersleepcloud_base_behavior.behaviortree",
        SWARM_TREE,
    ),
    // the sun and the razing beam of the scarab's world boss: their slices have the beams of the
    // dungeon's, by the same names (Inferred: no recording has them)
    (
        "sharedassets/ai/behaviortrees/anubianscarab/worldboss/lotusscarab_worldboss_ability_ancient_sun_behavior.behaviortree",
        "sharedassets/ai/behaviortrees/anubianscarab/lotusscarab_ability_ancient_sun_behavior.behaviortree",
    ),
    (
        "sharedassets/ai/behaviortrees/anubianscarab/worldboss/lotusscarab_worldboss_ability_razing_beam_behavior.behaviortree",
        "sharedassets/ai/behaviortrees/anubianscarab/lotusscarab_ability_razing_beam_behavior.behaviortree",
    ),
];

/// Trees that start no attack until they find a thing which their encounter places, while trees
/// see mobs only: the creature gets a grid-built tree in their place.
///
/// the ice guardian's solo trial: a `RuneInteraction` object (Observed: one alert, then it stood)
const WAITING_TREES: [&str; 1] = [
    "sharedassets/ai/behaviortrees/seasons/season_04/season_04_ag_iceguardian/season_04_ag_iceguardian_solo_base_behavior.behaviortree",
];

/// Name fragments of the middle of an attack: the creature runs on to its target until it is
/// there.
const RUN_TASK_MARKERS: [&str; 4] = ["_loop_", "_move_", "_nav_", "_run_"];
/// Name fragments of the start and of the end of an attack in parts.
const START_TASK_MARKERS: [&str; 2] = ["_start_", "_intro_"];
const END_TASK_MARKERS: [&str; 2] = ["_end_", "_outro_"];
/// The longest such run: the fail timeout of the held trees' own (`Attack_Teleport_AOE_Loop`).
const ATTACK_RUN_MOST_S: f32 = 5.0;
/// longer than the tick between both rounds of [`end_by_distance`], shorter than any pause of it
const END_TURN_S: f32 = 1.0;
/// the game's own profile that picks one random enemy, and its guid
const RANDOM_ENEMY_PROFILE: &str =
    "sharedassets/ai/targeting/spellcurves/random_detected_enemy.curveconfiglist";
const RANDOM_ENEMY_PROFILE_GUID: u128 = 0xf95c_2910_e080_5e26_8cdd_c8e8_00a4_c41f;
/// the pick of a mark by its tag, as the tree of the gruntmaster has it
const RANDOM_ALLY_PROFILE: &str = "sharedassets/ai/targeting/randomally.curveconfiglist";
const RANDOM_ALLY_PROFILE_GUID: u128 = 0xb057_0392_85eb_5086_af39_a6b3_31d9_8fd0;

/// the tree of the seraph's torrent, a thing of a spell; `Server.pak` lacks it
const TORRENT_TREE: &str =
    "sharedassets/ai/behaviortrees/inquisitor/inquisitor_seraphim_torrent_behavior.behaviortree";
/// the tree of a ghost's swarm: one node that walks to its target
const SWARM_TREE: &str = "sharedassets/ai/behaviortrees/ghost/plague_swarm_base.behaviortree";
/// how fast the torrent goes to its player, more than the 5.0 of its slice's `RunToTarget`, so its
/// tree sets it. Observed (retail, 33 torrents of five recordings, as
/// `quest_28005-SQ-The-Heartless-Seraph`, unix ms 1792434556147): 5.7 to 6.7 m/s
const TORRENT_MPS: f32 = 6.0;

/// the tree of the archer that the baroness's memory brings; `Server.pak` lacks it
const MEMORY_ARCHER_TREE: &str =
    "sharedassets/ai/behaviortrees/upyr/upyr_baroness_archermemory_basebehavior.behaviortree";
/// its one move. Observed (five archers of the recordings 818 and 938): it plays this once and
/// nothing else, 0.06 to 0.65 s after its card
const MEMORY_ARCHER_TASK: &str = "Archer_Upyr_Baroness_Memory_CAGE_Task";

/// the tree of the barrels of the admiral's world boss; `Server.pak` lacks it
const WORLD_BARREL_TREE: &str = "sharedassets/ai/behaviortrees/brute/admiral_brute_worldboss/undead_admiral_brute_worldboss_barrel_combatbehavior.behaviortree";
/// the tree of his barrels in the dungeon: it sets itself on fire after 5 s without a target, or
/// after 60 s. the grid of the world boss barrel has the two tasks of this tree and no other
const BARREL_TREE: &str = "sharedassets/ai/behaviortrees/brute/admiral_brute/undead_admiral_brute_barrel_combatbehavior.behaviortree";
/// the fire of a barrel in the dungeon, and of one of the world boss
const BARREL_FIRES: [&str; 2] = [
    "AI_AdmiralBrute_BarrelFireDamage",
    "AI_AdmiralBrute_WorldBoss_BarrelFireDamage",
];
/// the tree of the broodmother's eggs; `Server.pak` lacks it
const EGG_TREE: &str = "sharedassets/ai/behaviortrees/hercyne/broodmother/hercyne_broodmotheregg_base_behavior.behaviortree";
/// how often an egg sends a trigger.
///
/// Observed (1018, the 3135 of all eggs): one each 0.33 s, by the health of the egg alone; a hit
/// takes it back to a lower one, and `HatchEgg` goes out once
const EGG_TRIGGER_S: f32 = 0.33;
/// the triggers of an egg, each above that share of its health, %. Observed: at 80.0 it is still the
/// one of 70, and at 95.0 it does not hatch
const EGG_GROWS: [(f32, &str); 5] = [
    (60.0, "GrowthVisual60"),
    (70.0, "GrowthVisual70"),
    (80.0, "GrowthVisual80"),
    (90.0, "GrowthVisual90"),
    (95.0, "HatchEgg"),
];
/// its trigger below all of them
const EGG_YOUNG: &str = "GrowthVisual50";

/// the trees of the beam sources whose one beam goes on at once and stays on, with its aim mode;
/// `Server.pak` lacks them.
///
/// Observed: 11 beams of the mammoth's (937, 971) aimed at a player (1), 5 of Imhotep's (658) walked
/// after one (6)
const BEAM_SOURCE_TREES: [(&str, i64); 2] = [
    (
        "sharedassets/ai/behaviortrees/simple_ai/beam_currentaitarget.behaviortree",
        1,
    ),
    (
        "sharedassets/ai/behaviortrees/quest_npcs/bs_msq_imhotep/imhotep_beam_tracking.behaviortree",
        6,
    ),
];
/// their beam
const SOURCE_BEAM: &str = "Damage";

/// what comes before a status effect in the key that a tree reads it by
const STATUS_KEY_PREFIX: &str = "SE_";

/// Standard `Server.pak` sub-trees reused by grid-built stand-in trees.
const BASEAI_STUN: &str = "sharedassets/ai/behaviortrees/baseai/stun.behaviortree";
const BASEAI_DISTANCE_LEASH: &str =
    "sharedassets/ai/behaviortrees/baseai/distanceleash.behaviortree";
const BASEAI_UNREACHABLE_LEASH: &str =
    "sharedassets/ai/behaviortrees/baseai/targetisunreachable_leash.behaviortree";
const BASEAI_TARGET_DEATH_LEASH: &str =
    "sharedassets/ai/behaviortrees/baseai/targetdeath_leash.behaviortree";
/// plays the victory of a boss one time, when no player near lives
pub(crate) const BASEAI_TARGET_DEATH_BOSS: &str =
    "sharedassets/ai/behaviortrees/baseai/targetdeath_boss.behaviortree";
const BASEAI_PATROL: &str = "sharedassets/ai/behaviortrees/baseai/patrol.behaviortree";
const BASEAI_WANDER: &str = "sharedassets/ai/behaviortrees/baseai/wander.behaviortree";
const BASEAI_DAMAGE_OUTSIDE_AOI: &str =
    "sharedassets/ai/behaviortrees/baseai/reactorresettodamageoutsideaoi.behaviortree";
const BASEAI_TURN: &str = "sharedassets/ai/behaviortrees/turn.behaviortree";

/// CAGE task names checked in a creature's grid when building a stand-in tree.
const TASK_STUN: &str = "Stun_CAGE_Task";
const TASK_RESET_MOVE: &str = "Reset_Move_CAGE_Task";
const TASK_RESET_IDLE: &str = "Reset_Idle_CAGE_Task";
const TASK_MOVE_COMBAT: &str = "Move_Combat_CAGE_Task";
const TASK_MOVE: &str = "Move_CAGE_Task";
const TASK_TURN: &str = "Combat_Turn_CAGE_Task";
const TASK_STRAFE: &str = "Strafe_CAGE_Task";
const TASK_COMBAT_IDLE: &str = "Combat_Idle_CAGE_Task";

/// Nav config names used by grid-built stand-in trees.
const NAV_RUN_TO_TARGET: &str = "RunToTarget";
const NAV_RUN_CLOSE_QUARTERS: &str = "RunToTargetCloseQuarters";
const NAV_WALK_TO_TARGET: &str = "WalkToTarget";
const NAV_STRAFE: &str = "Strafe";

/// Proc window kinds in a CAGE fragment variant that classify an attack action.
pub(crate) const WINDOW_DAMAGE: &str = "CAGE-Damage";
pub(crate) const WINDOW_RANGED: &str = "CAGE-RangedAttack";
const WINDOW_HOMING: &str = "Homing";
const PARAM_MAX_MOVE_DISTANCE: &str = "MaxMoveDistance";
const PARAM_MOVE_TO_DISTANCE: &str = "MoveToDistance";
const PARAM_SHAPE_RADIUS: &str = "MeleeAttackShapeRadius";
/// The param of a `CAGE-Damage` clip that names its row in the creature's damage table.
pub(crate) const PARAM_DAMAGE_ROW: &str = "DamageTableRow";

/// Action-list path fragment for shared non-attack baseai lists.
const BASEAI_LIST_MARKER: &str = "baseai_";

/// Task name fragments that mark non-combat or combo-continuation tasks (skipped as standalone
/// combat picks). A `_loop_` task is the held middle of an action that its start task leads
/// into and its end task leaves: picked alone it never ends (bots, 2026-11-27: an Inquisitor
/// Cleric that picked `InqCleric_Ignite_Loop_CAGE_Task` first stood in it for good).
///
/// The last four are orders of an encounter. Observed in the whole recordings: they come at a time
/// of their own, never as a pick. `Lost_Thorpe` recalls his relic each 38 to 67 s (43 plays, middle
/// 47 s; a script of the sim orders them), a victory follows the death of the target.
/// `Attack_Sacrifice_Wipe` and `Victory_Wipe` have the factor 999 against every player near,
/// `Spell_Consume` hits the caster's own side.
const NON_ATTACK_TASK_MARKERS: [&str; 28] = [
    "reaction_",
    "breakout",
    "death",
    "spawn",
    "despawn",
    "idle",
    "move",
    "strafe",
    "turn",
    "reset",
    "alert",
    "fidget",
    "waypoint",
    "poi_",
    "attack_structure",
    "attack_cooldown",
    "block",
    "taunt",
    "stun",
    "stagger",
    "_end_",
    "_outro_",
    "_loop_",
    "_success_",
    "encounterevent_",
    "relicrecall",
    VICTORY_TASK_MARKER,
    "spell_consume",
];

/// Whether the grid task of lowercase name `task` is no attack a tree picks by itself
/// ([`NON_ATTACK_TASK_MARKERS`]).
fn no_standalone_attack(task: &str) -> bool {
    NON_ATTACK_TASK_MARKERS
        .iter()
        .any(|marker| task.contains(marker))
}

/// the name part of the move that a boss ends a won fight with
const VICTORY_TASK_MARKER: &str = "victory";
/// the config key of the move that finishes a downed player
const FINISHER_KEY: &str = "DeathsDoorFinisherCAGETask";

/// the sub-tree of `archetype` for a target that is down or dead: the boss's when its slice names
/// its victory as the finisher. game data: the leash plays the finisher on the first player who is
/// down, and `AI_Boss_Victory_Wipe` has 999 times the damage in 25 m. of the 6 slices with such a
/// finisher whose tree in `Server.pak` holds one of the two, 5 hold the boss's or a copy of it
/// (`naga_fire`, `isabella_msq2`), and one the leash (`yonas_msq2_combat`, a quest fight)
fn target_death_tree(decoder: &mut TreeDecoder, archetype: &Archetype) -> &'static str {
    let finisher = decoder.key(FINISHER_KEY);
    match archetype.config_value(finisher) {
        Some(Value::Text(task))
            if decoder
                .name(task)
                .to_lowercase()
                .contains(VICTORY_TASK_MARKER) =>
        {
            BASEAI_TARGET_DEATH_BOSS
        }
        _ => BASEAI_TARGET_DEATH_LEASH,
    }
}

/// Blackboard keys read by grid-built stand-in trees.
const BB_FULL_BODY_REACTION: &str = "Full_Body_Reaction";
const BB_HAS_TARGET: &str = "Has_Target";
const BB_TARGET_DIST: &str = "Target_Dist";
const BB_HEALTH_PERCENT: &str = "Health_Percent";
/// how many of the creatures that it called live
const BB_MINION_COUNT: &str = "Minion_Count";
/// the distance to whom the moves of a pick act on
const BB_ACTION_TARGET_DIST: &str = "Action_Target_Dist";
/// A fact of our own trees: the times of the first moves run ([`first_round_times`]).
const BB_FIGHT_STARTED: &str = "Fight_Started";
/// A whole share, in percent.
const PERCENT: f32 = 100.0;
const BB_TARGET_VISIBLE: &str = "Target_Visible";
const BB_TARGET_DIRECTLY_REACHABLE: &str = "Target_Directly_Reachable";

/// Combat ranges, cooldowns and utility weights for grid-built stand-in trees (Inferred).
const MELEE_DEFAULT_RANGE_M: f32 = 3.5;
const MELEE_MIN_RANGE_M: f32 = 2.5;
const MELEE_MAX_RANGE_M: f32 = 5.0;
const RANGED_MIN_RANGE_M: f32 = 4.0;
const RANGED_MAX_RANGE_M: f32 = 20.0;
const MELEE_CHASE_STOP_M: f32 = 2.0;
const RANGED_CHASE_STOP_M: f32 = 10.0;
const MELEE_COOLDOWN_MIN_S: f32 = 1.5;
const MELEE_COOLDOWN_MAX_S: f32 = 2.5;
const RANGED_COOLDOWN_MIN_S: f32 = 2.5;
const RANGED_COOLDOWN_MAX_S: f32 = 4.5;
const TURN_INTERVAL_MIN_S: f32 = 0.5;
const TURN_INTERVAL_MAX_S: f32 = 1.0;
const DEFAULT_UTILITY: f32 = 1.0;
const WEIGHTED_RANDOM_TOP_N: u64 = 16;
const TARGET_EVAL_MS: i64 = 250;
const UNSET_LIMIT: i64 = -1;
const MELEE_STRAFE_MIN_M: f32 = 2.0;
const MELEE_STRAFE_MAX_M: f32 = 4.0;
const RANGED_STRAFE_MIN_M: f32 = 8.0;
const RANGED_STRAFE_MAX_M: f32 = 14.0;
const STRAFE_APPROACH_RATIO: f32 = 1.25;
const STRAFE_RETREAT_RATIO: f32 = 0.75;
const STRAFE_FREQ_MIN_S: f32 = 1.0;
const STRAFE_FREQ_MAX_S: f32 = 2.5;
const STRAFE_ANGLE_MIN_DEG: f32 = 45.0;
const STRAFE_ANGLE_MAX_DEG: f32 = 90.0;
const STRAFE_STAND_STILL_MIN_S: f32 = 0.5;
const STRAFE_STAND_STILL_MAX_S: f32 = 1.5;
const STRAFE_KEEP_AWAY_M: f32 = 1.5;
const STRAFE_FACING_RATE: f32 = 0.25;
const STRAFE_DIR_RATE_DEG: f32 = 90.0;

/// Fills missing behavior trees for archetypes whose `.behaviortree` Server.pak does not hold
/// (spiders, plague rats, werebeasts, Upyr, Inquisitors and more), or holds as one of
/// [`WAITING_TREES`]:
///
/// 1. Leaves the three FTUE tutorial trees unbound so the tutorial keeps its measured script.
/// 2. Builds the tree of a creature with a measured retail fight from that
///    ([`measured_fight`]), `Server.pak`'s `baseai/` sub-trees and its own grid actions.
/// 3. Binds known sibling trees from `Server.pak` ([`SIBLING_TREES`]).
/// 4. Gives the seraph's torrent the walk of a ghost's swarm at its own speed ([`TORRENT_TREE`]).
/// 5. Gives the archer of the baroness's memory its one move ([`MEMORY_ARCHER_TREE`]).
/// 6. Gives the barrels of the admiral's world boss the tree of his others
///    ([`WORLD_BARREL_TREE`]), the eggs of the broodmother their growth ([`EGG_TREE`]) and the
///    beam sources their one beam ([`BEAM_SOURCE_TREES`]).
/// 7. For any remaining archetype whose grid holds at least one valid attack action for its
///    default tags, builds a stand-in tree from `Server.pak`'s `baseai/` sub-trees and the
///    archetype's own grid actions ([`strikes_outside_table`] leaves out the actions of other
///    creature families; `damage_tables`: the rows of each slice damage table).
///
/// Returns the count of the archetypes that received a tree, and the moves that the filters took
/// from each creature.
///
/// # Errors
///
/// Returns [`DecodeError`] when the node arena is full.
pub(crate) fn fill_missing_trees(
    decoder: &mut TreeDecoder,
    archetypes: &mut [Archetype],
    grids: &[Grid],
    actions: &[CageAction],
    (damage_tables, wipes): (&[DamageTableRows], &Wipes),
) -> Result<FilledTrees, DecodeError> {
    let rows_of_table: HashMap<NameId, HashSet<String>> = damage_tables
        .iter()
        .map(|table| {
            let rows = table
                .rows
                .iter()
                .map(|row| decoder.name(*row).to_lowercase())
                .collect();
            (table.table, rows)
        })
        .collect();
    let mut filled = 0;
    let mut removed = BTreeMap::new();
    for archetype in archetypes.iter_mut() {
        let Some(first_path) = archetype
            .trees
            .first()
            .map(|tree| decoder.name(tree.path).to_owned())
        else {
            continue;
        };
        let bound = archetype.trees.iter().any(|tree| tree.tree.is_some());
        if FTUE_SCRIPTED_TREES.contains(&first_path.as_str())
            || bound && !WAITING_TREES.contains(&first_path.as_str())
        {
            continue;
        }
        let default_tags: Vec<&str> = archetype
            .default_tags
            .iter()
            .map(|tag| decoder.name(*tag))
            .collect();
        let grid = archetype.grid.and_then(|grid| grids.get(grid as usize));
        let measured = measured_fight(&first_path, |tag| default_tags.contains(&tag));
        let fight = measured.filter(|fight| {
            grid.is_some_and(|grid| {
                fight.attacks.is_empty()
                    || fight.attacks.iter().any(|attack| {
                        playable_attack(decoder, archetype, (grid, actions), attack).is_some()
                    })
            })
        });
        if fight.is_none()
            && let Some((_, sibling)) = SIBLING_TREES
                .iter()
                .find(|(missing, _)| *missing == first_path)
            && let Some((tree_index, _)) = decoder.tree_by_path(sibling)
        {
            archetype.trees[0].tree = Some(tree_index);
            filled += 1;
            continue;
        }
        if let Some(tree_index) = gridless_tree(decoder, &first_path)? {
            archetype.trees[0].tree = Some(tree_index);
            filled += 1;
            continue;
        }
        let Some(grid) = grid else {
            continue;
        };
        if first_path == MEMORY_ARCHER_TREE {
            archetype.trees[0].tree = memory_archer_tree(decoder, archetype, (grid, actions))?;
            filled += usize::from(archetype.trees[0].tree.is_some());
            continue;
        }
        let table_rows = archetype
            .damage_table_id
            .and_then(|table| rows_of_table.get(&table));
        let mut moves = unplayed_moves(
            decoder,
            archetype,
            (grid, actions),
            measured.map_or(&[], |fight| fight.attacks),
            measured.map_or_else(|| timed_rounds(&first_path), |fight| fight.rounds),
        );
        if let Some(tree_index) = build_grid_tree(
            decoder,
            archetype,
            (grid, table_rows),
            (actions, wipes),
            (&first_path, fight),
            &mut moves,
        )? {
            archetype.trees[0].tree = Some(tree_index);
            filled += 1;
        }
        if !moves.is_empty() {
            removed.insert(decoder.name(archetype.slice).to_owned(), moves);
        }
    }
    Ok(FilledTrees { filled, removed })
}

/// what [`fill_missing_trees`] did
#[derive(Debug)]
pub(crate) struct FilledTrees {
    pub filled: usize,
    /// by slice
    pub removed: BTreeMap<String, RemovedMoves>,
}

/// the moves of a measured fight that its creature does not get
fn unplayed_moves(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    grid: (&Grid, &[CageAction]),
    attacks: &[MeasuredAttack],
    rounds: &[MeasuredRound],
) -> RemovedMoves {
    let slice = decoder.name(archetype.slice);
    let mut removed = RemovedMoves::new();
    let mut remove = |why, tasks: &[&str]| {
        removed.entry(why).or_default().insert(tasks.join(" + "));
    };
    for attack in attacks {
        if attack.tasks.iter().any(|task| never_picked(slice, task)) {
            remove(Removal::NeverSeen, attack.tasks);
        } else if playable_attack(decoder, archetype, grid, attack).is_none() {
            remove(Removal::Unplayable, attack.tasks);
        }
    }
    for wanted in rounds.iter().flat_map(|round| round.moves) {
        let mut tasks = wanted.tasks.to_vec();
        if let Some(then) = &wanted.then {
            tasks.extend(then.tasks);
            tasks.extend(then.ends.iter().map(|(task, _)| *task));
        }
        if playable_tasks(decoder, archetype, grid, &tasks).is_none() {
            remove(Removal::Unplayable, &tasks);
        }
    }
    removed
}

/// the tree of the torrent: the walk of [`SWARM_TREE`] at [`TORRENT_MPS`]; `None` without that tree
fn torrent_tree(decoder: &mut TreeDecoder) -> Result<Option<u32>, DecodeError> {
    let walk = decoder
        .tree_by_path(SWARM_TREE)
        .and_then(|(_, root)| decoder.node_of(root?))
        .cloned();
    let Some(mut walk) = walk else {
        return Ok(None);
    };
    let NodeKind::Navigation(nav) = &mut walk.kind else {
        return Ok(None);
    };
    nav.motion.max_speed = Param::literal(Value::Float(TORRENT_MPS));
    nav.motion.sets_max_speed = true;
    let root = decoder.intern_node(walk)?;
    decoder.add_built_tree(TORRENT_TREE, root, 1).map(Some)
}

/// the tree at `path` that needs no move of a grid; `None` when it is none of these, or
/// `Server.pak` lacks the tree that it is made of
fn gridless_tree(decoder: &mut TreeDecoder, path: &str) -> Result<Option<u32>, DecodeError> {
    if let Some((path, aim_mode)) = BEAM_SOURCE_TREES.iter().find(|(own, _)| *own == path) {
        return beam_source_tree(decoder, path, *aim_mode).map(Some);
    }
    match path {
        TORRENT_TREE => torrent_tree(decoder),
        WORLD_BARREL_TREE => world_barrel_tree(decoder),
        EGG_TREE => egg_tree(decoder).map(Some),
        _ => Ok(None),
    }
}

/// the tree of an egg of the broodmother: it tells how far it is, and hatches
fn egg_tree(decoder: &mut TreeDecoder) -> Result<u32, DecodeError> {
    let health = decoder.key(BB_HEALTH_PERCENT);
    let mut steps = Vec::new();
    let young = [(None, EGG_YOUNG)].into_iter();
    let grows = EGG_GROWS
        .iter()
        .map(|(above, trigger)| (Some(*above), *trigger));
    let mut ends = EGG_GROWS.iter().map(|(above, _)| *above);
    for (above, trigger) in young.chain(grows) {
        let name = decoder.intern(trigger);
        let mut sends = decoder.intern_node(Node {
            name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::TriggerEntity { trigger: name },
        })?;
        let until = ends.next();
        if until.is_none() {
            sends = decoder.intern_node(Node {
                name,
                utility: 0.0,
                interruptable: true,
                kind: NodeKind::CountLimiter {
                    child: Some(sends),
                    max: Param::literal(Value::Int(1)),
                    count_on_success: true,
                    count_on_failure: false,
                },
            })?;
        }
        let above = above.map(|above| cond_float(health, CompareOp::GreaterThan, above));
        let until = until.map(|until| cond_float(health, CompareOp::LessThanOrEqual, until));
        steps.push(decoder.intern_node(Node {
            name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::BlackboardCondition {
                child: Some(sends),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: above.into_iter().chain(until).collect(),
                    },
                    continuation: ConditionGroup::default(),
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?);
    }
    let name = decoder.intern("");
    let steps = decoder.intern_children(steps)?;
    let picks = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::Selector(steps),
    })?;
    let every = || Param::literal(Value::Float(EGG_TRIGGER_S));
    let root = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::FrequencyLimiter {
            child: Some(picks),
            min: every(),
            max: every(),
            stamp_on_success: true,
            stamp_on_failure: false,
        },
    })?;
    decoder.add_built_tree(EGG_TREE, root, 1)
}

/// the tree at `path` of a thing whose beam goes on with `aim_mode` and stays on
fn beam_source_tree(
    decoder: &mut TreeDecoder,
    path: &str,
    aim_mode: i64,
) -> Result<u32, DecodeError> {
    let name = decoder.intern(SOURCE_BEAM);
    let kinds = [
        NodeKind::SetBeam {
            beam: name,
            active: true,
            aim_mode: Param::literal(Value::Int(aim_mode)),
            lock_target: false,
        },
        NodeKind::Fake { indefinitely: true },
    ];
    let mut steps = Vec::new();
    for kind in kinds {
        steps.push(decoder.intern_node(Node {
            name,
            utility: 0.0,
            interruptable: true,
            kind,
        })?);
    }
    let steps = decoder.intern_children(steps)?;
    let root = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::Sequencer(steps),
    })?;
    decoder.add_built_tree(path, root, 1)
}

/// the tree of a barrel of the admiral's world boss: [`BARREL_TREE`] with its own fire; `None`
/// without that tree
fn world_barrel_tree(decoder: &mut TreeDecoder) -> Result<Option<u32>, DecodeError> {
    let Some((_, Some(root))) = decoder.tree_by_path(BARREL_TREE) else {
        return Ok(None);
    };
    let effects = BARREL_FIRES.map(|fire| decoder.intern(fire));
    let keys = BARREL_FIRES.map(|fire| decoder.key(&format!("{STATUS_KEY_PREFIX}{fire}")));
    let root = with_effect(decoder, root, effects, keys)?;
    decoder.add_built_tree(WORLD_BARREL_TREE, root, 1).map(Some)
}

/// the node `id` with the second of `effects`, and the second of `keys` that reads it, in the place
/// of the first ones, in it and in what hangs under it
fn with_effect(
    decoder: &mut TreeDecoder,
    id: NodeId,
    effects: [NameId; 2],
    keys: [KeyId; 2],
) -> Result<NodeId, DecodeError> {
    let Some(mut node) = decoder.node_of(id).cloned() else {
        return Ok(id);
    };
    let child = match &mut node.kind {
        NodeKind::Selector(children) | NodeKind::Sequencer(children) => {
            let own = decoder.ids_of(*children).to_vec();
            let own: Result<Vec<NodeId>, DecodeError> = own
                .into_iter()
                .map(|child| with_effect(decoder, child, effects, keys))
                .collect();
            *children = decoder.intern_children(own?)?;
            None
        }
        NodeKind::BlackboardCondition { child, gates } => {
            let groups = [
                &mut gates.entry,
                &mut gates.continuation,
                &mut gates.interrupt,
            ];
            for condition in groups.into_iter().flat_map(|group| &mut group.conditions) {
                for side in [&mut condition.left, &mut condition.right] {
                    if side.key == Some(keys[0]) {
                        side.key = Some(keys[1]);
                    }
                }
            }
            child.as_mut()
        }
        NodeKind::StatusEffect { child, effect, .. } => {
            if *effect == effects[0] {
                *effect = effects[1];
            }
            child.as_mut()
        }
        NodeKind::Timer { child, .. } => child.as_mut(),
        _ => None,
    };
    if let Some(child) = child {
        *child = with_effect(decoder, *child, effects, keys)?;
    }
    decoder.intern_node(node)
}

/// the tree of the archer of the baroness's memory: its move, for as long as it stands; `None`
/// when `archetype` cannot play that
fn memory_archer_tree(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    grid: (&Grid, &[CageAction]),
) -> Result<Option<u32>, DecodeError> {
    let tasks = playable_tasks(decoder, archetype, grid, &[MEMORY_ARCHER_TASK]);
    let Some(task) = tasks.and_then(|tasks| tasks.first().copied()) else {
        return Ok(None);
    };
    let empty = decoder.intern("");
    let root = decoder.intern_node(Node {
        name: task,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::Cage(Box::new(cage_params(task, true, empty))),
    })?;
    decoder
        .add_built_tree(MEMORY_ARCHER_TREE, root, 1)
        .map(Some)
}

/// Attack tasks discovered from one archetype's grid for its default tags.
#[derive(Default)]
struct GridAttacks {
    melee: Vec<NameId>,
    ranged_or_spell: Vec<NameId>,
    melee_range_m: f32,
    removed: RemovedMoves,
}

/// Whether a `CAGE-Damage` clip of `windows` names a row that the creature's damage table, of
/// the lowercase rows `table_rows`, does not hold ([`nw_content::combat::mob_row_ids`]).
///
/// Bug, game VM 2026-11-28: a stand-in tree took every attack of the creature's grid, and a grid
/// holds the action lists of its whole family. The Upyr meatbag picked the consort's
/// `Consort_Spell_Beam_Close_Cast` (row `Beam`, 1,870 hits) and the untagged entry of
/// `Spell_Consume_Meatbag` (`Consume_Player`, 104), the mind thief the consort's beam (357),
/// Abominable Liang its `Attack`, whose only entry plays the grunts' `Headbutt` (25), and the
/// cultists the swordsman, shield and summoner attacks (`1H_Sword_Attack1`,
/// `Damned_Shield_Bash`, `Dynasty_Summoner_Siphon_Swords`: 189; Inferred: from the main quest
/// cultist of `isabella_solomsq2`, the only cultist slice on a stand-in tree). Their tables lack
/// those rows, so each hit landed with no row: coefficient 1, physical. Build 25810808: the
/// cultist's own `Server.pak` tree
/// (`damned_basebehavior`, branch `Damned1HMeleesmanCombatBehaviorTree` of its `1H_Melee` tag)
/// and the chaplain's tree pick only the knife and `Cultist_*` tasks, whose rows are all in
/// `DamnedCultistDamageTable`; and the client logs a row that the table lacks as a failure
/// (`ActionListComponent::QueryAttackInfo`, `FUN_1448448f0`: "AttackInfo::FillData() failed on
/// table"). Inferred: a creature's own attacks name rows of its own table. The rows of
/// `CAGE-RangedAttack` and of spells are left alone: their projectiles and spells may name
/// tables of their own.
fn strikes_outside_table(
    decoder: &TreeDecoder,
    windows: &[&ProcWindow],
    table_rows: &HashSet<String>,
) -> bool {
    windows
        .iter()
        .filter(|window| decoder.name(window.kind) == WINDOW_DAMAGE)
        .flat_map(|window| &window.params)
        .filter(|(key, _)| decoder.name(*key) == PARAM_DAMAGE_ROW)
        .map(|(_, row)| decoder.name(*row))
        .filter(|row| !row.is_empty())
        .any(|row| {
            !nw_content::combat::mob_row_ids(row).any(|id| table_rows.contains(&id.to_lowercase()))
        })
}

fn discover_grid_attacks(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    (grid, table_rows): (&Grid, Option<&HashSet<String>>),
    (actions, wipes): (&[CageAction], &Wipes),
) -> GridAttacks {
    let has_tag = |tag: NameId| archetype.default_tags.contains(&tag);
    let table = archetype.damage_table_id.map(|table| decoder.name(table));
    let mut melee = Vec::new();
    let mut ranged_or_spell = Vec::new();
    let mut max_reach: f32 = 0.0;
    let mut removed = RemovedMoves::new();
    let name_of = |id| decoder.name(id);

    for &(task_id, action_index) in &grid.tasks {
        let Some(action) = actions.get(action_index as usize) else {
            continue;
        };
        let list_lower = decoder.name(action.list).to_lowercase();
        if list_lower.contains(BASEAI_LIST_MARKER) {
            continue;
        }
        let windows = windows_of(action, &has_tag);
        let attacks = windows.as_ref().map_or_else(
            || {
                let every = action.variants.iter().flat_map(|variant| &variant.windows);
                strikes(&name_of, &every.collect::<Vec<_>>())
            },
            |windows| strikes(&name_of, windows),
        );
        let mut remove = |why| {
            if attacks {
                let moves = removed.entry(why).or_default();
                moves.insert(decoder.name(task_id).to_owned());
            }
        };
        let task_lower = decoder.name(task_id).to_lowercase();
        if no_standalone_attack(&task_lower) {
            remove(Removal::NoPick);
            continue;
        }
        let Some(all_windows) = windows else {
            remove(Removal::OtherTags);
            continue;
        };
        if wipes.any_in(name_of, &all_windows, table) {
            remove(Removal::Wipe);
            continue;
        }
        if table_rows.is_some_and(|rows| strikes_outside_table(decoder, &all_windows, rows)) {
            remove(Removal::OtherTable);
            continue;
        }
        let mut has_damage = false;
        let mut has_ranged = false;
        let mut has_spell = false;
        let mut homing_reach: f32 = 0.0;
        let mut shape_radius: f32 = 0.0;
        for window in all_windows {
            match decoder.name(window.kind) {
                WINDOW_RANGED => has_ranged = true,
                CAST_CLIP => has_spell = true,
                WINDOW_DAMAGE => {
                    has_damage = true;
                    for &(key, value) in &window.params {
                        if decoder.name(key) == PARAM_SHAPE_RADIUS
                            && let Ok(radius) = decoder.name(value).parse::<f32>()
                        {
                            shape_radius = shape_radius.max(radius);
                        }
                    }
                }
                WINDOW_HOMING => {
                    let mut move_to: f32 = 0.0;
                    let mut max_move: f32 = 0.0;
                    for &(key, value) in &window.params {
                        let name = decoder.name(key);
                        if name == PARAM_MOVE_TO_DISTANCE
                            && let Ok(parsed) = decoder.name(value).parse::<f32>()
                        {
                            move_to = parsed;
                        } else if name == PARAM_MAX_MOVE_DISTANCE
                            && let Ok(parsed) = decoder.name(value).parse::<f32>()
                        {
                            max_move = parsed;
                        }
                    }
                    homing_reach = homing_reach.max(move_to + max_move);
                }
                _ => {}
            }
        }
        // Its reach still counts: the aggressor starts its near axe strikes up to 4.8 m away
        // (Observed, 17 in retail), farther than each of them reaches.
        let picked = !never_picked(decoder.name(archetype.slice), decoder.name(task_id));
        if !picked {
            remove(Removal::NeverSeen);
        }
        if has_ranged || has_spell {
            ranged_or_spell.extend(picked.then_some(task_id));
        } else if has_damage {
            melee.extend(picked.then_some(task_id));
            let reach = homing_reach.max(shape_radius + MELEE_CHASE_STOP_M);
            max_reach = max_reach.max(reach);
        }
    }

    let melee_range_m = if max_reach > 0.0 {
        max_reach.clamp(MELEE_MIN_RANGE_M, MELEE_MAX_RANGE_M)
    } else {
        MELEE_DEFAULT_RANGE_M
    };

    GridAttacks {
        melee,
        ranged_or_spell,
        melee_range_m,
        removed,
    }
}

fn grid_has_task(decoder: &TreeDecoder, grid: &Grid, task_name: &str) -> Option<NameId> {
    grid.tasks
        .iter()
        .find(|&&(id, _)| decoder.name(id) == task_name)
        .map(|&(id, _)| id)
}

fn archetype_nav_config(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    wanted: &str,
) -> Option<NameId> {
    archetype
        .nav_configs
        .iter()
        .find(|config| decoder.name(config.kind) == wanted)
        .map(|config| config.kind)
}

/// The tasks of `attack`; `None` when the creature cannot play one of them.
fn playable_attack(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    grid: (&Grid, &[CageAction]),
    attack: &MeasuredAttack,
) -> Option<Vec<NameId>> {
    tasks_with_tag(decoder, archetype, grid, (attack.tasks, attack.sets_tag))
}

/// `tasks`; `None` when the creature cannot play one of them.
fn playable_tasks(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    grid: (&Grid, &[CageAction]),
    tasks: &[&str],
) -> Option<Vec<NameId>> {
    tasks_with_tag(decoder, archetype, grid, (tasks, None))
}

/// `tasks` for a creature that also has the tag `sets_tag` while it plays them
fn tasks_with_tag(
    decoder: &TreeDecoder,
    archetype: &Archetype,
    (grid, actions): (&Grid, &[CageAction]),
    (tasks, sets_tag): (&[&str], Option<&str>),
) -> Option<Vec<NameId>> {
    let has_tag =
        |tag: NameId| archetype.default_tags.contains(&tag) || sets_tag == Some(decoder.name(tag));
    tasks
        .iter()
        .map(|wanted| {
            let (task, action) = grid
                .tasks
                .iter()
                .find(|(task, _)| decoder.name(*task) == *wanted)?;
            actions.get(*action as usize)?.variant(&has_tag)?;
            Some(*task)
        })
        .collect()
}

/// The tasks of the attack that `task` of `grid` starts: the start, the middle and the end of an
/// attack in parts, else `task` alone. Observed (inquisitor flamekeeper, 7 fire storms): the
/// start alone never plays.
fn attack_parts(decoder: &TreeDecoder, grid: &Grid, task: NameId) -> Vec<NameId> {
    let name = decoder.name(task).to_lowercase();
    let Some(start) = START_TASK_MARKERS
        .into_iter()
        .find(|marker| name.contains(marker))
    else {
        return vec![task];
    };
    let part = |markers: &[&str]| {
        markers.iter().find_map(|marker| {
            let wanted = name.replace(start, marker);
            grid.tasks
                .iter()
                .map(|(id, _)| *id)
                .find(|id| decoder.name(*id).eq_ignore_ascii_case(&wanted))
        })
    };
    [Some(task), part(&RUN_TASK_MARKERS), part(&END_TASK_MARKERS)]
        .into_iter()
        .flatten()
        .collect()
}

/// whether `task` is the middle of an attack in parts
fn is_middle(decoder: &TreeDecoder, task: NameId) -> bool {
    let name = decoder.name(task).to_lowercase();
    RUN_TASK_MARKERS.iter().any(|marker| name.contains(marker))
}

/// The node that plays the `tasks` of one attack in order, with its `utility`, and the count of
/// its nodes: in the middle part the creature runs on to its target, or stands for a time of
/// `stands_s`.
fn attack_in_parts(
    decoder: &mut TreeDecoder,
    tasks: &[NameId],
    (utility, stands_s): (f32, Option<(f32, f32)>),
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<(NodeId, u32), DecodeError> {
    let mut nodes = 0;
    let mut steps = Vec::with_capacity(tasks.len());
    for (index, &task) in tasks.iter().enumerate() {
        let middle = index > 0 && is_middle(decoder, task);
        let step = attack_part(
            decoder,
            task,
            middle && stands_s.is_none(),
            (run_nav, empty),
        )?;
        let step = match stands_s.filter(|_| middle) {
            Some((least_s, most_s)) => {
                nodes += 1;
                decoder.intern_node(Node {
                    name: task,
                    utility: 0.0,
                    interruptable: false,
                    kind: NodeKind::Timer {
                        child: Some(step),
                        min: Param::literal(Value::Float(least_s)),
                        max: Param::literal(Value::Float(most_s)),
                        succeed_on_timeout: true,
                    },
                })?
            }
            None => step,
        };
        nodes += 1;
        steps.push(step);
    }
    Ok((in_order(decoder, steps, utility)?, nodes + 1))
}

/// one part of an attack: the run `task` to the target with `run_nav`, or the move `task`. it has no
/// utility: a node gets the larger one of its own and its child's, so a part would hide the share
/// of its attack
fn attack_part(
    decoder: &mut TreeDecoder,
    task: NameId,
    runs: bool,
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<NodeId, DecodeError> {
    let kind = if runs {
        let mut run = default_navigation(task, run_nav, empty);
        run.cage.wait_for_completion = true;
        run.cage.fail_timeout = Param::literal(Value::Float(ATTACK_RUN_MOST_S));
        NodeKind::Navigation(Box::new(run))
    } else {
        NodeKind::Cage(Box::new(cage_params(task, true, empty)))
    };
    decoder.intern_node(Node {
        name: task,
        utility: 0.0,
        interruptable: false,
        kind,
    })
}

fn in_order(
    decoder: &mut TreeDecoder,
    steps: Vec<NodeId>,
    utility: f32,
) -> Result<NodeId, DecodeError> {
    let steps = decoder.intern_children(steps)?;
    let name = decoder.intern("AttackInParts");
    decoder.intern_node(Node {
        name,
        utility,
        interruptable: false,
        kind: NodeKind::Sequencer(steps),
    })
}

/// the node that plays the first of `tasks`, then each other one at a random player, a run with
/// `leap_nav` and the move after it at the same one; and the count of its nodes
fn leaps_in_order(
    decoder: &mut TreeDecoder,
    tasks: &[NameId],
    (leap_nav, empty): (Option<NameId>, NameId),
) -> Result<(NodeId, u32), DecodeError> {
    let mut nodes = 1;
    let mut steps = Vec::new();
    let mut parts = tasks.iter().copied();
    if let Some(first) = parts.next() {
        steps.push(attack_part(decoder, first, false, (None, empty))?);
        nodes += 1;
    }
    while let Some(part) = parts.next() {
        let runs = is_middle(decoder, part);
        let mut leap = vec![attack_part(decoder, part, runs, (leap_nav, empty))?];
        if runs && let Some(hit) = parts.next() {
            leap.push(attack_part(decoder, hit, false, (None, empty))?);
        }
        // the order and the pick
        nodes += u32::try_from(leap.len()).unwrap_or(u32::MAX) + 2;
        let leap = in_order(decoder, leap, DEFAULT_UTILITY)?;
        // a name of its own: the sim keeps the pick of a node
        let name = decoder.intern(&format!("Leap{}", steps.len()));
        steps.push(at_random_enemy(decoder, leap, (name, empty))?);
    }
    Ok((in_order(decoder, steps, DEFAULT_UTILITY)?, nodes))
}

/// `child` with one random enemy for all of its moves
fn at_random_enemy(
    decoder: &mut TreeDecoder,
    child: NodeId,
    (name, empty): (NameId, NameId),
) -> Result<NodeId, DecodeError> {
    let profile = AssetRef {
        guid: RANDOM_ENEMY_PROFILE_GUID.to_be_bytes(),
        hint: Some(decoder.intern(RANDOM_ENEMY_PROFILE)),
    };
    at_picked(decoder, child, name, (profile, empty), empty)
}

/// `child` with the pick of `profile` among those with the tag `tag` for all of its moves
fn at_picked(
    decoder: &mut TreeDecoder,
    child: NodeId,
    name: NameId,
    (profile, tag): (AssetRef, NameId),
    empty: NameId,
) -> Result<NodeId, DecodeError> {
    let unset = Param::literal(Value::Int(UNSET_LIMIT));
    decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::ActionTargetTracker {
            child: Some(child),
            params: Box::new(TrackerParams {
                target: default_action_target(empty),
                evaluation_ms: Param::literal(Value::Int(TARGET_EVAL_MS)),
                profile: Some(profile),
                tag_filter: tag,
                min_targets: unset,
                max_targets: unset,
                top_exclude: unset,
                all_valid_targets: false,
                range_behavior: Param::literal(Value::Int(0)),
            }),
        },
    })
}

/// the nodes of [`to_the_mark`]
const MARK_NODES: u32 = 3;

/// the run `task` to `mark`; the order goes on where no mark stands too
fn to_the_mark(
    decoder: &mut TreeDecoder,
    mark: Mark,
    task: NameId,
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<NodeId, DecodeError> {
    let mut run = default_navigation(task, run_nav, empty);
    run.cage.fail_timeout = Param::literal(Value::Float(ATTACK_RUN_MOST_S));
    run.motion.arrival_threshold = Param::literal(Value::Float(mark.arrival_m));
    let name = decoder.intern("ToTheMark");
    let node = |kind| Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind,
    };
    let run = decoder.intern_node(node(NodeKind::Navigation(Box::new(run))))?;
    let profile = AssetRef {
        guid: RANDOM_ALLY_PROFILE_GUID.to_be_bytes(),
        hint: Some(decoder.intern(RANDOM_ALLY_PROFILE)),
    };
    let tag = decoder.intern(mark.tag);
    let run = at_picked(decoder, run, name, (profile, tag), empty)?;
    decoder.intern_node(node(NodeKind::AlwaysSucceed {
        child: Some(run),
        during_evaluation: true,
        during_execution: true,
    }))
}

/// the end of a move by the distance to its pick as its turn comes, and the count of its nodes. a
/// plan is made whole as the order starts, so the first round of the repeater only marks that the
/// turn is here, and the second one plans with the distance of then
fn end_by_distance(
    decoder: &mut TreeDecoder,
    ends: &[(NameId, f32)],
    empty: NameId,
) -> Result<(NodeId, u32), DecodeError> {
    let name = decoder.intern("TurnOfTheEnd");
    let node = |kind| Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind,
    };
    let its_turn = decoder.intern_node(node(NodeKind::SetCooldown(CooldownSpec {
        name,
        min: Param::literal(Value::Float(END_TURN_S)),
        max: Param::literal(Value::Float(END_TURN_S)),
        override_rule: CooldownOverride::Always,
    })))?;
    let mut ways = vec![decoder.intern_node(node(NodeKind::IsCooldownActive {
        child: Some(its_turn),
        name,
        invert: true,
    }))?];
    let distance = decoder.key(BB_ACTION_TARGET_DIST);
    for (task, most_m) in ends {
        let end = attack_part(decoder, *task, false, (None, empty))?;
        ways.push(decoder.intern_node(node(NodeKind::BlackboardCondition {
            child: Some(end),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![cond_float(distance, CompareOp::LessThanOrEqual, *most_m)],
                },
                continuation: ConditionGroup::default(),
                interrupt: ConditionGroup::default(),
            }),
        }))?);
    }
    // each way has two nodes, over them the picker and the repeater
    let nodes = u32::try_from(2 * ways.len()).unwrap_or(u32::MAX) + 2;
    let ways = decoder.intern_children(ways)?;
    let pick = decoder.intern_node(node(NodeKind::Selector(ways)))?;
    let twice = Param::literal(Value::Int(2));
    let unset = Param::literal(Value::Float(0.0));
    let end = decoder.intern_node(node(NodeKind::Repeater {
        child: Some(pick),
        count_min: twice,
        count_max: twice,
        seconds_min: unset,
        seconds_max: unset,
    }))?;
    Ok((end, nodes))
}

/// what a move goes on with ([`AtRandomPlayer`]) and the count of its nodes; `None` when the
/// creature cannot play it
fn goes_on(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    (grid, actions): (&Grid, &[CageAction]),
    then: &AtRandomPlayer,
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<Option<(Vec<NodeId>, u32)>, DecodeError> {
    let end_tasks: Vec<&str> = then.ends.iter().map(|(task, _)| *task).collect();
    let playable = |tasks: &[&str]| playable_tasks(decoder, archetype, (grid, actions), tasks);
    let (Some(tasks), Some(ends)) = (playable(then.tasks), playable(&end_tasks)) else {
        return Ok(None);
    };
    let mut steps = Vec::new();
    let mut nodes = 0;
    if let Some(walk) = grid_has_task(decoder, grid, TASK_MOVE_COMBAT) {
        steps.push(to_the_mark(
            decoder,
            then.from_mark,
            walk,
            (run_nav, empty),
        )?);
        nodes += MARK_NODES;
    }
    let mut parts = Vec::with_capacity(tasks.len() + 1);
    for task in tasks {
        parts.push(attack_part(decoder, task, false, (None, empty))?);
    }
    let most_m = then.ends.iter().map(|(_, most_m)| *most_m);
    let ends: Vec<(NameId, f32)> = ends.into_iter().zip(most_m).collect();
    let (end, end_nodes) = end_by_distance(decoder, &ends, empty)?;
    parts.push(end);
    // the parts but the end, their order and the pick
    nodes += u32::try_from(parts.len()).unwrap_or(u32::MAX) + 1 + end_nodes;
    let parts = in_order(decoder, parts, 0.0)?;
    let name = decoder.intern("AtRandomPlayer");
    steps.push(at_random_enemy(decoder, parts, (name, empty))?);
    Ok(Some((steps, nodes)))
}

/// The leaf of a stand-in attack that `task` starts, and the count of its nodes.
fn stand_in_attack(
    decoder: &mut TreeDecoder,
    grid: &Grid,
    (task, meal): (NameId, Option<&Meal>),
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<(NodeId, u32), DecodeError> {
    if let Some(meal) = meal.filter(|_| decoder.name(task) == CALL_TASK) {
        return Ok((meal.call, meal.nodes.0));
    }
    let tasks = attack_parts(decoder, grid, task);
    if tasks.len() > 1 {
        return attack_in_parts(decoder, &tasks, (DEFAULT_UTILITY, None), (run_nav, empty));
    }
    let leaf = decoder.intern_node(Node {
        name: task,
        utility: DEFAULT_UTILITY,
        interruptable: false,
        kind: NodeKind::Cage(Box::new(cage_params(task, true, empty))),
    })?;
    Ok((leaf, 1))
}

/// The conditions of a measured move: its target's distance, and the phase of the fight.
fn move_conditions(
    decoder: &mut TreeDecoder,
    range_m: Option<(f32, f32)>,
    phase: Option<FightPhase>,
) -> Vec<Condition> {
    let dist_key = decoder.key(BB_TARGET_DIST);
    let mut conditions = Vec::new();
    if let Some((least_m, most_m)) = range_m {
        conditions.push(cond_float(dist_key, CompareOp::GreaterThanOrEqual, least_m));
        conditions.push(cond_float(dist_key, CompareOp::LessThanOrEqual, most_m));
    }
    if let Some(phase) = phase {
        // a boss of three phases still is in its later part in the third one
        let op = if phase.ended {
            CompareOp::GreaterThanOrEqual
        } else {
            CompareOp::Equal
        };
        conditions.push(count_is(decoder, phase.key, op, i64::from(phase.ended)));
    }
    conditions
}

/// that the count `key` is `op` to `count`
fn count_is(decoder: &mut TreeDecoder, key: &str, op: CompareOp, count: i64) -> Condition {
    Condition {
        // no fact yet: none, as no phase ended
        left: Param {
            key: Some(decoder.key(key)),
            value: Some(Value::Int(0)),
        },
        op,
        right: Param::literal(Value::Int(count)),
        auto_plan: false,
        allow_dynamic_scaling: false,
    }
}

/// `child` while the count `key` (ended phases, living helpers) is `count`
fn in_interlude(
    decoder: &mut TreeDecoder,
    child: NodeId,
    (key, count): (&str, i64),
) -> Result<NodeId, DecodeError> {
    let conditions = vec![count_is(decoder, key, CompareOp::Equal, count)];
    let name = decoder.intern("InterludeGate");
    decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::BlackboardCondition {
            child: Some(child),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions,
                },
                continuation: ConditionGroup::default(),
                interrupt: ConditionGroup::default(),
            }),
        },
    })
}

/// the two moves of an interlude that stand before all other combat: in its phase, its start until
/// it played to its end or its helpers came, and then its held move again and again, and after it
/// its end once; and the count of their nodes. `None` when the creature cannot play one of its
/// tasks
fn interlude_moves(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    (grid, actions): (&Grid, &[CageAction]),
    interlude: &Interlude,
    empty: NameId,
) -> Result<Option<([NodeId; 2], u32)>, DecodeError> {
    let tasks = [interlude.enter, interlude.hold, interlude.leave];
    let Some(tasks) = playable_tasks(decoder, archetype, (grid, actions), &tasks) else {
        return Ok(None);
    };
    let cage = |decoder: &mut TreeDecoder, task: NameId| {
        decoder.intern_node(Node {
            name: task,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::Cage(Box::new(cage_params(task, true, empty))),
        })
    };
    let once = |decoder: &mut TreeDecoder, task: NameId, cut_counts: bool| {
        let child = cage(decoder, task)?;
        decoder.intern_node(Node {
            name: task,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::CountLimiter {
                child: Some(child),
                max: Param::literal(Value::Int(1)),
                count_on_success: true,
                count_on_failure: cut_counts,
            },
        })
    };
    let enter = once(decoder, tasks[0], false)?;
    let enter = in_interlude(decoder, enter, (BB_MINION_COUNT, 0))?;
    let hold = cage(decoder, tasks[1])?;
    let ways = decoder.intern_children(vec![enter, hold])?;
    let name = decoder.intern("Interlude");
    let during = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::Selector(ways),
    })?;
    let during = in_interlude(decoder, during, (interlude.key, interlude.during))?;
    let leave = once(decoder, tasks[2], true)?;
    let after = in_interlude(decoder, leave, (interlude.key, interlude.during + 1))?;
    // the three gates, the selector, the two limiters and the three moves
    Ok(Some(([during, after], 9)))
}

/// `child` behind a cooldown of its own `name` and time, which a failed child does not start, with
/// its `utility`.
fn behind_cooldown(
    decoder: &mut TreeDecoder,
    child: NodeId,
    (name, utility): (&str, f32),
    (least_s, most_s): (f32, f32),
) -> Result<NodeId, DecodeError> {
    let name = decoder.intern(name);
    decoder.intern_node(Node {
        name,
        utility,
        interruptable: false,
        kind: NodeKind::Cooldown {
            child: Some(child),
            cooldown: CooldownSpec {
                name,
                min: Param::literal(Value::Float(least_s)),
                max: Param::literal(Value::Float(most_s)),
                override_rule: CooldownOverride::Always,
            },
            omit_on_failure: true,
        },
    })
}

/// The name of the time between the moves of round `number`.
fn round_time(number: usize) -> String {
    format!("Round{number}")
}

/// `child` where the fact [`BB_FIGHT_STARTED`] is `started`.
fn where_the_fight(
    decoder: &mut TreeDecoder,
    started: bool,
    child: NodeId,
) -> Result<NodeId, DecodeError> {
    let key = decoder.key(BB_FIGHT_STARTED);
    let name = decoder.intern("FightStartedGate");
    decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::BlackboardCondition {
            child: Some(child),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![cond_bool(key, started)],
                },
                continuation: ConditionGroup::default(),
                interrupt: ConditionGroup::default(),
            }),
        },
    })
}

/// The step at the start of a fight that starts the time to the first move of each of `rounds`,
/// the step out of a fight that makes it ready for the next one, and the count of the nodes of
/// both; `None` when each round starts at once.
fn first_round_times(
    decoder: &mut TreeDecoder,
    rounds: &[MeasuredRound],
) -> Result<Option<(NodeId, NodeId, u32)>, DecodeError> {
    let mut steps = Vec::new();
    for (number, round) in rounds.iter().enumerate() {
        let Some((least_s, most_s)) = round.first_s else {
            continue;
        };
        let name = decoder.intern(&round_time(number));
        steps.push(decoder.intern_node(Node {
            name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::SetCooldown(CooldownSpec {
                name,
                min: Param::literal(Value::Float(least_s)),
                max: Param::literal(Value::Float(most_s)),
                override_rule: CooldownOverride::Always,
            }),
        })?);
    }
    if steps.is_empty() {
        return Ok(None);
    }
    let key = decoder.key(BB_FIGHT_STARTED);
    let fact_name = decoder.intern(BB_FIGHT_STARTED);
    let set_started = |decoder: &mut TreeDecoder, started: bool| {
        decoder.intern_node(Node {
            name: fact_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::SetFact {
                key,
                op: FactOp::Assign,
                value: Param::literal(Value::Bool(started)),
            },
        })
    };
    steps.push(set_started(decoder, true)?);
    // both gates, the order of the steps and the step out of the fight
    let nodes = u32::try_from(steps.len()).unwrap_or(u32::MAX) + 4;
    let steps = decoder.intern_children(steps)?;
    let name = decoder.intern("FightStart");
    let start = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::Sequencer(steps),
    })?;
    let start = where_the_fight(decoder, false, start)?;
    let over = set_started(decoder, false)?;
    let over = where_the_fight(decoder, true, over)?;
    Ok(Some((start, over, nodes)))
}

/// Round `number` of a measured fight, and the count of its nodes: behind the time between its
/// moves, the first move whose own time is over, in its phase and range.
fn measured_round(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    (grid, actions): (&Grid, &[CageAction]),
    (number, round): (usize, &MeasuredRound),
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<(NodeId, u32), DecodeError> {
    let mut moves = Vec::with_capacity(round.moves.len());
    let mut expanded = 0;
    for (index, wanted) in round.moves.iter().enumerate() {
        let Some(tasks) = playable_tasks(decoder, archetype, (grid, actions), wanted.tasks) else {
            continue;
        };
        let (mut sequence, mut nodes) = match wanted.leap_nav {
            Some(leap_nav) => {
                let leap_nav = archetype_nav_config(decoder, archetype, leap_nav).or(run_nav);
                leaps_in_order(decoder, &tasks, (leap_nav, empty))?
            }
            None => attack_in_parts(
                decoder,
                &tasks,
                (DEFAULT_UTILITY, wanted.stands_s),
                (run_nav, empty),
            )?,
        };
        if let Some(then) = &wanted.then {
            let Some((steps, more)) =
                goes_on(decoder, archetype, (grid, actions), then, (run_nav, empty))?
            else {
                continue;
            };
            let order: Vec<NodeId> = std::iter::once(sequence).chain(steps).collect();
            sequence = in_order(decoder, order, 0.0)?;
            nodes += more + 1;
        }
        let conditions = move_conditions(decoder, wanted.range_m, wanted.phase);
        let gate_name = decoder.intern("RoundMoveGate");
        let mut node = decoder.intern_node(Node {
            name: gate_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::BlackboardCondition {
                child: Some(sequence),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions,
                    },
                    continuation: ConditionGroup::default(),
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        expanded += 1 + nodes;
        if let Some(again_s) = wanted.again_s {
            let name = format!("Round{number}Move{index}");
            node = behind_cooldown(decoder, node, (&name, 0.0), again_s)?;
            expanded += 1;
        }
        moves.push(node);
    }
    let children = decoder.intern_children(moves)?;
    let name = decoder.intern("RoundMoves");
    let first = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::Selector(children),
    })?;
    let round = behind_cooldown(decoder, first, (&round_time(number), 0.0), round.again_s)?;
    Ok((round, expanded + 2))
}

/// The picker of the attacks of a measured fight, and the count of its nodes: behind the pause
/// between attacks, one of the attacks of this distance by its share. The share of
/// attacks that the next one follows at once has a way of its own, which leaves no pause.
fn measured_attacks(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    (grid, actions): (&Grid, &[CageAction]),
    (fight, meal): (&MeasuredFight, Option<&Meal>),
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<(NodeId, u32), DecodeError> {
    let mut picks = Vec::with_capacity(fight.attacks.len());
    let mut expanded = 0;
    let slice = decoder.name(archetype.slice).to_owned();
    let picked =
        |attack: &&MeasuredAttack| !attack.tasks.iter().any(|task| never_picked(&slice, task));
    for attack in fight.attacks.iter().filter(picked) {
        let Some(tasks) = playable_attack(decoder, archetype, (grid, actions), attack) else {
            continue;
        };
        let (mut sequence, nodes) = match meal.filter(|_| attack.tasks == [CALL_TASK]) {
            Some(meal) => (meal.call, meal.nodes.0),
            None => attack_in_parts(
                decoder,
                &tasks,
                (attack.weight, attack.stands_s),
                (run_nav, empty),
            )?,
        };
        expanded += 1 + nodes;
        if let Some(tag) = attack.sets_tag {
            let tag = decoder.tag(tag);
            sequence = decoder.intern_node(Node {
                name: tag,
                utility: attack.weight,
                interruptable: false,
                kind: NodeKind::SetMannequinTag {
                    child: Some(sequence),
                    tag,
                },
            })?;
            expanded += 1;
        }
        if attack.at_random {
            // a name of its own: the sim keeps the pick of a node
            let name = decoder.intern(&format!("AtRandomPlayer{}", picks.len()));
            sequence = at_random_enemy(decoder, sequence, (name, empty))?;
            expanded += 1;
        }
        if let Some(mark) = attack.from_mark
            && let Some(walk) = grid_has_task(decoder, grid, TASK_MOVE_COMBAT)
        {
            let walk = to_the_mark(decoder, mark, walk, (run_nav, empty))?;
            sequence = in_order(decoder, vec![walk, sequence], attack.weight)?;
            expanded += 1 + MARK_NODES;
        }
        let conditions = move_conditions(decoder, Some(attack.range_m), attack.phase);
        let gate_name = decoder.intern("AttackRange");
        let mut pick = decoder.intern_node(Node {
            name: gate_name,
            utility: attack.weight,
            interruptable: false,
            kind: NodeKind::BlackboardCondition {
                child: Some(sequence),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions,
                    },
                    continuation: ConditionGroup::default(),
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        if let Some(time) = attack.time {
            let name = format!("Own{}", time.name);
            pick = behind_cooldown(decoder, pick, (&name, attack.weight), time.again_s)?;
            expanded += 1;
        }
        picks.push(pick);
    }
    let children = decoder.intern_children(picks)?;
    let pick_name = decoder.intern("MeasuredAttackSel");
    let pick = decoder.intern_node(Node {
        name: pick_name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::UtilitySelector {
            children,
            method: SelectionMethod::WeightedRandom,
            top_n: u64::MAX,
            preserve_if_no_change: true,
            always_preserve: false,
        },
    })?;
    expanded += 1;
    if fight.chained >= 1.0 {
        return Ok((pick, expanded));
    }
    // A node's utility is the larger of its own and its child's: in percent it is over each
    // attack's share.
    let mut paused = |share: f32, pause_s| {
        behind_cooldown(decoder, pick, ("AttackCooldown", share * PERCENT), pause_s)
    };
    let with_pause = paused(1.0 - fight.chained, fight.pause_s)?;
    if fight.chained <= 0.0 {
        return Ok((with_pause, expanded + 1));
    }
    let at_once = paused(fight.chained, (0.0, 0.0))?;
    let children = decoder.intern_children(vec![with_pause, at_once])?;
    let ways_name = decoder.intern("PauseOrChain");
    let ways = decoder.intern_node(Node {
        name: ways_name,
        utility: 0.0,
        interruptable: false,
        kind: NodeKind::UtilitySelector {
            children,
            method: SelectionMethod::WeightedRandom,
            top_n: u64::MAX,
            preserve_if_no_change: true,
            always_preserve: false,
        },
    })?;
    // both ways hold the same picker
    Ok((ways, 2 * (expanded + 1) + 1))
}

fn build_grid_tree(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    (grid, table_rows): (&Grid, Option<&HashSet<String>>),
    (actions, wipes): (&[CageAction], &Wipes),
    (missing_path, fight): (&str, Option<&MeasuredFight>),
    removed: &mut RemovedMoves,
) -> Result<Option<u32>, DecodeError> {
    let mut attacks = if fight.is_some() {
        GridAttacks::default()
    } else {
        discover_grid_attacks(decoder, archetype, (grid, table_rows), (actions, wipes))
    };
    for (why, mut moves) in std::mem::take(&mut attacks.removed) {
        removed.entry(why).or_default().append(&mut moves);
    }
    if fight.is_none() && attacks.melee.is_empty() && attacks.ranged_or_spell.is_empty() {
        return Ok(None);
    }

    let empty = decoder.intern("");
    let move_combat_task = grid_has_task(decoder, grid, TASK_MOVE_COMBAT)
        .or_else(|| grid_has_task(decoder, grid, TASK_MOVE));
    let mobile = move_combat_task.is_some();
    let has_stun = grid_has_task(decoder, grid, TASK_STUN).is_some();
    let has_reset_move = grid_has_task(decoder, grid, TASK_RESET_MOVE).is_some();
    let has_reset_idle = grid_has_task(decoder, grid, TASK_RESET_IDLE).is_some();
    let has_turn = grid_has_task(decoder, grid, TASK_TURN).is_some();
    let has_move = grid_has_task(decoder, grid, TASK_MOVE).is_some();
    let strafe_task = grid_has_task(decoder, grid, TASK_STRAFE);
    let combat_idle_task = grid_has_task(decoder, grid, TASK_COMBAT_IDLE);
    let chase_nav = archetype_nav_config(decoder, archetype, NAV_RUN_TO_TARGET)
        .or_else(|| archetype_nav_config(decoder, archetype, NAV_RUN_CLOSE_QUARTERS))
        .or_else(|| archetype_nav_config(decoder, archetype, NAV_WALK_TO_TARGET))
        .or_else(|| archetype.nav_configs.first().map(|config| config.kind));
    let strafe_nav = archetype_nav_config(decoder, archetype, NAV_STRAFE);

    let mut expanded: u32 = 0;

    // Combat selector children
    let mut combat_children = Vec::new();
    if let Some(interlude) = interlude(missing_path)
        && let Some((moves, nodes)) =
            interlude_moves(decoder, archetype, (grid, actions), interlude, empty)?
    {
        combat_children.extend(moves);
        expanded += nodes;
    }
    let target_death = target_death_tree(decoder, archetype);
    if mobile && let Some(node) = subtree_node(decoder, target_death)? {
        combat_children.push(node);
        expanded += 1;
    }
    let meal = vampire_meal(decoder, archetype, (grid, actions), empty)?;
    if let Some(meal) = &meal {
        combat_children.push(meal.wait);
        expanded += meal.nodes.1;
    }
    if has_turn && let Some(turn_sub) = subtree_node(decoder, BASEAI_TURN)? {
        let turn_name = decoder.intern("LimitTurnFrequency");
        let turn_node = decoder.intern_node(Node {
            name: turn_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::FrequencyLimiter {
                child: Some(turn_sub),
                min: Param::literal(Value::Float(TURN_INTERVAL_MIN_S)),
                max: Param::literal(Value::Float(TURN_INTERVAL_MAX_S)),
                stamp_on_success: true,
                stamp_on_failure: false,
            },
        })?;
        combat_children.push(turn_node);
        expanded += 2;
    }

    let rounds = fight.map_or_else(|| timed_rounds(missing_path), |fight| fight.rounds);
    let mut fight_over = None;
    if let Some((start, over, nodes)) = first_round_times(decoder, rounds)? {
        combat_children.push(start);
        fight_over = Some(over);
        expanded += nodes;
    }
    for round in rounds.iter().enumerate() {
        let (round, nodes) = measured_round(
            decoder,
            archetype,
            (grid, actions),
            round,
            (chase_nav, empty),
        )?;
        combat_children.push(round);
        expanded += nodes;
    }
    if let Some(fight) = fight.filter(|fight| !fight.attacks.is_empty()) {
        let (picker, nodes) = measured_attacks(
            decoder,
            archetype,
            (grid, actions),
            (fight, meal.as_ref()),
            (chase_nav, empty),
        )?;
        combat_children.push(picker);
        expanded += nodes;
    }
    let has_melee = !attacks.melee.is_empty();
    let has_ranged = !attacks.ranged_or_spell.is_empty();

    if has_ranged {
        let mut ranged_leaves = Vec::with_capacity(attacks.ranged_or_spell.len());
        for task_id in attacks.ranged_or_spell {
            let (leaf, nodes) =
                stand_in_attack(decoder, grid, (task_id, meal.as_ref()), (chase_nav, empty))?;
            ranged_leaves.push(leaf);
            expanded += nodes;
        }
        let children = decoder.intern_children(ranged_leaves)?;
        let pick_name = decoder.intern("RangedAttackSel");
        let pick = decoder.intern_node(Node {
            name: pick_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::UtilitySelector {
                children,
                method: SelectionMethod::WeightedRandom,
                top_n: WEIGHTED_RANDOM_TOP_N,
                preserve_if_no_change: true,
                always_preserve: false,
            },
        })?;
        let cd_name = decoder.intern("RangedCooldown");
        let cooled = decoder.intern_node(Node {
            name: cd_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::Cooldown {
                child: Some(pick),
                cooldown: CooldownSpec {
                    name: cd_name,
                    min: Param::literal(Value::Float(RANGED_COOLDOWN_MIN_S)),
                    max: Param::literal(Value::Float(RANGED_COOLDOWN_MAX_S)),
                    override_rule: CooldownOverride::Always,
                },
                omit_on_failure: true,
            },
        })?;
        let dist_key = decoder.key(BB_TARGET_DIST);
        let vis_key = decoder.key(BB_TARGET_VISIBLE);
        let mut conds = Vec::new();
        if has_melee {
            conds.push(cond_float(
                dist_key,
                CompareOp::GreaterThanOrEqual,
                RANGED_MIN_RANGE_M,
            ));
        }
        conds.push(cond_float(
            dist_key,
            CompareOp::LessThanOrEqual,
            RANGED_MAX_RANGE_M,
        ));
        conds.push(cond_bool(vis_key, true));
        let gate_name = decoder.intern("RangedWindow");
        let gated = decoder.intern_node(Node {
            name: gate_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::BlackboardCondition {
                child: Some(cooled),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: conds,
                    },
                    continuation: ConditionGroup::default(),
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        combat_children.push(gated);
        expanded += 3;
    }

    if has_melee {
        let mut melee_leaves = Vec::with_capacity(attacks.melee.len());
        for task_id in attacks.melee {
            let (leaf, nodes) =
                stand_in_attack(decoder, grid, (task_id, meal.as_ref()), (chase_nav, empty))?;
            melee_leaves.push(leaf);
            expanded += nodes;
        }
        let children = decoder.intern_children(melee_leaves)?;
        let pick_name = decoder.intern("MeleeAttackSel");
        let pick = decoder.intern_node(Node {
            name: pick_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::UtilitySelector {
                children,
                method: SelectionMethod::WeightedRandom,
                top_n: WEIGHTED_RANDOM_TOP_N,
                preserve_if_no_change: true,
                always_preserve: false,
            },
        })?;
        let cd_name = decoder.intern("AttackCooldown");
        let cooled = decoder.intern_node(Node {
            name: cd_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::Cooldown {
                child: Some(pick),
                cooldown: CooldownSpec {
                    name: cd_name,
                    min: Param::literal(Value::Float(MELEE_COOLDOWN_MIN_S)),
                    max: Param::literal(Value::Float(MELEE_COOLDOWN_MAX_S)),
                    override_rule: CooldownOverride::Always,
                },
                omit_on_failure: true,
            },
        })?;
        let dist_key = decoder.key(BB_TARGET_DIST);
        let reach_key = decoder.key(BB_TARGET_DIRECTLY_REACHABLE);
        let gate_name = decoder.intern("MeleeWindow");
        let gated = decoder.intern_node(Node {
            name: gate_name,
            utility: 0.0,
            interruptable: false,
            kind: NodeKind::BlackboardCondition {
                child: Some(cooled),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: vec![
                            cond_float(dist_key, CompareOp::LessThanOrEqual, attacks.melee_range_m),
                            cond_bool(reach_key, true),
                        ],
                    },
                    continuation: ConditionGroup::default(),
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        combat_children.push(gated);
        expanded += 3;
    }

    if let Some(move_task) = move_combat_task {
        let (from_m, until_m) = match fight {
            Some(fight) => fight.run_m,
            None if has_melee => (MELEE_CHASE_STOP_M, MELEE_CHASE_STOP_M),
            None => (RANGED_CHASE_STOP_M, RANGED_CHASE_STOP_M),
        };
        let nav_name = decoder.intern("ChaseTarget");
        let nav_node = decoder.intern_node(Node {
            name: nav_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::Navigation(Box::new(default_navigation(move_task, chase_nav, empty))),
        })?;
        let dist_key = decoder.key(BB_TARGET_DIST);
        let chase_gate_name = decoder.intern("ChaseRange");
        let chase_gated = decoder.intern_node(Node {
            name: chase_gate_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::BlackboardCondition {
                child: Some(nav_node),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: vec![cond_float(dist_key, CompareOp::GreaterThan, from_m)],
                    },
                    continuation: ConditionGroup {
                        any: false,
                        conditions: vec![cond_float(dist_key, CompareOp::GreaterThan, until_m)],
                    },
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        combat_children.push(chase_gated);
        expanded += 2;
    }

    let strafe_m = match fight {
        Some(fight) => fight.strafe_m,
        None if has_melee => Some((MELEE_STRAFE_MIN_M, MELEE_STRAFE_MAX_M)),
        None => Some((RANGED_STRAFE_MIN_M, RANGED_STRAFE_MAX_M)),
    };
    if let (Some(strafe_id), Some(strafe_cfg), Some((min_m, max_m))) =
        (strafe_task, strafe_nav, strafe_m)
    {
        let strafe_name = decoder.intern("CombatStrafe");
        let strafe_node = decoder.intern_node(Node {
            name: strafe_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::Strafe(Box::new(default_strafe(
                strafe_id,
                Some(strafe_cfg),
                min_m,
                max_m,
                empty,
            ))),
        })?;
        combat_children.push(strafe_node);
        expanded += 1;
    } else if let Some(idle_id) = combat_idle_task {
        // The tree waits for it, as each idle of a retail tree is waited for (Observed: of 3,148
        // moves in the trees only the `Alert` of small animals is not). Without the wait it was
        // done at once, so the mob started its idle again in each tick.
        let idle_name = decoder.intern("CombatIdle");
        let idle_node = decoder.intern_node(Node {
            name: idle_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::Cage(Box::new(cage_params(idle_id, true, empty))),
        })?;
        combat_children.push(idle_node);
        expanded += 1;
    }

    let combat_list = decoder.intern_children(combat_children)?;
    let combat_sel_name = decoder.intern("CombatRoot");
    let combat_sel = decoder.intern_node(Node {
        name: combat_sel_name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::Selector(combat_list),
    })?;
    let has_target_key = decoder.key(BB_HAS_TARGET);
    let has_target_name = decoder.intern("HasTarget");
    let has_target = decoder.intern_node(Node {
        name: has_target_name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::BlackboardCondition {
            child: Some(combat_sel),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![cond_bool(has_target_key, true)],
                },
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![cond_bool(has_target_key, true)],
                },
                interrupt: ConditionGroup::default(),
            }),
        },
    })?;
    expanded += 2;

    // StandardBehavior selector: leashes, combat, ambient
    let mut standard_children = Vec::new();
    if mobile
        && has_reset_move
        && let Some(node) = subtree_node(decoder, BASEAI_DISTANCE_LEASH)?
    {
        standard_children.push(node);
        expanded += 1;
    }
    if mobile
        && has_reset_idle
        && let Some(node) = subtree_node(decoder, BASEAI_UNREACHABLE_LEASH)?
    {
        standard_children.push(node);
        expanded += 1;
    }
    let (answers, nodes) = called_meatbag(decoder, archetype, (grid, actions), (chase_nav, empty))?;
    standard_children.extend(answers);
    expanded += nodes;
    standard_children.push(has_target);
    standard_children.extend(fight_over);
    if mobile {
        if let Some(node) = subtree_node(decoder, BASEAI_DAMAGE_OUTSIDE_AOI)? {
            standard_children.push(node);
            expanded += 1;
        }
        if has_move {
            if let Some(node) = subtree_node(decoder, BASEAI_PATROL)? {
                standard_children.push(node);
                expanded += 1;
            }
            if let Some(node) = subtree_node(decoder, BASEAI_WANDER)? {
                standard_children.push(node);
                expanded += 1;
            }
        }
    }

    let standard_list = decoder.intern_children(standard_children)?;
    let standard_name = decoder.intern("StandardBehavior");
    let standard_sel = decoder.intern_node(Node {
        name: standard_name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::Selector(standard_list),
    })?;
    let reaction_key = decoder.key(BB_FULL_BODY_REACTION);
    let non_reaction_name = decoder.intern("NonReactionBehaviors");
    let non_reaction = decoder.intern_node(Node {
        name: non_reaction_name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::BlackboardCondition {
            child: Some(standard_sel),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![cond_bool(reaction_key, false)],
                },
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![cond_bool(reaction_key, false)],
                },
                interrupt: ConditionGroup::default(),
            }),
        },
    })?;
    expanded += 2;

    let mut root_children = Vec::new();
    if has_stun && let Some(stun_sub) = subtree_node(decoder, BASEAI_STUN)? {
        let reaction_name = decoder.intern("ReactionBehaviors");
        let reaction = decoder.intern_node(Node {
            name: reaction_name,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::BlackboardCondition {
                child: Some(stun_sub),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: vec![cond_bool(reaction_key, true)],
                    },
                    continuation: ConditionGroup {
                        any: false,
                        conditions: vec![cond_bool(reaction_key, true)],
                    },
                    interrupt: ConditionGroup::default(),
                }),
            },
        })?;
        root_children.push(reaction);
        expanded += 2;
    }
    root_children.push(non_reaction);

    let root_list = decoder.intern_children(root_children)?;
    let root_name = decoder.intern("Root");
    let root = decoder.intern_node(Node {
        name: root_name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::Selector(root_list),
    })?;
    expanded += 1;

    let slice_name = decoder.name(archetype.slice);
    let built_path = format!("{missing_path}#grid:{slice_name}");
    let tree_index = decoder.add_built_tree(&built_path, root, expanded)?;
    Ok(Some(tree_index))
}

fn subtree_node(decoder: &mut TreeDecoder, path: &str) -> Result<Option<NodeId>, DecodeError> {
    let Some((_, Some(root))) = decoder.tree_by_path(path) else {
        return Ok(None);
    };
    let name = decoder.intern(path);
    let id = decoder.intern_node(Node {
        name,
        utility: 0.0,
        interruptable: true,
        kind: NodeKind::SubTree {
            path: name,
            root: Some(root),
        },
    })?;
    Ok(Some(id))
}

fn cond_bool(key: nw_ai::value::KeyId, expected: bool) -> Condition {
    Condition {
        left: Param {
            key: Some(key),
            value: Some(Value::Bool(false)),
        },
        op: CompareOp::Equal,
        right: Param::literal(Value::Bool(expected)),
        auto_plan: false,
        allow_dynamic_scaling: false,
    }
}

fn cond_float(key: nw_ai::value::KeyId, op: CompareOp, expected: f32) -> Condition {
    Condition {
        left: Param::of_key(key),
        op,
        right: Param::literal(Value::Float(expected)),
        auto_plan: false,
        allow_dynamic_scaling: false,
    }
}

fn default_action_target(empty: NameId) -> ActionTarget {
    ActionTarget {
        profile: None,
        tag_filter: empty,
        limits: TargetLimits {
            min_targets: Param::literal(Value::Int(UNSET_LIMIT)),
            max_targets: Param::literal(Value::Int(UNSET_LIMIT)),
            top_exclude: Param::literal(Value::Int(UNSET_LIMIT)),
            range_behavior: Param::literal(Value::Int(0)),
        },
    }
}

fn default_nav_ray_cast() -> NavRayCast {
    NavRayCast {
        direction: Param::literal(Value::Float(0.0)),
        distance: Param::literal(Value::Float(0.0)),
        distance_from_wall: Param::literal(Value::Float(0.0)),
        check_at_execution: false,
        allow_dynamic_scaling: true,
    }
}

fn cage_params(task: NameId, wait_for_completion: bool, empty: NameId) -> CageParams {
    CageParams {
        task: Param::literal(Value::Text(task)),
        wait_for_completion,
        fail_timeout: Param::literal(Value::Float(0.0)),
        nav_ray_cast: default_nav_ray_cast(),
        align_position: Param::UNSET,
        align_orientation: Param::UNSET,
        can_kill_deaths_door: false,
        target: default_action_target(empty),
        target_evaluation_ms: Param::literal(Value::Int(TARGET_EVAL_MS)),
    }
}

fn default_motion(nav_config: Option<NameId>) -> Motion {
    Motion {
        nav_config,
        max_speed: Param::UNSET,
        sets_max_speed: false,
        min_speed: Param::UNSET,
        linear_acceleration: Param::UNSET,
        linear_deceleration: Param::UNSET,
        arrival_threshold: Param::UNSET,
        target_repath_distance: Param::UNSET,
        allow_dynamic_scaling: false,
        allowed_stuck_resolutions: Param::UNSET,
        give_up_behavior: Param::UNSET,
        select_position: None,
    }
}

fn default_navigation(task: NameId, nav_config: Option<NameId>, empty: NameId) -> NavigationParams {
    NavigationParams {
        cage: cage_params(task, false, empty),
        motion: default_motion(nav_config),
        nav_key: None,
        turn_rate: Param::UNSET,
        angular_acceleration: Param::UNSET,
        angular_deceleration: Param::UNSET,
        facing_mode: Param::literal(Value::Int(0)),
        face_movement_smooth_time: Param::UNSET,
        agent_radius: Param::UNSET,
        teleport: false,
        allow_partial_paths: true,
        calculate_path_on_exec: true,
        start_action_override: None,
        turn_action_override: None,
        observe_heat: false,
        apply_heat: false,
        max_corridor_width: Param::UNSET,
        nearby_nav_link_removal_threshold: Param::UNSET,
        waypoint_look_ahead_radius: Param::UNSET,
        max_steering_force: Param::UNSET,
        max_avoidance_force: Param::UNSET,
        max_separation_force: Param::UNSET,
        steering_ramp_down_range_min: Param::UNSET,
        steering_ramp_down_range_max: Param::UNSET,
        enable_avoidance: false,
        avoidance_look_ahead_horizon: Param::UNSET,
        avoidance_force: Param::UNSET,
        enable_separation: false,
        separation_circle_force: Param::UNSET,
        separation_circle_radius: Param::UNSET,
        separation_cone_force: Param::UNSET,
        separation_cone_range: Param::UNSET,
        separation_cone_angle: Param::UNSET,
    }
}

fn default_strafe(
    task: NameId,
    nav_config: Option<NameId>,
    ideal_min: f32,
    ideal_max: f32,
    empty: NameId,
) -> StrafeParams {
    StrafeParams {
        cage: cage_params(task, false, empty),
        motion: default_motion(nav_config),
        ideal_distance_min: Param::literal(Value::Float(ideal_min)),
        ideal_distance_max: Param::literal(Value::Float(ideal_max)),
        approach_distance_ratio: Param::literal(Value::Float(STRAFE_APPROACH_RATIO)),
        retreat_distance_ratio: Param::literal(Value::Float(STRAFE_RETREAT_RATIO)),
        lateral_frequency_min: Param::literal(Value::Float(STRAFE_FREQ_MIN_S)),
        lateral_frequency_max: Param::literal(Value::Float(STRAFE_FREQ_MAX_S)),
        lateral_angle_min: Param::literal(Value::Float(STRAFE_ANGLE_MIN_DEG)),
        lateral_angle_max: Param::literal(Value::Float(STRAFE_ANGLE_MAX_DEG)),
        direct_frequency_min: Param::literal(Value::Float(STRAFE_FREQ_MIN_S)),
        direct_frequency_max: Param::literal(Value::Float(STRAFE_FREQ_MAX_S)),
        allow_standing_still: Param::literal(Value::Bool(true)),
        stand_still_frequency_min: Param::literal(Value::Float(STRAFE_FREQ_MIN_S)),
        stand_still_frequency_max: Param::literal(Value::Float(STRAFE_FREQ_MAX_S)),
        stand_still_duration_min: Param::literal(Value::Float(STRAFE_STAND_STILL_MIN_S)),
        stand_still_duration_max: Param::literal(Value::Float(STRAFE_STAND_STILL_MAX_S)),
        reposition_keep_away_distance: Param::literal(Value::Float(STRAFE_KEEP_AWAY_M)),
        facing_convergence_rate: Param::literal(Value::Float(STRAFE_FACING_RATE)),
        direction_change_rate: Param::literal(Value::Float(STRAFE_DIR_RATE_DEG)),
    }
}

#[cfg(test)]
pub(crate) mod unit_tests {
    use std::collections::BTreeSet;

    use nw_ai::data::{
        AiData, Archetype, CageAction, FragmentLength, FragmentVariant, Grid, NavConfig,
        OutOfReach, ProcWindow, TreeRef,
    };
    use nw_ai::decode::TreeDecoder;
    use nw_ai::node::{Node, NodeKind};

    use super::*;
    use crate::measured_fights::{AttackTime, MeasuredAttack, RoundMove};

    pub(crate) fn empty_archetype(
        decoder: &mut TreeDecoder,
        slice: &str,
        tree_path: &str,
        grid: Option<u32>,
        tags: &[&str],
    ) -> Archetype {
        let nav_kind = decoder.intern(NAV_RUN_TO_TARGET);
        let strafe_kind = decoder.intern(NAV_STRAFE);
        Archetype {
            slice: decoder.intern(slice),
            trees: vec![TreeRef {
                path: decoder.intern(tree_path),
                tree: None,
            }],
            config: Vec::new(),
            auto_evaluate: Vec::new(),
            auto_evaluation_s: None,
            ambient_vision: None,
            combat_vision: None,
            hearing: None,
            group_aggro_distance: None,
            group_aggro_cap: None,
            call_classes: Vec::new(),
            classes: Vec::new(),
            targeting_profile: None,
            aggro_delay_override_s: None,
            nav_configs: vec![
                NavConfig {
                    kind: nav_kind,
                    max_speed: 6.0,
                    min_speed: 1.0,
                    turn_rate_deg: 360.0,
                    linear_acceleration: 30.0,
                    linear_deceleration: 30.0,
                    arrival_threshold: 0.2,
                    target_repath_distance: 1.0,
                    select_position: None,
                    teleport: false,
                    turn_action: None,
                    start_action: None,
                    start_rule: 0,
                    action_params: Vec::new(),
                },
                NavConfig {
                    kind: strafe_kind,
                    max_speed: 3.0,
                    min_speed: 1.0,
                    turn_rate_deg: 360.0,
                    linear_acceleration: 30.0,
                    linear_deceleration: 30.0,
                    arrival_threshold: 0.2,
                    target_repath_distance: 1.0,
                    select_position: None,
                    teleport: false,
                    turn_action: None,
                    start_action: None,
                    start_rule: 0,
                    action_params: Vec::new(),
                },
            ],
            max_slope_deg: None,
            swims: true,
            grid,
            animation_database: None,
            damage_table: None,
            damage_table_id: None,
            weapon_item: None,
            default_tags: tags.iter().map(|tag| decoder.tag(tag)).collect(),
            nw_tags: Vec::new(),
            triggers: Vec::new(),
            initial_effects: Vec::new(),
            abilities: Vec::new(),
            grit_uses_stamina: false,
            large_status_effects_fx: false,
            out_of_reach: OutOfReach::NoWipe,
            beams: Vec::new(),
            launcher: None,
            own_launchers: Vec::new(),
        }
    }

    pub(crate) fn make_action(
        decoder: &mut TreeDecoder,
        list: &str,
        name: &str,
        window_kind: &str,
        tags: &[&str],
    ) -> CageAction {
        let kind_id = decoder.intern(window_kind);
        let radius_key = decoder.intern(PARAM_SHAPE_RADIUS);
        let radius_val = decoder.intern("1.2");
        CageAction {
            list: decoder.intern(list),
            action: decoder.intern(name),
            fragment: decoder.intern(name),
            fragment_cases: Vec::new(),
            completion: None,
            tags: Vec::new(),
            blocks: Vec::new(),
            activation: None,
            deactivation: None,
            end_offset_s: None,
            own_move: false,
            gives_way: false,
            hit_move: false,
            death: None,
            revive: None,
            orders: Vec::new(),
            effects: Vec::new(),
            regen_off: None,
            stamina_reset: None,
            grit_on: None,
            triggers: Vec::new(),
            motion_multiplier: Some(1.0),
            facing: None,
            variants: vec![FragmentVariant {
                tags: tags.iter().map(|tag| decoder.tag(tag)).collect(),
                frag_tags: Vec::new(),
                length: FragmentLength::Seconds(1.0),
                root_motion: None,
                windows: vec![ProcWindow {
                    kind: kind_id,
                    start_s: 0.3,
                    end_s: Some(0.6),
                    params: vec![(radius_key, radius_val)],
                    shapes: Vec::new(),
                }],
            }],
            weapon_variants: Vec::new(),
        }
    }

    /// `action` with its clip naming the damage row `row`.
    fn striking(decoder: &mut TreeDecoder, mut action: CageAction, row: &str) -> CageAction {
        let param = (decoder.intern(PARAM_DAMAGE_ROW), decoder.intern(row));
        action.variants[0].windows[0].params.push(param);
        action
    }

    /// Build 25810808: `UpyrThrallMeatbagDamageTable` holds `Attack` and no `Beam`; the Upyr
    /// grid holds the consort's beam; `DryadSoldierDamageTable` holds the base of the
    /// `Damned_1H_Melee_Heavy_Slash` row its soldier names.
    #[test]
    fn a_stand_in_tree_leaves_out_the_strikes_whose_rows_the_creature_s_table_lacks() {
        const LIST: &str = "upyr/upyr_combat.actionlist";
        let mut decoder = TreeDecoder::default();
        let own = make_action(&mut decoder, LIST, "Swipe", WINDOW_DAMAGE, &[]);
        let own = striking(&mut decoder, own, "Attack");
        let borrowed = make_action(&mut decoder, LIST, "Beam", WINDOW_DAMAGE, &[]);
        let borrowed = striking(&mut decoder, borrowed, "Beam");
        let slash = make_action(&mut decoder, LIST, "Heavy", WINDOW_DAMAGE, &[]);
        let slash = striking(&mut decoder, slash, "Damned_1H_Melee_Heavy_Slash");
        let shot = make_action(&mut decoder, LIST, "Shot", WINDOW_RANGED, &[]);
        let shot = striking(&mut decoder, shot, "Beam");
        let actions = vec![own, borrowed, slash, shot];
        let swipe_task = decoder.intern("Meatbag_Attack_Swipe_CAGE_Task");
        let beam_task = decoder.intern("Consort_Spell_Beam_Close_Cast_CAGE_Task");
        let heavy_task = decoder.intern("Attack_Heavy_CAGE_Task");
        let shot_task = decoder.intern("Attack_Shot_CAGE_Task");
        let mut tasks = vec![
            (swipe_task, 0),
            (beam_task, 1),
            (heavy_task, 2),
            (shot_task, 3),
        ];
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("upyr/upyr.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "upyr.dynamicslice", "upyr", Some(0), &[]);
        let rows: HashSet<String> = ["attack", "damned_1h_melee_heavy"]
            .map(str::to_owned)
            .into();

        let wipes = Wipes::default();
        let attacks = discover_grid_attacks(
            &decoder,
            &archetype,
            (&grid, Some(&rows)),
            (&actions, &wipes),
        );
        let mut melee = attacks.melee.clone();
        melee.sort_unstable();
        let mut kept = vec![swipe_task, heavy_task];
        kept.sort_unstable();
        assert_eq!(melee, kept, "the beam is another family's strike");
        assert_eq!(
            attacks.removed.keys().copied().collect::<Vec<_>>(),
            [Removal::OtherTable],
            "the build names it"
        );
        assert_eq!(
            attacks.ranged_or_spell,
            [shot_task],
            "a shot's row is left alone"
        );
        let unknown_table =
            discover_grid_attacks(&decoder, &archetype, (&grid, None), (&actions, &wipes));
        assert_eq!(
            unknown_table.melee.len(),
            3,
            "a table without rows leaves all"
        );
    }

    /// Bug, 2026-12-26: the hercyne rat bit like the plague rat, whose grid it shares.
    #[test]
    fn a_creature_picks_no_move_that_retail_never_shows_and_keeps_its_reach() {
        const LIST: &str = "rat/rat_combat.actionlist";
        let mut decoder = TreeDecoder::default();
        let slash = make_action(&mut decoder, LIST, "Slash", WINDOW_DAMAGE, &[]);
        let mut bite = make_action(&mut decoder, LIST, "Bite", WINDOW_DAMAGE, &[]);
        bite.variants[0].windows[0].params[0].1 = decoder.intern("2.5");
        let actions = vec![slash, bite];
        let slash_task = decoder.intern("Attack_SlashLeft_CAGE_Task");
        let bite_task = decoder.intern("Attack_BigBite_CAGE_Task");
        let mut tasks = vec![(slash_task, 0), (bite_task, 1)];
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("rat/rat.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let mut attacks_of = |slice: &str| {
            let archetype = empty_archetype(&mut decoder, slice, "rat", Some(0), &[]);
            let wipes = Wipes::default();
            discover_grid_attacks(&decoder, &archetype, (&grid, None), (&actions, &wipes))
        };
        let plague = attacks_of("rat/wildlife_rat_plaguerat.dynamicslice");
        let hercyne = attacks_of("rat/wildlife_rat_hercynerat.dynamicslice");
        assert_eq!(plague.melee.len(), 2);
        assert_eq!(hercyne.melee, [slash_task]);
        assert!(plague.removed.is_empty());
        assert_eq!(
            hercyne.removed[&Removal::NeverSeen],
            BTreeSet::from(["Attack_BigBite_CAGE_Task".to_owned()])
        );
        let lost_m = plague.melee_range_m - hercyne.melee_range_m;
        assert!(lost_m.abs() < f32::EPSILON, "{lost_m} m of its reach");
    }

    #[test]
    fn fill_missing_trees_skips_ftue_binds_siblings_and_builds_grid_trees() {
        let mut decoder = TreeDecoder::default();
        let fake_name = decoder.intern("Fake");
        let fake_node = decoder
            .intern_node(Node {
                name: fake_name,
                utility: 0.0,
                interruptable: true,
                kind: NodeKind::Fake {
                    indefinitely: false,
                },
            })
            .expect("fake node");
        for path in [
            BASEAI_STUN,
            BASEAI_DISTANCE_LEASH,
            BASEAI_UNREACHABLE_LEASH,
            BASEAI_TARGET_DEATH_LEASH,
            BASEAI_TARGET_DEATH_BOSS,
            BASEAI_PATROL,
            BASEAI_WANDER,
            BASEAI_DAMAGE_OUTSIDE_AOI,
            BASEAI_TURN,
            "sharedassets/ai/behaviortrees/rat/rat_plaguerat_base.behaviortree",
            WAITING_TREES[0],
        ] {
            decoder
                .add_built_tree(path, fake_node, 1)
                .expect("base tree");
        }
        let waiting = decoder.tree_by_path(WAITING_TREES[0]).map(|(idx, _)| idx);

        let bite = make_action(
            &mut decoder,
            "spider/spider_attack.actionlist",
            "Attack_Bite",
            WINDOW_DAMAGE,
            &["Spider"],
        );
        let spit = make_action(
            &mut decoder,
            "spider/spider_attack.actionlist",
            "Attack_WebSpit",
            WINDOW_RANGED,
            &["Spider"],
        );
        let other_tag = make_action(
            &mut decoder,
            "spider/spider_attack.actionlist",
            "Attack_OtherOnly",
            WINDOW_DAMAGE,
            &["OtherTag"],
        );
        let move_act = make_action(
            &mut decoder,
            "baseai/baseai_nav.actionlist",
            "Move_Combat",
            WINDOW_HOMING,
            &[],
        );
        let actions = vec![bite, spit, other_tag, move_act];

        let mut tasks = vec![
            (decoder.intern("Attack_Bite_CAGE_Task"), 0),
            (decoder.intern("Attack_WebSpit_CAGE_Task"), 1),
            (decoder.intern("Attack_OtherOnly_CAGE_Task"), 2),
            (decoder.intern(TASK_MOVE_COMBAT), 3),
            (decoder.intern(TASK_MOVE), 3),
            (decoder.intern(TASK_STRAFE), 3),
            (decoder.intern(TASK_TURN), 3),
            (decoder.intern(TASK_STUN), 3),
            (decoder.intern(TASK_RESET_MOVE), 3),
            (decoder.intern(TASK_RESET_IDLE), 3),
        ];
        tasks.sort_by_key(|(id, _)| *id);
        let mut standing: Vec<(NameId, u32)> = tasks
            .iter()
            .copied()
            .filter(|(id, _)| decoder.name(*id) != TASK_STRAFE)
            .collect();
        standing.push((decoder.intern(TASK_COMBAT_IDLE), 3));
        standing.sort_by_key(|(id, _)| *id);
        let mut grid = |path: &str, tasks| Grid {
            path: decoder.intern(path),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let grids = vec![
            grid("spider/spider.grid", tasks),
            grid("spider/spider_standing.grid", standing),
        ];

        let mut archetypes = vec![
            empty_archetype(
                &mut decoder,
                "slices/characters/ftue_corrupted/corrupted_sailor_zone3_club.dynamicslice",
                FTUE_SCRIPTED_TREES[0],
                Some(0),
                &["Spider"],
            ),
            empty_archetype(
                &mut decoder,
                "slices/characters/wildlife_rat_plaguerat.dynamicslice",
                "sharedassets/ai/behaviortrees/rat/rat_plaguerat_base_overrides.behaviortree",
                Some(0),
                &["Rat_Plague"],
            ),
            empty_archetype(
                &mut decoder,
                "slices/characters/spider_melee.dynamicslice",
                "sharedassets/ai/behaviortrees/spider/spider_melee_base_overrides.behaviortree",
                Some(0),
                &["Spider"],
            ),
            empty_archetype(
                &mut decoder,
                "slices/characters/spider_standing.dynamicslice",
                "sharedassets/ai/behaviortrees/spider/spider_standing_base_overrides.behaviortree",
                Some(1),
                &["Spider"],
            ),
            empty_archetype(
                &mut decoder,
                "slices/characters/ice_guardian_solo.dynamicslice",
                WAITING_TREES[0],
                Some(0),
                &["Spider"],
            ),
        ];
        archetypes[4].trees[0].tree = waiting;

        let filled = fill_missing_trees(
            &mut decoder,
            &mut archetypes,
            &grids,
            &actions,
            (&[], &Wipes::default()),
        )
        .expect("fill missing trees");
        assert_eq!(filled.filled, 4);
        assert!(archetypes[4].trees[0].tree.is_some());
        assert_ne!(
            archetypes[4].trees[0].tree, waiting,
            "a tree that waits for a placed thing gives way to a grid-built one"
        );
        assert!(
            archetypes[0].trees[0].tree.is_none(),
            "FTUE tutorial tree must stay unbound"
        );
        assert_eq!(
            archetypes[1].trees[0].tree,
            decoder
                .tree_by_path("sharedassets/ai/behaviortrees/rat/rat_plaguerat_base.behaviortree")
                .map(|(idx, _)| idx),
            "plague rat override binds to rat_plaguerat_base"
        );
        assert!(
            archetypes[2].trees[0].tree.is_some(),
            "spider receives a grid-built stand-in tree"
        );
        let trees = decoder.finish();
        let idles: Vec<bool> = trees
            .nodes
            .iter()
            .filter_map(|node| match &node.kind {
                NodeKind::Cage(cage) if trees.names[node.name as usize] == "CombatIdle" => {
                    Some(cage.wait_for_completion)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            idles,
            [true],
            "the one that cannot strafe waits for its idle"
        );
    }

    /// Bug, table of 2026-12-26: nine bosses of ours (`werewolf_lord`, the seraphs of the trial)
    /// had the victory of their slice as the finisher of the first downed player, and it kills the
    /// whole group. `Attack_Bite` is the finisher of most creatures.
    #[test]
    fn a_boss_keeps_its_victory_until_no_player_lives() {
        let mut decoder = TreeDecoder::default();
        let mut of = |finisher: Option<&str>| {
            let mut creature = empty_archetype(&mut decoder, "boss", "boss", None, &[]);
            creature.config = finisher
                .map(|task| {
                    let task = decoder.intern(task);
                    (decoder.key(FINISHER_KEY), Value::Text(task))
                })
                .into_iter()
                .collect();
            target_death_tree(&mut decoder, &creature)
        };
        assert_eq!(of(Some("Victory_CAGE_Task")), BASEAI_TARGET_DEATH_BOSS);
        // the ice golem of the catacombs
        assert_eq!(of(Some("Victory_CAGETask")), BASEAI_TARGET_DEATH_BOSS);
        assert_eq!(of(Some("Attack_Bite_CAGE_Task")), BASEAI_TARGET_DEATH_LEASH);
        assert_eq!(of(None), BASEAI_TARGET_DEATH_LEASH);
    }

    /// A charge is one attack of three tasks, and its middle runs to the target; an attack the
    /// creature has no task for is left out.
    #[test]
    fn a_measured_fight_becomes_one_picker_of_its_attacks() {
        const LIST: &str = "warden/warden.actionlist";
        const CHARGE: [&str; 3] = [
            "Charge_Intro_CAGE_Task",
            "Charge_Loop_CAGE_Task",
            "Charge_End_CAGE_Task",
        ];
        const FIGHT: MeasuredFight = MeasuredFight {
            tree: "warden",
            tag: None,
            rounds: &[],
            attacks: &[
                MeasuredAttack {
                    tasks: &CHARGE,
                    weight: 0.4,
                    range_m: (7.0, 29.0),
                    stands_s: Some((5.0, 5.0)),
                    phase: None,
                    time: None,
                    sets_tag: None,
                    from_mark: None,
                    at_random: false,
                },
                MeasuredAttack {
                    tasks: &["Attack_Of_Another_CAGE_Task"],
                    weight: 0.6,
                    range_m: (1.0, 5.0),
                    stands_s: None,
                    phase: None,
                    time: None,
                    sets_tag: None,
                    from_mark: None,
                    at_random: false,
                },
            ],
            chained: 0.0,
            pause_s: (0.0, 1.5),
            run_m: (6.0, 2.0),
            strafe_m: None,
        };
        const CHAINS: MeasuredFight = MeasuredFight {
            chained: 0.4,
            ..FIGHT
        };
        let mut decoder = TreeDecoder::default();
        let actions = vec![make_action(
            &mut decoder,
            LIST,
            "Charge",
            WINDOW_DAMAGE,
            &[],
        )];
        let mut tasks = CHARGE.map(|task| (decoder.intern(task), 0)).to_vec();
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("warden/warden.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "warden", "warden", Some(0), &[]);
        let empty = decoder.intern("");
        let [charge, other] = FIGHT.attacks else {
            panic!("two attacks");
        };
        let grid = (&grid, actions.as_slice());
        assert!(playable_tasks(&decoder, &archetype, grid, charge.tasks).is_some());
        assert_eq!(
            playable_tasks(&decoder, &archetype, grid, other.tasks),
            None
        );
        let (_, nodes) = measured_attacks(
            &mut decoder,
            &archetype,
            grid,
            (&FIGHT, None),
            (None, empty),
        )
        .expect("the picker");
        assert_eq!(
            nodes, 8,
            "pause, pick, range, order, three steps and the time of the middle"
        );
        let (_, nodes) = measured_attacks(
            &mut decoder,
            &archetype,
            grid,
            (&CHAINS, None),
            (None, empty),
        )
        .expect("the picker");
        assert_eq!(
            nodes,
            2 * 8 + 1,
            "the draw, then the same with and without a pause"
        );
        let (grid, _) = grid;
        let [start, middle, end] = CHARGE.map(|task| decoder.intern(task));
        assert_eq!(
            attack_parts(&decoder, grid, start),
            [start, middle, end],
            "its start leads to its middle and its end"
        );
        assert_eq!(attack_parts(&decoder, grid, middle), [middle]);
    }

    /// The raid boss `Lost_Twin_Jesters`: no pause after an attack, only the time of each one.
    #[test]
    fn an_attack_with_its_own_time_waits_for_it_alone() {
        const SWIPE_AGAIN_S: (f32, f32) = (4.0, 6.0);
        const SWIPES: AttackTime = AttackTime {
            name: "Swipe",
            again_s: SWIPE_AGAIN_S,
        };
        const LEFT: MeasuredAttack = MeasuredAttack {
            tasks: &["Swipe_L_CAGE_Task"],
            weight: 0.4,
            range_m: (0.0, 3.0),
            stands_s: None,
            phase: None,
            time: Some(SWIPES),
            sets_tag: None,
            from_mark: None,
            at_random: false,
        };
        const FIGHT: MeasuredFight = MeasuredFight {
            tree: "warden",
            tag: None,
            rounds: &[],
            attacks: &[
                LEFT,
                MeasuredAttack {
                    tasks: &["Swipe_R_CAGE_Task"],
                    ..LEFT
                },
                MeasuredAttack {
                    tasks: &["Stomp_CAGE_Task"],
                    time: Some(AttackTime {
                        name: "Stomp",
                        again_s: (10.0, 12.0),
                    }),
                    ..LEFT
                },
            ],
            chained: 1.0,
            pause_s: (0.0, 0.0),
            run_m: (3.0, 1.6),
            strafe_m: None,
        };
        let mut decoder = TreeDecoder::default();
        let actions = vec![make_action(
            &mut decoder,
            "warden/warden.actionlist",
            "Swipe",
            WINDOW_DAMAGE,
            &[],
        )];
        let mut tasks: Vec<_> = FIGHT
            .attacks
            .iter()
            .map(|attack| (decoder.intern(attack.tasks[0]), 0))
            .collect();
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("warden/warden.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "warden", "warden", Some(0), &[]);
        let empty = decoder.intern("");
        let (picker, nodes) = measured_attacks(
            &mut decoder,
            &archetype,
            (&grid, actions.as_slice()),
            (&FIGHT, None),
            (None, empty),
        )
        .expect("the picker");
        assert_eq!(
            nodes,
            1 + 3 * 4,
            "the pick, then the time, range, order and step of each attack"
        );
        let trees = decoder.finish();
        let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let NodeKind::UtilitySelector { children, .. } = kind(picker) else {
            panic!("no pause before the pick: {:?}", kind(picker));
        };
        let first = usize::try_from(children.first).expect("a child list");
        let count = usize::try_from(children.count).expect("a count");
        let times: Vec<_> = trees.child_ids[first..first + count]
            .iter()
            .map(|id| match kind(*id) {
                NodeKind::Cooldown { cooldown, .. } => cooldown,
                other => panic!("a time of its own, not {other:?}"),
            })
            .collect();
        let [left, right, stomp] = times.as_slice() else {
            panic!("three attacks");
        };
        assert_eq!(left.name, right.name, "both swipes share a time");
        assert_ne!(left.name, stomp.name);
        assert_eq!(left.min, Param::literal(Value::Float(SWIPE_AGAIN_S.0)));
        assert_eq!(left.max, Param::literal(Value::Float(SWIPE_AGAIN_S.1)));
    }

    /// The raid boss `Hercyne_Echidna`: her big moves come in turn, each behind a time of its own,
    /// and half her health changes them.
    #[test]
    fn a_round_plays_the_first_move_whose_time_and_phase_are_right() {
        const UNDER_HALF: FightPhase = FightPhase {
            key: "Warden_Phase_2",
            ended: true,
        };
        const ROUND_AGAIN_S: (f32, f32) = (15.0, 16.0);
        const SLAM_AGAIN_S: (f32, f32) = (30.0, 40.0);
        const ROUND: MeasuredRound = MeasuredRound {
            again_s: ROUND_AGAIN_S,
            first_s: None,
            moves: &[
                RoundMove {
                    tasks: &["Roar_CAGE_Task", "Slam_CAGE_Task"],
                    phase: Some(UNDER_HALF),
                    range_m: None,
                    again_s: Some(SLAM_AGAIN_S),
                    stands_s: None,
                    leap_nav: None,
                    then: None,
                },
                RoundMove {
                    tasks: &["Move_Of_Another_CAGE_Task"],
                    phase: None,
                    range_m: None,
                    again_s: None,
                    stands_s: None,
                    leap_nav: None,
                    then: None,
                },
                RoundMove {
                    tasks: &["Roar_CAGE_Task"],
                    phase: None,
                    range_m: Some((2.0, 9.0)),
                    again_s: None,
                    stands_s: None,
                    leap_nav: None,
                    then: None,
                },
            ],
        };
        let mut decoder = TreeDecoder::default();
        let actions = vec![make_action(
            &mut decoder,
            "warden/warden.actionlist",
            "Roar",
            WINDOW_DAMAGE,
            &[],
        )];
        let [roar, slam] = ["Roar_CAGE_Task", "Slam_CAGE_Task"].map(|task| decoder.intern(task));
        let mut tasks = vec![(roar, 0), (slam, 0)];
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("warden/warden.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "warden", "warden", Some(0), &[]);
        let empty = decoder.intern("");
        let (round, nodes) = measured_round(
            &mut decoder,
            &archetype,
            (&grid, actions.as_slice()),
            (0, &ROUND),
            (None, empty),
        )
        .expect("the round");
        assert_eq!(
            nodes, 10,
            "the round, its choice, the slam's time, gate, order and two steps, the roar's gate, \
             order and step, less the move of another"
        );

        let phase = decoder.key(UNDER_HALF.key);
        let trees = decoder.finish();
        let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let cooldown = |id| match kind(id) {
            NodeKind::Cooldown {
                child, cooldown, ..
            } => (child.expect("child"), cooldown),
            other => panic!("a cooldown, not {other:?}"),
        };
        let conditions = |id| match kind(id) {
            NodeKind::BlackboardCondition { gates, .. } => &gates.entry.conditions,
            other => panic!("a gate, not {other:?}"),
        };
        let seconds = |(least_s, most_s): (f32, f32)| {
            [least_s, most_s].map(|time_s| Param::literal(Value::Float(time_s)))
        };
        let (choice, between) = cooldown(round);
        assert_eq!([between.min, between.max], seconds(ROUND_AGAIN_S));
        let NodeKind::Selector(children) = kind(choice) else {
            panic!("the first move that can start");
        };
        assert_eq!(children.count, 2);
        let first = usize::try_from(children.first).expect("a child list");
        let (slam, own) = cooldown(trees.child_ids[first]);
        assert_eq!([own.min, own.max], seconds(SLAM_AGAIN_S));
        assert_ne!(own.name, between.name, "each time runs by itself");
        let [only] = conditions(slam).as_slice() else {
            panic!("its phase alone");
        };
        assert_eq!(only.left.key, Some(phase));
        assert_eq!(
            (only.left.value, only.right),
            (Some(Value::Int(0)), Param::literal(Value::Int(1))),
            "with no phase data no phase ended"
        );
        assert_eq!(conditions(trees.child_ids[first + 1]).len(), 2, "its range");
    }

    /// the raid's `Lost_Heiress`: each hit of her dance goes to another player, and the run before it
    /// to the same one
    #[test]
    fn each_leap_of_a_move_picks_its_own_player() {
        const TASKS: [&str; 6] = [
            "Dance_Preparation_CAGE_Task",
            "Dance_Loop_CAGE_Task",
            "Dance_Delivery_CAGE_Task",
            "Dance_Loop_CAGE_Task",
            "Dance_Delivery_CAGE_Task",
            "Dance_Finisher_CAGE_Task",
        ];
        let mut decoder = TreeDecoder::default();
        let empty = decoder.intern("");
        let leap_nav = decoder.intern("DanceOfDeath");
        let tasks = TASKS.map(|task| decoder.intern(task));
        let (root, nodes) =
            leaps_in_order(&mut decoder, &tasks, (Some(leap_nav), empty)).expect("the dance");
        assert_eq!(nodes, 1 + 1 + 2 * 4 + 3);
        let trees = decoder.finish();
        let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let steps = |id: NodeId| match kind(id) {
            NodeKind::Sequencer(steps) => {
                let first = usize::try_from(steps.first).expect("a child list");
                let count = usize::try_from(steps.count).expect("a count");
                trees.child_ids[first..first + count].to_vec()
            }
            other => panic!("an order, not {other:?}"),
        };
        let dance = steps(root);
        assert!(
            matches!(kind(dance[0]), NodeKind::Cage(_)),
            "at her own target"
        );
        let picks = &dance[1..];
        assert_eq!(picks.len(), 3, "two hits and the finisher");
        assert!(
            picks[0] != picks[1],
            "a node keeps its pick, so each leap has a node of its own"
        );
        let parts: Vec<_> = picks
            .iter()
            .map(|pick| match kind(*pick) {
                NodeKind::ActionTargetTracker { child, params } => {
                    let guid = params.profile.expect("the profile").guid;
                    assert_eq!(guid, RANDOM_ENEMY_PROFILE_GUID.to_be_bytes());
                    steps(child.expect("its moves"))
                }
                other => panic!("a pick, not {other:?}"),
            })
            .collect();
        let NodeKind::Navigation(run) = kind(parts[0][0]) else {
            panic!("the run to the player");
        };
        assert_eq!(run.motion.nav_config, Some(leap_nav));
        assert!(matches!(kind(parts[0][1]), NodeKind::Cage(_)));
        assert_eq!(parts[2].len(), 1, "the finisher has no run");
    }

    fn boss_grid(decoder: &mut TreeDecoder, tasks: &[&str]) -> (Grid, Vec<CageAction>) {
        let list = "boss/boss.actionlist";
        let action = make_action(decoder, list, "Hit", WINDOW_DAMAGE, &[]);
        let mut tasks: Vec<_> = tasks.iter().map(|task| (decoder.intern(task), 0)).collect();
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("boss/boss.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        (grid, vec![action])
    }

    fn finished(decoder: TreeDecoder) -> AiData {
        let decoded = decoder.finish();
        AiData {
            names: decoded.names,
            keys: decoded.keys,
            nodes: decoded.nodes,
            child_ids: decoded.child_ids,
            ..AiData::default()
        }
    }

    fn below(trees: &AiData, id: NodeId) -> Vec<NodeId> {
        let kind = &trees.node(id).kind;
        let children = trees.children(id);
        if children.is_empty() {
            kind.child().into_iter().collect()
        } else {
            children.to_vec()
        }
    }

    /// what a picker gets of a child: the largest utility of its nodes
    fn picked_with(trees: &AiData, id: NodeId) -> f32 {
        let under = below(trees, id);
        let most = under.into_iter().map(|child| picked_with(trees, child));
        most.fold(trees.node(id).utility, f32::max)
    }

    /// Bug, 2026-12-27: each part of an attack had the utility 1, which hid the share of the attack.
    /// all 26 pickers of the built table took each attack as often as each other one
    #[test]
    fn the_share_of_each_attack_gets_to_its_picker() {
        const CENTRE: Mark = Mark {
            tag: "Centre",
            arrival_m: 3.0,
        };
        const RARE: MeasuredAttack = MeasuredAttack {
            tasks: &["Rare_CAGE_Task", "Rare_Loop_CAGE_Task"],
            weight: 0.04,
            range_m: (0.0, 5.0),
            stands_s: Some((1.0, 2.0)),
            phase: None,
            time: None,
            sets_tag: None,
            from_mark: Some(CENTRE),
            at_random: true,
        };
        const OFTEN: MeasuredAttack = MeasuredAttack {
            tasks: &["Often_CAGE_Task"],
            weight: 0.84,
            stands_s: None,
            from_mark: None,
            at_random: false,
            ..RARE
        };
        const FIGHT: MeasuredFight = MeasuredFight {
            tree: "boss",
            tag: None,
            rounds: &[],
            attacks: &[RARE, OFTEN],
            chained: 1.0,
            pause_s: (0.0, 0.0),
            run_m: (5.0, 3.0),
            strafe_m: None,
        };
        let mut decoder = TreeDecoder::default();
        let tasks = [
            RARE.tasks[0],
            RARE.tasks[1],
            OFTEN.tasks[0],
            TASK_MOVE_COMBAT,
        ];
        let (grid, actions) = boss_grid(&mut decoder, &tasks);
        let archetype = empty_archetype(&mut decoder, "boss", "boss", Some(0), &[]);
        let empty = decoder.intern("");
        let (picker, _) = measured_attacks(
            &mut decoder,
            &archetype,
            (&grid, actions.as_slice()),
            (&FIGHT, None),
            (None, empty),
        )
        .expect("the picker");
        let trees = finished(decoder);
        let shares: Vec<f32> = below(&trees, picker)
            .into_iter()
            .map(|pick| picked_with(&trees, pick))
            .collect();
        assert_eq!(shares, [RARE.weight, OFTEN.weight]);
    }

    /// `Hercyne_Typhon` (retail, 5 howls): the marked player is a random one, and the way of the
    /// delivery goes by the distance to him as it starts
    #[test]
    fn a_howl_ends_by_the_distance_to_the_one_it_picked() {
        const HOWL: MeasuredRound = MeasuredRound {
            again_s: (50.0, 60.0),
            first_s: None,
            moves: &[RoundMove {
                tasks: &["Howl_CAGE_Task"],
                phase: None,
                range_m: None,
                again_s: None,
                stands_s: None,
                leap_nav: None,
                then: Some(AtRandomPlayer {
                    from_mark: Mark {
                        tag: "Centre",
                        arrival_m: 3.0,
                    },
                    tasks: &["Prepare_CAGE_Task"],
                    ends: &[("Close_CAGE_Task", 7.5), ("Long_CAGE_Task", f32::MAX)],
                }),
            }],
        };
        const TASKS: [&str; 5] = [
            "Howl_CAGE_Task",
            "Prepare_CAGE_Task",
            "Close_CAGE_Task",
            "Long_CAGE_Task",
            TASK_MOVE_COMBAT,
        ];
        let mut decoder = TreeDecoder::default();
        let (grid, actions) = boss_grid(&mut decoder, &TASKS);
        let archetype = empty_archetype(&mut decoder, "boss", "boss", Some(0), &[]);
        let empty = decoder.intern("");
        let (round, _) = measured_round(
            &mut decoder,
            &archetype,
            (&grid, actions.as_slice()),
            (0, &HOWL),
            (None, empty),
        )
        .expect("the round");
        let trees = finished(decoder);
        // depth first: each move in its order, with the pick that it acts on
        let mut found = Vec::new();
        let mut open = vec![(round, None)];
        while let Some((id, mut pick)) = open.pop() {
            if let NodeKind::ActionTargetTracker { params, .. } = &trees.node(id).kind {
                let profile = params.profile.expect("a profile").guid;
                pick = Some((u128::from_be_bytes(profile), trees.name(params.tag_filter)));
            }
            let mut under = below(&trees, id);
            under.reverse();
            if under.is_empty() {
                found.push((trees.name(trees.node(id).name), pick));
            }
            open.extend(under.into_iter().map(|child| (child, pick)));
        }
        let player = Some((RANDOM_ENEMY_PROFILE_GUID, ""));
        assert_eq!(
            found,
            [
                (TASKS[0], None),
                ("ToTheMark", Some((RANDOM_ALLY_PROFILE_GUID, "Centre"))),
                (TASKS[1], player),
                ("TurnOfTheEnd", player),
                (TASKS[2], player),
                (TASKS[3], player),
            ]
        );
    }

    /// `Attack_PurgingBlade` has no version for the tags that the `Lost_Heiress` always has
    #[test]
    fn an_attack_that_sets_a_tag_can_play_its_version_of_it() {
        const BLADE: MeasuredAttack = MeasuredAttack {
            tasks: &["Blade_CAGE_Task"],
            weight: 1.0,
            range_m: (0.0, 5.0),
            stands_s: None,
            phase: None,
            time: None,
            sets_tag: Some("Alt"),
            from_mark: None,
            at_random: false,
        };
        let mut decoder = TreeDecoder::default();
        let blade = make_action(
            &mut decoder,
            "warden/warden.actionlist",
            "Blade",
            WINDOW_DAMAGE,
            &["Alt"],
        );
        let actions = vec![blade];
        let grid = Grid {
            path: decoder.intern("warden/warden.grid"),
            animation_database: None,
            tasks: vec![(decoder.intern(BLADE.tasks[0]), 0)],
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "warden", "warden", Some(0), &[]);
        let grid = (&grid, actions.as_slice());
        assert!(playable_attack(&decoder, &archetype, grid, &BLADE).is_some());
        assert_eq!(
            playable_tasks(&decoder, &archetype, grid, BLADE.tasks),
            None
        );
    }

    /// The trial's empress while her pedestals stand (retail: 5 fights): the start of her wait
    /// once, then only its loop, 27 plays, and its end once after them.
    #[test]
    fn a_boss_that_waits_plays_its_start_once_its_loop_and_its_end() {
        const WAIT: Interlude = Interlude {
            key: "Boss_Phase",
            during: 1,
            enter: "Enter_CAGE_Task",
            hold: "Hold_CAGE_Task",
            leave: "Leave_CAGE_Task",
        };
        let mut decoder = TreeDecoder::default();
        let actions = vec![make_action(
            &mut decoder,
            "empress/empress.actionlist",
            "Wait",
            WINDOW_DAMAGE,
            &[],
        )];
        let mut tasks: Vec<_> = [WAIT.enter, WAIT.hold, WAIT.leave]
            .map(|task| (decoder.intern(task), 0))
            .into();
        tasks.sort_by_key(|(id, _)| *id);
        let grid = Grid {
            path: decoder.intern("empress/empress.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(&mut decoder, "empress", "empress", Some(0), &[]);
        let empty = decoder.intern("");
        let ([during, after], _) = interlude_moves(
            &mut decoder,
            &archetype,
            (&grid, actions.as_slice()),
            &WAIT,
            empty,
        )
        .expect("the nodes")
        .expect("she can play them");

        let trees = decoder.finish();
        let node = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let gated = |id| match node(id) {
            NodeKind::BlackboardCondition { child, gates } => {
                let [only] = gates.entry.conditions.as_slice() else {
                    panic!("the phase alone");
                };
                (child.expect("child"), only.right)
            }
            other => panic!("a gate, not {other:?}"),
        };
        let once = |id| match node(id) {
            NodeKind::CountLimiter { max, .. } => *max == Param::literal(Value::Int(1)),
            _ => false,
        };
        let (ways, in_phase) = gated(during);
        assert_eq!(in_phase, Param::literal(Value::Int(1)));
        let NodeKind::Selector(ways) = node(ways) else {
            panic!("the start, else the loop");
        };
        let first = usize::try_from(ways.first).expect("a child list");
        let (enter, helpers) = gated(trees.child_ids[first]);
        assert_eq!(helpers, Param::literal(Value::Int(0)), "until they came");
        assert!(once(enter));
        assert!(matches!(
            node(trees.child_ids[first + 1]),
            NodeKind::Cage(_)
        ));
        let (leave, after_phase) = gated(after);
        assert_eq!(after_phase, Param::literal(Value::Int(2)));
        assert!(once(leave));
    }

    /// each node of the tree that a creature with the missing tree `path` and all of `tasks` gets
    fn nodes_of_filled_tree(path: &str, tasks: &[&str], nav: &str) -> (AiData, Vec<NodeId>) {
        let mut decoder = TreeDecoder::default();
        let (grid, actions) = boss_grid(&mut decoder, tasks);
        let mut boss = empty_archetype(&mut decoder, "boss", path, Some(0), &[]);
        let nav = NavConfig {
            kind: decoder.intern(nav),
            ..boss.nav_configs[0].clone()
        };
        boss.nav_configs.push(nav);
        let wipes = Wipes::default();
        let filled = fill_missing_trees(
            &mut decoder,
            std::slice::from_mut(&mut boss),
            &[grid],
            &actions,
            (&[], &wipes),
        );
        assert_eq!(filled.expect("the tree").filled, 1);
        let built = format!("{path}#grid:boss");
        let (_, root) = decoder.tree_by_path(&built).expect("its tree");
        let root = root.expect("a root");
        let trees = finished(decoder);
        let mut found = Vec::new();
        let mut open = vec![root];
        while let Some(id) = open.pop() {
            found.push(id);
            open.extend(below(&trees, id));
        }
        (trees, found)
    }

    /// the wait and the leaps are of no use when the tree of the creature leaves them out
    #[test]
    fn the_trees_of_the_empress_and_of_the_heiress_hold_their_own_moves() {
        const EMPRESS: &str = "sharedassets/ai/behaviortrees/dynasty_empress/soultrialversion/empress_solo_base_behavior.behaviortree";
        const HEIRESS: &str = "sharedassets/ai/behaviortrees/palatines_and_heiress/lost_heiress_base_behavior.behaviortree";
        const LEAP_NAV: &str = "DanceOfDeath";
        const HITS: usize = 8;
        let tasks_of = |path| {
            let fight = measured_fight(path, |_| false).expect("its fight");
            let picks = fight.attacks.iter().flat_map(|attack| attack.tasks);
            let rounds = fight.rounds.iter().flat_map(|round| round.moves);
            picks
                .chain(rounds.flat_map(|step| step.tasks))
                .copied()
                .collect::<BTreeSet<&str>>()
        };

        let wait = interlude(EMPRESS).expect("her wait");
        let mut tasks = tasks_of(EMPRESS);
        tasks.extend([wait.enter, wait.hold, wait.leave]);
        let tasks: Vec<&str> = tasks.into_iter().collect();
        let (trees, nodes) = nodes_of_filled_tree(EMPRESS, &tasks, LEAP_NAV);
        for task in [wait.enter, wait.hold, wait.leave] {
            let plays = nodes.iter().filter(|id| {
                let node = trees.node(**id);
                trees.name(node.name) == task && matches!(node.kind, NodeKind::Cage(_))
            });
            assert_eq!(plays.count(), 1, "{task}");
        }

        let tasks: Vec<&str> = tasks_of(HEIRESS).into_iter().collect();
        let (trees, nodes) = nodes_of_filled_tree(HEIRESS, &tasks, LEAP_NAV);
        let leaps = nodes.iter().filter(|id| match &trees.node(**id).kind {
            NodeKind::Navigation(run) => {
                let nav = run.motion.nav_config;
                nav.is_some_and(|nav| trees.name(nav) == LEAP_NAV)
            }
            _ => false,
        });
        assert_eq!(leaps.count(), HITS, "each with a pick of its own");
    }

    /// The raid boss `Lost_Heiress`: her dance comes at its time in the fight, not with its start, and
    /// so in each next fight.
    #[test]
    fn the_first_move_of_a_round_waits_from_the_start_of_the_fight() {
        const FIRST_S: (f32, f32) = (8.0, 10.0);
        const AT_ONCE: MeasuredRound = MeasuredRound {
            again_s: (15.0, 16.0),
            first_s: None,
            moves: &[],
        };
        const LATER: MeasuredRound = MeasuredRound {
            first_s: Some(FIRST_S),
            ..AT_ONCE
        };
        let mut decoder = TreeDecoder::default();
        let none = first_round_times(&mut decoder, &[AT_ONCE]).expect("the steps");
        assert_eq!(none, None, "its first move comes at once");
        let (start, over, nodes) = first_round_times(&mut decoder, &[AT_ONCE, LATER])
            .expect("the steps")
            .expect("a round that waits");
        assert_eq!(
            nodes, 6,
            "the start's gate, order, time and fact, the other gate and its fact"
        );
        let started = decoder.key(BB_FIGHT_STARTED);
        let its_time = decoder.intern(&round_time(1));
        let trees = decoder.finish();
        let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let gated = |id, is_started: bool| match kind(id) {
            NodeKind::BlackboardCondition { child, gates } => {
                assert_eq!(gates.entry.conditions, [cond_bool(started, is_started)]);
                kind(child.expect("a child"))
            }
            other => panic!("a gate, not {other:?}"),
        };
        let fact = |is_started| NodeKind::SetFact {
            key: started,
            op: FactOp::Assign,
            value: Param::literal(Value::Bool(is_started)),
        };
        let NodeKind::Sequencer(steps) = gated(start, false) else {
            panic!("its steps");
        };
        assert_eq!(steps.count, 2);
        let first = usize::try_from(steps.first).expect("a child list");
        let NodeKind::SetCooldown(time) = kind(trees.child_ids[first]) else {
            panic!("the time of the round that waits");
        };
        assert_eq!(time.name, its_time, "the time that holds the round");
        assert_eq!(
            [time.min, time.max],
            [FIRST_S.0, FIRST_S.1].map(|time_s| Param::literal(Value::Float(time_s)))
        );
        assert_eq!(*kind(trees.child_ids[first + 1]), fact(true));
        assert_eq!(*gated(over, true), fact(false), "ready for the next fight");
    }

    #[test]
    fn the_torrent_walks_as_a_swarm_at_its_own_speed() {
        let mut decoder = TreeDecoder::default();
        let task = decoder.intern(TASK_MOVE_COMBAT);
        let run = decoder.intern(NAV_RUN_TO_TARGET);
        let nav = default_navigation(task, Some(run), task);
        let walk = Node {
            name: task,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::Navigation(Box::new(nav)),
        };
        let root = decoder.intern_node(walk).expect("a node");
        decoder
            .add_built_tree(SWARM_TREE, root, 1)
            .expect("the swarm's tree");
        let mut archetypes = vec![empty_archetype(
            &mut decoder,
            "slices/characters/spellslices/torrent.dynamicslice",
            TORRENT_TREE,
            None,
            &[],
        )];
        let filled = fill_missing_trees(
            &mut decoder,
            &mut archetypes,
            &[],
            &[],
            (&[], &Wipes::default()),
        )
        .expect("fill missing trees");
        let (index, root) = decoder.tree_by_path(TORRENT_TREE).expect("its tree");
        assert_eq!(
            (filled.filled, archetypes[0].trees[0].tree),
            (1, Some(index))
        );
        let NodeKind::Navigation(own) =
            &decoder.node_of(root.expect("a root")).expect("a node").kind
        else {
            panic!("a walk");
        };
        assert_eq!(own.motion.nav_config, Some(run));
        assert_eq!(
            own.motion.max_speed,
            Param::literal(Value::Float(TORRENT_MPS))
        );
        assert!(own.motion.sets_max_speed);
    }

    /// Retail (1018, the triggers of three eggs with the health of each at that time)
    #[test]
    fn an_egg_tells_its_growth_and_hatches_above_95() {
        const SENT: [(f64, &str); 9] = [
            (50.0, "GrowthVisual50"),
            (59.0, "GrowthVisual50"),
            (62.0, "GrowthVisual60"),
            (71.0, "GrowthVisual70"),
            (80.0, "GrowthVisual70"),
            (83.0, "GrowthVisual80"),
            (92.0, "GrowthVisual90"),
            (95.0, "GrowthVisual90"),
            (98.0, "HatchEgg"),
        ];
        let mut decoder = TreeDecoder::default();
        let tree = gridless_tree(&mut decoder, EGG_TREE).expect("nodes");
        let (index, root) = decoder.tree_by_path(EGG_TREE).expect("its tree");
        assert_eq!(tree, Some(index));
        let trees = decoder.finish();
        let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
        let NodeKind::FrequencyLimiter {
            child: Some(picks), ..
        } = kind(root.expect("a root"))
        else {
            panic!("its beat");
        };
        let NodeKind::Selector(steps) = kind(*picks) else {
            panic!("its picks");
        };
        let first = usize::try_from(steps.first).expect("a child list");
        let count = usize::try_from(steps.count).expect("a child list");
        let steps = &trees.child_ids[first..first + count];
        for (percent, trigger) in SENT {
            let sent: Vec<&str> = steps
                .iter()
                .filter_map(|step| {
                    let NodeKind::BlackboardCondition { child, gates } = kind(*step) else {
                        panic!("a gate");
                    };
                    let open = gates.entry.conditions.iter().all(|condition| {
                        let Some(Value::Float(bound)) = condition.right.value else {
                            panic!("a share");
                        };
                        let bound = f64::from(bound);
                        match condition.op {
                            CompareOp::GreaterThan => percent > bound,
                            _ => percent <= bound,
                        }
                    });
                    let sends = match kind(child.expect("a trigger")) {
                        NodeKind::CountLimiter { child, .. } => kind(child.expect("a trigger")),
                        sends => sends,
                    };
                    let NodeKind::TriggerEntity { trigger } = sends else {
                        panic!("a trigger");
                    };
                    open.then(|| trees.names[*trigger as usize].as_str())
                })
                .collect();
            assert_eq!(sent, [trigger], "{percent}");
        }
    }

    /// Retail: the beam of Imhotep's source walks after its player (658), the mammoth's aims at him
    /// (937, 971)
    #[test]
    fn a_beam_source_has_its_beam_on_for_good() {
        for (path, mode) in BEAM_SOURCE_TREES {
            let mut decoder = TreeDecoder::default();
            let tree = gridless_tree(&mut decoder, path).expect("nodes");
            let beam = decoder.intern(SOURCE_BEAM);
            let (index, root) = decoder.tree_by_path(path).expect("its tree");
            assert_eq!(tree, Some(index));
            let trees = decoder.finish();
            let kind = |id: NodeId| &trees.nodes[usize::try_from(id).expect("a node")].kind;
            let NodeKind::Sequencer(steps) = kind(root.expect("a root")) else {
                panic!("its steps");
            };
            let first = usize::try_from(steps.first).expect("a child list");
            assert_eq!(
                *kind(trees.child_ids[first]),
                NodeKind::SetBeam {
                    beam,
                    active: true,
                    aim_mode: Param::literal(Value::Int(mode)),
                    lock_target: false,
                }
            );
            assert_eq!(
                *kind(trees.child_ids[first + 1]),
                NodeKind::Fake { indefinitely: true }
            );
        }
    }

    #[test]
    fn the_archer_of_a_memory_only_shoots() {
        let mut decoder = TreeDecoder::default();
        let actions = ["Memory", "Melee"].map(|name| {
            make_action(
                &mut decoder,
                "swamp/dryad_archer.actionlist",
                name,
                WINDOW_DAMAGE,
                &["Bow"],
            )
        });
        let shot = decoder.intern(MEMORY_ARCHER_TASK);
        let melee = decoder.intern("Attack_Melee_CAGE_Task");
        let mut tasks = vec![(shot, 0), (melee, 1)];
        tasks.sort_by_key(|(task, _)| *task);
        let grid = Grid {
            path: decoder.intern("swamp/dryad_archer.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let mut archetypes = vec![empty_archetype(
            &mut decoder,
            "slices/characters/swamp_dryad_archer_upyr_minion.dynamicslice",
            MEMORY_ARCHER_TREE,
            Some(0),
            &["Bow"],
        )];
        fill_missing_trees(
            &mut decoder,
            &mut archetypes,
            &[grid],
            &actions,
            (&[], &Wipes::default()),
        )
        .expect("fill missing trees");
        let (index, root) = decoder.tree_by_path(MEMORY_ARCHER_TREE).expect("its tree");
        assert_eq!(archetypes[0].trees[0].tree, Some(index));
        let root = decoder.node_of(root.expect("a root")).expect("a node");
        let NodeKind::Cage(cage) = &root.kind else {
            panic!("a move");
        };
        assert_eq!(cage.task, Param::literal(Value::Text(shot)));
    }

    /// The Lost Legacy boss's instance tree is not in `Server.pak`; he runs his base tree, which
    /// picks its branch from his `Boss_Phase` (live 2026-12-19: he stood with no tree).
    #[test]
    fn the_lost_legacy_boss_s_instance_tree_binds_to_his_base_tree() {
        const INSTANCE_TREE: &str = "sharedassets/ai/behaviortrees/lostknight/lost_monarch_instance_basebehavior.behaviortree";
        const BASE_TREE: &str =
            "sharedassets/ai/behaviortrees/lostknight/lost_monarch_basebehavior.behaviortree";
        let mut decoder = TreeDecoder::default();
        let fake_name = decoder.intern("Fake");
        let fake_node = decoder
            .intern_node(Node {
                name: fake_name,
                utility: 0.0,
                interruptable: true,
                kind: NodeKind::Fake {
                    indefinitely: false,
                },
            })
            .expect("fake node");
        decoder
            .add_built_tree(BASE_TREE, fake_node, 1)
            .expect("base tree");
        let mut archetypes = vec![empty_archetype(
            &mut decoder,
            "slices/characters/lost_monarch_instance.dynamicslice",
            INSTANCE_TREE,
            None,
            &["Lost_Monarch"],
        )];
        let filled = fill_missing_trees(
            &mut decoder,
            &mut archetypes,
            &[],
            &[],
            (&[], &Wipes::default()),
        )
        .expect("fill missing trees");
        assert_eq!(filled.filled, 1);
        assert_eq!(
            archetypes[0].trees[0].tree,
            decoder.tree_by_path(BASE_TREE).map(|(index, _)| index)
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use nw_ai::decode::server_pak_entries;
    use nw_oodle::KrakenDecompressor;

    use super::*;
    use crate::ai_data::{DEFAULT_SERVER_PAK, SERVER_PAK_ENV};

    /// the trees of the game
    pub(crate) fn entries() -> Vec<(String, Vec<u8>)> {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pak = std::env::var_os(SERVER_PAK_ENV)
            .map_or_else(|| repo.join(DEFAULT_SERVER_PAK), PathBuf::from);
        server_pak_entries(&pak, &KrakenDecompressor).expect("Server.pak")
    }

    #[test]
    fn each_sibling_is_a_file_that_the_missing_tree_is_not() {
        let entries = entries();
        let held = |path: &str| entries.iter().any(|(known, _)| known == path);
        for (missing, sibling) in SIBLING_TREES {
            assert!(!held(missing), "{missing} has its own file");
            assert!(held(sibling), "{sibling}");
        }
    }

    #[test]
    fn each_waiting_tree_is_a_file() {
        let entries = entries();
        for path in WAITING_TREES {
            assert!(entries.iter().any(|(known, _)| known == path), "{path}");
        }
    }

    #[test]
    fn the_held_middle_and_the_end_of_an_action_are_no_attacks_of_their_own() {
        assert!(no_standalone_attack("inqcleric_ignite_loop_cage_task"));
        assert!(no_standalone_attack("inqcleric_ignite_end_cage_task"));
        assert!(!no_standalone_attack("inqcleric_ignite_start_cage_task"));
        assert!(!no_standalone_attack("inqcleric_overhead_cage_task"));
        assert!(no_standalone_attack("encounterevent_sacrifice_cage_task"));
        assert!(no_standalone_attack("victory_cage_task"));
    }

    /// Bug, grid trees 2026-12-26: the raid's soul harvesters, heiress and manager picked the
    /// sacrifice of their encounter as an attack, four bosses their victory.
    #[test]
    fn the_orders_of_an_encounter_are_no_attacks_a_tree_picks() {
        assert!(no_standalone_attack("encounterevent_sacrifice_cage_task"));
        assert!(no_standalone_attack(
            "attack_relicrecall_successful_cage_task"
        ));
        assert!(no_standalone_attack("victory_cage_task"));
        assert!(no_standalone_attack("spell_consume_meatbag_cage_task"));
        // retail kinds pick their own end: it hits the mob itself
        assert!(!no_standalone_attack(
            "unstable_swamp_fiend_self_destruct_cage_task"
        ));
    }

    #[test]
    fn janszoon_s_tree_is_the_great_axeman_s_with_the_officer_s_toss_and_slam() {
        const TOSS_TASK: &str = "Officer_AnchorToss_CAGE_Task";
        let entries = entries();
        let trees = stand_in_trees(&entries).expect("stand-in trees");
        let [(path, root)] = trees.as_slice() else {
            panic!("one stand-in tree");
        };
        assert_eq!(*path, JANSZOON_TREE);
        let combat = find(root, &|element| {
            node_name(element) == Some(COMBAT_SELECTOR)
                && field(element, CHILDREN).is_some_and(|list| {
                    list.children
                        .first()
                        .and_then(|pointer| pointer.children.first())
                        .and_then(node_name)
                        == Some(TOSS_BRANCH)
                })
        })
        .expect("the toss first in the combat selector");
        let branch = &field(combat, CHILDREN).expect("children").children[0];
        assert!(holds_text(branch, TOSS_TASK));
        assert!(!holds_text(branch, TIER_KEY));
        let selector = find(branch, &|element| node_name(element) == Some(TOSS_SELECTOR))
            .expect("toss selector");
        assert_eq!(
            field(selector, CHILDREN).expect("children").children.len(),
            1
        );
        let close = find(root, &|element| {
            node_name(element) == Some(CLOSE_SELECTOR)
                && field(element, CHILDREN).is_some_and(|list| {
                    list.children
                        .first()
                        .and_then(|pointer| pointer.children.first())
                        .and_then(node_name)
                        == Some(SLAM_RANGE)
                })
        })
        .expect("the slam's range first in the close range selector");
        let slam = &field(close, CHILDREN).expect("children").children[0];
        let in_range = slam
            .children
            .first()
            .and_then(|range| field(range, CHILD))
            .and_then(|pointer| pointer.children.first())
            .and_then(node_name);
        assert_eq!(in_range, Some(SLAM_BRANCH), "only the slam in its range");
        assert!(holds_text(slam, SLAM_TASK));
        assert!(!holds_text(slam, "Officer_OceanShield_CAGE_Task"));
        assert!(!holds_text(slam, "Officer_OceanShield_Easy_CAGE_Task"));
        let mut decoder = nw_ai::decode::TreeDecoder::default();
        decoder
            .add_tree(path, root)
            .expect("the built tree decodes");
    }
}
