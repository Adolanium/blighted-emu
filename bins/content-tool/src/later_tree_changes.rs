// SPDX-License-Identifier: AGPL-3.0-or-later
//! Changes that the game's developers made to trees after the build of Server.pak (2024-02-13).
//!
//! The pinned client and the retail recordings are newer than the trees. A move is taken out of
//! a tree here only when the tree makes 10 or more plays of it likely in the recorded fights of
//! the creatures that attack with this tree, and retail plays it in none (Observed, findings
//! `2026-12-26-mob-trees-against-the-client.md`, section 8). That the developers took it out is
//! Inferred, with one exception: their notes of 2024-02-14 name the mist spell of the Swamp Dryad
//! Shamans.

use nw_ai::classes::{Class, class_of};
use nw_formats::objectstream::{Element, parse_object_stream, write_object_stream};

use crate::stand_in_trees::{
    CHILDREN, NAME, field, field_mut, for_each_mut, holds_text, node_name, text,
};

/// A move that left a tree: the tree's lower-case path, the selector that had it as a choice,
/// and the task that plays it.
type RemovedMove = (&'static str, &'static str, &'static str);

const DAMNED_SWORD: &str =
    "sharedassets/ai/behaviortrees/damned/damnedswordsman_attacktree.behaviortree";
const DAMNED_SWORD_MEDIUM: &str =
    "sharedassets/ai/behaviortrees/damned/damnedswordsman_medium_attacktree.behaviortree";
const DAMNED_SWORD_FAR: &str =
    "sharedassets/ai/behaviortrees/damned/damnedswordsman_combatbehavior.behaviortree";
const BEACH_SAILOR: &str =
    "sharedassets/ai/behaviortrees/drowned/ftue/drowned_ftue_1hweapon_attacktree.behaviortree";
const SKELETON_GREATSWORD: &str = "sharedassets/ai/behaviortrees/skeleton/attacktrees/skeleton_2hsword_attackbehavior.behaviortree";
const SKELETON_GREATSWORD_MEDIUM: &str = "sharedassets/ai/behaviortrees/skeleton/attacktrees/skeleton_2hsword_attackbehavior_medium.behaviortree";
const SWAMP_SHAMAN: &str =
    "sharedassets/ai/behaviortrees/swamp_dryad/swamp_dryad_shaman_combatbehavior.behaviortree";

const CLOSE_SWORD: &str = "Attack_Close_1H_Sword_02_CAGE_Task";
const FAR_SWORD: &str = "Attack_Far_1H_Sword_03_CAGE_Task";
const FLURRY: &str = "Attack_2H_Flurry_CAGE_Task";
const MISTS: &str = "Shaman_Swamp_Summon_Mists_CAGE_Task";

const REMOVED_MOVES: [RemovedMove; 8] = [
    (DAMNED_SWORD, "ChooseAttack", CLOSE_SWORD),
    (DAMNED_SWORD_MEDIUM, "ChooseAttack", CLOSE_SWORD),
    (DAMNED_SWORD_FAR, "SelectMeleeAttack", FAR_SWORD),
    (BEACH_SAILOR, "SelectMeleeAttack", CLOSE_SWORD),
    (SKELETON_GREATSWORD, "SelectMeleeCombatBehavior", FLURRY),
    (
        SKELETON_GREATSWORD_MEDIUM,
        "SelectMeleeCombatBehavior",
        FLURRY,
    ),
    (SWAMP_SHAMAN, "MidRangeAttackBehavior", MISTS),
    (SWAMP_SHAMAN, "SelectFarRangeCombatAction", MISTS),
];

/// A later change that does not fit the trees.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LaterChangeError {
    /// A tree does not read or write.
    #[error("{path}: {reason}")]
    Stream {
        /// The tree.
        path: String,
        /// Why.
        reason: String,
    },
    /// No tree has the move as this choice.
    #[error("{tree}: {selector} has no choice {task}")]
    NoChoice {
        /// The tree.
        tree: &'static str,
        /// The selector.
        selector: &'static str,
        /// The task.
        task: &'static str,
    },
}

/// Takes the [`REMOVED_MOVES`] out of the tree `entries` (lower-case path and `ObjectStream`
/// bytes), also where one holds a copy of the changed tree.
///
/// # Errors
///
/// Returns [`LaterChangeError`] when an entry does not read or no tree has one of the moves.
pub fn remove_moves(entries: &mut [(String, Vec<u8>)]) -> Result<(), LaterChangeError> {
    let mut removed = [0; REMOVED_MOVES.len()];
    for (path, bytes) in entries {
        let failed = |reason: &dyn std::fmt::Display| LaterChangeError::Stream {
            path: path.clone(),
            reason: reason.to_string(),
        };
        let mut root = parse_object_stream(bytes).map_err(|error| failed(&error))?;
        let mut changed = false;
        for ((tree, selector, task), removed) in REMOVED_MOVES.iter().zip(&mut removed) {
            let mut choices = 0;
            if path == tree {
                choices = drop_choice(&mut root, selector, task);
            } else {
                for_each_mut(&mut root, &mut |element| {
                    if is_tree(element, tree) {
                        choices += drop_choice(element, selector, task);
                    }
                });
            }
            *removed += choices;
            changed |= choices > 0;
        }
        if changed {
            *bytes = write_object_stream(&root).map_err(|error| failed(&error))?;
        }
    }
    match REMOVED_MOVES
        .iter()
        .zip(removed)
        .find(|(_, removed)| *removed == 0)
    {
        Some(((tree, selector, task), _)) => Err(LaterChangeError::NoChoice {
            tree,
            selector,
            task,
        }),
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

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use super::*;
    use crate::stand_in_trees::tests::entries;

    #[test]
    fn a_removed_move_leaves_every_copy_of_its_tree_and_the_other_choices_stay() {
        const STAYS: &str = "Attack_Close_1H_Sword_01_CAGE_Task";
        let mut entries = entries();
        remove_moves(&mut entries).expect("each move is a choice of its tree");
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
                remove_moves(&mut entries),
                Err(LaterChangeError::NoChoice { .. })
            ),
            "they are gone"
        );
    }
}
