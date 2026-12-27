// SPDX-License-Identifier: AGPL-3.0-or-later
//! the raid boss `Lost_Heiress`, her four palatine guards and the manager of their fight
//! (`EncounterCh02Boss02` of `RaidMonarchsBluffs00`). `Server.pak` lacks the trees of the manager
//! and of the heiress, and no tree of ours sends the four events that the encounter waits for.
//!
//! Observed (retail recordings 985, 1010 and 1025, 6 fights; the times are at the constants):
//!
//! 1. all stand in `Intro_Idle`. A player at 38 m starts the `Intro` of the heiress, then those of
//!    the guards.
//! 2. a guard at half its health kneels and takes no more. After the fourth one the heiress plays
//!    `Phase_2_Intro` and the guards get up.
//! 3. she flies over the arena, takes no hits and throws `Attack_PurgingBlade` at another player
//!    each time. A guard with no health lies at death's door. After the first fall the manager
//!    names a champion, at the third one he starts the sacrifice: the last guard heals, and 27 s
//!    later all players die. The fourth fall stops it.
//! 4. she comes down with two `Attack_RiseAgain`, the second one brings the guards back with their
//!    whole health. Then she fights on her own feet and takes hits. She plays it again later while
//!    a guard lies, and the sacrifice comes by its time.
//! 5. all die with her. When all players are dead she plays `Victory`. The level's own script
//!    starts the fight anew when the last body is out of the arena (`FUN_14116a3c0`).
//!
//! Inferred: each time that only one or two recordings show (at the constants), which guard is the
//! champion, that a player at death's door still fights, and that a fight goes on for a player who
//! comes back before the last body left.

use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::Position;

use super::{Body, Player, SimWorld, Vitals};
use crate::mobs::Invulnerable;

/// the owner name of the health floors of the guards ([`super::health_floors`])
const OWNER: &str = "palatine_fight";
/// the raid's game modes start so
const RAID_MODE_START: &str = "RaidMonarchsBluffs";
const HEIRESS: &str = "IoN_Lost_Heiress";
const MANAGER: &str = "IoN_HeiressAndPG_Encounter_Manager";
const GUARD_COUNT: usize = 4;
const GUARDS: [&str; GUARD_COUNT] = [
    "IoN_Lost_PalatineGuard_Archer",
    "IoN_Lost_PalatineGuard_Halberd",
    "IoN_Lost_PalatineGuard_Shield",
    "IoN_Lost_PalatineGuard_Swordsman",
];

/// the events that the stages of the encounter wait for
const SPAWN_COMPLETED: &str = "Spawn_Completed";
const INTRO_COMPLETE: &str = "Intro_Complete";
const PHASE_2_START: &str = "Phase2_start";
const PHASE_3_START: &str = "Phase3_start";

/// her moves over the arena, and those of the first of the two `Attack_RiseAgain`
const TAG_FLYING: &str = "Flying";
const TAG_ALT: &str = "Alt";
const HEIRESS_IDLE: &str = "Combat_Idle";
const RISE_AGAIN: &str = "Attack_RiseAgain";
/// what the manager plays between his events
const MANAGER_IDLE: &str = "Idle_No_Task";

/// at once 16 % of the health, then 0.15 % each 0.1 s for 24 s
const SACRIFICE_HEAL: [&str; 2] = [
    "AI_PalatineGuard_Sacrifice_AbyssCloak_BurstHealing",
    "AI_PalatineGuard_Sacrifice_AbyssCloak",
];
const STASIS: [&str; 1] = ["AI_PalatineGuard_StasisState"];
/// what `AI_PG_DesignateChampion`, the spell of the move, gives
const CHAMPION: [&str; 1] = ["AI_Palatine_Champion"];

/// 37.5 to 38.7 m from the mark of the heiress, 6 of 6
const INTRO_REACH_M: f32 = 38.0;
/// from her mark; the braziers around the arena stand up to 57 m from it
pub(super) const ARENA_REACH_M: f32 = 75.0;
/// a guard kneels at this share of its health
const KNEEL_SHARE: f64 = 0.5;
/// the health a fallen guard keeps: at 0 our mob is dead (retail shows 0)
const FALLEN_HEALTH: f64 = 1.0;
const WHOLE: f64 = 1.0;

// all in ms, from the retail fights of the module notes
/// the last creature comes 0.87 s after the manager
const SETUP_MS: u64 = 870;
/// from her intro to that of each guard
const GUARD_INTRO_MS: [u64; GUARD_COUNT] = [40, 300, 560, 830];
/// from her intro to the first hit that a guard takes (9.3 to 10.5 s)
const INTRO_MS: u64 = 9_300;
/// from the fourth kneel to her `Phase_2_Intro`, and to the guards' `Kneeling_End`
const PHASE_2_AFTER_MS: u64 = 1_600;
const GUARDS_RISE_AFTER_MS: u64 = 4_590;
/// from `Kneeling_End` to the first hit that a guard takes (2.04 to 2.17 s, 4 of 4)
const GUARDS_OPEN_AFTER_MS: u64 = 2_040;
/// the length of `Phase_2_Intro`; her first blade follows at once
const PHASE_2_INTRO_MS: u64 = 5_200;
/// from blade to blade
const BLADE_MS: (u64, u64) = (11_000, 17_300);
/// from the first fall over the arena to the champion (6 of 6), and when his spell lands
const CHAMPION_AFTER_MS: (u64, u64) = (5_030, 5_950);
const CHAMPION_SPELL_MS: u64 = 2_000;
/// from the fourth fall to the champion of the last phase (2 samples)
const LATE_CHAMPION_AFTER_MS: (u64, u64) = (22_400, 22_800);
/// from the start of the sacrifice to the guard's own end, and to its fall
const SACRIFICE_END_MS: u64 = 24_130;
const SACRIFICE_FALL_MS: u64 = 27_160;
/// from the stop of a sacrifice to the next one of the last phase (2 samples)
const LATE_SACRIFICE_MS: (u64, u64) = (153_000, 173_300);
/// from the fourth fall to the first `Attack_RiseAgain`, its length and the start of the second
const RISE_AFTER_MS: (u64, u64) = (3_390, 4_000);
const FIRST_RISE_MS: u64 = 6_800;
/// from the second one to the guards' return (1.50 to 1.55 s), and to her own fight (9.8 s)
const REVIVE_AFTER_MS: u64 = 1_520;
const OWN_FIGHT_AFTER_MS: u64 = 9_800;
/// from the second one to a later one (1 sample)
const RISE_AGAIN_AFTER_MS: u64 = 102_900;
/// how long an order that cannot be given yet waits
const LATER_MS: u64 = 1_000;

/// the creatures of one fight
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cast {
    heiress: u64,
    manager: u64,
    guards: [u64; GUARD_COUNT],
}

