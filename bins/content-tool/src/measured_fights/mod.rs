// SPDX-License-Identifier: AGPL-3.0-or-later
//! How the creatures fight whose tree neither Server.pak nor the client holds, measured in retail
//! fights ([`table::MEASURED_FIGHTS`]).
//!
//! Observed: each attack's plays, the distance to the player at its start, the pause to the next
//! attack, where the creature runs and where it strafes. Inferred: the tree that is built from
//! them ([`crate::stand_in_trees`]), and that a creature picks among the attacks of its distance
//! by their share there.
//!
//! A creature that plays some moves in a fixed order has them in its [`MeasuredFight::rounds`]
//! ([`echidna`]).

mod echidna;
mod table;

/// The part of a boss's fight in which it plays a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FightPhase {
    /// The phase key of its encounter's phase data (`m_blackboardPhaseKey`). Its fact counts the
    /// phases of this key that ended.
    pub key: &'static str,
    /// Whether the phase of the key ended.
    pub ended: bool,
}

/// One move of a [`MeasuredRound`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundMove {
    /// The action tasks it plays in order.
    pub tasks: &'static [&'static str],
    /// The phase it is played in; `None`: in each.
    pub phase: Option<FightPhase>,
    /// The least and the most distance to the target at its start; `None`: at each.
    pub range_m: Option<(f32, f32)>,
    /// The least and the most time from its end to its next start; `None`: no time of its own.
    pub again_s: Option<(f32, f32)>,
}

/// Moves that a creature plays as soon as their time is over, before any attack that it picks:
/// the first one that can start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredRound {
    /// The least and the most time from the end of one of its moves to the next one.
    pub again_s: (f32, f32),
    /// The moves, the first choice first.
    pub moves: &'static [RoundMove],
}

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
    /// The phase it is played in; `None`: in each.
    pub phase: Option<FightPhase>,
}

impl MeasuredAttack {
    const fn in_phase(mut self, phase: FightPhase) -> Self {
        self.phase = Some(phase);
        self
    }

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
        phase: None,
    }
}

/// The fight of the creatures of one missing tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredFight {
    /// The missing tree.
    pub tree: &'static str,
    /// The tag of these creatures, for a tree that creatures of more than one kind share.
    pub tag: Option<&'static str>,
    /// The moves in a fixed order, tried before the attacks, each round in turn.
    pub rounds: &'static [MeasuredRound],
    /// The attacks it picks.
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
        .chain([&echidna::FIGHT])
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

    /// Bug, 2026-12-26: she picked each move of her action list at any time, two of them moves that
    /// her raid gives her at half her health and six that no recording shows.
    #[test]
    fn the_echidna_plays_her_big_moves_in_turn_and_by_her_phase() {
        const HER_TREE: &str =
            "sharedassets/ai/behaviortrees/hercyne/echidna/dragonh_base.behaviortree";
        let fight = measured_fight(HER_TREE, |_| false).expect("her fight");
        let [big, rock] = fight.rounds else {
            panic!("the big moves, then her rock chunk");
        };
        let ends: Vec<_> = big
            .moves
            .iter()
            .map(|x| (x.tasks.last(), x.phase))
            .collect();
        let (over_half, under_half) = (Some(echidna::OVER_HALF), Some(echidna::UNDER_HALF));
        assert_eq!(
            ends,
            [
                (Some(&"Attack_MissileLaunch_CAGE_Task"), under_half),
                (Some(&"Attack_PillarTarget_CAGE_Task"), None),
                (Some(&"Attack_MissileLaunch_CAGE_Task"), over_half),
            ]
        );
        assert!(
            big.moves
                .iter()
                .all(|x| x.tasks[0] == "Attack_TremorSense_CAGE_Task"),
            "each one starts with her tremor sense"
        );
        assert_eq!(
            rock.moves.iter().map(|x| x.phase).collect::<Vec<_>>(),
            [over_half, under_half]
        );
        let picked = |task: &str| fight.attacks.iter().find(|x| x.tasks == [task]);
        let pounce = picked("Attack_Pounce_CAGE_Task").expect("her pounce");
        assert_eq!(pounce.phase, under_half);
        for task in ["Attack_BodySlam_CAGE_Task", "Attack_PillarChase_CAGE_Task"] {
            assert_eq!(picked(task), None, "{task}: in no recording");
        }
    }

    #[test]
    fn every_fight_can_be_played() {
        for fight in table::MEASURED_FIGHTS.iter().chain([&echidna::FIGHT]) {
            let (from_m, until_m) = fight.run_m;
            assert!(from_m > until_m, "{}: {:?}", fight.tree, fight.run_m);
            assert!(fight.pause_s.0 < fight.pause_s.1, "{}", fight.tree);
            assert!((0.0..1.0).contains(&fight.chained), "{}", fight.tree);
            if let Some((least_m, most_m)) = fight.strafe_m {
                assert!(least_m < most_m && most_m < from_m, "{}", fight.tree);
            }
            for round in fight.rounds {
                assert!(round.again_s.0 < round.again_s.1, "{}", fight.tree);
                assert!(!round.moves.is_empty(), "{}", fight.tree);
                for x in round.moves {
                    assert!(!x.tasks.is_empty(), "{}", fight.tree);
                    for (least, most) in x.range_m.into_iter().chain(x.again_s) {
                        assert!(least < most, "{:?}", x.tasks);
                    }
                }
            }
            for attack in fight.attacks {
                assert!(!attack.tasks.is_empty(), "{}", fight.tree);
                assert!(attack.weight > 0.0, "{:?}", attack.tasks);
                assert!(attack.range_m.0 < attack.range_m.1, "{:?}", attack.tasks);
            }
        }
    }
}
