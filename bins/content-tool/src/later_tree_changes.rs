// SPDX-License-Identifier: AGPL-3.0-or-later
//! Changes that the game's developers made to trees after the build of Server.pak (2024-02-13).
//!
//! The pinned client and the retail recordings are newer than the trees. A move is taken out of
//! a tree here only when the tree makes 10 or more plays of it likely in the recorded fights of
//! the creatures that attack with this tree, and retail plays it in none (Observed, findings
//! `2026-12-26-mob-trees-against-the-client.md`, section 8). That the developers took it out is
//! Inferred, with one exception: their notes of 2024-02-14 name the mist spell of the Swamp Dryad
//! Shamans. The goal of a run is another one here only where the retail runs end elsewhere than
//! the tree says, in each half of the recordings (section 18), and so is the distance at which a mob
//! runs and does not shoot.

use nw_ai::classes::{Class, class_of};
use nw_formats::objectstream::{
    Element, lowercase_crc32, parse_object_stream, write_object_stream,
};

use crate::stand_in_trees::{
    CHILDREN, ENTRY_CONDITIONS, NAME, field, field_mut, for_each_mut, holds_text, node_name, text,
};

/// One change of a tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LaterChange {
    /// The selector `selector` lost its choice that plays `task`.
    Removed {
        /// The selector that had it as a choice.
        selector: &'static str,
        /// The task.
        task: &'static str,
    },
    /// The run `node` ends at another distance range from its target, metres.
    Goal {
        /// The node that runs.
        node: &'static str,
        /// The range in Server.pak: its nearest and its farthest distance.
        from_m: (f32, f32),
        /// The range since.
        to_m: (f32, f32),
    },
    /// The condition node `node` starts at another distance from the target, metres.
    Limit {
        /// The node.
        node: &'static str,
        /// The distance in Server.pak.
        from_m: f32,
        /// The distance since.
        to_m: f32,
    },
}

impl LaterChange {
    const fn removed(selector: &'static str, task: &'static str) -> Self {
        Self::Removed { selector, task }
    }

    /// The hunter's limit between a run and a shot, at the node on each side of it.
    const fn shoots_from(node: &'static str) -> Self {
        Self::Limit {
            node,
            from_m: 10.0,
            to_m: 14.0,
        }
    }

    /// Makes the change under `tree`; the number of places it changed.
    fn apply(self, tree: &mut Element) -> usize {
        match self {
            Self::Removed { selector, task } => drop_choice(tree, selector, task),
            Self::Goal { node, from_m, to_m } => move_goal(tree, node, from_m, to_m),
            Self::Limit { node, from_m, to_m } => move_limit(tree, node, from_m, to_m),
        }
    }
}

const DAMNED_SWORD: &str =
    "sharedassets/ai/behaviortrees/damned/damnedswordsman_attacktree.behaviortree";
const DAMNED_SWORD_FAR: &str =
    "sharedassets/ai/behaviortrees/damned/damnedswordsman_combatbehavior.behaviortree";
const BEACH_SAILOR: &str =
    "sharedassets/ai/behaviortrees/drowned/ftue/drowned_ftue_1hweapon_attacktree.behaviortree";
const SKELETON_GREATSWORD: &str = "sharedassets/ai/behaviortrees/skeleton/attacktrees/skeleton_2hsword_attackbehavior.behaviortree";
const SKELETON_GREATSWORD_MEDIUM: &str = "sharedassets/ai/behaviortrees/skeleton/attacktrees/skeleton_2hsword_attackbehavior_medium.behaviortree";
const SWAMP_SHAMAN: &str =
    "sharedassets/ai/behaviortrees/swamp_dryad/swamp_dryad_shaman_combatbehavior.behaviortree";
const UNDEAD_HUNTER: &str =
    "sharedassets/ai/behaviortrees/undead/undead_hunter_combatbehavior.behaviortree";

const CLOSE_SWORD: &str = "Attack_Close_1H_Sword_02_CAGE_Task";
const FAR_SWORD: &str = "Attack_Far_1H_Sword_03_CAGE_Task";
const FLURRY: &str = "Attack_2H_Flurry_CAGE_Task";
const MISTS: &str = "Shaman_Swamp_Summon_Mists_CAGE_Task";

const COMPARED_WITH: &str = "RightOperand";
const RANGE_MIN: &str = "RangeMinParam";
const RANGE_MAX: &str = "RangeMaxParam";

