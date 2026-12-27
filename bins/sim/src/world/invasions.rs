// SPDX-License-Identifier: AGPL-3.0-or-later
//! Territory invasions. The forts are [`nw_content::war_forts`]; the encounter, the waves, the
//! claim and the objectives of the mobs are [`nw_content::invasion_forts`].
//!
//! An invasion is a war of no attacking company ([`nw_db::TerritoryWar::is_invasion`]): the
//! war code runs its war data, sign-up, roster, raid, instance, respawn and leave
//! ([`super::wars`], [`super::war_fight`]); this module adds what only an invasion has.
//!
//! **Schedule and sign-up** (Observed, war data 1739 and claims 3086 of `invasion`,
//! `Reekwater_Invasion`, `Playthrough_Part_21`, `sign_up_for_invasion`): the war data shows an
//! invasion as kind 2 with a zero attacker company and faction and an empty attacker side
//! (number 0, no group, no raid, key [`NO_SIDE_KEY`]); every sign-up is side 2. The claims show
//! each territory's darkness level and the end of its darkness cycle in nanoseconds since
//! 2000-01-01 ([`DARKNESS_EPOCH_MS`]: the value 847148465503933431 is Unix 1793833265, within
//! the day of `Playthrough_Part_21`), and the tiers of 19 upgrades with their sum as the claim's
//! level ([`UPGRADE_IDS`]). The director steps the darkness and schedules the invasions
//! (`world-director` `invasions`); a game master schedules one at once (`!invasion`).
//!
//! **Invite and move** (Observed, `Playthrough_Part_21`): the pre-raid status 715 with status
//! [`PRE_RAID_INVITED`] and the war id came with the raid invite (1483.633 s), the accept 3495
//! at 1485.049 s, the loading screen 3951 at once; the own groups state then names the
//! defender side's raid with raid type 2 and no opposing raid (`invasion` 62.077 s).
//!
//! **Waves**: the fort's encounter (an entity of the fort slice, owned by the defender) holds the
//! manager and nine stages; at the start the manager, the defense stage `Setup` and the first
//! wave run. A wave is due when the lengths of the waves before it have passed
//! ([`nw_content::invasion_forts::InvasionWave::length_s`]), but it starts only once the mobs of the wave before it are dead
//! (Observed: a wave due at +510 s started at +535.8 s, as the last mob before it died); a wave's
//! stage completes when the next one starts. Each row of a wave's timeline brings one wave group
//! (an alias picks one by weight), whose mobs come in the group's area a moment later, each at
//! the level of its own vitals row.
//!
//! The ground of a group is lava (`DamageArea`: `Env_Lava_DoT`) from when it comes until its
//! slice's event turns it off after 5 s. **Observed** (retail, two invasions): a player at the
//! place of an `invasion_ai_elitewave_raider_sniper` held the effect from 0.04 to 5.07 s after that
//! slice came; another one from 0.17 s on; one who stood 5.7 m from the middle of another from
//! 8.9 s on held nothing.
//!
//! **Objectives** ([`assign_goals`]): each siege slice says what it is to the mobs and how many
//! may attack and guard it (`InvasionObjectiveComponent`), each spawner says the lanes it is in,
//! and each mob slice lists the kinds it goes for (`Objective_priorities`). Inferred from these
//! three: a mob takes the first kind of its list that has a standing objective in its lane with
//! a free place, the nearest one of that kind, an attacker's place before a guard's; it keeps
//! the place while the objective stands. Its tree walks to the place and strikes
//! ([`crate::mob_ai::TreeMind::set_attack_objective`]). No client file holds a path of a lane.
//!
//! **Defense**: the claim stands with the fort's structures ([`super::siege_structures`]) and
//! may be hurt from the start. The invasion is lost when it breaks: `Setup` fails with it
//! (`m_failureCondition`, `m_trackedSlice`). An invasion whose time runs out is won
//! ([`super::wars`]: the defender wins at the end; Observed: the won invasion ended at its
//! start + 1,500 s).
//!
//! **Corruption areas** (Observed in the data, findings `2026-11-13-catacomb-erosion.md`
//! section C13): the fort slice `siege_fort_dunwood_3407430195` has nine encounter stage
//! entities, `Setup` and `Stage_1` to `Stage_8`; `Setup` spawns the claim, the claim zone clear,
//! two fallback objectives and four `Invasion_CorruptionArea` slices (`ApplyCurseL4`, remove on
//! exit), the others spawn the wave mobs. Observed (remote effect maps): other players of the
//! three captured invasions held `ApplyCurseL4` (`invasion` 97, `Reekwater_Invasion` 151,
//! `Playthrough_Part_21` 300 applications), in `invasion` from 22.9 s after the start (112.991 s)
//! to 1.0 s after the end (1591.050 s). **Inferred**: `Setup` is the defense stage (the one stage
//! beside the eight waves, as the encounter entity holds), so its corruption areas within the
//! fort's frame open at the start and close at the end ([`DEFENSE_STAGE`]).
//!
//! **Points and rewards**: every player in the instance gets the points of a wave as it starts,
//! and each player a kill credits gets the points of the mob (`InvasionContribution`). At the
//! end the fort slice gives each player the event of the points it has
//! ([`InvasionFort::reward`]).
//!
//! **End** (Observed): at the end the pre-raid status 715 with [`PRE_RAID_ENDED`] and the 245
//! ([`super::war_fight`]); every player of the instance gets its reward event and
//! [`BATTLE_TOKEN_EVENT`] (both after the won invasion of `invasion` and the lost ones of
//! `Reekwater_Invasion` and `Playthrough_Part_21`); at a win every stage and the manager go
//! back to 1 at once, at a loss the manager, the defense stage and the running wave go to 4 and
//! everything to 1 [`CLEANUP_AFTER_LOSS_MS`] later (`Reekwater_Invasion` 956.522 s and
//! 966.588 s). A lost invasion lowers upgrades of its territory by one tier (Observed: six of the
//! 17 raised upgrades of territory 2, four of the 12 of territory 5); Inferred: each raised
//! upgrade with a chance of one in [`LOWER_CHANCE_IN`]. The mobs left go at the cleanup
//! (Inferred).

use std::collections::{BTreeMap, HashMap};
use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::Duration;

use bevy_ecs::entity::Entity;
// The pre-raid status at the invite (a place on the roster) and at the end (module doc).
use nw_bus::ConnectionRef;
use nw_content::invasion_forts::{
    Egg, GroupMob, InvasionFort, InvasionForts, ObjectiveKind, ObjectiveRule, WaveGroup,
};
use nw_content::war_forts::UNNAMED;
use nw_db::{
    DbError, InvasionScheduled, PgPool, TerritoryDarkness, TerritoryUpgrade, TerritoryWar,
    UPGRADE_TIER_MAX, lose_invasion, schedule_invasion, set_darkness, set_territory_upgrade,
    territory_darkness, territory_upgrades,
};
use nw_messages::entity_ids::phased_gde_ref;
use nw_messages::social::GroupPush;
use nw_messages::social::groups::{
    PRE_RAID_SELECTED as PRE_RAID_INVITED, PRE_RAID_WAR_ENDED as PRE_RAID_ENDED,
};
use nw_messages::war_states::{NO_SIDE_KEY, WarSide};
use nw_messages::{BundleMember, ClaimProgression, MemberState, ProgressionTier};
use nw_sim_core::Position;
use nw_sim_core::combat::{Dice, weighted};
use nw_world::records::VitalsSpawn;
use uuid::Uuid;

use super::crafting::Station;
use super::encounter_roots::recorded;
use super::gates::merge_members;
use super::instances::InstanceRun;
use super::mob_shot::whole_ms;
use super::town_projects::ProjectSlots;
use super::war_fight::{WarFight, point_ownership, side_numbers};
use super::wars::WarAnswer;
use super::{Player, SimWorld};
use crate::login::OPEN_WORLD_PHASE_ID;
use crate::mob_ai::{ObjectivePlace, SpawnAi};
use nw_messages::encounter_state::{
    History, MANAGER_CLASS, STAGE_CLASS, STATUS_FAILED, STATUS_IN_PROGRESS, STATUS_NOT_STARTED,
    STATUS_SUCCEEDED, manager_body,
};
use nw_protocol::gm_text::DONE;

/// The fort slice stage that runs from the invasion's start to its end (module text).
const DEFENSE_STAGE: &str = "Setup";

/// The `!invasion` usage line.
pub(super) const INVASION_USAGE: &str = "!invasion <territory id> <minutes to start> | <territory id> lose | <territory id> darkness <0-3> | <territory id> upgrade <upgrade id> <0-3>";

/// The words of the `!invasion` changes.
const LOSE: &str = "lose";
const DARKNESS: &str = "darkness";
const UPGRADE: &str = "upgrade";

/// The game master answers.
const NO_OWNER: &str = "That territory has no owner.";
const AT_WAR: &str = "That territory has a war or an invasion already.";
const NO_INVASION: &str = "That territory has no invasion without a result.";
const NOT_STORED: &str = "The database did not take the change.";
const NO_INVASION_FORT: &str = "That territory has no fort to invade.";

/// Milliseconds per minute.
const MS_PER_MINUTE: u64 = 60_000;
/// Nanoseconds per millisecond.
const NS_PER_MS: u64 = 1_000_000;

