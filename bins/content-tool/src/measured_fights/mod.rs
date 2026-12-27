// SPDX-License-Identifier: AGPL-3.0-or-later
//! How the creatures fight whose tree neither Server.pak nor the client holds, measured in retail
//! fights ([`table::MEASURED_FIGHTS`]).
//!
//! Observed: each attack's plays, the distance to the player at its start, the pause to the next
//! attack, where the creature runs and where it strafes. Inferred: the tree that is built from
//! them ([`crate::stand_in_trees`]), and that a creature picks among the attacks of its distance
//! by their share there.

mod table;

/// One attack a creature picks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredAttack {
    /// The action tasks it plays in order: a charge is its start, its run and its end.
    pub tasks: &'static [&'static str],
    /// Its share of the attacks that start in its range.
    pub weight: f32,
    /// The least and the most distance to the target at its start.
    pub range_m: (f32, f32),
    /// The creature stands in the middle of it, for this long; `None` when it runs there.
    pub stands_s: Option<f32>,
}

impl MeasuredAttack {
    const fn stands(mut self, seconds: f32) -> Self {
        self.stands_s = Some(seconds);
        self
    }
}

const fn attack(
    tasks: &'static [&'static str],
    weight: f32,
    least_m: f32,
    most_m: f32,
) -> MeasuredAttack {
    MeasuredAttack {
        tasks,
        weight,
        range_m: (least_m, most_m),
        stands_s: None,
    }
}

/// The fight of the creatures of one missing tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredFight {
    /// The missing tree.
    pub tree: &'static str,
    /// The tag of these creatures, for a tree that creatures of more than one kind share.
    pub tag: Option<&'static str>,
    /// The attacks.
    pub attacks: &'static [MeasuredAttack],
    /// The share of attacks that the next one follows at once.
    pub chained: f32,
    /// The least and the most pause from the end of any other attack to the next one, with no run
    /// between.
    pub pause_s: (f32, f32),
    /// It runs to a target farther than the first distance, until the second one.
    pub run_m: (f32, f32),
    /// The distances it strafes at; `None` for a creature that does not strafe.
    pub strafe_m: Option<(f32, f32)>,
}

/// The measured fight of a creature with the missing tree `tree` and the tags of `has_tag`.
pub fn measured_fight(
    tree: &str,
    has_tag: impl Fn(&str) -> bool,
) -> Option<&'static MeasuredFight> {
    table::MEASURED_FIGHTS
        .iter()
        .find(|fight| fight.tree == tree && fight.tag.is_none_or(&has_tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_tree_gives_each_kind_its_own_fight() {
        const PALATINES: &str = "sharedassets/ai/behaviortrees/palatineguards/lost_palatineguard_attacklist.behaviortree";
        let fight = |tag: &'static str| measured_fight(PALATINES, move |have| have == tag);
        let archer = fight("PalatineGuard_Archer").expect("the archer's fight");
        let halberd = fight("PalatineGuard_Halberd").expect("the halberdier's fight");
        assert!(
            archer.run_m.1 > halberd.run_m.0,
            "the archer shoots from afar"
        );
        assert_eq!(fight("Spider"), None);
    }

    #[test]
    fn every_fight_can_be_played() {
        for fight in table::MEASURED_FIGHTS {
            let (from_m, until_m) = fight.run_m;
            assert!(from_m > until_m, "{}: {:?}", fight.tree, fight.run_m);
            assert!(fight.pause_s.0 < fight.pause_s.1, "{}", fight.tree);
            assert!((0.0..1.0).contains(&fight.chained), "{}", fight.tree);
            if let Some((least_m, most_m)) = fight.strafe_m {
                assert!(least_m < most_m && most_m < from_m, "{}", fight.tree);
            }
            for attack in fight.attacks {
                assert!(!attack.tasks.is_empty(), "{}", fight.tree);
                assert!(attack.weight > 0.0, "{:?}", attack.tasks);
                assert!(attack.range_m.0 < attack.range_m.1, "{:?}", attack.tasks);
            }
        }
    }
}