impl Cast {
    fn all(&self) -> impl Iterator<Item = u64> + use<> {
        self.guards.into_iter().chain([self.manager, self.heiress])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// they stand and wait for a player
    Waiting,
    Intro,
    /// the guards fight, she watches
    Guards,
    /// the guards fight, she flies
    Flying,
    /// she fights on the ground
    Grounded,
    /// she is dead
    Over,
}

/// what comes at its time
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cue {
    SetUp,
    GuardIntro(usize),
    IntroOver,
    PhaseTwo,
    GuardsRise,
    GuardsOpen,
    Blade,
    Champion,
    Crown,
    Sacrifice,
    SacrificeEnd,
    SacrificeFall,
    FirstRise,
    SecondRise,
    Revive,
    OwnFight,
}

/// what the sim does for the fight
#[derive(Debug, Clone, Copy, PartialEq)]
enum Order {
    /// mob `mob` plays `moves` ([`crate::mob_ai::TreeMind::call_moves`])
    Call {
        mob: u64,
        moves: &'static [&'static str],
        at: Option<u64>,
        waits_and_frees: (bool, bool),
    },
    Tag(u64, &'static str, bool),
    Immune(u64, bool),
    /// hits take the mob down to this share of its health at most
    Floor(u64, f64),
    /// a fallen guard keeps [`FALLEN_HEALTH`] from now on
    DoorFloor(u64),
    Heal(u64),
    Give(u64, &'static [&'static str]),
    Take(u64, &'static [&'static str]),
    /// the mob loses all health that its floor lets go
    Drop(u64),
    Kill(u64),
    Event(&'static str),
}

pub(super) const HOLDS: (bool, bool) = (false, false);
pub(super) const FREES: (bool, bool) = (false, true);
pub(super) const WAITS_AND_FREES: (bool, bool) = (true, true);

const fn call(mob: u64, moves: &'static [&'static str], waits_and_frees: (bool, bool)) -> Order {
    Order::Call {
        mob,
        moves,
        at: None,
        waits_and_frees,
    }
}

/// what the fight sees at a tick
#[derive(Debug, Clone, Copy, Default)]
struct Sight<'a> {
    now_ms: u64,
    /// a living player is within [`INTRO_REACH_M`]
    near: bool,
    /// the players of the arena who are on their feet
    living: &'a [u64],
    /// nobody of the arena is on their feet or at death's door
    all_dead: bool,
    /// the guards that a hit took down to their floor
    fell: &'a [usize],
    heiress_dead: bool,
    /// her newest call has not started
    heiress_waits: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct PalatineFight {
    cast: Cast,
    stage: Stage,
    /// since when all players are dead: until one comes back nothing goes on
    lost_ms: Option<u64>,
    cues: Vec<(u64, Cue)>,
    /// the guards that kneel or lie
    down: [bool; GUARD_COUNT],
    /// the falls since she flies
    falls: usize,
    sacrifice: bool,
    /// from when on she may raise the guards again, and whether that call waits for her attack
    rise_from_ms: Option<u64>,
    rises: bool,
    /// whom the last blade went to
    blade_at: Option<u64>,
}

/// a time of `range` by `roll`, which gives a number below its own
pub(super) fn between((least, most): (u64, u64), roll: &mut impl FnMut(u32) -> u32) -> u64 {
    least + u64::from(roll(u32::try_from(most - least + 1).unwrap_or(u32::MAX)))
}

/// one of `items` by `roll`
fn one_of<T: Copy>(items: &[T], roll: &mut impl FnMut(u32) -> u32) -> Option<T> {
    let count = u32::try_from(items.len()).ok().filter(|count| *count > 0)?;
    items.get(usize::try_from(roll(count)).ok()?).copied()
}

impl PalatineFight {
    /// the fight of `cast` at `now_ms`, and how they stand until a player comes
    fn new(cast: Cast, now_ms: u64) -> (Self, Vec<Order>) {
        let mut orders = vec![
            call(cast.heiress, &["Intro_Idle"], HOLDS),
            call(cast.manager, &[MANAGER_IDLE], HOLDS),
            Order::Tag(cast.heiress, TAG_FLYING, true),
        ];
        for guard in cast.guards {
            orders.push(call(guard, &["Intro_Idle"], HOLDS));
            orders.push(Order::Floor(guard, KNEEL_SHARE));
        }
        orders.extend(cast.all().map(|mob| Order::Immune(mob, true)));
        let fight = Self {
            cast,
            stage: Stage::Waiting,
            lost_ms: None,
            cues: vec![(now_ms + SETUP_MS, Cue::SetUp)],
            down: [false; GUARD_COUNT],
            falls: 0,
            sacrifice: false,
            rise_from_ms: None,
            rises: false,
            blade_at: None,
        };
        (fight, orders)
    }

    /// the guards that kneel or lie (`down`), or the others
    fn guards(&self, down: bool) -> Vec<u64> {
        let guards = self.cast.guards.iter().zip(self.down);
        guards
            .filter(|(_, is_down)| *is_down == down)
            .map(|(guard, _)| *guard)
            .collect()
    }

    fn at(&mut self, at_ms: u64, cue: Cue) {
        self.cues.push((at_ms, cue));
    }

    fn cancel(&mut self, cues: &[Cue]) {
        self.cues.retain(|(_, cue)| !cues.contains(cue));
    }

    fn is_due(&self, cue: Cue) -> bool {
        self.cues.iter().any(|(_, known)| *known == cue)
    }

    /// one step; `roll` gives a random number below its own
    fn step(&mut self, sight: &Sight<'_>, roll: &mut impl FnMut(u32) -> u32) -> Vec<Order> {
        let now_ms = sight.now_ms;
        let mut orders = Vec::new();
        if self.stage == Stage::Over {
            return orders;
        }
        if sight.heiress_dead {
            self.stage = Stage::Over;
            self.cues.clear();
            let others = self.cast.guards.into_iter().chain([self.cast.manager]);
            orders.extend(others.map(Order::Kill));
            return orders;
        }
        if self.stage == Stage::Waiting && sight.near {
            self.stage = Stage::Intro;
            orders.push(call(self.cast.heiress, &["Intro", "Idle"], HOLDS));
            for (guard, after_ms) in GUARD_INTRO_MS.into_iter().enumerate() {
                self.at(now_ms + after_ms, Cue::GuardIntro(guard));
            }
            self.at(now_ms + INTRO_MS, Cue::IntroOver);
        }
        for guard in sight.fell {
            self.fall(*guard, now_ms, roll, &mut orders);
        }
        match self.lost_ms {
            Some(_) if sight.all_dead => return orders,
            Some(since_ms) => self.go_on(since_ms, now_ms, &mut orders),
            None if sight.all_dead && self.stage != Stage::Waiting => {
                self.lose(now_ms, &mut orders);
                return orders;
            }
            None => {}
        }
        self.rise(sight, &mut orders);
        let (mut due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.cues)
            .into_iter()
            .partition(|(at_ms, _)| *at_ms <= now_ms);
        self.cues = later;
        due.sort_by_key(|(at_ms, _)| *at_ms);
        for (_, cue) in due {
            self.play(cue, sight, roll, &mut orders);
        }
        orders
    }

