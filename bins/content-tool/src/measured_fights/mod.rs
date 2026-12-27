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
//! ([`echidna`]). One whose attacks wait each for a time of its own has it at them
//! ([`twin_jesters`]). One that picks among all attacks of its own list, but plays some moves at
//! their time, has only those here ([`timed_rounds`]).

mod echidna;
mod empress;
mod heiress;
mod lost_thorpe;
mod monarch;
mod table;
mod twin_jesters;
mod typhon;

pub use empress::{Interlude, interlude};

/// the fights that are not in [`table::MEASURED_FIGHTS`]
const OWN_FIGHTS: [&MeasuredFight; 10] = [
    &echidna::FIGHT,
    &twin_jesters::FIGHT,
    &empress::FIGHT,
    &empress::PEDESTAL_FIGHTS[0],
    &empress::PEDESTAL_FIGHTS[1],
    &heiress::FIGHT,
    &heiress::MANAGER,
    &lost_thorpe::RELIC,
    &lost_thorpe::MANAGER,
    &typhon::FIGHT,
];

/// The part of a boss's fight in which it plays a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FightPhase {
    /// The phase key of its encounter's phase data (`m_blackboardPhaseKey`). Its fact counts the
    /// phases of this key that ended.
    pub key: &'static str,
    /// Whether the phase of the key ended.
    pub ended: bool,
}

/// A place that the encounter of a creature marks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    /// the tag of its slice
    pub tag: &'static str,
    /// how near to it the creature stops
    pub arrival_m: f32,
}

/// What a move goes on with: from a mark, at one random player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtRandomPlayer {
    /// where it goes before
    pub from_mark: Mark,
    /// the first tasks, all at that player
    pub tasks: &'static [&'static str],
    /// The last task: the first one whose most distance to that player holds as its turn comes.
    pub ends: &'static [(&'static str, f32)],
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
    /// The creature stands in the middle of it, for this long; `None` when it runs there.
    pub stands_s: Option<(f32, f32)>,
    /// its own run setting for a move that goes to another random player with each part after the
    /// first; `None`: at its own target with the run of its chase
    pub leap_nav: Option<&'static str>,
    /// what follows the tasks
    pub then: Option<AtRandomPlayer>,
}

/// Moves that a creature plays as soon as their time is over, before any attack that it picks:
/// the first one that can start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredRound {
    /// The least and the most time from the end of one of its moves to the next one.
    pub again_s: (f32, f32),
    /// The least and the most time from the start of a fight to its first move; `None`: at once.
    pub first_s: Option<(f32, f32)>,
    /// The moves, the first choice first.
    pub moves: &'static [RoundMove],
}

/// The time from the end of an attack to its next play.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttackTime {
    /// Attacks of one fight with the same name share the time.
    pub name: &'static str,
    /// The least and the most of it.
    pub again_s: (f32, f32),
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
    pub stands_s: Option<(f32, f32)>,
    /// The phase it is played in; `None`: in each.
    pub phase: Option<FightPhase>,
    /// Its own time; `None`: only the pause of the fight.
    pub time: Option<AttackTime>,
    /// a mannequin tag that its tree sets while it plays
    pub sets_tag: Option<&'static str>,
    /// the mark it goes to first
    pub from_mark: Option<Mark>,
    /// it acts on a random player, not on its target
    pub at_random: bool,
}

impl MeasuredAttack {
    const fn again(mut self, name: &'static str, least_s: f32, most_s: f32) -> Self {
        self.time = Some(AttackTime {
            name,
            again_s: (least_s, most_s),
        });
        self
    }

    const fn in_phase(mut self, phase: FightPhase) -> Self {
        self.phase = Some(phase);
        self
    }

    const fn after_mark(mut self, mark: Mark) -> Self {
        self.from_mark = Some(mark);
        self
    }

    const fn at_random(mut self) -> Self {
        self.at_random = true;
        self
    }

    const fn sets_tag(mut self, tag: &'static str) -> Self {
        self.sets_tag = Some(tag);
        self
    }

    const fn stands(mut self, seconds: f32) -> Self {
        self.stands_s = Some((seconds, seconds));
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
        time: None,
        sets_tag: None,
        from_mark: None,
        at_random: false,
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
    /// The attacks it picks; none for a creature that only a script of the sim moves.
    pub attacks: &'static [MeasuredAttack],
    /// The share of attacks that the next one follows at once; 1: only the own times of the
    /// attacks hold one back.
    pub chained: f32,
    /// The least and the most pause from the end of any other attack to the next one, with no run
    /// between.
    pub pause_s: (f32, f32),
    /// It runs to a target farther than the first distance, until the second one.
    pub run_m: (f32, f32),
    /// The distances it strafes at; `None` for a creature that does not strafe.
    pub strafe_m: Option<(f32, f32)>,
}

/// the fight of the creatures of the missing tree `tree` that pick nothing and never run: a script
/// of the sim orders all their moves
const fn scripted(tree: &'static str) -> MeasuredFight {
    MeasuredFight {
        tree,
        tag: None,
        rounds: &[],
        attacks: &[],
        chained: 0.0,
        pause_s: (1.0, 2.0),
        run_m: (f32::MAX, 0.0),
        strafe_m: None,
    }
}

/// The measured fight of a creature with the missing tree `tree` and the tags of `has_tag`.
pub fn measured_fight(
    tree: &str,
    has_tag: impl Fn(&str) -> bool,
) -> Option<&'static MeasuredFight> {
    table::MEASURED_FIGHTS
        .iter()
        .chain(OWN_FIGHTS)
        .find(|fight| fight.tree == tree && fight.tag.is_none_or(&has_tag))
}