/// The changes, each with its tree's lower-case path.
const LATER_CHANGES: [(&str, LaterChange); 10] = [
    (
        DAMNED_SWORD,
        LaterChange::removed("ChooseAttack", CLOSE_SWORD),
    ),
    (
        DAMNED_SWORD_FAR,
        LaterChange::removed("SelectMeleeAttack", FAR_SWORD),
    ),
    (
        BEACH_SAILOR,
        LaterChange::removed("SelectMeleeAttack", CLOSE_SWORD),
    ),
    (
        SKELETON_GREATSWORD,
        LaterChange::removed("SelectMeleeCombatBehavior", FLURRY),
    ),
    (
        SKELETON_GREATSWORD_MEDIUM,
        LaterChange::removed("SelectMeleeCombatBehavior", FLURRY),
    ),
    (
        SWAMP_SHAMAN,
        LaterChange::removed("MidRangeAttackBehavior", MISTS),
    ),
    (
        SWAMP_SHAMAN,
        LaterChange::removed("SelectFarRangeCombatAction", MISTS),
    ),
    // Observed: the crossbow run of the Undead Hunter ends 9.5 to 11.6 m from a player who stands
    // still (25 of 27 runs, the middle at 10.5 m), and not at the 4.5 to 6 m of the tree.
    (
        UNDEAD_HUNTER,
        LaterChange::Goal {
            node: "MoveToTargetMid",
            from_m: (4.5, 6.0),
            to_m: (10.0, 11.0),
        },
    ),
    // Observed: it shoots without a run up to 14 m (24 shots and 7 runs from 11 to 14 m, 6 and 20
    // from 14 to 17 m, 9 of 16 recordings), and not only up to the 10 m of the tree. The measure
    // gives back a known limit to within 1 m (plays with 10, 12, 13, 14 and 15 m).
    (
        UNDEAD_HUNTER,
        LaterChange::shoots_from("FarDistanceCombatBehavior"),
    ),
    (
        UNDEAD_HUNTER,
        LaterChange::shoots_from("MidDistanceCombatBehavior"),
    ),
];

/// A later change that does not fit the trees.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum LaterChangeError {
    /// A tree does not read or write.
    #[error("{path}: {reason}")]
    Stream {
        /// The tree.
        path: String,
        /// Why.
        reason: String,
    },
    /// No tree has the place of the change.
    #[error("{tree}: no place for {change:?}")]
    NoPlace {
        /// The tree.
        tree: &'static str,
        /// The change.
        change: LaterChange,
    },
}

/// Makes the [`LATER_CHANGES`] in the tree `entries` (lower-case path and `ObjectStream` bytes),
/// also where one holds a copy of the changed tree.
///
/// # Errors
///
/// Returns [`LaterChangeError`] when an entry does not read or no tree has the place of a change.
pub fn make_later_changes(entries: &mut [(String, Vec<u8>)]) -> Result<(), LaterChangeError> {
    let mut made = [0; LATER_CHANGES.len()];
    for (path, bytes) in entries {
        let failed = |reason: &dyn std::fmt::Display| LaterChangeError::Stream {
            path: path.clone(),
            reason: reason.to_string(),
        };
        let mut root = parse_object_stream(bytes).map_err(|error| failed(&error))?;
        let mut changed = false;
        for ((tree, change), made) in LATER_CHANGES.iter().zip(&mut made) {
            let mut places = 0;
            if path == tree {
                places = change.apply(&mut root);
            } else {
                for_each_mut(&mut root, &mut |element| {
                    if is_tree(element, tree) {
                        places += change.apply(element);
                    }
                });
            }
            *made += places;
            changed |= places > 0;
        }
        if changed {
            *bytes = write_object_stream(&root).map_err(|error| failed(&error))?;
        }
    }
    match LATER_CHANGES.iter().zip(made).find(|(_, made)| *made == 0) {
        Some((&(tree, change), _)) => Err(LaterChangeError::NoPlace { tree, change }),
        None => Ok(()),
    }
}

/// Whether `element` is a copy of the tree of lower-case path `path`.
fn is_tree(element: &Element, path: &str) -> bool {
    class_of(&element.type_id) == Some(Class::Tree)
        && field(element, NAME)
            .and_then(text)
            .is_some_and(|name| name.eq_ignore_ascii_case(path))
}

/// Takes the choices that play `task` out of the nodes named `selector` under `tree`; the number
/// of choices.
fn drop_choice(tree: &mut Element, selector: &str, task: &str) -> usize {
    let mut dropped = 0;
    for_each_mut(tree, &mut |element| {
        if node_name(element) == Some(selector)
            && let Some(choices) = field_mut(element, CHILDREN)
        {
            let before = choices.children.len();
            choices.children.retain(|choice| !holds_text(choice, task));
            dropped += before - choices.children.len();
        }
    });
    dropped
}

/// Gives each run named `node` under `tree` whose goal lies `from_m` from its target the range
/// `to_m`; the number of runs.
fn move_goal(tree: &mut Element, node: &str, from_m: (f32, f32), to_m: (f32, f32)) -> usize {
    let mut moved = 0;
    for_each_mut(tree, &mut |element| {
        if node_name(element) != Some(node)
            || number(element, RANGE_MIN) != Some(from_m.0)
            || number(element, RANGE_MAX) != Some(from_m.1)
        {
            return;
        }
        set_number(element, RANGE_MIN, to_m.0);
        set_number(element, RANGE_MAX, to_m.1);
        moved += 1;
    });
    moved
}