    /// all players are dead: a fight that was in its intro waits for one again
    fn lose(&mut self, now_ms: u64, orders: &mut Vec<Order>) {
        let standing = self.guards(false);
        let winners = std::iter::once(self.cast.heiress).chain(standing.iter().copied());
        if self.stage == Stage::Intro {
            orders.extend(winners.map(|mob| call(mob, &["Victory", "Intro_Idle"], HOLDS)));
            self.stage = Stage::Waiting;
            self.cues.retain(|(_, cue)| *cue == Cue::SetUp);
            return;
        }
        orders.extend(winners.map(|mob| call(mob, &["Victory", HEIRESS_IDLE], HOLDS)));
        orders.extend(self.cast.all().map(|mob| Order::Immune(mob, true)));
        self.lost_ms = Some(now_ms);
        self.rises = false;
        if std::mem::take(&mut self.sacrifice) {
            self.cancel(&[Cue::SacrificeEnd, Cue::SacrificeFall]);
            orders.push(call(self.cast.manager, &[MANAGER_IDLE], HOLDS));
            orders.extend(
                standing
                    .iter()
                    .map(|guard| Order::Take(*guard, &SACRIFICE_HEAL)),
            );
            // the whole one again for who comes back
            self.at(now_ms, Cue::Sacrifice);
        }
    }

    /// a player stands in the arena again: all goes on from where it was at `since_ms`
    fn go_on(&mut self, since_ms: u64, now_ms: u64, orders: &mut Vec<Order>) {
        self.lost_ms = None;
        let pause_ms = now_ms - since_ms;
        for (at_ms, _) in &mut self.cues {
            *at_ms += pause_ms;
        }
        self.rise_from_ms = self.rise_from_ms.map(|from_ms| from_ms + pause_ms);
        for guard in self.guards(false) {
            orders.push(call(guard, &[], FREES));
            if !self.is_due(Cue::GuardsOpen) {
                orders.push(Order::Immune(guard, false));
            }
        }
        // she takes hits since her second `Attack_RiseAgain`
        if self.rise_from_ms.is_some() {
            orders.push(Order::Immune(self.cast.heiress, false));
            if !self.is_due(Cue::OwnFight) {
                orders.push(call(self.cast.heiress, &[], FREES));
            }
        }
    }

    /// a hit took guard `index` down to its floor
    fn fall(
        &mut self,
        index: usize,
        now_ms: u64,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        if self.down[index] {
            return;
        }
        let guard = self.cast.guards[index];
        match self.stage {
            Stage::Guards => {
                self.down[index] = true;
                // the shield guard alone can be stunned or staggered here: it kneels at once too
                orders.push(call(guard, &["Kneeling_Start"], HOLDS));
                orders.push(Order::Immune(guard, true));
                if self.guards(false).is_empty() {
                    self.at(now_ms + PHASE_2_AFTER_MS, Cue::PhaseTwo);
                    self.at(now_ms + GUARDS_RISE_AFTER_MS, Cue::GuardsRise);
                }
            }
            Stage::Flying | Stage::Grounded => {
                self.down[index] = true;
                orders.push(call(guard, &["r_DeathsDoor"], HOLDS));
                orders.push(Order::Immune(guard, true));
                orders.push(Order::Take(guard, &SACRIFICE_HEAL));
                if self.stage == Stage::Flying {
                    self.falls += 1;
                    match self.falls {
                        1 => {
                            let at_ms = now_ms + between(CHAMPION_AFTER_MS, roll);
                            self.at(at_ms, Cue::Champion);
                        }
                        // the third one of four
                        3 => self.start_sacrifice(now_ms, orders),
                        _ => {}
                    }
                }
                if self.guards(false).is_empty() {
                    self.stop_sacrifice(now_ms, roll, orders);
                }
            }
            Stage::Waiting | Stage::Intro | Stage::Over => {}
        }
    }

    fn start_sacrifice(&mut self, now_ms: u64, orders: &mut Vec<Order>) {
        self.sacrifice = true;
        orders.push(call(
            self.cast.manager,
            &["EncounterEvent_Sacrifice", MANAGER_IDLE],
            HOLDS,
        ));
        for guard in self.guards(false) {
            orders.push(Order::Give(guard, &SACRIFICE_HEAL));
        }
        self.at(now_ms + SACRIFICE_END_MS, Cue::SacrificeEnd);
        self.at(now_ms + SACRIFICE_FALL_MS, Cue::SacrificeFall);
    }

    /// all four guards lie: the sacrifice stops, and over the arena she comes down
    fn stop_sacrifice(
        &mut self,
        now_ms: u64,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        let was_on = std::mem::take(&mut self.sacrifice);
        self.cancel(&[Cue::SacrificeEnd, Cue::SacrificeFall]);
        if self.stage == Stage::Flying {
            self.stage = Stage::Grounded;
            self.cancel(&[Cue::Blade, Cue::Champion, Cue::Crown]);
            orders.push(call(
                self.cast.manager,
                &["EncounterEvent_InterruptP2Sacrifice", MANAGER_IDLE],
                HOLDS,
            ));
            self.at(now_ms + between(RISE_AFTER_MS, roll), Cue::FirstRise);
            let champion_ms = now_ms + between(LATE_CHAMPION_AFTER_MS, roll);
            self.at(champion_ms, Cue::Champion);
        } else if was_on {
            orders.push(call(
                self.cast.manager,
                &["EncounterEvent_InterruptP3Sacrifice", MANAGER_IDLE],
                HOLDS,
            ));
        } else {
            return;
        }
        let next_ms = now_ms + between(LATE_SACRIFICE_MS, roll);
        self.at(next_ms, Cue::Sacrifice);
    }

    /// she raises the guards again after her attack, once its time is over and one lies
    fn rise(&mut self, sight: &Sight<'_>, orders: &mut Vec<Order>) {
        let now_ms = sight.now_ms;
        if self.rises {
            if !sight.heiress_waits {
                self.rises = false;
                self.rise_from_ms = Some(now_ms + RISE_AGAIN_AFTER_MS);
                self.at(now_ms + REVIVE_AFTER_MS, Cue::Revive);
            }
        } else if self.stage == Stage::Grounded
            && self.rise_from_ms.is_some_and(|from_ms| now_ms >= from_ms)
            && !self.guards(true).is_empty()
        {
            self.rises = true;
            orders.push(call(self.cast.heiress, &[RISE_AGAIN], WAITS_AND_FREES));
        }
    }