/// Unix ms of 2000-01-01, the epoch of the claims' darkness cycle end times (module doc).
pub(super) const DARKNESS_EPOCH_MS: u64 = 946_684_800_000;

/// The upgrade ids of a claim's progression, in retail order (Observed in every retail claim of
/// the invasion ledgers: 11 to 17, 8, 7, 0, 5, 4, 6, 9, 1, 3, 2, 20, 21).
pub(super) const UPGRADE_IDS: [u8; 19] = [
    11, 12, 13, 14, 15, 16, 17, 8, 7, 0, 5, 4, 6, 9, 1, 3, 2, 20, 21,
];

/// The game event every player of the instance gets at the end with its reward event
/// (Observed: `War_Battle_Token_Gen` after three invasions).
pub(super) const BATTLE_TOKEN_EVENT: &str = "War_Battle_Token_Gen";

/// How long after a loss the encounter is cleaned up (Observed: `Reekwater_Invasion` 956.522 s
/// to 966.588 s).
pub(super) const CLEANUP_AFTER_LOSS_MS: u64 = 10_000;

/// How often the waves, the objectives and the claim are checked (Inferred: as the war's capture
/// tick).
const INVASION_TICK_MS: u64 = 1_000;

/// Milliseconds per second.
const MS_PER_SECOND: u32 = 1_000;

/// A raised upgrade is lowered at a loss with a chance of one in this (Inferred, module doc).
pub(super) const LOWER_CHANCE_IN: u32 = 3;

/// The empty attacker side of an invasion in the war data (Observed, module doc).
pub(super) fn empty_side() -> WarSide {
    WarSide {
        number: 0,
        groups: Vec::new(),
        raid: [0; nw_messages::RAW_ID_LEN],
        key: NO_SIDE_KEY,
    }
}

/// The darkness, the upgrade tiers and the town projects of the territories, as read with the
/// wars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Dominion {
    darkness: BTreeMap<u16, TerritoryDarkness>,
    upgrades: BTreeMap<(u16, u8), u8>,
    projects: ProjectSlots,
}

impl Dominion {
    /// Reads them from the world database at Unix ms `now_ms` (the town projects due end
    /// first); `None` (logged) when a read fails.
    pub(crate) async fn read(world: &PgPool, now_ms: u64) -> Option<Self> {
        let read = async {
            Ok::<_, DbError>((
                territory_darkness(world).await?,
                territory_upgrades(world).await?,
                ProjectSlots::read(world, now_ms).await?,
            ))
        };
        match read.await {
            Ok((darkness, upgrades, projects)) => Some(Self {
                projects,
                ..Self::of(darkness, upgrades)
            }),
            Err(error) => {
                tracing::warn!(%error, "territory darkness, upgrades and projects not read");
                None
            }
        }
    }

    pub(super) fn of(darkness: Vec<TerritoryDarkness>, upgrades: Vec<TerritoryUpgrade>) -> Self {
        Self {
            darkness: darkness
                .into_iter()
                .map(|row| (row.territory, row))
                .collect(),
            upgrades: upgrades
                .into_iter()
                .map(|row| ((row.territory, row.upgrade), row.tier))
                .collect(),
            projects: ProjectSlots::default(),
        }
    }

    /// The town projects ([`super::town_projects`]).
    pub(super) const fn projects(&self) -> &ProjectSlots {
        &self.projects
    }

    /// The claims' darkness threshold of `territory`.
    pub(super) fn level(&self, territory: u16) -> u32 {
        self.darkness
            .get(&territory)
            .map_or(0, |darkness| u32::from(darkness.level))
    }

    /// The claims' darkness cycle end of `territory`, ns since 2000-01-01; 0 without darkness.
    pub(super) fn cycle_end_ns(&self, territory: u16) -> u64 {
        self.darkness.get(&territory).map_or(0, |darkness| {
            darkness
                .cycle_end_ms
                .saturating_sub(DARKNESS_EPOCH_MS)
                .saturating_mul(NS_PER_MS)
        })
    }

    /// The tier of `upgrade` of `territory`.
    pub(super) fn tier(&self, territory: u16, upgrade: u8) -> u8 {
        self.upgrades
            .get(&(territory, upgrade))
            .copied()
            .unwrap_or(0)
    }

    /// The claims' progression of `territory`: every upgrade's tier and their sum as the level
    /// (module doc), and one town project entry per progression type
    /// ([`ProjectSlots::entries`]).
    pub(super) fn progression(&self, territory: u16) -> ClaimProgression {
        let tiers: Vec<ProgressionTier> = UPGRADE_IDS
            .iter()
            .map(|upgrade| ProgressionTier {
                id: u32::from(*upgrade),
                tier: self.tier(territory, *upgrade),
            })
            .collect();
        let level = tiers
            .iter()
            .map(|tier| tier.tier)
            .fold(0_u8, u8::saturating_add);
        ClaimProgression {
            tiers,
            entries: self.projects.entries(territory),
            level,
        }
    }

    /// The upgrades of `territory` a loss lowers: each raised one where `lowered` says so.
    pub(super) fn lowered(&self, territory: u16, mut lowered: impl FnMut() -> bool) -> Vec<u8> {
        UPGRADE_IDS
            .iter()
            .copied()
            .filter(|upgrade| self.tier(territory, *upgrade) > 0)
            .filter(|_| lowered())
            .collect()
    }
}

/// What `!invasion` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InvasionCommand {
    /// An invasion of the territory's owner starts in `minutes`.
    Schedule { minutes: u64 },
    /// The territory's invasion is lost now.
    Lose,
    /// The territory's darkness gets `level`, with its cycle end due now (the director steps
    /// it at its next read).
    Darkness { level: u8 },
    /// An upgrade of the territory gets `tier`.
    Upgrade { upgrade: u8, tier: u8 },
}

impl InvasionCommand {
    /// The change the words after the territory id name.
    pub(super) fn read(words: &[&str]) -> Option<Self> {
        let number = |word: &str| word.parse::<u64>().ok();
        let small = |word: &str| word.parse::<u8>().ok();
        match words {
            [word] if word.eq_ignore_ascii_case(LOSE) => Some(Self::Lose),
            [word, level] if word.eq_ignore_ascii_case(DARKNESS) => {
                let level = small(level)?;
                (level <= nw_db::DARKNESS_INVASION_LEVEL).then_some(Self::Darkness { level })
            }
            [word, upgrade, tier] if word.eq_ignore_ascii_case(UPGRADE) => {
                let (upgrade, tier) = (small(upgrade)?, small(tier)?);
                (UPGRADE_IDS.contains(&upgrade) && tier <= UPGRADE_TIER_MAX)
                    .then_some(Self::Upgrade { upgrade, tier })
            }
            [minutes] => Some(Self::Schedule {
                minutes: number(minutes)?,
            }),
            _ => None,
        }
    }
}

/// An invasion change to make in the world database, with whom to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InvasionJob {
    /// A game master schedules an invasion.
    Schedule {
        territory: u16,
        starts_ms: u64,
        answer_to: ConnectionRef,
    },
    /// An invasion is lost, its territory's `lowered` upgrades lose a tier.
    Lose {
        war: Uuid,
        at_ms: u64,
        lowered: Vec<u8>,
    },
    /// A game master sets a territory's darkness.
    Darkness {
        darkness: TerritoryDarkness,
        answer_to: ConnectionRef,
    },
    /// A game master sets an upgrade's tier.
    Upgrade {
        upgrade: TerritoryUpgrade,
        answer_to: ConnectionRef,
    },
}

fn stored_line(stored: Result<(), DbError>) -> &'static str {
    match stored {
        Ok(()) => DONE,
        Err(error) => {
            tracing::error!(%error, "invasion change not stored");
            NOT_STORED
        }
    }
}

impl InvasionJob {
    /// Runs the job against the world database.
    pub(crate) async fn run(self, world: &PgPool) -> WarAnswer {
        match self {
            Self::Schedule {
                territory,
                starts_ms,
                answer_to,
            } => {
                let line = match schedule_invasion(world, territory, starts_ms).await {
                    Ok(InvasionScheduled::Scheduled) => DONE,
                    Ok(InvasionScheduled::NoOwner) => NO_OWNER,
                    Ok(InvasionScheduled::AtWar) => AT_WAR,
                    Err(error) => stored_line(Err(error)),
                };
                WarAnswer::Gm(answer_to, line)
            }
            Self::Lose {
                war,
                at_ms,
                lowered,
            } => {
                match lose_invasion(world, war, at_ms, &lowered).await {
                    Ok(true) => tracing::info!(%war, ?lowered, "invasion lost"),
                    Ok(false) => tracing::warn!(%war, "lost invasion had a result already"),
                    Err(error) => tracing::error!(%error, %war, "invasion loss not stored"),
                }
                WarAnswer::Quiet
            }
            Self::Darkness {
                darkness,
                answer_to,
            } => WarAnswer::Gm(answer_to, stored_line(set_darkness(world, &darkness).await)),
            Self::Upgrade { upgrade, answer_to } => WarAnswer::Gm(
                answer_to,
                stored_line(set_territory_upgrade(world, &upgrade).await),
            ),
        }
    }
}

