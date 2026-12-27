// SPDX-License-Identifier: AGPL-3.0-or-later
//! the raid boss `Lost_Thorpe` (`EncounterCh03Boss03` of `RaidMonarchsBluffs00`) and his relic, a
//! spear that he recalls and a player can catch. `Server.pak` lacks his tree, the two of the relic
//! and the one of the manager that he brings, so this script does what they did.
//!
//! Observed (retail recordings 851, 1010 and 1025, 4 fights, 43 recalls; the times are at the
//! constants):
//!
//! 1. no stage spawns the relic or the manager: they come with him (0.03 and 0.17 s after him in
//!    851). He stands in `Intro_Idle` and the relic at its place. A player at 33 m starts his
//!    `Intro`.
//! 2. he recalls the relic at its time: with `Attack_RelicRecallNoBearer`, or with
//!    `Attack_RelicRecall` when a player bears it, who loses it 2.1 s into the move. The manager
//!    throws the players off the relic. Then it goes straight to him.
//! 3. a player within a metre of it on its way takes it: the recall fails, and that player bears
//!    it. When it reaches him he plays `Attack_RelicRecall_Successful`, each one worse than the one
//!    before, and the third kills the raid.
//! 4. 5.2 s later the next relic stands at the place of the first one. With a bearer it jumps to
//!    that player and stays there, hidden. A bearer that dies outside a recall ends it.
//! 5. at 90, 70 and 40 % of his health he plays a move of his own, which stops a recall.
//! 6. all go with him. When all players are dead he plays `Victory`. The level's own script starts
//!    the fight anew when the last body is out of the arena (`FUN_141172080`).
//!
//! What the relic shows are the triggers of its slice, each at its retail time (their 3135 messages
//! in the raw recordings). The hidden relic of a bearer gets its two again and again in retail;
//! here once, as they set a state that it has.
//!
//! Inferred: that a stopped recall takes the spear from its bearer (the manager runs
//! `SpearBearerCleanse` there), and what `palatine_fight` infers of a lost raid.

use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::Position;

use super::palatine_fight::{ARENA_REACH_M, FREES, HOLDS, WAITS_AND_FREES, between};
use super::status_effects::PLAIN_POTENCY;
use super::{Body, Player, SimWorld, Vitals};
use crate::mobs::Invulnerable;

const THORPE: &str = "IoN_Lost_Thorpe";
/// `ion_lost_thorpe_relic_start.dynamicslice`, the first relic of a fight
const FIRST_RELIC_ASSET: [u8; 16] = 0x2cea_b131_3e82_5537_bde8_9078_1ac8_234e_u128.to_be_bytes();
/// `lost_thorpe_relic.dynamicslice`, and `lost_thorpe_relic_spearbearerexists.dynamicslice` that
/// comes while a player bears the last one
const RELIC_ASSET: [u8; 16] = 0xc317_d6ce_0245_51b1_8d37_8254_368a_8915_u128.to_be_bytes();
const BORNE_RELIC_ASSET: [u8; 16] = 0xaa25_d3ea_cfb6_52ee_a538_03d4_1c5b_cac8_u128.to_be_bytes();
/// `lost_thorpe_minionmanager.dynamicslice`
const MANAGER_ASSET: [u8; 16] = 0xa2d3_3ae9_c8fb_5ae4_9d15_355f_07fc_2f29_u128.to_be_bytes();

/// where every relic stands, and its turn (all relics of the 4 fights)
const RELIC_HOME: (Position, f32) = (
    Position {
        x: 305.8,
        y: 565.4,
        z: 327.8,
    },
    2.6,
);

/// the event that the stage `Phase 1 Intro` waits for
const INTRO_COMPLETE: &str = "Intro_Complete";

/// what a bearer holds, and what takes it off
const SPEAR: &str = "AI_IoN_Lost_Thorpe_SpearBearer";
const SPEAR_CLEAR: &str = "AI_IoN_Lost_Thorpe_SpearBearer_Clear";
/// the hit of the manager gives it: that player cannot take the relic for 4 s
const NO_CATCH: &str = "AI_IoN_SpearCollectImmunity";

const RECALL_LOOP: &str = "Attack_RelicRecall_Loop";
/// what the manager plays between two recalls
const MANAGER_IDLE: &str = "Teleport";
/// the tags of the second and of the third `Attack_RelicRecall_Successful`
const TAG_SECOND: &str = "WipeScale_2";
const TAG_THIRD: &str = "WipeScale_3";

/// the nearest player is 31.9 to 32.9 m from him as his intro starts, 4 of 4
const INTRO_REACH_M: f32 = 33.0;
/// between the middles of the two as he gets the relic
const RECALLED_AT_M: f32 = 2.2;
/// the players that took it were 0.62 to 1.57 m from the place that its last message gave
const CATCH_M: f32 = 1.0;
const RELIC_SPEED_MPS: f32 = 4.5;
/// a relic with its bearer goes after them from this distance (half of the time it is nearer)
const BEARER_AWAY_M: f32 = 0.5;
/// his health at `PhaseTransition_0to1`, `_1to2` and `_2to3`
const PHASE_SHARES: [f64; 3] = [0.9, 0.7, 0.4];

// all in ms, from the retail fights of the module notes
/// from the start of his intro: his first loss of health comes at 10.3 to 10.6 s, its fragment is
/// 11.23 s long
const OPEN_AFTER_MS: u64 = 10_000;
const INTRO_MS: u64 = 11_030;
/// from the end of the intro to the first recall, and from the end of one to the next
const FIRST_RECALL_MS: (u64, u64) = (8_700, 9_800);
const NEXT_RECALL_MS: (u64, u64) = (26_700, 42_300);
/// the length of the move that ends a recall
const FAIL_MS: u64 = 730;
const SUCCESS_MS: u64 = 6_070;
/// how long a recall that cannot start yet waits
const LATER_MS: u64 = 500;
/// the first and the second look of a relic that waits at its place, from its card
const ALTAR_IDLE_MS: u64 = 1_650;
const ALTAR_SHOWN_MS: u64 = 6_600;
/// from its card to the jump to its bearer
const JUMP_AFTER_MS: (u64, u64) = (300, 1_200);
/// from the end of a recall to the next relic (5.15 to 5.25 s)
const NEXT_RELIC_MS: u64 = 5_200;
/// from the catch to the end of the relic
const CAUGHT_GOES_MS: u64 = 100;
/// from the death of the bearer: the relic can no more be taken, goes, and the next one comes
const BACKUP_MS: u64 = 670;
const ORPHAN_GOES_MS: u64 = 900;
const ORPHAN_NEXT_MS: u64 = 1_400;
/// from a change of phase to the end of the relic, and to the next one (0.23 to 0.5 s later)
const PHASE_GOES_MS: u64 = 160;
const PHASE_NEXT_MS: u64 = 530;
/// the length of the move of a change of phase
const PHASE_MS: u64 = 6_200;
/// the message of `DestroySelf` goes out before the relic
const DESTROYED_MS: u64 = 33;