    fn play(
        &mut self,
        cue: Cue,
        sight: &Sight<'_>,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        let now_ms = sight.now_ms;
        let Cast {
            heiress,
            manager,
            guards,
        } = self.cast;
        match cue {
            Cue::SetUp => orders.push(Order::Event(SPAWN_COMPLETED)),
            Cue::GuardIntro(guard) => orders.push(call(guards[guard], &["Intro"], FREES)),
            Cue::IntroOver => {
                self.stage = Stage::Guards;
                orders.push(Order::Event(INTRO_COMPLETE));
                orders.extend(guards.map(|guard| Order::Immune(guard, false)));
            }
            Cue::PhaseTwo => {
                self.stage = Stage::Flying;
                orders.push(Order::Event(PHASE_2_START));
                orders.push(call(heiress, &["Phase_2_Intro", HEIRESS_IDLE], HOLDS));
                self.at(now_ms + PHASE_2_INTRO_MS, Cue::Blade);
            }
            Cue::GuardsRise => {
                self.down = [false; GUARD_COUNT];
                for guard in guards {
                    orders.push(call(guard, &["Kneeling_End"], FREES));
                    orders.push(Order::DoorFloor(guard));
                }
                self.at(now_ms + GUARDS_OPEN_AFTER_MS, Cue::GuardsOpen);
            }
            Cue::GuardsOpen => {
                orders.extend(guards.map(|guard| Order::Immune(guard, false)));
            }
            // the only players of the arena are down
            Cue::Blade if sight.living.is_empty() => self.at(now_ms + LATER_MS, Cue::Blade),
            Cue::Blade => {
                let others: Vec<u64> = sight
                    .living
                    .iter()
                    .copied()
                    .filter(|player| Some(*player) != self.blade_at)
                    .collect();
                // a lone player gets each one
                self.blade_at = one_of(&others, roll).or(self.blade_at);
                orders.push(Order::Call {
                    mob: heiress,
                    moves: &["Attack_PurgingBlade", HEIRESS_IDLE],
                    at: self.blade_at,
                    waits_and_frees: HOLDS,
                });
                self.at(now_ms + between(BLADE_MS, roll), Cue::Blade);
            }
            Cue::Champion => {
                let moves = &["EncounterEvent_AssignChampion", MANAGER_IDLE];
                // the third fall can come first
                if !self.sacrifice {
                    orders.push(call(manager, moves, HOLDS));
                    self.at(now_ms + CHAMPION_SPELL_MS, Cue::Crown);
                }
            }
            Cue::Crown => {
                let champion = one_of(&self.guards(false), roll);
                orders.extend(champion.map(|guard| Order::Give(guard, &CHAMPION)));
            }
            Cue::Sacrifice if self.guards(false).is_empty() => {
                self.at(now_ms + LATER_MS, Cue::Sacrifice);
            }
            Cue::Sacrifice => self.start_sacrifice(now_ms, orders),
            Cue::SacrificeEnd => {
                let standing = self.guards(false).into_iter();
                orders.extend(standing.map(|guard| call(guard, &["r_Sacrifice_End"], HOLDS)));
            }
            Cue::SacrificeFall => {
                orders.extend(self.guards(false).into_iter().map(Order::Drop));
            }
            Cue::FirstRise => {
                orders.push(Order::Event(PHASE_3_START));
                orders.push(Order::Tag(heiress, TAG_FLYING, false));
                orders.push(Order::Tag(heiress, TAG_ALT, true));
                orders.push(call(heiress, &[RISE_AGAIN], HOLDS));
                self.at(now_ms + FIRST_RISE_MS, Cue::SecondRise);
            }
            Cue::SecondRise => {
                orders.push(Order::Tag(heiress, TAG_ALT, false));
                orders.push(call(heiress, &[RISE_AGAIN, HEIRESS_IDLE], HOLDS));
                orders.push(Order::Immune(heiress, false));
                self.at(now_ms + REVIVE_AFTER_MS, Cue::Revive);
                self.at(now_ms + OWN_FIGHT_AFTER_MS, Cue::OwnFight);
                self.rise_from_ms = Some(now_ms + RISE_AGAIN_AFTER_MS);
            }
            Cue::Revive => {
                for guard in self.guards(true) {
                    orders.push(Order::Heal(guard));
                    orders.push(call(guard, &["Stasis_Start", "Stasis_End"], FREES));
                    orders.push(Order::Give(guard, &STASIS));
                    orders.push(Order::Immune(guard, false));
                }
                self.down = [false; GUARD_COUNT];
            }
            Cue::OwnFight => orders.push(call(heiress, &[], FREES)),
        }
    }
}

/// the raid's fight in this sim
#[derive(Debug, Default)]
pub(super) struct PalatineFights {
    fight: Option<PalatineFight>,
    /// the last player whose hit took a guard down: the deaths of the end are theirs
    last_attacker: Option<u64>,
    /// the events for the encounter since the last take: (mob, event)
    events: Vec<(u64, String)>,
}

impl PalatineFights {
    pub(super) fn take_events(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.events)
    }
}

impl SimWorld {
    /// the mobs of the encounters of the raid; none in another game mode
    pub(super) fn raid_mobs(&self) -> Vec<u64> {
        self.instance_run
            .as_ref()
            .filter(|run| run.game_mode().starts_with(RAID_MODE_START))
            .and(self.dungeon_run.as_ref())
            .map(|run| run.mobs().collect())
            .unwrap_or_default()
    }

    /// the first living one of `mobs` with the vitals row `row`
    pub(super) fn living_of_row(&self, mobs: &[u64], row: &str) -> Option<u64> {
        let row = lowercase_crc32(row);
        mobs.iter().copied().find(|mob| {
            self.mobs.vitals_of(*mob) == Some(row)
                && self.mobs.health(*mob).is_some_and(|health| health > 0)
        })
    }

    pub(super) fn tick_palatine_fight(&mut self, now_ms: u64) {
        let mobs = self.raid_mobs();
        let known = self.palatine_fights.fight.as_ref().map(|fight| fight.cast);
        if known.is_some_and(|cast| cast.all().any(|mob| !mobs.contains(&mob))) {
            self.end_palatine_fight();
        }
        let mut orders = Vec::new();
        if self.palatine_fights.fight.is_none() {
            let Some(cast) = self.palatine_cast(&mobs) else {
                return;
            };
            tracing::info!(?cast, "palatine fight waits");
            let (fight, first) = PalatineFight::new(cast, now_ms);
            self.palatine_fights.fight = Some(fight);
            orders = first;
        }
        let Some(mut fight) = self.palatine_fights.fight.take() else {
            return;
        };
        let reached = self.health_floors.take_reached(OWNER);
        let mut fell = Vec::new();
        for reach in &reached {
            if let Some(guard) = fight.cast.guards.iter().position(|mob| *mob == reach.mob) {
                fell.push(guard);
                if self.player_by_number(reach.attacker).is_some() {
                    self.palatine_fights.last_attacker = Some(reach.attacker);
                }
            }
        }
        let (living, near) = self.palatine_players(fight.cast.heiress);
        let mark = self.mobs.get(fight.cast.heiress).map(|mob| mob.position);
        let sight = Sight {
            now_ms,
            near,
            living: &living,
            all_dead: mark.is_none_or(|at| self.all_dead_around(at)),
            fell: &fell,
            heiress_dead: self
                .mobs
                .health(fight.cast.heiress)
                .is_none_or(|health| health == 0),
            heiress_waits: self.mobs.call_waits(fight.cast.heiress),
        };
        let before = (fight.stage, fight.lost_ms);
        let dice = &mut self.dice;
        orders.extend(fight.step(&sight, &mut |below| dice.below(below)));
        if (fight.stage, fight.lost_ms) != before {
            let lost = fight.lost_ms.is_some();
            tracing::info!(stage = ?fight.stage, lost, "palatine fight stage");
        }
        let heiress = fight.cast.heiress;
        self.palatine_fights.fight = Some(fight);
        for order in orders {
            self.palatine_order(order, heiress, now_ms);
        }
    }