/// When wave `index` of `fort` is due, Unix ms, for an invasion that started at `starts_ms`.
pub(super) fn wave_due_ms(fort: &InvasionFort, starts_ms: u64, index: usize) -> Option<u64> {
    let before_s: u32 = fort
        .waves
        .get(..index)?
        .iter()
        .map(|wave| wave.length_s)
        .sum();
    (index < fort.waves.len()).then(|| starts_ms.saturating_add(ms_of(before_s)))
}

fn ms_of(seconds: u32) -> u64 {
    u64::from(seconds) * u64::from(MS_PER_SECOND)
}

/// Whether a wave due at `due_ms` starts at Unix ms `now_ms` (module doc): the running wave
/// spawned all its mobs and they died.
pub(super) fn next_wave_starts(due_ms: Option<u64>, now_ms: u64, cleared: bool) -> bool {
    cleared && due_ms.is_some_and(|due| now_ms >= due)
}

/// `offset` metres in the frame of an entity at `place` facing `yaw`, as a level place.
fn placed_at(place: Position, yaw: f32, [x, y, z]: [f32; 3]) -> Position {
    let (sin, cos) = yaw.sin_cos();
    Position {
        x: place.x + x * cos - y * sin,
        y: place.y + x * sin + y * cos,
        z: place.z + z,
    }
}

/// A place within `radius_m` of `[x, y, z]`, every part of the circle as likely.
fn scattered([x, y, z]: [f32; 3], radius_m: f32, dice: &mut Dice) -> [f32; 3] {
    #[allow(clippy::cast_possible_truncation, reason = "a fraction from 0 to 1")]
    let mut fraction = || dice.fraction() as f32;
    let (sin, cos) = (fraction() * TAU).sin_cos();
    let out = radius_m * fraction().sqrt();
    [x + out * cos, y + out * sin, z]
}

/// What names an objective: the slot key of a structure, or the index of a fallback place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ObjectiveKey {
    Structure(u64),
    Fallback(usize),
}

/// An objective that stands.
#[derive(Debug, Clone, PartialEq)]
struct Objective<'a> {
    key: ObjectiveKey,
    rule: &'a ObjectiveRule,
    place: Position,
    yaw: f32,
    lanes: u8,
}

impl Objective<'_> {
    /// The place of its attacker `slot`; its own place when its slice names none.
    fn attack_place(&self, slot: usize) -> Position {
        self.rule
            .attack_offsets
            .iter()
            .cycle()
            .nth(slot)
            .map_or(self.place, |offset| {
                placed_at(self.place, self.yaw, *offset)
            })
    }

    /// A place for a guard.
    fn guard_place(&self, dice: &mut Dice) -> Position {
        let Some(area) = self.rule.guard_box else {
            return self.place;
        };
        #[allow(clippy::cast_possible_truncation, reason = "a fraction from 0 to 1")]
        let mut across = |half: f32| (dice.fraction() as f32).mul_add(2.0, -1.0) * half;
        let [x, y, _] = area.center;
        let [east, north] = area.half;
        let offset = [x + across(east), y + across(north), 0.0];
        placed_at(self.place, self.yaw, offset)
    }
}

/// What a wave mob goes for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Goal {
    objective: ObjectiveKey,
    /// Its attacker's slot; `None` for a guard.
    slot: Option<usize>,
    place: ObjectivePlace,
}

/// A mob that wants an objective.
#[derive(Debug, Clone, PartialEq)]
struct Seeker<'a> {
    at: Position,
    lanes: u8,
    priorities: &'a [ObjectiveKind],
    goal: Option<Goal>,
}

/// The goal of each of `seekers` with the standing `objectives` (module doc, **Objectives**).
fn assign_goals(
    seekers: &[Seeker<'_>],
    objectives: &[Objective<'_>],
    dice: &mut Dice,
) -> Vec<Option<Goal>> {
    let stands = |goal: &Goal| objectives.iter().any(|one| one.key == goal.objective);
    let mut goals: Vec<Option<Goal>> = seekers
        .iter()
        .map(|seeker| {
            seeker
                .goal
                .filter(|goal| goal.slot.is_some() && stands(goal))
        })
        .collect();
    let mut attackers: HashMap<ObjectiveKey, Vec<usize>> = HashMap::new();
    let mut guards: HashMap<ObjectiveKey, u32> = HashMap::new();
    for goal in goals.iter().flatten() {
        attackers
            .entry(goal.objective)
            .or_default()
            .extend(goal.slot);
    }
    for (seeker, goal) in seekers.iter().zip(&mut goals) {
        if goal.is_some() {
            continue;
        }
        let held = seeker.goal.filter(stands);
        *goal = seeker.priorities.iter().find_map(|kind| {
            let distance = |one: &&Objective<'_>| {
                let holds = held.is_some_and(|held| held.objective == one.key);
                (!holds, one.place.horizontal_distance(seeker.at))
            };
            let nearest = |open: &dyn Fn(&Objective<'_>) -> bool| {
                objectives
                    .iter()
                    .filter(|one| one.rule.kind == *kind && one.lanes & seeker.lanes != 0)
                    .filter(|one| open(one))
                    .min_by(|a, b| {
                        let ((a_far, a_m), (b_far, b_m)) = (distance(a), distance(b));
                        a_far.cmp(&b_far).then(a_m.total_cmp(&b_m))
                    })
            };
            let free_slot = |one: &Objective<'_>| {
                let taken = attackers.get(&one.key);
                (0..one.rule.attackers as usize)
                    .find(|slot| taken.is_none_or(|taken| !taken.contains(slot)))
            };
            if let Some(one) = nearest(&|one| free_slot(one).is_some()) {
                return Some(Goal {
                    objective: one.key,
                    slot: free_slot(one),
                    place: ObjectivePlace {
                        stand: one.attack_place(free_slot(one)?),
                        root: one.place,
                    },
                });
            }
            let one = nearest(&|one| {
                guards.get(&one.key).copied().unwrap_or_default() < one.rule.guards
            })?;
            held.filter(|held| held.objective == one.key).or_else(|| {
                Some(Goal {
                    objective: one.key,
                    slot: None,
                    place: ObjectivePlace {
                        stand: one.guard_place(dice),
                        root: one.place,
                    },
                })
            })
        });
        match goal {
            Some(Goal {
                objective,
                slot: Some(slot),
                ..
            }) => attackers.entry(*objective).or_default().push(*slot),
            Some(goal) => *guards.entry(goal.objective).or_default() += 1,
            None => {}
        }
    }
    goals
}

/// The objectives of `run` that stand in `fight`.
fn standing_objectives<'a>(
    run: &InvasionRun,
    fight: &WarFight,
    forts: &'a InvasionForts,
) -> Vec<Objective<'a>> {
    let structures = fight
        .turrets
        .iter()
        .map(|run| &run.body)
        .chain(fight.structures.iter().map(|run| &run.body))
        .filter(|body| body.stands() && !body.broken)
        .filter_map(|body| {
            Some(Objective {
                key: ObjectiveKey::Structure(body.number),
                rule: forts.objective(&body.structure.asset)?,
                place: body.place(),
                yaw: body.structure.yaw,
                lanes: body.structure.lanes,
            })
        });
    let fallbacks = run
        .fort
        .fallbacks
        .iter()
        .enumerate()
        .filter_map(|(index, fallback)| {
            let [x, y, z] = fallback.place;
            Some(Objective {
                key: ObjectiveKey::Fallback(index),
                rule: forts.objective(&fallback.asset)?,
                place: Position { x, y, z },
                yaw: fallback.yaw,
                lanes: fallback.lanes,
            })
        });
    structures.chain(fallbacks).collect()
}

/// A mob of a wave.
#[derive(Debug, Clone, PartialEq)]
struct WaveMob {
    entity: u64,
    wave: usize,
    lanes: u8,
    priorities: Vec<ObjectiveKind>,
    /// The points of its death.
    points: u32,
    /// What its shots leave.
    egg: Option<Egg>,
    goal: Option<Goal>,
}

/// An egg that hatches at `at_ms`, Unix ms.
#[derive(Debug, Clone, PartialEq)]
struct LaidEgg {
    at_ms: u64,
    place: Position,
    /// Of the machine that shot it.
    wave: usize,
    lanes: u8,
    choices: Vec<GroupMob>,
}

/// A wave group that came and whose mobs come at `at_ms`, Unix ms.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ComingGroup {
    at_ms: u64,
    group: usize,
    place: [f32; 3],
    lanes: u8,
}

/// How an invasion ended here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ended {
    won: bool,
    /// Unix ms of the encounter's cleanup, until it is done.
    cleanup_ms: Option<u64>,
}

/// The invasion an instance sim runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InvasionRun {
    war: Uuid,
    fort: InvasionFort,
    /// The slice of its claim.
    claim: [u8; nw_messages::RAW_ID_LEN],
    /// The slot key of the encounter entity, once it spawned.
    entity: Option<u64>,
    manager: u32,
    defense: History,
    waves: Vec<History>,
    started: bool,
    /// The running wave and when it started, Unix ms.
    wave: Option<(usize, u64)>,
    /// The next spawn of the running wave.
    next_spawn: usize,
    /// The groups of the running wave whose mobs are still to come.
    coming: Vec<ComingGroup>,
    /// The handles of the areas of the groups that came ([`SimWorld::open_slice_areas`]).
    grounds: Vec<u64>,
    mobs: Vec<WaveMob>,
    eggs: Vec<LaidEgg>,
    /// The contribution points of each character.
    points: HashMap<Uuid, u32>,
    ended: Option<Ended>,
    next_tick_ms: u64,
}