/// The timed moves of a creature with the missing tree `tree` that picks its attacks from its list.
pub fn timed_rounds(tree: &str) -> &'static [MeasuredRound] {
    match tree {
        monarch::TREE => &monarch::ROUNDS,
        _ => &[],
    }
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

    /// Bug, 2026-12-26: one pause after each attack held all of them back. In retail 34 of 80
    /// attacks follow the last one at once, in our plays 14 of 246.
    #[test]
    fn each_attack_of_the_twin_jesters_waits_for_its_own_time() {
        const THEIR_TREE: &str =
            "sharedassets/ai/behaviortrees/twin_jesters/twin_jesters_basebehaviour.behaviortree";
        let fight = measured_fight(THEIR_TREE, |_| false).expect("their fight");
        assert_eq!(fight.chained, 1.0, "no pause of all attacks");
        let attack = |task: &str| {
            fight
                .attacks
                .iter()
                .find(|x| x.tasks == [task])
                .unwrap_or_else(|| panic!("{task}"))
        };
        let heavy = attack("HorizontalSwipeHeavy_CAGE_Task");
        let offset = attack("HorizontalSwipeOffset_CAGE_Task");
        let variant = attack("HorizontalSwipeOffset_Variant_CAGE_Task");
        let dance = attack("TwinDance_Back_Finale_CAGE_Task");
        assert_eq!(offset.time, variant.time, "both swipes share one time");
        assert_ne!(offset.time, heavy.time);
        assert!(
            dance.weight <= 0.1 * heavy.weight && dance.weight < offset.weight,
            "the dance comes when both swipes wait (33 of 33)"
        );
        assert!(
            fight
                .attacks
                .iter()
                .all(|x| !x.tasks.contains(&"Teleport_Start_CAGE_Task")),
            "a teleport comes only with a change of phase"
        );
    }

    /// their moves come from the script of the raid's fight; a manager that picks throws the players
    /// off a relic that nobody recalls
    #[test]
    fn the_relic_and_the_manager_of_lost_thorpe_pick_nothing() {
        for own in [lost_thorpe::RELIC, lost_thorpe::MANAGER] {
            let fight = measured_fight(own.tree, |_| false).expect("a fight");
            assert!(fight.attacks.is_empty() && fight.rounds.is_empty());
        }
        assert!(timed_rounds("another").is_empty());
    }

    /// Bug, 2026-12-26: he marked and held a player, and no delivery of the howl came.
    #[test]
    fn typhon_s_howl_goes_on_to_a_delivery_at_each_distance() {
        let fight = measured_fight(typhon::FIGHT.tree, |_| false).expect("his fight");
        let [howl] = fight.rounds else {
            panic!("the howl alone");
        };
        let then = howl.moves[0].then.expect("a delivery");
        let end = |distance_m: f32| {
            let end = then.ends.iter().find(|(_, most_m)| distance_m <= *most_m);
            end.map(|(task, _)| *task)
        };
        // recordings 954 and 1018
        for (distance_m, task) in [
            (13.4, "Typhon_HungryHowl_Delivery_Middle_CAGE_Task"),
            (13.6, "Typhon_HungryHowl_Delivery_Middle_CAGE_Task"),
            (1.7, "Typhon_HungryHowl_Delivery_Close_CAGE_Task"),
        ] {
            assert_eq!(end(distance_m), Some(task), "{distance_m} m");
        }
        assert!(end(80.0).is_some(), "it never stops after the mark");
        assert!(
            fight
                .attacks
                .iter()
                .all(|x| x.tasks.iter().all(|task| !task.contains("HungryHowl"))),
            "no pick"
        );
    }

    fn can_be_played(tree: &str, rounds: &[MeasuredRound]) {
        for round in rounds {
            for (least_s, most_s) in round.first_s.into_iter().chain([round.again_s]) {
                assert!(least_s < most_s, "{tree}");
            }
            assert!(!round.moves.is_empty(), "{tree}");
            for x in round.moves {
                assert!(!x.tasks.is_empty(), "{tree}");
                for (least, most) in x.range_m.into_iter().chain(x.again_s).chain(x.stands_s) {
                    assert!(least < most, "{:?}", x.tasks);
                }
            }
        }
    }

    #[test]
    fn every_fight_can_be_played() {
        can_be_played(monarch::TREE, timed_rounds(monarch::TREE));
        for fight in table::MEASURED_FIGHTS.iter().chain(OWN_FIGHTS) {
            let (from_m, until_m) = fight.run_m;
            assert!(from_m > until_m, "{}: {:?}", fight.tree, fight.run_m);
            assert!((0.0..=1.0).contains(&fight.chained), "{}", fight.tree);
            if fight.chained < 1.0 {
                assert!(fight.pause_s.0 < fight.pause_s.1, "{}", fight.tree);
            } else {
                assert!(
                    fight.attacks.iter().all(|x| x.time.is_some()),
                    "{}: nothing holds this attack back",
                    fight.tree
                );
            }
            if let Some((least_m, most_m)) = fight.strafe_m {
                assert!(least_m < most_m && most_m < from_m, "{}", fight.tree);
            }
            can_be_played(fight.tree, fight.rounds);
            for attack in fight.attacks {
                assert!(!attack.tasks.is_empty(), "{}", fight.tree);
                assert!(attack.weight > 0.0, "{:?}", attack.tasks);
                assert!(attack.range_m.0 < attack.range_m.1, "{:?}", attack.tasks);
                if let Some(time) = attack.time {
                    assert!(time.again_s.0 < time.again_s.1, "{:?}", attack.tasks);
                }
            }
        }
    }
}