    /// the living creatures of the fight among `mobs`, when all six are there
    fn palatine_cast(&self, mobs: &[u64]) -> Option<Cast> {
        let of_row = |row: &str| self.living_of_row(mobs, row);
        let mut guards = [0; GUARD_COUNT];
        for (guard, row) in guards.iter_mut().zip(GUARDS) {
            *guard = of_row(row)?;
        }
        Some(Cast {
            heiress: of_row(HEIRESS)?,
            manager: of_row(MANAGER)?,
            guards,
        })
    }

    /// nobody in the arena around `at` is on their feet or at death's door
    pub(super) fn all_dead_around(&mut self, at: Position) -> bool {
        let mut query = self.world.query::<(&Body, &Vitals)>();
        let mut inside = query
            .iter(&self.world)
            .filter(|(body, _)| body.motion.position().distance(at) <= ARENA_REACH_M);
        inside.all(|(_, vitals)| vitals.is_dead())
    }

    /// the players of the arena on their feet, and whether one is near enough to start the fight
    fn palatine_players(&mut self, heiress: u64) -> (Vec<u64>, bool) {
        let Some(at) = self.mobs.get(heiress).map(|mob| mob.position) else {
            return (Vec::new(), false);
        };
        let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
        let players: Vec<(u64, f32)> = query
            .iter(&self.world)
            .filter(|(_, _, vitals)| !vitals.health.is_dead())
            .map(|(player, body, _)| (player.number, body.motion.position().distance(at)))
            .filter(|(_, away_m)| *away_m <= ARENA_REACH_M)
            .collect();
        let near = players.iter().any(|(_, away_m)| *away_m <= INTRO_REACH_M);
        (
            players.into_iter().map(|(player, _)| player).collect(),
            near,
        )
    }

    fn palatine_order(&mut self, order: Order, heiress: u64, now_ms: u64) {
        let owned = |effects: &[&str]| -> Vec<String> {
            effects.iter().map(|effect| (*effect).to_owned()).collect()
        };
        match order {
            Order::Call {
                mob,
                moves,
                at,
                waits_and_frees,
            } => {
                if !self.mobs.call_moves(mob, moves, at, waits_and_frees) {
                    tracing::warn!(mob, ?moves, "a move of the palatine fight is not there");
                }
            }
            Order::Tag(mob, tag, on) => self.mobs.set_tag(mob, tag, on),
            Order::Immune(mob, on) => self.mobs.set_invulnerable(
                mob,
                on.then_some(Invulnerable {
                    display_immune: true,
                }),
            ),
            Order::Floor(mob, share) => self.health_floors.set(mob, share, OWNER),
            Order::DoorFloor(mob) => {
                let max = self.mobs.get(mob).map_or(1, |mob| mob.health.max().max(1));
                let share = FALLEN_HEALTH / f64::from(max);
                self.health_floors.set(mob, share, OWNER);
            }
            Order::Heal(mob) => self.reset_health(mob, WHOLE),
            Order::Give(mob, effects) => {
                let held = self.run_instant_effects_on_mob(mob, &owned(effects), mob);
                self.spell_effects_on_mob(mob, &held, (mob, 0.0), false);
            }
            Order::Take(mob, effects) => self.clear_spell_effects_on_mob(mob, &owned(effects)),
            Order::Drop(mob) => {
                let health = self.mobs.health(mob).unwrap_or_default();
                self.apply_hit(mob, mob, health, 0, now_ms);
            }
            Order::Kill(mob) => {
                self.health_floors.clear(mob);
                self.mobs.set_invulnerable(mob, None);
                let attacker = self.palatine_fights.last_attacker.unwrap_or(heiress);
                let health = self.mobs.health(mob).unwrap_or_default();
                self.apply_hit(mob, attacker, health, 0, now_ms);
            }
            Order::Event(event) => {
                tracing::info!(event, "palatine fight event");
                self.palatine_fights
                    .events
                    .push((heiress, event.to_owned()));
            }
        }
    }