impl InvasionRun {
    /// The run of invasion `war` at `fort`.
    pub(super) fn new(war: Uuid, fort: InvasionFort) -> Self {
        let waves = vec![History::default(); fort.waves.len()];
        let claim = fort.claim_structure().map_or(UNNAMED, |claim| claim.asset);
        Self {
            war,
            fort,
            claim,
            entity: None,
            manager: STATUS_NOT_STARTED,
            defense: History::default(),
            waves,
            started: false,
            wave: None,
            next_spawn: 0,
            coming: Vec::new(),
            grounds: Vec::new(),
            mobs: Vec::new(),
            eggs: Vec::new(),
            points: HashMap::new(),
            ended: None,
            next_tick_ms: 0,
        }
    }

    /// The manager and stage members as they are now.
    fn state_members(&self) -> Vec<BundleMember> {
        let encounter = &self.fort.encounter;
        std::iter::once(recorded(
            encounter.manager_component,
            MANAGER_CLASS,
            manager_body(self.manager),
        ))
        .chain(std::iter::once(recorded(
            encounter.defense_component,
            STAGE_CLASS,
            self.defense.body(),
        )))
        .chain(
            self.fort
                .waves
                .iter()
                .zip(&self.waves)
                .map(|(wave, history)| recorded(wave.component, STAGE_CLASS, history.body())),
        )
        .collect()
    }

    /// The wave's mobs that live (`alive` says which do).
    fn living(&self, wave: usize, alive: impl Fn(u64) -> bool) -> usize {
        self.mobs
            .iter()
            .filter(|mob| mob.wave == wave && alive(mob.entity))
            .count()
    }

    /// The stages at the end: a win sets every stage and the manager back to waiting, a loss
    /// fails the manager, the defense stage and the running wave (module doc).
    fn end_stages(&mut self, won: bool) {
        if won {
            self.cleanup_stages();
            return;
        }
        self.manager = STATUS_FAILED;
        self.defense.set(STATUS_FAILED);
        if let Some((index, _)) = self.wave
            && let Some(history) = self.waves.get_mut(index)
        {
            history.set(STATUS_FAILED);
        }
    }

    /// Every stage and the manager go back to waiting.
    fn cleanup_stages(&mut self) {
        self.manager = STATUS_NOT_STARTED;
        self.defense.set(STATUS_NOT_STARTED);
        for history in &mut self.waves {
            history.set(STATUS_NOT_STARTED);
        }
    }
}

impl SimWorld {
    /// Where the siege data entity of the invasion fort of `territory` stands: at its claim.
    pub(super) fn invasion_place(&self, territory: u16) -> Option<[f32; 3]> {
        let fort = self.content.invasion_forts.fort(territory)?;
        Some(fort.claim.place)
    }

    /// Player `entity` got the raid invite of `war`: an invasion's comes with the pre-raid status
    /// [`PRE_RAID_INVITED`] (module doc).
    pub(super) fn invasion_invited(&mut self, entity: Entity, war: Uuid) {
        if !self.wars.war(war).is_some_and(TerritoryWar::is_invasion) {
            return;
        }
        let Some(number) = self.world.get::<Player>(entity).map(|player| player.number) else {
            return;
        };
        self.send_group_push(
            entity,
            number,
            GroupPush::PreRaidStatus {
                status: PRE_RAID_INVITED,
                raid: *war.as_bytes(),
            },
        );
    }

    /// Carries out the game master's `!invasion` `change` of `territory`; its answer lines (a
    /// job's answer comes when the database took it).
    pub(super) fn invasion_command(
        &mut self,
        territory: u16,
        change: InvasionCommand,
        answer_to: ConnectionRef,
    ) -> Vec<String> {
        let unix_ms = self.unix_ms();
        let job = match change {
            InvasionCommand::Schedule { minutes } => {
                if self.content.invasion_forts.fort(territory).is_none() {
                    return vec![NO_INVASION_FORT.to_owned()];
                }
                InvasionJob::Schedule {
                    territory,
                    starts_ms: unix_ms.saturating_add(minutes.saturating_mul(MS_PER_MINUTE)),
                    answer_to,
                }
            }
            InvasionCommand::Lose => {
                let Some(war) = self
                    .wars
                    .open_war(territory)
                    .filter(|war| war.is_invasion())
                    .map(|war| war.war)
                else {
                    return vec![NO_INVASION.to_owned()];
                };
                let lowered = self.invasion_lowered(territory);
                self.wars.lose_invasion(war, unix_ms, lowered);
                return vec![DONE.to_owned()];
            }
            InvasionCommand::Darkness { level } => InvasionJob::Darkness {
                darkness: TerritoryDarkness {
                    territory,
                    level,
                    cycle_end_ms: unix_ms,
                },
                answer_to,
            },
            InvasionCommand::Upgrade { upgrade, tier } => InvasionJob::Upgrade {
                upgrade: TerritoryUpgrade {
                    territory,
                    upgrade,
                    tier,
                },
                answer_to,
            },
        };
        self.wars.push_invasion_job(job);
        Vec::new()
    }

    /// The upgrades of `territory` its lost invasion lowers (module doc).
    fn invasion_lowered(&mut self, territory: u16) -> Vec<u8> {
        let dice = &mut self.dice;
        self.territories
            .dominion()
            .lowered(territory, || dice.below(LOWER_CHANCE_IN) == 0)
    }

    /// Runs the invasion of the war this instance sim runs (module doc).
    pub(super) fn tick_invasion(&mut self) {
        let Some((war_id, territory)) = self
            .war_fight()
            .map(|fight| (fight.war().war, fight.fort().territory))
        else {
            return;
        };
        let Some(war) = self
            .wars
            .war(war_id)
            .filter(|war| war.is_invasion())
            .cloned()
        else {
            return;
        };
        if self.invasion.as_ref().is_none_or(|run| run.war != war_id) {
            let content = Arc::clone(&self.content);
            let Some(fort) = content.invasion_forts.fort(territory) else {
                return;
            };
            self.invasion = Some(InvasionRun::new(war_id, fort.clone()));
        }
        let Some(mut run) = self.invasion.take() else {
            return;
        };
        self.run_invasion(&mut run, &war, self.unix_ms());
        self.invasion = Some(run);
    }

    fn run_invasion(&mut self, run: &mut InvasionRun, war: &TerritoryWar, now_ms: u64) {
        if run.entity.is_none() {
            self.spawn_invasion_entity(run, war);
        }
        if let Some(ended) = run.ended {
            if ended.cleanup_ms.is_some_and(|at| now_ms >= at) {
                self.clean_up_invasion(run);
            }
            return;
        }
        if !run.started && now_ms >= war.starts_ms && war.result.is_none() {
            self.start_invasion(run, war.starts_ms);
        }
        if !run.started {
            return;
        }
        if let Some((winner, _)) = war.result {
            self.end_invasion(run, winner == war.defender.0, now_ms);
            return;
        }
        if now_ms >= war.ends_ms() {
            self.end_invasion(run, true, now_ms);
            return;
        }
        if now_ms < run.next_tick_ms {
            return;
        }
        run.next_tick_ms = now_ms.saturating_add(INVASION_TICK_MS);
        self.spawn_due(run, now_ms);
        self.hatch_eggs(run, now_ms);
        self.advance_wave(run, war.starts_ms, now_ms);
        self.send_wave_mobs(run);
        if self.claim_broken(run) {
            let lowered = self.invasion_lowered(war.territory);
            self.wars.lose_invasion(war.war, now_ms, lowered);
            self.end_invasion(run, false, now_ms);
        }
    }

    /// The encounter shows with the defender's ownership. It is an entity of the fort slice, so
    /// its `GdeRef` is its own id with the instance's phase.
    fn spawn_invasion_entity(&mut self, run: &mut InvasionRun, war: &TerritoryWar) {
        let encounter = &run.fort.encounter;
        let phase = self
            .instance_run
            .as_ref()
            .map_or(OPEN_WORLD_PHASE_ID, InstanceRun::phase);
        let gde_ref = phased_gde_ref(encounter.capital, phase);
        let (_, defender_number) = side_numbers(war);
        let ownership = self
            .territories
            .owner(war.territory)
            .map(|owner| BundleMember {
                component: encounter.ownership_component,
                state: MemberState::Ownership(point_ownership(owner, defender_number)),
            });
        let members: Vec<BundleMember> = std::iter::once(BundleMember {
            component: encounter.card_component,
            state: MemberState::GdeMetadata(nw_messages::GdeMetadataReplicatedState {
                asset: None,
                gde_ref: Some(gde_ref),
            }),
        })
        .chain(ownership)
        .chain(
            encounter
                .members
                .iter()
                .filter_map(|bytes| BundleMember::read_from(bytes).ok())
                .map(|(member, _)| member),
        )
        .chain(run.state_members())
        .collect();
        let [x, y, z] = run.fort.place;
        run.entity = Some(self.stations.place_camp(|_| Station {
            gde_ref,
            position: Position { x, y, z },
            station_type: String::new(),
            name: Vec::new(),
            members,
        }));
    }