/// Gives each entry condition of the nodes named `node` under `tree` that compares with `from_m`
/// the distance `to_m`; the number of conditions.
fn move_limit(tree: &mut Element, node: &str, from_m: f32, to_m: f32) -> usize {
    let mut moved = 0;
    for_each_mut(tree, &mut |element| {
        if node_name(element) == Some(node)
            && let Some(conditions) = field_mut(element, ENTRY_CONDITIONS)
        {
            for_each_float(conditions, COMPARED_WITH, &mut |distance| {
                if *distance == from_m {
                    *distance = to_m;
                    moved += 1;
                }
            });
        }
    });
    moved
}

/// The float of the parameter `name` of the node `element`; `None` too when more than one part of
/// the node has such a parameter.
fn number(element: &mut Element, name: &str) -> Option<f32> {
    let mut found = Vec::new();
    for_each_float(element, name, &mut |value| found.push(*value));
    match found[..] {
        [value] => Some(value),
        _ => None,
    }
}

fn set_number(element: &mut Element, name: &str, to: f32) {
    for_each_float(element, name, &mut |value| *value = to);
}

/// Calls `visit` on the float of each parameter `name` under `element`.
fn for_each_float(element: &mut Element, name: &str, visit: &mut dyn FnMut(&mut f32)) {
    let crc = lowercase_crc32(name);
    for_each_mut(element, &mut |parameter| {
        if parameter.name_crc != Some(crc) {
            return;
        }
        for_each_mut(parameter, &mut |part| {
            if class_of(&part.type_id) == Some(Class::Float)
                && let Ok(bytes) = <[u8; 4]>::try_from(part.value.as_slice())
            {
                let mut value = f32::from_be_bytes(bytes);
                visit(&mut value);
                part.value = value.to_be_bytes().to_vec();
            }
        });
    });
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use super::*;
    use crate::stand_in_trees::tests::entries;

    #[test]
    fn a_removed_move_leaves_every_copy_of_its_tree_and_the_other_choices_stay() {
        const STAYS: &str = "Attack_Close_1H_Sword_01_CAGE_Task";
        let mut entries = entries();
        make_later_changes(&mut entries).expect("each change has its place");
        let mut copies = 0;
        for (path, bytes) in &entries {
            let mut root = parse_object_stream(bytes).expect("a tree");
            for_each_mut(&mut root, &mut |element| {
                if is_tree(element, DAMNED_SWORD) {
                    copies += 1;
                    assert!(!holds_text(element, CLOSE_SWORD), "{path}");
                    assert!(holds_text(element, STAYS), "{path}");
                }
            });
        }
        assert!(copies > 0, "trees that hold a copy");
        assert!(
            matches!(
                make_later_changes(&mut entries),
                Err(LaterChangeError::NoPlace { .. })
            ),
            "they are gone"
        );
    }
    #[test]
    fn the_hunter_s_run_ends_at_the_range_of_its_crossbow() {
        const RUN: &str = "MoveToTargetMid";
        let mut entries = entries();
        make_later_changes(&mut entries).expect("each change has its place");
        let bytes = entries
            .iter()
            .find_map(|(path, bytes)| (path == UNDEAD_HUNTER).then_some(bytes))
            .expect("its tree");
        let mut root = parse_object_stream(bytes).expect("a tree");
        let mut goals = Vec::new();
        for_each_mut(&mut root, &mut |element| {
            if node_name(element) == Some(RUN) {
                goals.push((number(element, RANGE_MIN), number(element, RANGE_MAX)));
            }
        });
        assert!(goals.contains(&(Some(10.0), Some(11.0))), "{goals:?}");
        assert!(!goals.contains(&(Some(4.5), Some(6.0))), "{goals:?}");
    }

    #[test]
    fn the_hunter_shoots_from_farther_than_its_tree_says() {
        const SIDES: [&str; 2] = ["FarDistanceCombatBehavior", "MidDistanceCombatBehavior"];
        let mut entries = entries();
        make_later_changes(&mut entries).expect("each change has its place");
        let bytes = entries
            .iter()
            .find_map(|(path, bytes)| (path == UNDEAD_HUNTER).then_some(bytes))
            .expect("its tree");
        let mut root = parse_object_stream(bytes).expect("a tree");
        for side in SIDES {
            let mut limits = Vec::new();
            for_each_mut(&mut root, &mut |element| {
                if node_name(element) == Some(side)
                    && let Some(conditions) = field_mut(element, ENTRY_CONDITIONS)
                {
                    for_each_float(conditions, COMPARED_WITH, &mut |m| limits.push(*m));
                }
            });
            assert!(limits.contains(&14.0), "{side}: {limits:?}");
            assert!(!limits.contains(&10.0), "{side}: {limits:?}");
        }
    }
}