    fn end_palatine_fight(&mut self) {
        let Some(fight) = self.palatine_fights.fight.take() else {
            return;
        };
        for mob in fight.cast.all() {
            self.health_floors.clear(mob);
            self.mobs.set_invulnerable(mob, None);
            self.mobs.call_moves(mob, &[], None, FREES);
        }
        self.palatine_fights.last_attacker = None;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const CAST: Cast = Cast {
        heiress: 1,
        manager: 2,
        guards: [11, 12, 13, 14],
    };
    const T0: u64 = 1_000_000;
    const TICK_MS: u64 = 33;
    const RAID: [u64; 3] = [101, 102, 103];

    /// a fight that runs in ticks, with each order and its time
    struct Run {
        fight: PalatineFight,
        now_ms: u64,
        living: Vec<u64>,
        /// one more player is at death's door
        downed: bool,
        near: bool,
        orders: Vec<(u64, Order)>,
        roll: u32,
    }

    impl Run {
        fn new() -> Self {
            let (fight, first) = PalatineFight::new(CAST, T0);
            Self {
                fight,
                now_ms: T0,
                living: RAID.to_vec(),
                downed: false,
                near: false,
                orders: first.into_iter().map(|order| (T0, order)).collect(),
                roll: 0,
            }
        }

        fn tick(&mut self, fell: &[usize], heiress_dead: bool) {
            self.now_ms += TICK_MS;
            let sight = Sight {
                now_ms: self.now_ms,
                near: self.near,
                living: &self.living,
                all_dead: self.living.is_empty() && !self.downed,
                fell,
                heiress_dead,
                heiress_waits: false,
            };
            let roll = &mut self.roll;
            let orders = self.fight.step(&sight, &mut |below| {
                *roll = roll.wrapping_add(1);
                *roll % below
            });
            let now_ms = self.now_ms;
            self.orders
                .extend(orders.into_iter().map(|order| (now_ms, order)));
        }

        fn wait(&mut self, wait_ms: u64) {
            let until_ms = self.now_ms + wait_ms;
            while self.now_ms < until_ms {
                self.tick(&[], false);
            }
        }

        /// when the last call of `mob` that starts with `first` came
        fn called(&self, mob: u64, first: &str) -> Option<u64> {
            self.orders.iter().rev().find_map(|(at_ms, order)| {
                matches!(order, Order::Call { mob: known, moves, .. }
                    if *known == mob && moves.first() == Some(&first))
                .then_some(*at_ms)
            })
        }

        fn gave(&self, wanted: Order) -> Option<u64> {
            let mut newest = self.orders.iter().rev();
            newest.find_map(|(at_ms, order)| (*order == wanted).then_some(*at_ms))
        }

        fn to_the_guards(&mut self) {
            self.near = true;
            self.wait(INTRO_MS + 2 * TICK_MS);
            assert_eq!(self.fight.stage, Stage::Guards);
        }

        fn to_the_flight(&mut self) {
            self.to_the_guards();
            for guard in 0..GUARD_COUNT {
                self.tick(&[guard], false);
            }
            self.wait(PHASE_2_AFTER_MS + PHASE_2_INTRO_MS + 2 * TICK_MS);
            assert_eq!(self.fight.stage, Stage::Flying);
        }

        /// gives the time of the fourth fall
        fn to_the_ground(&mut self) -> u64 {
            self.to_the_flight();
            for guard in 0..GUARD_COUNT {
                self.tick(&[guard], false);
            }
            let fell_ms = self.now_ms;
            self.wait(RISE_AFTER_MS.1 + FIRST_RISE_MS + OWN_FIGHT_AFTER_MS + 2 * TICK_MS);
            assert_eq!(self.fight.stage, Stage::Grounded);
            fell_ms
        }
    }

    fn within(came_ms: Option<u64>, from_ms: u64, (least_ms, most_ms): (u64, u64)) {
        let after_ms = came_ms.expect("it comes") - from_ms;
        let most_ms = most_ms + 2 * TICK_MS;
        assert!((least_ms..=most_ms).contains(&after_ms), "{after_ms} ms");
    }

    #[test]
    fn they_stand_until_a_player_comes_near() {
        let mut run = Run::new();
        run.wait(60_000);
        assert_eq!(run.called(CAST.heiress, "Intro"), None);
        assert!(run.gave(Order::Event(SPAWN_COMPLETED)).is_some());
        for mob in CAST.all() {
            assert_eq!(run.gave(Order::Immune(mob, true)), Some(T0));
        }
        run.near = true;
        let near_ms = run.now_ms;
        run.wait(INTRO_MS + 2 * TICK_MS);
        within(run.called(CAST.heiress, "Intro"), near_ms, (0, 0));
        for guard in CAST.guards {
            within(run.called(guard, "Intro"), near_ms, (40, 830));
            // retail: the first damage of a guard 9.3 to 10.5 s after her intro
            within(
                run.gave(Order::Immune(guard, false)),
                near_ms,
                (9_300, 10_500),
            );
        }
        assert!(run.gave(Order::Event(INTRO_COMPLETE)).is_some());
        assert_eq!(run.gave(Order::Immune(CAST.heiress, false)), None);
    }

    #[test]
    fn four_guards_that_kneel_start_her_flight() {
        let mut run = Run::new();
        run.to_the_guards();
        for guard in 0..GUARD_COUNT - 1 {
            run.tick(&[guard], false);
        }
        run.wait(20_000);
        assert_eq!(
            run.called(CAST.heiress, "Phase_2_Intro"),
            None,
            "one stands"
        );
        assert!(
            run.gave(Order::Immune(CAST.guards[0], true))
                .is_some_and(|at| at > T0)
        );
        run.tick(&[GUARD_COUNT - 1], false);
        let last_ms = run.now_ms;
        run.wait(10_000);
        // retail 1.6 s and 4.58 to 4.6 s
        within(
            run.called(CAST.heiress, "Phase_2_Intro"),
            last_ms,
            (1_600, 1_600),
        );
        assert_eq!(
            run.gave(Order::Event(PHASE_2_START)),
            run.called(CAST.heiress, "Phase_2_Intro")
        );
        for guard in CAST.guards {
            let rose_ms = run.called(guard, "Kneeling_End");
            within(rose_ms, last_ms, (4_580, 4_600));
            assert_eq!(run.gave(Order::DoorFloor(guard)), rose_ms);
            within(
                run.gave(Order::Immune(guard, false)),
                rose_ms.expect("it rose"),
                (2_040, 2_170),
            );
        }
    }

    #[test]
    fn each_blade_goes_to_another_player() {
        let mut run = Run::new();
        run.to_the_flight();
        run.wait(120_000);
        let blades: Vec<(u64, Option<u64>)> = run
            .orders
            .iter()
            .filter_map(|(at_ms, order)| match order {
                Order::Call { moves, at, .. } if moves[0] == "Attack_PurgingBlade" => {
                    Some((*at_ms, *at))
                }
                _ => None,
            })
            .collect();
        assert!(blades.len() >= 7, "{}", blades.len());
        for pair in blades.windows(2) {
            within(Some(pair[1].0), pair[0].0, (11_000, 17_300));
            assert!(pair[0].1.is_some() && pair[0].1 != pair[1].1);
        }
    }

    #[test]
    fn the_third_fall_starts_the_sacrifice_and_the_fourth_stops_it() {
        let mut run = Run::new();
        run.to_the_flight();
        run.tick(&[0], false);
        let first_ms = run.now_ms;
        run.wait(8_000);
        // 6 of 6
        within(
            run.called(CAST.manager, "EncounterEvent_AssignChampion"),
            first_ms,
            (5_030, 5_950),
        );
        run.tick(&[1], false);
        run.wait(1_000);
        assert_eq!(run.called(CAST.manager, "EncounterEvent_Sacrifice"), None);
        run.tick(&[2], false);
        let third_ms = run.now_ms;
        let last = CAST.guards[3];
        // retail: 17 to 34 ms, 5 of 5
        within(
            run.called(CAST.manager, "EncounterEvent_Sacrifice"),
            third_ms,
            (0, 34),
        );
        assert_eq!(run.gave(Order::Give(last, &SACRIFICE_HEAL)), Some(third_ms));
        run.wait(10_000);
        run.tick(&[3], false);
        assert_eq!(
            run.called(CAST.manager, "EncounterEvent_InterruptP2Sacrifice"),
            Some(run.now_ms)
        );
        assert_eq!(
            run.gave(Order::Take(last, &SACRIFICE_HEAL)),
            Some(run.now_ms)
        );
        run.wait(30_000);
        assert_eq!(run.called(last, "r_Sacrifice_End"), None);
        assert_eq!(run.gave(Order::Drop(last)), None);
    }

    #[test]
    fn a_sacrifice_that_nobody_stops_takes_the_last_guard() {
        let mut run = Run::new();
        run.to_the_flight();
        for guard in 0..GUARD_COUNT - 1 {
            run.tick(&[guard], false);
        }
        let third_ms = run.now_ms;
        run.wait(28_000);
        let last = CAST.guards[3];
        within(
            run.called(last, "r_Sacrifice_End"),
            third_ms,
            (24_130, 24_130),
        );
        within(run.gave(Order::Drop(last)), third_ms, (27_160, 27_160));
    }

    #[test]
    fn she_comes_down_and_brings_the_guards_back() {
        let mut run = Run::new();
        let fourth_ms = run.to_the_ground();
        let rises: Vec<u64> = run
            .orders
            .iter()
            .filter(|(_, order)| {
                matches!(order, Order::Call { moves, .. } if moves.first() == Some(&RISE_AGAIN))
            })
            .map(|(at_ms, _)| *at_ms)
            .collect();
        let [first_ms, second_ms] = rises[..] else {
            panic!("two of them, not {}", rises.len());
        };
        within(Some(first_ms), fourth_ms, (3_390, 4_000));
        // 5 of 5
        within(Some(second_ms), first_ms, (6_800, 6_800));
        assert_eq!(
            run.gave(Order::Tag(CAST.heiress, TAG_ALT, false)),
            Some(second_ms)
        );
        assert_eq!(run.gave(Order::Event(PHASE_3_START)), Some(first_ms));
        assert_eq!(
            run.gave(Order::Immune(CAST.heiress, false)),
            Some(second_ms)
        );
        for guard in CAST.guards {
            within(run.called(guard, "Stasis_Start"), second_ms, (1_500, 1_550));
            assert_eq!(
                run.gave(Order::Heal(guard)),
                run.called(guard, "Stasis_Start")
            );
        }
        // her own first move 16.6 to 17.4 s after the first one
        within(
            run.gave(call(CAST.heiress, &[], FREES)),
            first_ms,
            (15_900, 16_600),
        );
    }

    #[test]
    fn she_raises_a_guard_that_lies_again_after_her_time() {
        let mut run = Run::new();
        let fourth_ms = run.to_the_ground();
        run.wait(60_000);
        let before = run.called(CAST.heiress, RISE_AGAIN);
        run.tick(&[2], false);
        run.wait(10_000);
        assert_eq!(run.called(CAST.heiress, RISE_AGAIN), before, "too early");
        run.wait(60_000);
        let again_ms = run.called(CAST.heiress, RISE_AGAIN);
        within(
            again_ms,
            before.expect("the second one"),
            (102_900, 102_900),
        );
        within(
            run.called(CAST.guards[2], "Stasis_Start"),
            again_ms.expect("the third one"),
            (1_500, 1_550),
        );
        assert!(
            run.called(CAST.guards[0], "Stasis_Start") < again_ms,
            "one that stands gets no stasis"
        );
        run.wait(60_000);
        // retail 153.0 and 173.3 s
        within(
            run.called(CAST.manager, "EncounterEvent_Sacrifice"),
            fourth_ms,
            (153_000, 173_300),
        );
        for guard in 0..GUARD_COUNT {
            run.tick(&[guard], false);
        }
        assert_eq!(
            run.called(CAST.manager, "EncounterEvent_InterruptP3Sacrifice"),
            Some(run.now_ms)
        );
    }

    #[test]
    fn all_of_them_die_with_her() {
        let mut run = Run::new();
        run.to_the_ground();
        run.tick(&[], true);
        let end_ms = run.now_ms;
        for mob in CAST.guards.into_iter().chain([CAST.manager]) {
            assert_eq!(run.gave(Order::Kill(mob)), Some(end_ms));
        }
        run.living.clear();
        run.wait(200_000);
        assert_eq!(run.orders.last().map(|(at_ms, _)| *at_ms), Some(end_ms));
    }

    /// a mob that a call holds does not plan, so nothing else would let it go
    #[test]
    fn a_script_that_stops_frees_its_mobs() {
        use crate::combat::test_support::test_source;
        use crate::combat::tests::test_mob_ai;
        use crate::mobs::mob_entity;
        use crate::world::spell_areas::tests::world_with_ai;
        use crate::world::tests::test_spawn;
        let mob = mob_entity(0);
        let mut world = world_with_ai(test_source(), test_spawn(0.0), test_mob_ai());
        let cast = Cast {
            heiress: mob,
            ..CAST
        };
        world.palatine_fights.fight = Some(PalatineFight::new(cast, T0).0);
        assert!(!world.mobs.call_waits(mob));
        world.end_palatine_fight();
        assert!(world.palatine_fights.fight.is_none());
        assert!(world.mobs.call_waits(mob), "the call that frees it");
    }

    #[test]
    fn a_lost_fight_stands_still_and_goes_on_for_who_comes_back() {
        const AWAY_MS: u64 = 60_000;
        let mut run = Run::new();
        run.to_the_flight();
        run.tick(&[1], false);
        run.living.clear();
        run.tick(&[], false);
        let lost_ms = run.now_ms;
        assert_eq!(run.called(CAST.heiress, "Victory"), Some(lost_ms));
        assert_eq!(run.called(CAST.guards[0], "Victory"), Some(lost_ms));
        assert_eq!(run.called(CAST.guards[1], "Victory"), None, "it lies");
        run.wait(AWAY_MS);
        assert_eq!(run.orders.last().map(|(at_ms, _)| *at_ms), Some(lost_ms));
        run.living = RAID.to_vec();
        run.tick(&[], false);
        let back_ms = run.now_ms;
        assert_eq!(
            run.gave(Order::Immune(CAST.guards[0], false)),
            Some(back_ms)
        );
        assert!(run.gave(Order::Immune(CAST.guards[1], false)) < Some(lost_ms));
        assert!(run.gave(Order::Immune(CAST.heiress, false)).is_none());
        run.wait(CHAMPION_AFTER_MS.1);
        within(
            run.called(CAST.manager, "EncounterEvent_AssignChampion"),
            back_ms,
            (CHAMPION_AFTER_MS.0 - 2 * TICK_MS, CHAMPION_AFTER_MS.1),
        );
    }

    #[test]
    fn the_sacrifice_of_a_lost_fight_starts_anew() {
        let mut run = Run::new();
        run.to_the_flight();
        for guard in 0..3 {
            run.tick(&[guard], false);
        }
        let last = CAST.guards[3];
        run.wait(SACRIFICE_END_MS / 2);
        run.living.clear();
        run.tick(&[], false);
        let lost_ms = run.now_ms;
        assert_eq!(run.gave(Order::Take(last, &SACRIFICE_HEAL)), Some(lost_ms));
        run.wait(SACRIFICE_FALL_MS);
        assert_eq!(run.gave(Order::Drop(last)), None);
        run.living = RAID.to_vec();
        run.tick(&[], false);
        let back_ms = run.now_ms;
        let sacrifice = run.called(CAST.manager, "EncounterEvent_Sacrifice");
        assert_eq!(sacrifice, Some(back_ms));
        run.wait(SACRIFICE_FALL_MS + 2 * TICK_MS);
        within(
            run.gave(Order::Drop(last)),
            back_ms,
            (SACRIFICE_FALL_MS, SACRIFICE_FALL_MS),
        );
    }

    #[test]
    fn a_raid_that_dies_in_the_intro_gets_it_again() {
        let mut run = Run::new();
        run.near = true;
        run.wait(INTRO_MS / 2);
        (run.near, run.living) = (false, Vec::new());
        run.wait(INTRO_MS);
        assert_eq!(run.fight.stage, Stage::Waiting);
        assert_eq!(run.gave(Order::Event(INTRO_COMPLETE)), None);
        run.living = RAID.to_vec();
        run.to_the_guards();
    }

    #[test]
    fn a_player_at_deaths_door_loses_nothing() {
        let mut run = Run::new();
        run.to_the_flight();
        run.living.clear();
        run.downed = true;
        run.wait(BLADE_MS.1 * 2);
        assert_eq!(run.called(CAST.heiress, "Victory"), None);
        let blade = |run: &Run| run.called(CAST.heiress, "Attack_PurgingBlade");
        let before = blade(&run);
        run.living = RAID.to_vec();
        run.wait(LATER_MS + 2 * TICK_MS);
        assert!(blade(&run) > before, "the blade waited for one who stands");
        (run.living, run.downed) = (Vec::new(), false);
        run.tick(&[], false);
        assert_eq!(run.called(CAST.heiress, "Victory"), Some(run.now_ms));
    }

    pub(in crate::world) const RAIDER: u64 = 1;

    /// the raid whose real script runs `encounter` alone, with [`RAIDER`] far from it
    pub(in crate::world) fn raid_with(encounter: &str) -> SimWorld {
        use std::sync::Arc;

        use nw_content::combat::{CombatData, CombatRows, MobType};
        use nw_content::instances::{InstanceCatalog, InstanceKind};
        use nw_world::dungeon_scripts::DungeonScripts;

        use crate::combat::test_support::{test_source, with_runner_tables};
        use crate::player_content::PlayerContent;
        use crate::world::tests::{
            MANY, MAX_PLAYERS, NOW, SERVER_TIME, admit_at, settings, table, world_with_combat,
        };
        const RAID_MODE: &str = "RaidMonarchsBluffs00";
        const RUN: uuid::Uuid = uuid::Uuid::from_u128(0x3b1f);
        const PHASE: u64 = 1;
        const DOOR_MS: (u64, u64) = (600_000, 500);
        let scripts = DungeonScripts::load(&nw_content::layout::repo_layout());
        let scripts = scripts.expect("dungeon scripts file");
        let mut script = scripts.game_mode(RAID_MODE).expect("the raid").clone();
        script.encounters.retain(|known| known.name == encounter);
        assert_eq!(script.encounters.len(), 1, "{encounter}");
        let mut source = test_source();
        let level = source.levels.first().map(|(_, row)| *row).expect("a level");
        let slices = script.encounters[0]
            .targets
            .iter()
            .flat_map(|target| &target.slices);
        for mob in slices.filter_map(|slice| slice.mob.as_ref()) {
            if !source.base_types.iter().any(|(id, _)| *id == mob.vitals_id) {
                let row = (mob.vitals_id.clone(), MobType::PLAIN);
                source.base_types.push(row);
            }
            if !source.levels.iter().any(|(known, _)| *known == mob.level) {
                source.levels.push((mob.level, level));
            }
        }
        let mut combat = crate::combat::tests::test_combat();
        combat.data = Arc::new(with_runner_tables(
            CombatData::build(source, &CombatRows::default()).expect("rows"),
        ));
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a"])).expect("table");
        world.instance_sim = true;
        world.content = Arc::new(PlayerContent {
            instances: InstanceCatalog::build([crate::world::instances::tests::mode(
                RAID_MODE,
                world.settings.level.folder,
                InstanceKind::RaidTrial,
            )]),
            dungeon_scripts: DungeonScripts {
                game_modes: [(RAID_MODE.to_owned(), script)].into_iter().collect(),
            },
            deaths_door: nw_content::deaths_door::DeathsDoorRules::new(DOOR_MS, &[], None),
            ..PlayerContent::default()
        });
        let admit = admit_at(RAIDER, 0.0, true);
        let members = vec![admit.character];
        let opened = world.open_instance(RUN, RAID_MODE, PHASE, members, None, NOW);
        assert_eq!(opened, nw_bus::InstanceOpened::Opened);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        world
    }

    /// ticks `world` from `now_ms` on until `done`, and gives the time
    pub(in crate::world) fn tick_until(
        world: &mut SimWorld,
        mut now_ms: u64,
        what: &str,
        done: impl Fn(&SimWorld) -> bool,
    ) -> u64 {
        use crate::world::tests::SERVER_TIME;
        const STEP_MS: u64 = 100;
        const MOST_STEPS: u32 = 600;
        for _ in 0..MOST_STEPS {
            if done(world) {
                return now_ms;
            }
            now_ms += STEP_MS;
            world.tick(now_ms, SERVER_TIME + now_ms).expect("tick");
        }
        panic!("never: {what}");
    }

    /// [`RAIDER`] stands at `at`, whole
    pub(in crate::world) fn put_raider(world: &mut SimWorld, at: Position, now_ms: u64) {
        let limits = world.settings.limits;
        let raider = world.player_by_number(RAIDER).expect("raider");
        let mut body = world.world.get_mut::<Body>(raider).expect("body");
        body.motion = super::super::Motion::new(at, now_ms, &limits);
        let mut vitals = world.world.get_mut::<Vitals>(raider).expect("vitals");
        vitals.health.refill();
        vitals.dead_since_ms = None;
    }

    /// [`RAIDER`] falls to death's door
    pub(in crate::world) fn down_raider(world: &mut SimWorld, now_ms: u64) {
        let raider = world.player_by_number(RAIDER).expect("raider");
        let mut vitals = world.world.get_mut::<Vitals>(raider).expect("vitals");
        vitals.health = nw_sim_core::Health::at(0, vitals.health.max());
        vitals.deaths_door_since_ms = Some(now_ms);
    }

    /// [`RAIDER`] gives up at death's door
    pub(in crate::world) fn kill_raider(world: &mut SimWorld, now_ms: u64) {
        let raider = world.player_by_number(RAIDER).expect("raider");
        assert!(world.give_up_deaths_door(raider, RAIDER, now_ms));
    }

    /// the real script of the raid, the world's own tick and its own look at the players
    #[test]
    fn the_raid_loses_the_heiress_with_its_last_death_not_with_its_last_fall() {
        use crate::world::tests::NOW;
        const WHILE_MS: u64 = 5_000;
        let mut world = raid_with("EncounterCh02Boss02");
        let fight = |world: &SimWorld| {
            let fight = world.palatine_fights.fight.as_ref();
            fight.map(|fight| (fight.stage, fight.lost_ms.is_some()))
        };
        let mut now_ms = tick_until(&mut world, NOW, "the fight", |world| fight(world).is_some());
        assert_eq!(fight(&world), Some((Stage::Waiting, false)));
        let heiress = world
            .palatine_fights
            .fight
            .as_ref()
            .map(|fight| fight.cast.heiress);
        let mark = heiress
            .and_then(|mob| world.mobs.get(mob))
            .map(|mob| mob.position);
        put_raider(&mut world, mark.expect("her mark"), now_ms);
        now_ms = tick_until(&mut world, now_ms, "the guards", |world| {
            fight(world) == Some((Stage::Guards, false))
        });
        down_raider(&mut world, now_ms);
        let later_ms = now_ms + WHILE_MS;
        now_ms = tick_until(&mut world, now_ms, "a while", |world| {
            world.last_now_ms >= later_ms
        });
        assert_eq!(fight(&world), Some((Stage::Guards, false)), "only down");
        kill_raider(&mut world, now_ms);
        now_ms = tick_until(&mut world, now_ms, "the loss", |world| {
            fight(world) == Some((Stage::Guards, true))
        });
        put_raider(&mut world, mark.expect("her mark"), now_ms);
        tick_until(&mut world, now_ms, "the way on", |world| {
            fight(world) == Some((Stage::Guards, false))
        });
    }
}