    /// The encounter's states change: its viewers get them.
    fn change_invasion_stages(&mut self, run: &InvasionRun) {
        let Some(number) = run.entity else {
            return;
        };
        let changed = run.state_members();
        self.stations.change_camp(
            number,
            |members| merge_members(members, &changed),
            changed.clone(),
        );
    }

    /// The start: the manager, the defense stage and the first wave run.
    fn start_invasion(&mut self, run: &mut InvasionRun, starts_ms: u64) {
        run.started = true;
        run.manager = STATUS_IN_PROGRESS;
        run.defense.set(STATUS_IN_PROGRESS);
        if let Some(first) = run.waves.first_mut() {
            first.set(STATUS_IN_PROGRESS);
            run.wave = Some((0, starts_ms));
            run.next_spawn = 0;
            self.give_wave_points(run, 0);
        }
        self.change_invasion_stages(run);
        let content = Arc::clone(&self.content);
        if let Some(fort) = content.war_forts.fort(run.fort.territory) {
            self.open_stage_areas(DEFENSE_STAGE, |[x, y, _]| fort.frames(x, y));
        }
        tracing::info!(war = %run.war, territory = run.fort.territory, "invasion started");
    }

    /// Every character in the instance gets the points of the start of wave `index`.
    fn give_wave_points(&self, run: &mut InvasionRun, index: usize) {
        let points = run.fort.waves.get(index).map_or(0, |wave| wave.points);
        for entity in self.by_connection.values() {
            if let Some(player) = self.world.get::<Player>(*entity) {
                *run.points.entry(player.character).or_default() += points;
            }
        }
    }

    /// Mob `mob` died, credited to the players `credited`: a wave mob gives each its points.
    pub(super) fn invasion_mob_killed(&mut self, mob: u64, credited: &[Entity]) {
        let Some(run) = &mut self.invasion else {
            return;
        };
        let Some(points) = run
            .mobs
            .iter()
            .find(|wave_mob| wave_mob.entity == mob)
            .map(|wave_mob| wave_mob.points)
        else {
            return;
        };
        for entity in credited {
            if let Some(player) = self.world.get::<Player>(*entity) {
                *run.points.entry(player.character).or_default() += points;
            }
        }
    }

    /// The groups of the running wave that are due come, and the mobs of those that came.
    fn spawn_due(&mut self, run: &mut InvasionRun, now_ms: u64) {
        let Some((index, started_ms)) = run.wave else {
            return;
        };
        let content = Arc::clone(&self.content);
        let forts = &content.invasion_forts;
        let spawns = run
            .fort
            .waves
            .get(index)
            .map_or(&[][..], |wave| &wave.spawns);
        while let Some(spawn) = spawns.get(run.next_spawn) {
            let at_ms = started_ms.saturating_add(ms_of(spawn.after_s));
            if now_ms < at_ms {
                break;
            }
            run.next_spawn += 1;
            let dice = &mut self.dice;
            let choice = weighted(
                |total| dice.below(total),
                &spawn.choices,
                |choice| choice.percent,
            );
            if let Some(choice) = choice
                && let Some(group) = forts.group(choice.group)
            {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a delay of some seconds"
                )]
                let delay_ms = Duration::from_secs_f32(group.delay_s.max(0.0)).as_millis() as u64;
                run.grounds
                    .extend(self.open_slice_areas(&group.slice, spawn.place, 0.0));
                run.coming.push(ComingGroup {
                    at_ms: at_ms.saturating_add(delay_ms),
                    group: choice.group,
                    place: spawn.place,
                    lanes: spawn.lanes,
                });
            }
        }
        let (due, coming): (Vec<_>, Vec<_>) = std::mem::take(&mut run.coming)
            .into_iter()
            .partition(|group| now_ms >= group.at_ms);
        run.coming = coming;
        for come in due {
            if let Some(group) = forts.group(come.group) {
                self.spawn_group(run, (index, come), group);
            }
        }
    }

    /// The mobs of `group` of wave `wave` come.
    fn spawn_group(
        &mut self,
        run: &mut InvasionRun,
        (wave, come): (usize, ComingGroup),
        group: &WaveGroup,
    ) {
        let spawns = group
            .spawns
            .iter()
            .flat_map(|spawn| (0..spawn.count).map(move |_| spawn));
        for spawn in spawns {
            let place = scattered(come.place, group.radius_m, &mut self.dice);
            self.spawn_wave_mob(run, (wave, come.lanes), &spawn.choices, place);
        }
    }

    /// One mob of `choices` comes at `position`, for wave `wave` on the lanes `lanes`.
    fn spawn_wave_mob(
        &mut self,
        run: &mut InvasionRun,
        (wave, lanes): (usize, u8),
        choices: &[GroupMob],
        position: [f32; 3],
    ) {
        let dice = &mut self.dice;
        let pick = weighted(|total| dice.below(total), choices, |mob| mob.percent);
        let Some(mob) = pick else { return };
        let vitals = VitalsSpawn {
            vitals_id: mob.vitals,
            level: mob.level,
            position,
            ..VitalsSpawn::default()
        };
        // With an AI of its own it never sleeps, however far the players are.
        let ai = Some(SpawnAi::default());
        match self.mobs.spawn_gm(vitals, ai, Some(mob.asset)) {
            Some(entity) => {
                self.mobs.hold_gm(entity);
                run.mobs.push(WaveMob {
                    entity,
                    wave,
                    lanes,
                    priorities: mob.priorities.clone(),
                    points: mob.points,
                    egg: mob.egg.clone(),
                    goal: None,
                });
            }
            None => tracing::warn!(
                vitals = mob.vitals,
                level = mob.level,
                "invasion mob not spawned"
            ),
        }
    }

    /// The shot of the machine `mob` landed at `place`: it leaves an egg there when the machine
    /// is a cow launcher of the invasion. Observed: 133 mobs came out of 118 retail cows, about
    /// as many bombers as grunts.
    ///
    /// Unknown: how the invasion counts a broken egg; ours cannot be broken.
    pub(super) fn lay_egg(&mut self, mob: u64, place: Position) {
        let now_ms = self.unix_ms();
        let Some(run) = &mut self.invasion else {
            return;
        };
        let Some(launcher) = run.mobs.iter().find(|wave_mob| wave_mob.entity == mob) else {
            return;
        };
        let Some(egg) = &launcher.egg else {
            return;
        };
        let laid = LaidEgg {
            at_ms: now_ms.saturating_add(whole_ms(egg.after_s)),
            place,
            wave: launcher.wave,
            lanes: launcher.lanes,
            choices: egg.choices.clone(),
        };
        run.eggs.push(laid);
    }

    /// The mobs of the eggs whose time came.
    fn hatch_eggs(&mut self, run: &mut InvasionRun, now_ms: u64) {
        let (due, laid): (Vec<_>, Vec<_>) = std::mem::take(&mut run.eggs)
            .into_iter()
            .partition(|egg| now_ms >= egg.at_ms);
        run.eggs = laid;
        for egg in due {
            let place = [egg.place.x, egg.place.y, egg.place.z];
            self.spawn_wave_mob(run, (egg.wave, egg.lanes), &egg.choices, place);
        }
    }

    /// Each living wave mob gets its goal ([`assign_goals`]), and its tree the place of it.
    fn send_wave_mobs(&mut self, run: &mut InvasionRun) {
        let content = Arc::clone(&self.content);
        let Some(objectives) = self
            .war_fight()
            .map(|fight| standing_objectives(run, fight, &content.invasion_forts))
        else {
            return;
        };
        let living: Vec<(usize, Position)> = run
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, mob)| self.invasion_mob_alive(mob.entity))
            .filter_map(|(index, mob)| Some((index, self.mobs.places(mob.entity)?.0)))
            .collect();
        let seekers: Vec<Seeker<'_>> = living
            .iter()
            .map(|(index, at)| {
                let mob = &run.mobs[*index];
                Seeker {
                    at: *at,
                    lanes: mob.lanes,
                    priorities: &mob.priorities,
                    goal: mob.goal,
                }
            })
            .collect();
        let goals = assign_goals(&seekers, &objectives, &mut self.dice);
        for ((index, _), goal) in living.into_iter().zip(goals) {
            let mob = &mut run.mobs[index];
            mob.goal = goal;
            let Some(mind) = self.mobs.tree_mut(mob.entity) else {
                continue;
            };
            let attacked = goal.and_then(|goal| match goal {
                Goal {
                    objective: ObjectiveKey::Structure(number),
                    slot: Some(_),
                    place,
                } => Some((number, place)),
                _ => None,
            });
            let guarded = goal
                .filter(|goal| goal.slot.is_none())
                .map(|goal| goal.place);
            mind.set_attack_objective(attacked);
            mind.set_guard_objective(guarded);
        }
    }

    /// Whether mob `entity` lives.
    fn invasion_mob_alive(&self, entity: u64) -> bool {
        self.mobs.health(entity).is_some_and(|health| health > 0)
    }

    /// The next wave starts when it is due and the running one is cleared (module doc).
    fn advance_wave(&mut self, run: &mut InvasionRun, starts_ms: u64, now_ms: u64) {
        let Some((index, _)) = run.wave else {
            return;
        };
        let next = index + 1;
        if next >= run.waves.len() {
            return;
        }
        let all_spawned = run.coming.is_empty()
            && run
                .fort
                .waves
                .get(index)
                .is_none_or(|wave| run.next_spawn >= wave.spawns.len());
        let cleared =
            all_spawned && run.living(index, |entity| self.invasion_mob_alive(entity)) == 0;
        if !next_wave_starts(wave_due_ms(&run.fort, starts_ms, next), now_ms, cleared) {
            return;
        }
        run.waves[index].set(STATUS_SUCCEEDED);
        run.waves[next].set(STATUS_IN_PROGRESS);
        run.wave = Some((next, now_ms));
        run.next_spawn = 0;
        self.give_wave_points(run, next);
        self.change_invasion_stages(run);
        tracing::info!(war = %run.war, wave = next + 1, "invasion wave started");
    }

    /// Whether the claim of the fort is broken.
    fn claim_broken(&self, run: &InvasionRun) -> bool {
        self.war_fight().is_some_and(|fight| {
            fight
                .structures
                .iter()
                .any(|one| one.body.broken && one.body.structure.asset == run.claim)
        })
    }

    /// The invasion ended here: the stages, the 715 and the rewards (module doc).
    fn end_invasion(&mut self, run: &mut InvasionRun, won: bool, now_ms: u64) {
        run.end_stages(won);
        self.close_stage_areas(DEFENSE_STAGE);
        run.ended = Some(Ended {
            won,
            cleanup_ms: (!won).then(|| now_ms.saturating_add(CLEANUP_AFTER_LOSS_MS)),
        });
        self.change_invasion_stages(run);
        if won {
            self.remove_invasion_mobs(run);
        }
        let players: Vec<(Entity, u64, Uuid)> = self
            .by_connection
            .values()
            .filter_map(|entity| {
                let player = self.world.get::<Player>(*entity)?;
                Some((*entity, player.number, player.character))
            })
            .collect();
        for (entity, number, character) in players {
            self.send_group_push(
                entity,
                number,
                GroupPush::PreRaidStatus {
                    status: PRE_RAID_ENDED,
                    raid: *run.war.as_bytes(),
                },
            );
            let points = run.points.get(&character).copied().unwrap_or_default();
            if let Some(event) = run.fort.reward(won, points) {
                self.fire_game_event(number, event, now_ms);
            }
            self.fire_game_event(number, BATTLE_TOKEN_EVENT, now_ms);
        }
        tracing::info!(war = %run.war, won, "invasion ended");
    }

    /// The cleanup after a loss: the stages go back to waiting and the mobs go.
    fn clean_up_invasion(&mut self, run: &mut InvasionRun) {
        run.cleanup_stages();
        if let Some(ended) = run.ended.as_mut() {
            ended.cleanup_ms = None;
        }
        self.change_invasion_stages(run);
        self.remove_invasion_mobs(run);
    }

    fn remove_invasion_mobs(&mut self, run: &mut InvasionRun) {
        run.eggs.clear();
        for ground in run.grounds.drain(..) {
            self.close_slice_areas(ground);
        }
        let entities: Vec<u64> = run.mobs.drain(..).map(|mob| mob.entity).collect();
        self.remove_gm(&entities);
    }
}