/// the call waits for the end of his attack, and he holds the last move
const WAITS_AND_HOLDS: (bool, bool) = (true, false);

/// the times of a recall
#[derive(Debug, Clone, Copy)]
struct RecallTimes {
    moves: [&'static str; 2],
    /// from the start of the recall to `RelicDropOrder`
    drop_ms: u64,
    /// from there to the look of the relic, and to its first step
    shows_ms: u64,
    walks_ms: u64,
    shown_by: &'static str,
}

/// 0.76 to 0.87 s from the order to its look, 0.13 s to its step (7 of 7)
const WITHOUT_BEARER: RecallTimes = RecallTimes {
    moves: ["Attack_RelicRecallNoBearer", RECALL_LOOP],
    drop_ms: 1_425,
    shows_ms: 820,
    walks_ms: 950,
    shown_by: "ActivateSpearFromAltar",
};
/// 0.80 to 1.05 s and 0.07 s (17 of 17)
const WITH_BEARER: RecallTimes = RecallTimes {
    moves: ["Attack_RelicRecall", RECALL_LOOP],
    drop_ms: 2_100,
    shows_ms: 910,
    walks_ms: 980,
    shown_by: "ActivateSpearNotAltar",
};

const fn times_of(bearer: bool) -> &'static RecallTimes {
    if bearer {
        &WITH_BEARER
    } else {
        &WITHOUT_BEARER
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// he stands and waits for a player
    Waiting,
    Intro,
    Fight,
    /// he is dead
    Over,
}

/// how the relic stands
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// it goes, or the next one is not here yet
    Away,
    Home,
    WithBearer,
    /// its bearer lost it
    Dropped,
    Walks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recall {
    None,
    /// the call waits for the end of his attack
    Asked,
    Runs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cue {
    Open,
    IntroOver,
    Recall,
    AltarIdle,
    AltarShown,
    Drop,
    Shows,
    Walks,
    Backup,
    Destroy,
    RelicGoes,
    RelicComes,
    /// he fails with no word, as his relic or its bearer is gone
    FailNoVoice,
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
    /// it takes no hits, and shows that or not
    Immune {
        mob: u64,
        shown: bool,
    },
    Open(u64),
    Tag(u64, &'static str, bool),
    /// the slice of the mob runs its trigger
    Trigger(u64, &'static str),
    /// a creature of this slice asset comes for him
    Bring([u8; 16], (Position, f32)),
    /// the mob stands on the floor there, and turns when a yaw is given
    Place(u64, Position, Option<f32>),
    Dismiss(u64),
    /// player `0` holds this effect of his
    Give(u64, &'static str),
    /// no player holds the spear
    EndSpears,
    Event(&'static str),
}

const fn call(mob: u64, moves: &'static [&'static str], waits_and_frees: (bool, bool)) -> Order {
    Order::Call {
        mob,
        moves,
        at: None,
        waits_and_frees,
    }
}

/// a player of the arena who is on their feet
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hero {
    number: u64,
    at: Position,
    bears: bool,
    may_catch: bool,
}

/// what the fight sees at a tick
#[derive(Debug, Clone, Copy)]
struct Sight<'a> {
    now_ms: u64,
    heroes: &'a [Hero],
    /// nobody of the arena is on their feet or at death's door
    all_dead: bool,
    /// where he stands; `None`: he is dead
    thorpe: Option<Position>,
    health_share: f64,
    /// his newest call has not started
    waits: bool,
    /// the relic that he brought last, and his manager
    relic: Option<u64>,
    manager: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct RelicFight {
    thorpe: u64,
    stage: Stage,
    /// since when all players are dead: until one comes back nothing goes on
    lost_ms: Option<u64>,
    cues: Vec<(u64, Cue)>,
    /// the relic of now
    relic: Option<u64>,
    relic_at: Position,
    stands: Stands,
    /// a relic at its place showed itself there
    idled: bool,
    /// from when on it may jump to a bearer
    jumps_ms: u64,
    stepped_ms: u64,
    manager: Option<u64>,
    recall: Recall,
    /// the recall is one with a bearer
    borne: bool,
    /// he got the relic so many times
    successes: usize,
    /// the changes of phase so far
    phases: usize,
    /// until when a change of phase plays
    phase_until_ms: u64,
}

/// the yaw of a mob that goes from `from` to `to` (forward is `(-sin, cos)`)
fn yaw_toward(from: Position, to: Position) -> f32 {
    (from.x - to.x).atan2(to.y - from.y)
}

/// the place `metres` from `from` on the straight way to `to`, or `to`
fn toward(from: Position, to: Position, metres: f32) -> Position {
    let way_m = from.horizontal_distance(to);
    if way_m <= metres {
        return to;
    }
    let share = metres / way_m;
    Position {
        x: from.x + (to.x - from.x) * share,
        y: from.y + (to.y - from.y) * share,
        z: from.z + (to.z - from.z) * share,
    }
}

impl RelicFight {
    /// the fight of mob `thorpe`, who stands at `at`, from `now_ms` on, and what he does until a
    /// player comes
    fn new(thorpe: u64, at: (Position, f32), now_ms: u64) -> (Self, Vec<Order>) {
        let orders = vec![
            call(thorpe, &["Intro_Idle"], HOLDS),
            Order::Immune {
                mob: thorpe,
                shown: true,
            },
            Order::Bring(MANAGER_ASSET, at),
            Order::Bring(FIRST_RELIC_ASSET, RELIC_HOME),
        ];
        let fight = Self {
            thorpe,
            stage: Stage::Waiting,
            lost_ms: None,
            cues: Vec::new(),
            relic: None,
            relic_at: RELIC_HOME.0,
            stands: Stands::Away,
            idled: false,
            jumps_ms: 0,
            stepped_ms: now_ms,
            manager: None,
            recall: Recall::None,
            borne: false,
            successes: 0,
            phases: 0,
            phase_until_ms: 0,
        };
        (fight, orders)
    }

    fn at(&mut self, at_ms: u64, cue: Cue) {
        self.cues.push((at_ms, cue));
    }

    fn cancel(&mut self, cues: &[Cue]) {
        self.cues.retain(|(_, cue)| !cues.contains(cue));
    }

    /// relic `relic` came to its place at `now_ms`
    fn relic_stands(&mut self, relic: u64, now_ms: u64, jumps_ms: u64, orders: &mut Vec<Order>) {
        self.relic = Some(relic);
        self.relic_at = RELIC_HOME.0;
        self.stands = Stands::Home;
        self.idled = false;
        self.jumps_ms = jumps_ms;
        orders.push(Order::Immune {
            mob: relic,
            shown: false,
        });
        orders.push(call(relic, &["Idle"], HOLDS));
        self.at(now_ms + ALTAR_IDLE_MS, Cue::AltarIdle);
        self.at(now_ms + ALTAR_SHOWN_MS, Cue::AltarShown);
    }

    /// one step; `roll` gives a random number below its own
    fn step(&mut self, sight: &Sight<'_>, roll: &mut impl FnMut(u32) -> u32) -> Vec<Order> {
        let now_ms = sight.now_ms;
        let mut orders = Vec::new();
        if self.stage == Stage::Over {
            return orders;
        }
        let Some(thorpe) = sight.thorpe else {
            self.stage = Stage::Over;
            self.cues.clear();
            let own = self.relic.into_iter().chain(self.manager);
            orders.extend(own.map(Order::Dismiss));
            orders.push(Order::EndSpears);
            return orders;
        };
        self.newcomers(sight, roll, &mut orders);
        if let Some(manager) = self.manager {
            orders.push(Order::Place(manager, thorpe, None));
        }
        let near = |hero: &Hero| hero.at.horizontal_distance(thorpe) <= INTRO_REACH_M;
        if self.stage == Stage::Waiting && sight.heroes.iter().any(near) {
            self.stage = Stage::Intro;
            orders.push(call(self.thorpe, &["Intro"], FREES));
            self.at(now_ms + OPEN_AFTER_MS, Cue::Open);
            self.at(now_ms + INTRO_MS, Cue::IntroOver);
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
        if self.stage == Stage::Fight {
            self.change_phase(sight, roll, &mut orders);
            if self.recall == Recall::Asked && !sight.waits {
                self.start_recall(sight, &mut orders);
            }
            self.follow_bearer(sight, &mut orders);
            self.walk(sight, thorpe, roll, &mut orders);
        }
        self.stepped_ms = now_ms;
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
        orders.push(call(self.thorpe, &["Victory", "Intro_Idle"], HOLDS));
        if self.stage == Stage::Intro {
            self.stage = Stage::Waiting;
            self.cancel(&[Cue::Open, Cue::IntroOver]);
            orders.push(Order::Immune {
                mob: self.thorpe,
                shown: true,
            });
            return;
        }
        self.lost_ms = Some(now_ms);
        self.recall = Recall::None;
        if matches!(self.stands, Stands::Dropped | Stands::Walks) || self.is_due(Cue::Drop) {
            self.end_walk(now_ms);
        }
    }

    /// a player stands in the arena again: all goes on from where it was at `since_ms`
    fn go_on(&mut self, since_ms: u64, now_ms: u64, orders: &mut Vec<Order>) {
        self.lost_ms = None;
        for (at_ms, _) in &mut self.cues {
            *at_ms += now_ms - since_ms;
        }
        orders.push(call(self.thorpe, &[], FREES));
        if !self.is_due(Cue::Recall) {
            self.at(now_ms + LATER_MS, Cue::Recall);
        }
    }

    fn is_due(&self, cue: Cue) -> bool {
        self.cues.iter().any(|(_, known)| *known == cue)
    }

    /// the relic of a recall that ends in the middle goes, and the next one comes
    fn end_walk(&mut self, now_ms: u64) {
        self.cancel(&[Cue::Drop, Cue::Shows, Cue::Walks]);
        self.stands = Stands::Away;
        self.at(now_ms + PHASE_GOES_MS, Cue::Destroy);
        self.at(now_ms + PHASE_NEXT_MS, Cue::RelicComes);
    }

    /// what he brought is here
    fn newcomers(
        &mut self,
        sight: &Sight<'_>,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        if let Some(manager) = sight.manager.filter(|_| self.manager.is_none()) {
            self.manager = Some(manager);
            orders.push(Order::Immune {
                mob: manager,
                shown: false,
            });
            orders.push(call(manager, &[MANAGER_IDLE], HOLDS));
        }
        if let Some(relic) = sight.relic.filter(|_| self.relic.is_none()) {
            let jumps_ms = sight.now_ms + between(JUMP_AFTER_MS, roll);
            self.relic_stands(relic, sight.now_ms, jumps_ms, orders);
        }
    }

    /// his health passed a step: the move of his own needs him free, and a recall that runs ends
    fn change_phase(
        &mut self,
        sight: &Sight<'_>,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        let now_ms = sight.now_ms;
        let passed = PHASE_SHARES
            .iter()
            .filter(|share| sight.health_share <= **share)
            .count();
        if passed <= self.phases {
            return;
        }
        self.phases = passed;
        self.phase_until_ms = now_ms + PHASE_MS;
        if self.recall == Recall::None && !sight.waits {
            return;
        }
        orders.push(call(self.thorpe, &[], FREES));
        if self.recall == Recall::None {
            // the call that waits is his failure
            self.at(self.phase_until_ms, Cue::FailNoVoice);
            return;
        }
        if self.recall == Recall::Runs {
            self.end_walk(now_ms);
            for hero in sight.heroes.iter().filter(|hero| hero.bears) {
                orders.push(Order::Give(hero.number, SPEAR_CLEAR));
            }
            orders.extend(
                self.manager
                    .map(|manager| Order::Trigger(manager, "SpearBearerCleanse")),
            );
            if self.borne {
                self.at(self.phase_until_ms, Cue::FailNoVoice);
            }
        }
        self.recall = Recall::None;
        self.at(now_ms + between(NEXT_RECALL_MS, roll), Cue::Recall);
    }

    /// his recall starts, and the manager throws the players off the relic
    fn start_recall(&mut self, sight: &Sight<'_>, orders: &mut Vec<Order>) {
        self.recall = Recall::Runs;
        let times = times_of(self.borne);
        let drop_ms = sight.now_ms + times.drop_ms;
        self.at(drop_ms, Cue::Drop);
        self.at(drop_ms + times.shows_ms, Cue::Shows);
        self.at(drop_ms + times.walks_ms, Cue::Walks);
        let bearer = sight.heroes.iter().find(|hero| hero.bears);
        if let Some(mob) = self.manager {
            orders.push(Order::Call {
                mob,
                moves: &["Player_RelicRecall_BumpWarning", MANAGER_IDLE],
                at: bearer.map(|hero| hero.number).or(self.relic),
                waits_and_frees: HOLDS,
            });
        }
    }

    /// the relic goes to its bearer and stays there; it goes with a bearer that is no more
    fn follow_bearer(&mut self, sight: &Sight<'_>, orders: &mut Vec<Order>) {
        let now_ms = sight.now_ms;
        let bearer = sight.heroes.iter().find(|hero| hero.bears);
        match (self.stands, bearer) {
            (Stands::Home, Some(hero))
                if now_ms >= self.jumps_ms && self.recall != Recall::Runs =>
            {
                self.stands = Stands::WithBearer;
                self.cancel(&[Cue::AltarIdle, Cue::AltarShown]);
                if self.idled {
                    self.show(&["NotAltarIdle"], orders);
                }
                self.show(&["DeactivateVisibility", "DeactivateSpear"], orders);
                self.move_relic(hero.at, orders);
            }
            (Stands::WithBearer, Some(hero))
                if self.relic_at.horizontal_distance(hero.at) > BEARER_AWAY_M =>
            {
                self.move_relic(hero.at, orders);
            }
            (Stands::WithBearer, None) if self.recall != Recall::Runs => {
                self.stands = Stands::Away;
                // a bearer that left the arena still has it
                orders.push(Order::EndSpears);
                self.at(now_ms + BACKUP_MS, Cue::Backup);
                self.at(now_ms + ORPHAN_GOES_MS, Cue::Destroy);
                self.at(now_ms + ORPHAN_NEXT_MS, Cue::RelicComes);
                self.at(now_ms, Cue::FailNoVoice);
                if self.recall == Recall::Asked {
                    self.recall = Recall::None;
                    self.at(now_ms + LATER_MS, Cue::Recall);
                }
            }
            _ => {}
        }
    }

    fn move_relic(&mut self, to: Position, orders: &mut Vec<Order>) {
        let yaw = yaw_toward(self.relic_at, to);
        self.relic_at = to;
        orders.extend(self.relic.map(|relic| Order::Place(relic, to, Some(yaw))));
    }

    /// the slice of the relic runs `triggers`
    fn show(&self, triggers: &[&'static str], orders: &mut Vec<Order>) {
        if let Some(relic) = self.relic {
            orders.extend(triggers.iter().map(|name| Order::Trigger(relic, *name)));
        }
    }

    /// the relic on its way: a player takes it, he gets it, or it goes on
    fn walk(
        &mut self,
        sight: &Sight<'_>,
        thorpe: Position,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        if self.stands != Stands::Walks {
            return;
        }
        let now_ms = sight.now_ms;
        let away_m = |hero: &Hero| hero.at.horizontal_distance(self.relic_at);
        let catcher = sight
            .heroes
            .iter()
            .filter(|hero| hero.may_catch && away_m(hero) <= CATCH_M)
            .min_by(|a, b| away_m(a).total_cmp(&away_m(b)));
        let length_ms = if let Some(hero) = catcher {
            orders.push(Order::Give(hero.number, SPEAR));
            orders.push(call(self.thorpe, &["Attack_RelicRecall_Fail"], FREES));
            self.at(now_ms + CAUGHT_GOES_MS, Cue::RelicGoes);
            FAIL_MS
        } else if self.relic_at.horizontal_distance(thorpe) <= RECALLED_AT_M {
            self.successes += 1;
            orders.push(Order::Tag(self.thorpe, TAG_SECOND, self.successes == 2));
            orders.push(Order::Tag(self.thorpe, TAG_THIRD, self.successes > 2));
            orders.push(call(self.thorpe, &["Attack_RelicRecall_Successful"], FREES));
            self.at(now_ms, Cue::RelicGoes);
            SUCCESS_MS
        } else {
            // some tens of ms
            #[allow(clippy::cast_precision_loss)]
            let step_s = now_ms.saturating_sub(self.stepped_ms) as f32 / 1_000.0;
            let to = toward(self.relic_at, thorpe, RELIC_SPEED_MPS * step_s);
            self.move_relic(to, orders);
            return;
        };
        self.stands = Stands::Away;
        self.recall = Recall::None;
        self.at(now_ms + NEXT_RELIC_MS, Cue::RelicComes);
        let next_ms = now_ms + length_ms + between(NEXT_RECALL_MS, roll);
        self.at(next_ms, Cue::Recall);
    }

    fn play(
        &mut self,
        cue: Cue,
        sight: &Sight<'_>,
        roll: &mut impl FnMut(u32) -> u32,
        orders: &mut Vec<Order>,
    ) {
        let now_ms = sight.now_ms;
        match cue {
            Cue::Open => orders.push(Order::Open(self.thorpe)),
            Cue::IntroOver => {
                self.stage = Stage::Fight;
                orders.push(Order::Event(INTRO_COMPLETE));
                self.at(now_ms + between(FIRST_RECALL_MS, roll), Cue::Recall);
            }
            Cue::Recall => {
                let bearer = sight.heroes.iter().any(|hero| hero.bears);
                let here = match self.stands {
                    Stands::Home => !bearer,
                    Stands::WithBearer => true,
                    Stands::Away | Stands::Dropped | Stands::Walks => false,
                };
                if !here || now_ms < self.phase_until_ms {
                    self.at(now_ms + LATER_MS, Cue::Recall);
                    return;
                }
                self.recall = Recall::Asked;
                self.borne = self.stands == Stands::WithBearer;
                orders.push(call(
                    self.thorpe,
                    &times_of(self.borne).moves,
                    WAITS_AND_HOLDS,
                ));
            }
            Cue::AltarIdle if self.stands == Stands::Home => {
                self.idled = true;
                self.show(&["AltarIdle"], orders);
            }
            Cue::AltarShown if self.stands == Stands::Home => {
                self.show(&["ActivateVisibility", "AltarIdle"], orders);
            }
            Cue::AltarIdle | Cue::AltarShown => {}
            Cue::Drop => {
                self.stands = Stands::Dropped;
                let bearers = sight.heroes.iter().filter(|hero| hero.bears);
                orders.extend(bearers.map(|hero| Order::Give(hero.number, SPEAR_CLEAR)));
            }
            Cue::Shows => {
                let shown_by = times_of(self.borne).shown_by;
                self.show(&["ActivateVisibility", shown_by], orders);
            }
            Cue::Walks => {
                self.stands = Stands::Walks;
                self.show(&["ActivateVisibility", "ActivateSpearMovement"], orders);
                orders.extend(self.relic.map(|relic| call(relic, &["Move"], HOLDS)));
            }
            Cue::Backup => self.show(&["RelicCollectionBackup"], orders),
            Cue::Destroy => {
                self.show(&["DestroySelf"], orders);
                self.at(now_ms + DESTROYED_MS, Cue::RelicGoes);
            }
            Cue::RelicGoes => orders.extend(self.relic.take().map(Order::Dismiss)),
            Cue::RelicComes => {
                let borne = sight.heroes.iter().any(|hero| hero.bears);
                let asset = if borne {
                    BORNE_RELIC_ASSET
                } else {
                    RELIC_ASSET
                };
                orders.push(Order::Bring(asset, RELIC_HOME));
            }
            Cue::FailNoVoice if now_ms < self.phase_until_ms => {
                self.at(self.phase_until_ms, Cue::FailNoVoice);
            }
            Cue::FailNoVoice => orders.push(call(
                self.thorpe,
                &["Attack_RelicRecall_Fail_NoVoice"],
                WAITS_AND_FREES,
            )),
        }
    }
}

/// the fight for the relic in this sim
#[derive(Debug, Default)]
pub(super) struct RelicFights {
    fight: Option<RelicFight>,
    /// the events for the encounter since the last take: (mob, event)
    events: Vec<(u64, String)>,
}

impl RelicFights {
    pub(super) fn take_events(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.events)
    }
}

impl SimWorld {
    pub(super) fn tick_relic_fight(&mut self, now_ms: u64) {
        let mobs = self.raid_mobs();
        let known = self.relic_fights.fight.as_ref().map(|fight| fight.thorpe);
        if known.is_some_and(|thorpe| !mobs.contains(&thorpe)) {
            self.end_relic_fight();
        }
        let mut orders = Vec::new();
        if self.relic_fights.fight.is_none() {
            let Some(thorpe) = self.living_of_row(&mobs, THORPE) else {
                return;
            };
            let Some(at) = self.mobs.get(thorpe).map(|mob| mob.position) else {
                return;
            };
            let yaw = self.mobs.facing(thorpe).unwrap_or_default();
            tracing::info!(thorpe, "relic fight waits");
            let (fight, first) = RelicFight::new(thorpe, (at, yaw), now_ms);
            self.relic_fights.fight = Some(fight);
            orders = first;
        }
        let Some(mut fight) = self.relic_fights.fight.take() else {
            return;
        };
        let thorpe = fight.thorpe;
        let heroes = self.relic_heroes();
        let all_dead = self.all_dead_around(RELIC_HOME.0);
        let brought = self.mobs.brought_creatures();
        let of_asset = |assets: &[[u8; 16]]| {
            let mut own = brought.iter().filter(|other| other.owner == thorpe);
            own.find(|other| assets.contains(&other.asset))
                .map(|other| other.entity)
        };
        let thorpe_mob = self.mobs.get(thorpe);
        let lives = thorpe_mob.filter(|_| self.mobs.lives(thorpe));
        let sight = Sight {
            now_ms,
            heroes: &heroes,
            all_dead,
            thorpe: lives.map(|mob| mob.position),
            health_share: self.health_share(thorpe),
            waits: self.mobs.call_waits(thorpe),
            relic: of_asset(&[FIRST_RELIC_ASSET, RELIC_ASSET, BORNE_RELIC_ASSET]),
            manager: of_asset(&[MANAGER_ASSET]),
        };
        let before = (fight.stage, fight.lost_ms, fight.stands);
        let dice = &mut self.dice;
        orders.extend(fight.step(&sight, &mut |below| dice.below(below)));
        if (fight.stage, fight.lost_ms, fight.stands) != before {
            let lost = fight.lost_ms.is_some();
            tracing::info!(stage = ?fight.stage, lost, relic = ?fight.stands, "relic fight");
        }
        self.relic_fights.fight = Some(fight);
        for order in orders {
            self.relic_order(order, thorpe, now_ms);
        }
    }

    /// the players of the arena on their feet
    fn relic_heroes(&mut self) -> Vec<Hero> {
        let (spear, no_catch) = (lowercase_crc32(SPEAR), lowercase_crc32(NO_CATCH));
        let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
        query
            .iter(&self.world)
            .filter(|(_, _, vitals)| !vitals.health.is_dead())
            .map(|(player, body, _)| {
                let bears = player.status_effects.holds(spear);
                Hero {
                    number: player.number,
                    at: body.motion.position(),
                    bears,
                    may_catch: !bears && !player.status_effects.holds(no_catch),
                }
            })
            .filter(|hero| hero.at.distance(RELIC_HOME.0) <= ARENA_REACH_M)
            .collect()
    }

    fn relic_order(&mut self, order: Order, thorpe: u64, now_ms: u64) {
        match order {
            Order::Call {
                mob,
                moves,
                at,
                waits_and_frees,
            } => {
                if !self.mobs.call_moves(mob, moves, at, waits_and_frees) {
                    tracing::warn!(mob, ?moves, "a move of the relic fight is not there");
                }
            }
            Order::Immune { mob, shown } => self.mobs.set_invulnerable(
                mob,
                Some(Invulnerable {
                    display_immune: shown,
                }),
            ),
            Order::Open(mob) => self.mobs.set_invulnerable(mob, None),
            Order::Tag(mob, tag, on) => self.mobs.set_tag(mob, tag, on),
            Order::Trigger(mob, name) => self.mobs.run_slice_triggers(mob, name),
            Order::Bring(asset, place) => {
                self.mobs.bring_out(thorpe, asset, vec![place], now_ms);
            }
            Order::Place(mob, at, yaw) => {
                let z = self.mob_ground.floor_at(at.x, at.y, at.z).unwrap_or(at.z);
                if let Some(mob) = self.mobs.get_mut(mob) {
                    mob.position = Position { z, ..at };
                }
                if let Some((mind, yaw)) = self.mobs.tree_mut(mob).zip(yaw) {
                    mind.face(yaw);
                }
            }
            Order::Dismiss(mob) => {
                self.mobs.set_invulnerable(mob, None);
                self.mobs.dismiss(mob);
            }
            Order::Give(player, effect) => {
                let content = std::sync::Arc::clone(&self.content);
                let server_ms = self.server_ms;
                self.with_hero(player, |player| {
                    player.status_effects.add_by_id(
                        &content.status_effects,
                        effect,
                        PLAIN_POTENCY,
                        thorpe,
                        server_ms,
                    );
                });
            }
            Order::EndSpears => self.end_spears(),
            Order::Event(event) => {
                tracing::info!(event, "relic fight event");
                self.relic_fights.events.push((thorpe, event.to_owned()));
            }
        }
    }

    fn with_hero(&mut self, number: u64, change: impl FnOnce(&mut Player)) {
        let entity = self.player_by_number(number);
        if let Some(mut player) = entity.and_then(|entity| self.world.get_mut::<Player>(entity)) {
            change(&mut player);
        }
    }

    /// nobody bears the spear any more, one who left the arena with it neither
    fn end_spears(&mut self) {
        let spear = lowercase_crc32(SPEAR);
        let mut players = self.world.query::<&mut Player>();
        for mut player in players.iter_mut(&mut self.world) {
            if player.status_effects.holds(spear) {
                player.status_effects.remove(spear);
            }
        }
    }

    fn end_relic_fight(&mut self) {
        let Some(fight) = self.relic_fights.fight.take() else {
            return;
        };
        let thorpe = fight.thorpe;
        self.mobs.set_invulnerable(thorpe, None);
        self.mobs.call_moves(thorpe, &[], None, FREES);
        self.end_spears();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THORPE_MOB: u64 = 100;
    /// the numbers of what he brings start here
    const FIRST_BROUGHT: u64 = 200;
    const TICK_MS: u64 = 33;
    /// where he stood in all 4 fights as they began
    const THORPE_AT: Position = Position {
        x: 296.78,
        y: 563.74,
        z: 328.26,
    };

    /// the fight with a sim that does what it orders at the next tick
    struct Run {
        fight: RelicFight,
        now_ms: u64,
        heroes: Vec<Hero>,
        /// one more player is at death's door
        downed: bool,
        thorpe: Option<Position>,
        health_share: f64,
        /// (number, asset) of what is here
        brought: Vec<(u64, [u8; 16])>,
        next: u64,
        log: Vec<(u64, Order)>,
    }

    impl Run {
        fn new() -> Self {
            let (fight, first) = RelicFight::new(THORPE_MOB, (THORPE_AT, 0.0), 0);
            let mut run = Self {
                fight,
                now_ms: 0,
                heroes: Vec::new(),
                downed: false,
                thorpe: Some(THORPE_AT),
                health_share: 1.0,
                brought: Vec::new(),
                next: FIRST_BROUGHT,
                log: Vec::new(),
            };
            run.take(first);
            run
        }

        fn take(&mut self, orders: Vec<Order>) {
            for order in orders {
                match order {
                    Order::Bring(asset, _) => {
                        self.brought.push((self.next, asset));
                        self.next += 1;
                    }
                    Order::Dismiss(mob) => self.brought.retain(|(number, _)| *number != mob),
                    Order::Give(number, effect) => {
                        for hero in self.heroes.iter_mut().filter(|hero| hero.number == number) {
                            hero.bears = effect == SPEAR;
                            hero.may_catch = effect != SPEAR;
                        }
                    }
                    _ => {}
                }
                self.log.push((self.now_ms, order));
            }
        }

        fn number_of(&self, assets: &[[u8; 16]]) -> Option<u64> {
            let mut here = self.brought.iter();
            here.find(|(_, asset)| assets.contains(asset))
                .map(|(number, _)| *number)
        }

        fn tick(&mut self) {
            self.now_ms += TICK_MS;
            let heroes = self.heroes.clone();
            let sight = Sight {
                now_ms: self.now_ms,
                heroes: &heroes,
                all_dead: heroes.is_empty() && !self.downed,
                thorpe: self.thorpe,
                health_share: self.health_share,
                waits: false,
                relic: self.number_of(&[FIRST_RELIC_ASSET, RELIC_ASSET, BORNE_RELIC_ASSET]),
                manager: self.number_of(&[MANAGER_ASSET]),
            };
            let orders = self.fight.step(&sight, &mut |_| 0);
            self.take(orders);
        }

        fn wait(&mut self, ms: u64) {
            let until_ms = self.now_ms + ms;
            while self.now_ms < until_ms {
                self.tick();
            }
        }

        /// ticks until `done` finds an order from now on, and its time
        fn until(&mut self, what: &str, done: impl Fn(&Order) -> bool) -> u64 {
            const MOST_MS: u64 = 60_000;
            let from = self.log.len();
            let end_ms = self.now_ms + MOST_MS;
            while self.now_ms < end_ms {
                self.tick();
                if let Some((at_ms, _)) = self.log[from..].iter().find(|(_, order)| done(order)) {
                    return *at_ms;
                }
            }
            panic!("never: {what}");
        }

        fn until_move(&mut self, name: &str) -> u64 {
            self.until(name, |order| plays(order, name))
        }

        fn until_trigger(&mut self, name: &str) -> u64 {
            self.until(
                name,
                |order| matches!(order, Order::Trigger(_, own) if *own == name),
            )
        }

        /// the orders since `from_ms`
        fn since(&self, from_ms: u64) -> impl Iterator<Item = &Order> {
            let late = self.log.iter().filter(move |(at_ms, _)| *at_ms >= from_ms);
            late.map(|(_, order)| order)
        }
    }

    fn plays(order: &Order, name: &str) -> bool {
        matches!(order, Order::Call { moves, .. } if moves.first() == Some(&name))
    }

    fn hero(number: u64, at: Position) -> Hero {
        Hero {
            number,
            at,
            bears: false,
            may_catch: true,
        }
    }

    /// `metres` from him, away from the way of the relic
    fn beside(metres: f32) -> Position {
        Position {
            y: THORPE_AT.y - metres,
            ..THORPE_AT
        }
    }

    /// a time of the script against retail's; both ends of it fall on a tick
    #[track_caller]
    fn within(time_ms: u64, (least_ms, most_ms): (u64, u64)) {
        assert!(
            (least_ms.saturating_sub(TICK_MS)..=most_ms + 2 * TICK_MS).contains(&time_ms),
            "{time_ms} ms, retail {least_ms} to {most_ms}"
        );
    }

    /// a fight whose intro is over, with hero 1 out of the way of the relic
    fn fight() -> Run {
        let mut run = Run::new();
        run.heroes = vec![hero(1, beside(20.0))];
        run.until("the event", |order| *order == Order::Event(INTRO_COMPLETE));
        run
    }

    /// a fight in which hero 1 bears the relic, which stands with them
    fn borne() -> Run {
        let mut run = fight();
        run.until_trigger("ActivateSpearMovement");
        run.heroes[0].at = RELIC_HOME.0;
        run.until("the spear", |order| *order == Order::Give(1, SPEAR));
        run.heroes[0].at = beside(20.0);
        run.until_trigger("DeactivateSpear");
        run
    }

    #[test]
    fn he_brings_relic_and_manager_and_waits_for_a_player_at_33_m() {
        let mut run = Run::new();
        run.heroes = vec![hero(1, beside(34.0))];
        run.wait(20_000);
        let assets: Vec<_> = run.brought.iter().map(|(_, asset)| *asset).collect();
        assert_eq!(assets, [MANAGER_ASSET, FIRST_RELIC_ASSET]);
        assert!(!run.log.iter().any(|(_, order)| plays(order, "Intro")));

        run.heroes[0].at = beside(32.9);
        let intro_ms = run.until_move("Intro");
        let open_ms = run.until("open", |order| *order == Order::Open(THORPE_MOB));
        // his first loss of health came 10.3 to 10.6 s after the start
        assert!(open_ms - intro_ms < 10_300);
        let over_ms = run.until("over", |order| *order == Order::Event(INTRO_COMPLETE));
        // his next move came 10.9 to 11.1 s after it
        within(over_ms - intro_ms, (10_900, 11_100));
        let recall_ms = run.until_move("Attack_RelicRecallNoBearer");
        within(recall_ms - over_ms, (8_700, 9_800));
    }

    #[test]
    fn a_relic_that_nobody_takes_reaches_him_and_the_third_is_the_worst() {
        let mut run = fight();
        let tags = |run: &Run, from_ms| {
            run.since(from_ms)
                .filter_map(|order| match order {
                    Order::Tag(_, tag, true) => Some(*tag),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for expected in [&[][..], &[TAG_SECOND], &[TAG_THIRD]] {
            let from_ms = run.now_ms;
            let recall_ms = run.until_move("Attack_RelicRecallNoBearer");
            let shown_ms = run.until_trigger("ActivateSpearFromAltar");
            // 1.425 s to the order and 0.76 to 0.87 s to its look
            within(shown_ms - recall_ms, (2_185, 2_295));
            let walks_ms = run.until_trigger("ActivateSpearMovement");
            within(walks_ms - shown_ms, (100, 160));
            let got_ms = run.until_move("Attack_RelicRecall_Successful");
            let way_m = RELIC_HOME.0.horizontal_distance(THORPE_AT) - RECALLED_AT_M;
            // the way at 4.5 m/s
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let way_ms = (way_m / 4.5 * 1_000.0) as u64;
            within(got_ms - walks_ms, (way_ms, way_ms + TICK_MS));
            assert_eq!(tags(&run, from_ms), expected);
            let next_ms = run.until("the next relic", |order| {
                *order == Order::Bring(RELIC_ASSET, RELIC_HOME)
            });
            within(next_ms - got_ms, (5_150, 5_250));
        }
    }

    #[test]
    fn a_player_on_its_way_takes_it_and_the_next_one_goes_with_them() {
        let mut run = fight();
        run.until_trigger("ActivateSpearMovement");
        run.heroes[0].at = RELIC_HOME.0;
        run.heroes[0].may_catch = false;
        run.tick();
        assert!(!run.heroes[0].bears, "the manager hit them");
        run.heroes[0].may_catch = true;
        let caught_ms = run.until("the spear", |order| *order == Order::Give(1, SPEAR));
        assert!(
            run.since(caught_ms)
                .any(|order| plays(order, "Attack_RelicRecall_Fail"))
        );
        let gone_ms = run.until("the end", |order| matches!(order, Order::Dismiss(_)));
        within(gone_ms - caught_ms, (100, 110));
        run.heroes[0].at = beside(20.0);
        let next_ms = run.until("the next relic", |order| {
            *order == Order::Bring(BORNE_RELIC_ASSET, RELIC_HOME)
        });
        within(next_ms - caught_ms, (5_150, 5_250));
        let hidden_ms = run.until_trigger("DeactivateVisibility");
        within(hidden_ms - next_ms, (300, 1_200));
        assert_eq!(run.fight.relic_at, run.heroes[0].at);
        run.heroes[0].at = beside(10.0);
        run.tick();
        assert_eq!(run.fight.relic_at, run.heroes[0].at, "it goes with them");
        let recall = run.fight.cues.iter().find(|(_, cue)| *cue == Cue::Recall);
        let (recall_ms, _) = recall.expect("the next recall");
        within(recall_ms - caught_ms - FAIL_MS, NEXT_RECALL_MS);
    }

    #[test]
    fn a_recall_takes_the_spear_from_its_bearer() {
        let mut run = borne();
        let relic_at = run.heroes[0].at;
        let recall_ms = run.until_move("Attack_RelicRecall");
        let bump = run.until("the bump", |order| {
            matches!(order, Order::Call { moves, at: Some(1), .. }
                if moves[0] == "Player_RelicRecall_BumpWarning")
        });
        within(bump - recall_ms, (0, 20));
        let lost_ms = run.until("the loss", |order| *order == Order::Give(1, SPEAR_CLEAR));
        within(lost_ms - recall_ms, (2_100, 2_100));
        let shown_ms = run.until_trigger("ActivateSpearNotAltar");
        within(shown_ms - lost_ms, (900, 1_020));
        let walks_ms = run.until_trigger("ActivateSpearMovement");
        within(walks_ms - shown_ms, (60, 80));
        assert_eq!(
            run.fight.relic_at, relic_at,
            "it goes from where they stood"
        );
    }

    #[test]
    fn a_bearer_that_dies_ends_the_relic_and_the_next_one_stands_at_its_place() {
        let mut run = borne();
        run.heroes = vec![hero(2, beside(15.0))];
        let died_ms = run.until_move("Attack_RelicRecall_Fail_NoVoice");
        let backup_ms = run.until_trigger("RelicCollectionBackup");
        within(backup_ms - died_ms, (640, 670));
        let gone_ms = run.until("the end", |order| matches!(order, Order::Dismiss(_)));
        within(gone_ms - died_ms, (900, 1_000));
        let next_ms = run.until("the next relic", |order| {
            *order == Order::Bring(RELIC_ASSET, RELIC_HOME)
        });
        within(next_ms - gone_ms, (430, 500));
        run.until_move("Attack_RelicRecallNoBearer");
    }

    #[test]
    fn a_change_of_phase_stops_a_recall() {
        let mut run = borne();
        run.until_move("Attack_RelicRecall");
        run.wait(1_000);
        run.health_share = 0.69;
        let from_ms = run.until(
            "he is free",
            |order| matches!(order, Order::Call { mob: THORPE_MOB, moves, .. } if moves.is_empty()),
        );
        assert!(
            run.since(from_ms)
                .any(|order| matches!(order, Order::Trigger(_, "SpearBearerCleanse")))
        );
        assert!(!run.heroes[0].bears);
        let gone_ms = run.until("the end", |order| matches!(order, Order::Dismiss(_)));
        within(gone_ms - from_ms, (160, 200));
        let next_ms = run.until("the next relic", |order| {
            *order == Order::Bring(RELIC_ASSET, RELIC_HOME)
        });
        within(next_ms - gone_ms, (230, 500));
        let fail_ms = run.until_move("Attack_RelicRecall_Fail_NoVoice");
        // his own move is 6.07 s long
        assert!(fail_ms - from_ms >= 6_067);
        run.wait(20_000);
        let recalled = run.since(from_ms).any(|order| {
            plays(order, "Attack_RelicRecall") || plays(order, "Attack_RelicRecallNoBearer")
        });
        assert!(!recalled, "the next recall comes at its time");
    }

    #[test]
    fn he_wins_when_all_players_are_dead_and_goes_on_for_who_comes_back() {
        const AWAY_MS: u64 = 60_000;
        let mut run = fight();
        run.until_trigger("ActivateSpearMovement");
        run.heroes.clear();
        let won_ms = run.until_move("Victory");
        run.wait(AWAY_MS);
        let played = run.since(won_ms + TICK_MS);
        let others = played.filter(|order| !matches!(order, Order::Place(..)));
        assert_eq!(others.count(), 0, "all stands still");
        run.heroes = vec![hero(1, beside(20.0))];
        run.until("he is free", |order| *order == call(THORPE_MOB, &[], FREES));
        run.until("the next relic", |order| {
            *order == Order::Bring(RELIC_ASSET, RELIC_HOME)
        });
        run.until_move("Attack_RelicRecallNoBearer");
    }

    #[test]
    fn a_raid_that_dies_in_the_intro_gets_it_again() {
        let mut run = Run::new();
        run.heroes = vec![hero(1, beside(20.0))];
        run.until_move("Intro");
        run.heroes.clear();
        run.until_move("Victory");
        run.wait(INTRO_MS);
        assert!(
            !run.log
                .iter()
                .any(|(_, order)| *order == Order::Open(THORPE_MOB))
        );
        run.heroes = vec![hero(1, beside(20.0))];
        run.until_move("Intro");
        run.until("the event", |order| *order == Order::Event(INTRO_COMPLETE));
    }

    /// the spear goes with a bearer who falls (`RemoveOnDeathsDoor`), the fight does not
    #[test]
    fn a_player_at_deaths_door_loses_the_relic_and_not_the_fight() {
        let mut run = borne();
        run.heroes.clear();
        run.downed = true;
        run.until("the next relic", |order| {
            matches!(order, Order::Bring(RELIC_ASSET, _))
        });
        assert!(!run.log.iter().any(|(_, order)| plays(order, "Victory")));
        run.downed = false;
        run.until_move("Victory");
    }

    /// the real script of the raid, the world's own tick and its own look at the players
    #[test]
    fn the_raid_loses_thorpe_with_its_last_death_not_with_its_last_fall() {
        use crate::world::palatine_fight::tests::{
            down_raider, kill_raider, put_raider, raid_with, tick_until,
        };
        use crate::world::tests::NOW;
        const WHILE_MS: u64 = 5_000;
        let mut world = raid_with("EncounterCh03Boss03");
        let fight = |world: &SimWorld| {
            let fight = world.relic_fights.fight.as_ref();
            fight.map(|fight| (fight.stage, fight.lost_ms.is_some()))
        };
        let mut now_ms = tick_until(&mut world, NOW, "the fight", |world| fight(world).is_some());
        assert_eq!(fight(&world), Some((Stage::Waiting, false)));
        put_raider(&mut world, RELIC_HOME.0, now_ms);
        now_ms = tick_until(&mut world, now_ms, "the fight itself", |world| {
            fight(world) == Some((Stage::Fight, false))
        });
        down_raider(&mut world, now_ms);
        let later_ms = now_ms + WHILE_MS;
        now_ms = tick_until(&mut world, now_ms, "a while", |world| {
            world.last_now_ms >= later_ms
        });
        assert_eq!(fight(&world), Some((Stage::Fight, false)), "only down");
        kill_raider(&mut world, now_ms);
        now_ms = tick_until(&mut world, now_ms, "the loss", |world| {
            fight(world) == Some((Stage::Fight, true))
        });
        put_raider(&mut world, RELIC_HOME.0, now_ms);
        tick_until(&mut world, now_ms, "the way on", |world| {
            fight(world) == Some((Stage::Fight, false))
        });
    }

    #[test]
    fn all_goes_with_him() {
        let mut run = borne();
        run.thorpe = None;
        run.tick();
        assert!(run.brought.is_empty());
        assert!(
            run.since(run.now_ms)
                .any(|order| *order == Order::EndSpears)
        );
        let orders = run.log.len();
        run.wait(10_000);
        assert_eq!(run.log.len(), orders, "nothing comes after his death");
    }
}
