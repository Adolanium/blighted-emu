// SPDX-License-Identifier: AGPL-3.0-or-later
//! what the build of the behavior trees leaves out: the moves that a filter takes from a creature,
//! and the creatures that then cannot fight.
//!
//! Bug, 2026-12-26: the filters dropped the delivery of a boss's hungry howl, and the build said
//! nothing.

use std::collections::{BTreeMap, BTreeSet};

use nw_ai::data::{Archetype, CageAction, Grid, ProcWindow};
use nw_ai::node::NodeKind;
use nw_ai::value::NameId;

use crate::ai_data::{task_of, tree_nodes};
use crate::player_attacks::CAST_CLIP;
use crate::stand_in_trees::{WINDOW_DAMAGE, WINDOW_RANGED};
use crate::wipes::windows_of;

/// why a move of a creature's grid or of its measured fight is not in its tree
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Removal {
    /// by its name: a part of a longer move, or an order of an encounter
    NoPick,
    /// no version of it for the tags of the creature
    OtherTags,
    /// it kills all players near
    Wipe,
    /// its damage row is not in the creature's table
    OtherTable,
    /// retail never shows it
    NeverSeen,
    /// the creature cannot play this move of its measured fight
    Unplayable,
}

impl Removal {
    /// for the print
    pub const fn reason(self) -> &'static str {
        match self {
            Self::NoPick => "no pick by its name",
            Self::OtherTags => "for other tags",
            Self::Wipe => "kills all players near",
            Self::OtherTable => "damage row of another table",
            Self::NeverSeen => "never seen in retail",
            Self::Unplayable => "of its measured fight, but it cannot play it",
        }
    }
}

/// the removed moves of a creature
pub type RemovedMoves = BTreeMap<Removal, BTreeSet<String>>;

/// what a creature lacks to fight
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FightGap {
    /// its tree is missing
    NoTree,
    /// its grid has an attack, and its tree plays none
    NoAttack,
    /// its grid has none too, as that of a cow
    Harmless,
}

/// whether one of `windows` strikes, shoots or casts
pub(crate) fn strikes<'a>(name_of: &impl Fn(NameId) -> &'a str, windows: &[&ProcWindow]) -> bool {
    windows
        .iter()
        .any(|window| [WINDOW_DAMAGE, WINDOW_RANGED, CAST_CLIP].contains(&name_of(window.kind)))
}

/// what the creature `archetype` lacks to fight with the nodes `kinds` of its trees
pub(crate) fn fight_gap<'a>(
    name_of: &impl Fn(NameId) -> &'a str,
    archetype: &Archetype,
    kinds: &[&NodeKind],
    (grid, actions): (Option<&Grid>, &[CageAction]),
) -> Option<FightGap> {
    if kinds.is_empty() {
        return Some(FightGap::NoTree);
    }
    let has_tag = |tag: NameId| {
        archetype.default_tags.contains(&tag)
            || kinds.iter().any(
                |kind| matches!(kind, NodeKind::SetMannequinTag { tag: own, .. } if *own == tag),
            )
    };
    let attacks = |action: u32| {
        actions
            .get(action as usize)
            .and_then(|action| windows_of(action, &has_tag))
            .is_some_and(|windows| strikes(name_of, &windows))
    };
    let Some(grid) = grid else {
        return Some(FightGap::Harmless);
    };
    let plays_one = kinds
        .iter()
        .filter_map(|kind| grid.action(task_of(kind, archetype)?))
        .any(attacks);
    if plays_one {
        None
    } else if grid.tasks.iter().any(|(_, action)| attacks(*action)) {
        Some(FightGap::NoAttack)
    } else {
        Some(FightGap::Harmless)
    }
}

#[cfg(test)]
mod tests {
    use nw_ai::decode::TreeDecoder;

    use super::*;
    use crate::stand_in_trees::unit_tests::{empty_archetype, make_action};

    /// a turkey has a peck in its grid and only runs, a cow has nothing to strike with
    #[test]
    fn a_creature_without_a_tree_or_an_attack_is_named() {
        let mut decoder = TreeDecoder::default();
        let list = "turkey/turkey.actionlist";
        let peck = make_action(&mut decoder, list, "Peck", WINDOW_DAMAGE, &["Alt"]);
        let run = make_action(&mut decoder, list, "Run", "Homing", &[]);
        let actions = vec![peck, run];
        let path = decoder.intern("turkey/turkey.grid");
        let task = decoder.intern("Attack_CAGE_Task");
        let grid = |action| Grid {
            path,
            animation_database: None,
            tasks: vec![(task, action)],
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let (turkey, cow) = (grid(0), grid(1));
        let plain = empty_archetype(&mut decoder, "turkey", "turkey", Some(0), &[]);
        let pecks = empty_archetype(&mut decoder, "turkey", "turkey", Some(0), &["Alt"]);
        let sets_tag = NodeKind::SetMannequinTag {
            child: None,
            tag: decoder.tag("Alt"),
        };
        let runs = NodeKind::Fake {
            indefinitely: false,
        };
        let name_of = |id: NameId| decoder.name(id);
        let gap = |archetype: &Archetype, kinds: &[&NodeKind], grid: &Grid| {
            fight_gap(&name_of, archetype, kinds, (Some(grid), &actions))
        };
        assert_eq!(gap(&pecks, &[], &turkey), Some(FightGap::NoTree));
        assert_eq!(gap(&pecks, &[&runs], &turkey), Some(FightGap::NoAttack));
        assert_eq!(gap(&plain, &[&runs], &turkey), Some(FightGap::Harmless));
        assert_eq!(gap(&plain, &[&sets_tag], &turkey), Some(FightGap::NoAttack));
        assert_eq!(gap(&pecks, &[&runs], &cow), Some(FightGap::Harmless));
    }
}