#[cfg(test)]
mod tests {
    use nw_content::invasion_forts::{
        ContributionReward, GroupSpawn, GuardBox, InvasionEncounter, InvasionWave, TableFile,
    };
    use nw_content::war_forts::rows::StructureRow;
    use nw_content::war_forts::{SIDE_DEFENDER, WarForts};

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::siege_structures::tests::start_war;
    use crate::world::turrets::tests::{TABLE, war_world_against};

    const STARTS_MS: u64 = 1_781_463_600_000;
    const TERRITORY: u16 = 16;

    fn dominion() -> Dominion {
        Dominion::of(
            vec![TerritoryDarkness {
                territory: TERRITORY,
                level: 3,
                cycle_end_ms: 1_793_833_265_503,
            }],
            vec![
                TerritoryUpgrade {
                    territory: TERRITORY,
                    upgrade: 12,
                    tier: 2,
                },
                TerritoryUpgrade {
                    territory: TERRITORY,
                    upgrade: 0,
                    tier: 3,
                },
                TerritoryUpgrade {
                    territory: TERRITORY,
                    upgrade: 8,
                    tier: 0,
                },
            ],
        )
    }

    #[test]
    fn the_invasion_attacker_side_is_empty() {
        let side = empty_side();
        assert_eq!(
            (side.number, side.groups.len(), side.key),
            (0, 0, NO_SIDE_KEY)
        );
        assert_eq!(side.raid, [0; nw_messages::RAW_ID_LEN]);
    }

    #[test]
    fn the_claims_show_the_darkness_since_2000_and_the_upgrade_tiers_with_their_sum() {
        let dominion = dominion();
        assert_eq!(dominion.level(TERRITORY), 3);
        // Observed value of `Playthrough_Part_21` for Unix 1793833265.503 s.
        assert_eq!(dominion.cycle_end_ns(TERRITORY), 847_148_465_503_000_000);
        assert_eq!((dominion.level(5), dominion.cycle_end_ns(5)), (0, 0));
        let progression = dominion.progression(TERRITORY);
        assert_eq!(progression.tiers.len(), UPGRADE_IDS.len());
        assert_eq!(progression.tiers[0].id, 11);
        assert_eq!(progression.level, 5);
        assert_eq!(
            progression.entries.len(),
            5,
            "one town project entry per progression type"
        );
    }

    #[test]
    fn a_loss_lowers_only_raised_upgrades_the_roll_picks() {
        let dominion = dominion();
        assert_eq!(dominion.lowered(TERRITORY, || true), vec![12, 0]);
        assert!(dominion.lowered(TERRITORY, || false).is_empty());
        let mut rolls = [false, true].into_iter();
        assert_eq!(
            dominion.lowered(TERRITORY, || rolls.next().unwrap_or(false)),
            vec![0]
        );
    }

    #[test]
    fn the_commands_read() {
        assert_eq!(
            InvasionCommand::read(&["10"]),
            Some(InvasionCommand::Schedule { minutes: 10 })
        );
        assert_eq!(
            InvasionCommand::read(&["LOSE"]),
            Some(InvasionCommand::Lose)
        );
        assert_eq!(
            InvasionCommand::read(&["darkness", "2"]),
            Some(InvasionCommand::Darkness { level: 2 })
        );
        assert_eq!(InvasionCommand::read(&["darkness", "4"]), None);
        assert_eq!(
            InvasionCommand::read(&["upgrade", "12", "3"]),
            Some(InvasionCommand::Upgrade {
                upgrade: 12,
                tier: 3
            })
        );
        assert_eq!(
            InvasionCommand::read(&["upgrade", "10", "1"]),
            None,
            "no upgrade 10"
        );
        assert_eq!(InvasionCommand::read(&["upgrade", "12", "4"]), None);
        assert_eq!(InvasionCommand::read(&[]), None);
    }

    #[test]
    fn a_wave_starts_when_due_and_the_wave_before_is_cleared() {
        let fort = fort();
        assert_eq!(wave_due_ms(&fort, STARTS_MS, 0), Some(STARTS_MS));
        let due = wave_due_ms(&fort, STARTS_MS, 1);
        assert_eq!(due, Some(STARTS_MS + 170_000));
        assert_eq!(wave_due_ms(&fort, STARTS_MS, fort.waves.len()), None);
        assert!(!next_wave_starts(due, STARTS_MS + 169_999, true));
        assert!(next_wave_starts(due, STARTS_MS + 170_000, true));
        assert!(!next_wave_starts(due, STARTS_MS + 180_000, false));
        assert!(!next_wave_starts(None, STARTS_MS + 180_000, true));
    }

    /// The lanes of the test objectives.
    const LANE_A: u8 = 1;
    const LANE_B: u8 = 2;
    const FEW_M: f32 = 0.001;

    fn at(x: f32, y: f32) -> Position {
        Position { x, y, z: 0.0 }
    }

    fn rule(kind: ObjectiveKind, attackers: u32, guards: u32) -> ObjectiveRule {
        ObjectiveRule {
            asset: [0; nw_messages::RAW_ID_LEN],
            kind,
            attackers,
            guards,
            attack_offsets: vec![[-1.0, -2.0, 0.0], [1.0, -2.0, 0.0]],
            guard_box: Some(GuardBox {
                center: [0.0, -10.0, 1.0],
                half: [2.0, 3.0],
            }),
        }
    }

    fn objective(rule: &ObjectiveRule, number: u64, place: Position, lanes: u8) -> Objective<'_> {
        Objective {
            key: ObjectiveKey::Structure(number),
            rule,
            place,
            yaw: 0.0,
            lanes,
        }
    }

    fn seeker(at: Position, lanes: u8, priorities: &[ObjectiveKind]) -> Seeker<'_> {
        Seeker {
            at,
            lanes,
            priorities,
            goal: None,
        }
    }

    fn aims(goals: &[Option<Goal>]) -> Vec<Option<(ObjectiveKey, Option<usize>)>> {
        goals
            .iter()
            .map(|goal| goal.map(|goal| (goal.objective, goal.slot)))
            .collect()
    }

    #[test]
    fn a_mob_takes_the_nearest_objective_of_the_first_kind_of_its_lane() {
        let (gate, claim) = (
            rule(ObjectiveKind::Gate, 1, 1),
            rule(ObjectiveKind::Claim, 1, 1),
        );
        let near = objective(&gate, 1, at(10.0, 0.0), LANE_A);
        let far = objective(&gate, 2, at(50.0, 0.0), LANE_A);
        let other_lane = objective(&gate, 3, at(1.0, 0.0), LANE_B);
        let last = objective(&claim, 4, at(2.0, 0.0), LANE_A | LANE_B);
        let order = [ObjectiveKind::Gate, ObjectiveKind::Claim];
        let seekers = [
            seeker(at(0.0, 0.0), LANE_A, &order),
            seeker(at(0.0, 0.0), LANE_B, &[ObjectiveKind::Claim]),
            seeker(at(0.0, 0.0), LANE_A, &[ObjectiveKind::Station]),
        ];
        let objectives = [far, near, other_lane, last];
        let goals = assign_goals(&seekers, &objectives, &mut Dice::new(1));
        assert_eq!(
            aims(&goals),
            [
                Some((ObjectiveKey::Structure(1), Some(0))),
                Some((ObjectiveKey::Structure(4), Some(0))),
                None
            ]
        );
    }

    #[test]
    fn the_places_of_an_objective_fill_and_a_guard_takes_a_free_attackers_place() {
        let gate = rule(ObjectiveKind::Gate, 2, 1);
        let objectives = [objective(&gate, 1, at(100.0, 100.0), LANE_A)];
        let order = [ObjectiveKind::Gate];
        let mut seekers = vec![seeker(at(0.0, 0.0), LANE_A, &order); 4];
        let mut dice = Dice::new(1);
        let goals = assign_goals(&seekers, &objectives, &mut dice);
        let key = ObjectiveKey::Structure(1);
        assert_eq!(
            aims(&goals),
            [
                Some((key, Some(0))),
                Some((key, Some(1))),
                Some((key, None)),
                None
            ]
        );
        let first = goals[0].expect("goal").place.stand;
        assert!(first.horizontal_distance(at(99.0, 98.0)) < FEW_M);
        let guard = goals[2].expect("goal").place.stand;
        assert!((98.0..=102.0).contains(&guard.x) && (87.0..=93.0).contains(&guard.y));
        for (seeker, goal) in seekers.iter_mut().zip(goals) {
            seeker.goal = goal;
        }
        assert_eq!(
            assign_goals(&seekers, &objectives, &mut dice),
            seekers.iter().map(|seeker| seeker.goal).collect::<Vec<_>>(),
            "each keeps its place"
        );
        seekers.remove(0);
        let goals = assign_goals(&seekers, &objectives, &mut dice);
        assert_eq!(
            aims(&goals),
            [
                Some((key, Some(1))),
                Some((key, Some(0))),
                Some((key, None))
            ],
            "the guard attacks, the one with no place guards"
        );
        assert_eq!(
            aims(&assign_goals(&seekers, &[], &mut dice)),
            [None, None, None],
            "a fallen objective is let go"
        );
    }

    #[test]
    fn a_place_of_an_entity_turns_with_it() {
        let turned = placed_at(at(10.0, 10.0), std::f32::consts::FRAC_PI_2, [0.0, 2.0, 0.0]);
        assert!(
            turned.horizontal_distance(at(8.0, 10.0)) < FEW_M,
            "north turns west"
        );
    }

    #[test]
    fn a_group_comes_inside_its_area() {
        let mut dice = Dice::new(7);
        for _ in 0..100 {
            let [x, y, z] = scattered([5.0, 5.0, 2.0], 8.0, &mut dice);
            assert!(at(x, y).horizontal_distance(at(5.0, 5.0)) <= 8.0);
            assert!((z - 2.0).abs() < f32::EPSILON);
        }
    }

    fn fort() -> InvasionFort {
        let wave = |component| InvasionWave {
            component,
            length_s: 170,
            ..InvasionWave::default()
        };
        InvasionFort {
            territory: TERRITORY,
            encounter: InvasionEncounter {
                manager_component: 3,
                defense_component: 7,
                ..InvasionEncounter::default()
            },
            waves: vec![wave(6), wave(8)],
            ..InvasionFort::default()
        }
    }

    fn statuses(run: &InvasionRun) -> (u32, u32, Vec<u32>) {
        (
            run.manager,
            run.defense.status(),
            run.waves.iter().map(History::status).collect(),
        )
    }

    #[test]
    fn a_win_sets_every_stage_back_and_a_loss_fails_the_defense_and_the_running_wave() {
        let mut run = InvasionRun::new(Uuid::from_u128(1), fort());
        assert_eq!(
            statuses(&run),
            (STATUS_NOT_STARTED, STATUS_NOT_STARTED, vec![1, 1])
        );
        run.manager = STATUS_IN_PROGRESS;
        run.defense.set(STATUS_IN_PROGRESS);
        run.waves[0].set(STATUS_SUCCEEDED);
        run.waves[1].set(STATUS_IN_PROGRESS);
        run.wave = Some((1, STARTS_MS));
        let mut lost = run.clone();
        lost.end_stages(false);
        assert_eq!(
            statuses(&lost),
            (
                STATUS_FAILED,
                STATUS_FAILED,
                vec![STATUS_SUCCEEDED, STATUS_FAILED]
            )
        );
        lost.cleanup_stages();
        assert_eq!(
            statuses(&lost),
            (STATUS_NOT_STARTED, STATUS_NOT_STARTED, vec![1, 1])
        );
        run.end_stages(true);
        assert_eq!(
            statuses(&run),
            (STATUS_NOT_STARTED, STATUS_NOT_STARTED, vec![1, 1])
        );
    }

    #[test]
    fn the_stage_members_name_the_manager_the_defense_and_each_wave() {
        let run = InvasionRun::new(Uuid::from_u128(1), fort());
        let components: Vec<u64> = run
            .state_members()
            .iter()
            .map(|member| member.component)
            .collect();
        assert_eq!(components, vec![3, 7, 6, 8]);
    }

    /// The number of the claim in the siege data, and the health its test vitals member gives.
    const CLAIM_MAJOR: u32 = 4;
    const CLAIM_HEALTH: u32 = 252_000;
    const WAVE_POINTS: u32 = 5;

    /// A world that runs the invasion of the turret tests' fort, with a claim of made-up place.
    fn invasion_world() -> SimWorld {
        let claim = StructureRow {
            asset: "a658fcb950ed5621bcbb5faccce6055e".to_owned(),
            place: [13_656.0, 6_298.0, 50.0],
            ownership_component: Some(14),
            major: Some(CLAIM_MAJOR),
            lanes: LANE_A,
            members: [
                "010f01ff4876180000000000000b9790c0aeb6012a0000000000000000ff004876180000003f800000530000328038de01d860",
                "03ba1801070500000102010b5369656765537570706c79573a918000000000008400ffffffff00000033000000000000",
            ]
            .map(str::to_owned)
            .to_vec(),
            ..StructureRow::default()
        };
        let mut fort = InvasionFort {
            territory: 11,
            claim,
            won: vec![ContributionReward::default()],
            ..fort()
        };
        fort.waves[0].points = WAVE_POINTS;
        let table = serde_json::to_string(&TableFile {
            forts: vec![fort],
            ..TableFile::default()
        })
        .expect("json");
        let forts = WarForts::parse(TABLE).expect("forts");
        let (world, _) =
            war_world_against(Uuid::nil(), forts, SIDE_DEFENDER, |content| PlayerContent {
                invasion_forts: InvasionForts::parse(&table).expect("table"),
                ..content
            });
        world
    }

    /// Live 2026-11-23: the dead mobs of the first wave came back by the mobs' respawn time, and
    /// no wave after it started in 25 minutes.
    #[test]
    fn a_dead_wave_mob_stays_dead_with_its_body_and_the_next_wave_starts() {
        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
        let mut world = invasion_world();
        let mut run = InvasionRun::new(Uuid::nil(), fort());
        let group = WaveGroup {
            spawns: vec![GroupSpawn {
                count: 1,
                choices: vec![GroupMob {
                    vitals: nw_formats::objectstream::lowercase_crc32(TEST_MOB),
                    level: TEST_LEVEL,
                    percent: 100,
                    ..GroupMob::default()
                }],
            }],
            ..WaveGroup::default()
        };
        let come = ComingGroup {
            at_ms: STARTS_MS,
            group: 0,
            place: [0.0, 0.0, 50.0],
            lanes: LANE_A,
        };
        run.wave = Some((0, STARTS_MS));
        world.spawn_group(&mut run, (0, come), &group);
        let mob = run.mobs[0].entity;
        let next_wave_ms = STARTS_MS + 170_000;
        world.advance_wave(&mut run, STARTS_MS, next_wave_ms);
        assert_eq!(run.wave, Some((0, STARTS_MS)), "its mob lives");
        world.mobs.get_mut(mob).expect("mob").health.take(u32::MAX);
        world.mobs.died(mob, world.last_now_ms);
        world.tick_mobs(world.last_now_ms + world.combat.mob_respawn_ms);
        assert_eq!(world.mobs.health(mob), Some(0), "it stays dead");
        assert!(world.mobs.corpses().any(|(dead, _)| dead == mob));
        world.advance_wave(&mut run, STARTS_MS, next_wave_ms);
        assert_eq!(run.wave, Some((1, next_wave_ms)));
        world.remove_invasion_mobs(&mut run);
        assert_eq!(world.mobs.health(mob), None, "the cleanup takes the body");
    }

    /// the ground stands where the group comes, before its mobs, and goes with the invasion
    #[test]
    fn a_wave_group_brings_the_areas_of_its_slice() {
        use nw_content::invasion_forts::{GroupChoice, WaveSpawn};
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::{AreaRules, AreaTargets, EffectArea};
        const RAIDERS: &str = "slices/spawners/invasion_ai_elitewave_raider.dynamicslice";
        const PLACE: [f32; 3] = [20.0, 30.0, 50.0];
        const AFTER_S: u32 = 20;
        let comes_ms = STARTS_MS + u64::from(AFTER_S) * 1000;
        let mut fort = fort();
        fort.waves[0].spawns = vec![WaveSpawn {
            after_s: AFTER_S,
            choices: vec![GroupChoice {
                group: 0,
                percent: 100,
            }],
            place: PLACE,
            lanes: LANE_A,
        }];
        let table = TableFile {
            groups: vec![WaveGroup {
                slice: RAIDERS.to_owned(),
                delay_s: 1.0,
                radius_m: 8.0,
                ..WaveGroup::default()
            }],
            ..TableFile::default()
        };
        let table = serde_json::to_string(&table).expect("json");
        let mut world = invasion_world();
        let content = Arc::make_mut(&mut world.content);
        content.invasion_forts = InvasionForts::parse(&table).expect("table");
        let lava = EffectArea {
            effects: vec!["Env_Lava_DoT".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: 8.0 },
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules::default(),
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        let slices = &mut content.effect_areas.slices;
        slices.insert(RAIDERS.to_owned(), vec![lava]);
        let mut run = InvasionRun::new(Uuid::nil(), fort);
        run.wave = Some((0, STARTS_MS));
        world.spawn_due(&mut run, comes_ms - 1);
        assert_eq!(world.open_slice_centres(), Vec::<[f32; 3]>::new());
        world.spawn_due(&mut run, comes_ms);
        assert_eq!(world.open_slice_centres(), [PLACE]);
        assert_eq!(run.coming.len(), 1, "its mobs are still to come");
        world.remove_invasion_mobs(&mut run);
        assert_eq!(world.open_slice_centres(), Vec::<[f32; 3]>::new());
    }

    /// Retail: a cow's egg hatches 4 s after the cow landed, for the wave of its launcher.
    #[test]
    fn a_cow_that_landed_hatches_a_mob_of_its_launchers_wave() {
        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
        const HATCH_S: f32 = 4.0;
        let mob = GroupMob {
            vitals: nw_formats::objectstream::lowercase_crc32(TEST_MOB),
            level: TEST_LEVEL,
            percent: 100,
            ..GroupMob::default()
        };
        let launcher = GroupMob {
            egg: Some(Egg {
                after_s: HATCH_S,
                choices: vec![mob.clone()],
            }),
            ..mob.clone()
        };
        let mut world = invasion_world();
        let mut run = InvasionRun::new(Uuid::nil(), fort());
        for choice in [launcher, mob] {
            world.spawn_wave_mob(&mut run, (2, LANE_A), &[choice], [0.0, 0.0, 50.0]);
        }
        let [cow, other] = [run.mobs[0].entity, run.mobs[1].entity];
        world.invasion = Some(run);
        let landed = Position {
            x: 30.0,
            y: 40.0,
            z: 50.0,
        };
        let now_ms = world.unix_ms();
        world.lay_egg(other, landed);
        world.lay_egg(cow, landed);
        let mut run = world.invasion.take().expect("a run");
        let hatch_ms = now_ms + whole_ms(HATCH_S);
        world.hatch_eggs(&mut run, hatch_ms - 1);
        assert_eq!((run.mobs.len(), run.eggs.len()), (2, 1));
        world.hatch_eggs(&mut run, hatch_ms);
        assert_eq!((run.mobs.len(), run.eggs.len()), (3, 0));
        let hatched = &run.mobs[2];
        assert_eq!((hatched.wave, hatched.lanes), (2, LANE_A));
        let (at, _) = world.mobs.places(hatched.entity).expect("a mob");
        assert!(at.horizontal_distance(landed) < 1.0, "{at:?}");
    }

    fn claim_body(world: &SimWorld) -> (u64, bool) {
        let fight = world.war_fight().expect("fight");
        let claim = fight
            .structures
            .iter()
            .find(|run| run.body.structure.major == Some(CLAIM_MAJOR))
            .expect("the claim stands");
        (claim.body.number, claim.body.broken)
    }

    #[test]
    fn an_invasion_is_lost_when_the_mobs_break_the_claim() {
        const A_MOB: u64 = 9;
        let mut world = invasion_world();
        let fight = world.war_fight().expect("fight");
        assert_eq!(
            fight.standing_points().count(),
            0,
            "an invasion takes no point"
        );
        let (number, _) = claim_body(&world);
        let held = world.war_structure(number).expect("a structure");
        world.hurt_held(held, CLAIM_HEALTH, A_MOB);
        assert!(!claim_body(&world).1, "no harm before the start");
        start_war(&mut world);
        world.tick_invasion();
        let run = world.invasion.as_ref().expect("a run");
        assert!(run.started && run.ended.is_none());
        assert_eq!(
            run.points.values().copied().collect::<Vec<_>>(),
            [WAVE_POINTS],
            "the first wave's points"
        );
        world.hurt_held(held, CLAIM_HEALTH, A_MOB);
        assert!(claim_body(&world).1);
        if let Some(run) = &mut world.invasion {
            run.next_tick_ms = 0;
        }
        world.tick_invasion();
        let run = world.invasion.as_ref().expect("a run");
        assert!(run.ended.is_some_and(|ended| !ended.won));
        assert_eq!(run.manager, STATUS_FAILED);
    }

    /// client data: the volume of `invasion_bomber_self_destruct` has the filter
    /// `InvasionDetectionVolume`, which meets `Structure`; its clip kills the bomber as it casts
    #[test]
    fn the_blast_of_a_dead_bomber_hurts_the_claim_once_through_its_armor() {
        use nw_content::combat::SpellPlace;
        use nw_content::generated::SpellData;
        use nw_content::player_abilities::SpellRow;
        use nw_sim_core::{mob_hit, structure_armor_share};

        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB, test_data_of, test_source};
        use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
        use crate::world::spell_areas::tests::mob_spell;
        const CLAIM_ARMOR: f64 = 1_162.0;
        const GEAR_SCORE: u32 = 500;
        const NEAR: [f32; 3] = [13_658.0, 6_298.0, 50.0];
        const FAR: [f32; 3] = [13_756.0, 6_298.0, 50.0];
        const BLAST_MS: i64 = 5_000;
        let lost_to = |structures: bool, place: [f32; 3]| {
            let mut world = invasion_world();
            let mut source = test_source();
            for (_, level) in &mut source.levels {
                level.gear_score = GEAR_SCORE;
            }
            world.combat.data = Arc::new(test_data_of(source));
            start_war(&mut world);
            world.tick_invasion();
            let (claim, _) = claim_body(&world);
            let mut run = world.invasion.take().expect("a run");
            let bomber = GroupMob {
                vitals: nw_formats::objectstream::lowercase_crc32(TEST_MOB),
                level: TEST_LEVEL,
                percent: 100,
                ..GroupMob::default()
            };
            let before = run.mobs.len();
            world.spawn_wave_mob(&mut run, (0, LANE_A), &[bomber], place);
            let mob = run.mobs[before].entity;
            world.invasion = Some(run);
            let now_ms = world.last_now_ms;
            let state = world.mobs.get_mut(mob).expect("a mob");
            state.health.take(u32::MAX);
            let whole = mob_hit(&state.attack, 0.0).amount;
            world.mobs.died(mob, now_ms);
            let row: SpellData = serde_json::from_value(serde_json::json!({
                "spell_id": "Invasion_Bomber_SelfDestruct",
                "radius": 5.0,
                "duration": BLAST_MS,
                "target_types": "Enemy",
                "damage_table_row": TEST_MOB_ROW,
            }))
            .expect("a row");
            let plain = SpellRow::of_data(
                &row,
                None,
                None,
                [None, None],
                (None, Vec::new(), Vec::new()),
            );
            let row = SpellRow {
                structures,
                ..plain
            };
            let spell = mob_spell(row, false, SpellPlace::default());
            let at = Position {
                x: place[0],
                y: place[1],
                z: place[2],
            };
            world.cast_mob_spell(mob, &spell, Some(TEST_MOB_TABLE), (at, now_ms));
            for tick in 0..3 {
                world.tick_spell_areas(now_ms + tick);
            }
            let left = world.structure_health(claim).expect("the claim");
            let lost = f64::from(CLAIM_HEALTH) * (1.0 - left);
            let kept = 1.0 - structure_armor_share(CLAIM_ARMOR, GEAR_SCORE);
            (lost, f64::from(whole) * kept)
        };
        let (lost, wanted) = lost_to(true, NEAR);
        assert!(
            lost > 0.0 && (lost - wanted).abs() <= 1.0,
            "{lost} for {wanted}"
        );
        assert_eq!(lost_to(true, FAR).0, 0.0, "out of its reach");
        assert_eq!(
            lost_to(false, NEAR).0,
            0.0,
            "a volume that meets no structure"
        );
    }
}
