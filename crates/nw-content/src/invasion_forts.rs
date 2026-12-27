// SPDX-License-Identifier: AGPL-3.0-or-later
//! The forts of the territory invasions, from the fort slices of the client (`content-tool
//! invasion-forts`): the encounter of each fort, its waves, the claim the mobs must break, the
//! objectives of the mobs and the rewards.
//!
//! A fort slice (`siege_fort_*`) holds one encounter: the stage `Setup`, which runs from the start
//! to the end and spawns the claim and the fallback places, and the stages `Stage_1` to `Stage_8`,
//! the waves. Each wave has a length (`m_timeLimit`) and a timeline of wave groups
//! (`m_spawnTimeline`). `Setup` fails when `invasion_claim` is destroyed (`m_failureCondition`,
//! `m_trackedSlice`): that loses the invasion.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, INVASION_FORTS};
use crate::war_forts::rows::StructureRow;
use crate::war_forts::{FortStructure, WarFortsError};

/// The length of an asset id and of a `GdeRef`.
const ID_LEN: usize = 16;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum InvasionFortsError {
    /// The file cannot be read.
    #[error("invasion forts table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("invasion forts table: {0}")]
    Json(#[from] serde_json::Error),
    /// The claim of a fort does not read.
    #[error("invasion forts table: {0}")]
    Claim(#[from] WarFortsError),
    /// A fort lacks a part every invasion needs.
    #[error("invasion forts table: territory {territory}: {what}")]
    Missing {
        /// The fort's territory.
        territory: u16,
        /// What it lacks.
        what: &'static str,
    },
}

/// The table as its file holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TableFile {
    /// The forts.
    pub forts: Vec<InvasionFort>,
    /// The wave groups that the waves name by index.
    pub groups: Vec<WaveGroup>,
    /// What each siege slice is to the mobs.
    pub objectives: Vec<ObjectiveRule>,
}

/// What an objective is (`InvasionObjectiveType` of the client's enum list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ObjectiveKind {
    /// 0: a fort gate.
    Gate,
    /// 1: the claim.
    Claim,
    /// 2: a turret, a dropper or a horn.
    Hardpoint,
    /// 3: a fallback place.
    Fallback,
    /// 4: a supply generator or an armory.
    Station,
}

impl ObjectiveKind {
    /// The kind of enum value `value`.
    pub const fn of(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Gate,
            1 => Self::Claim,
            2 => Self::Hardpoint,
            3 => Self::Fallback,
            4 => Self::Station,
            _ => return None,
        })
    }
}

/// The box around an objective that its guards stand in (`m_shapeComponentEntity`), in the
/// objective's own frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct GuardBox {
    /// Its centre, metres.
    pub center: [f32; 3],
    /// Half its size along the objective's east and north, metres.
    pub half: [f32; 2],
}

/// The `InvasionObjectiveComponent` of a slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectiveRule {
    /// The slice.
    #[serde(with = "hex::serde")]
    pub asset: [u8; ID_LEN],
    /// What it is (`type`).
    pub kind: ObjectiveKind,
    /// How many mobs attack it at once (`m_attackerCount`).
    pub attackers: u32,
    /// How many mobs guard it at once (`m_guardCount`).
    pub guards: u32,
    /// Where the attackers stand (`m_offsets`, `m_userType` 0), in its own frame, metres.
    pub attack_offsets: Vec<[f32; 3]>,
    /// Where the guards stand; `None` for its own place.
    pub guard_box: Option<GuardBox>,
}

/// The invasion encounter of a fort: an entity of the fort slice that the client has, so its card
/// names no asset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvasionEncounter {
    /// The entity id of the fort's capital, the first half of its `GdeRef`.
    pub capital: u64,
    /// The component of its card.
    pub card_component: u64,
    /// The component of its ownership.
    pub ownership_component: u64,
    /// The component of its encounter manager.
    pub manager_component: u64,
    /// The component of its defense stage, `Setup`.
    pub defense_component: u64,
    /// Every other member of its first state, each as one bundle member's bytes.
    #[serde(with = "crate::hex_list")]
    pub members: Vec<Vec<u8>>,
}

/// One wave group that a row of a timeline may spawn, with its weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupChoice {
    /// Its index in [`InvasionForts::group`].
    pub group: usize,
    /// Its weight in its alias (`Percent`); 100 for a group the row names itself.
    pub percent: u32,
}

/// One row of a wave's timeline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveSpawn {
    /// Seconds from its wave's start (`m_spawnDelay`).
    pub after_s: u32,
    /// The groups it picks one of.
    pub choices: Vec<GroupChoice>,
    /// Where the group comes, metres.
    pub place: [f32; 3],
    /// The lanes of that place, bit 0 for lane A.
    pub lanes: u8,
}

/// One wave of an invasion.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvasionWave {
    /// The component of its stage on the encounter.
    pub component: u64,
    /// How long it runs before the next one is due, seconds (`m_timeLimit`).
    pub length_s: u32,
    /// The contribution points every player gets as it starts (`Wave_Started:<n>` of
    /// `InvasionContribution`).
    pub points: u32,
    /// Its spawns, by time.
    pub spawns: Vec<WaveSpawn>,
}

/// One kind of mob that a spawner of a wave group may spawn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GroupMob {
    /// Its slice.
    #[serde(with = "hex::serde")]
    pub asset: [u8; ID_LEN],
    /// Its vitals id (the CRC-32 of the lower-case vitals row).
    pub vitals: u32,
    /// The `Level` of its vitals row.
    pub level: u32,
    /// Its weight in the spawner's alias (`Percent`); 100 for a mob the spawner names itself.
    pub percent: u32,
    /// The kinds of objective it goes for, first one first (`Objective_priorities`).
    pub priorities: Vec<ObjectiveKind>,
    /// The contribution points of its death (`Spawn_Killed` of `InvasionContribution`).
    pub points: u32,
    /// What its shots leave where they land, for the launcher of the cows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egg: Option<Egg>,
}

/// An egg that a launcher's shot leaves: one mob comes out of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Egg {
    /// How long after its landing, seconds.
    pub after_s: f32,
    /// The mobs it picks one of.
    pub choices: Vec<GroupMob>,
}

/// One spawner of a wave group.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GroupSpawn {
    /// How many mobs it spawns (`m_liveCount`).
    pub count: u32,
    /// The mobs it picks each one of.
    pub choices: Vec<GroupMob>,
}

/// A wave group slice (`invasion_ai_*wave_*`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveGroup {
    /// Its pak path.
    pub slice: String,
    /// Seconds from its spawn to its mobs (the delayed event that turns its spawners on).
    pub delay_s: f32,
    /// Its mobs come within this of its place, metres (the cylinder of its `SpawnArea`).
    pub radius_m: f32,
    /// Its spawners.
    pub spawns: Vec<GroupSpawn>,
}

/// A place the mobs fall back to when nothing else is left for them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FallbackPlace {
    /// Its slice, whose rule is its [`ObjectiveRule`].
    #[serde(with = "hex::serde")]
    pub asset: [u8; ID_LEN],
    /// Its place, metres.
    pub place: [f32; 3],
    /// Its facing, radians.
    pub yaw: f32,
    /// Its lanes, bit 0 for lane A.
    pub lanes: u8,
}

/// The game event of a player whose contribution reached a sum.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributionReward {
    /// `m_requiredContribution`.
    pub points: u32,
    /// The game event.
    pub event: String,
}

/// The invasion of one fort.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvasionFort {
    /// The territory id.
    pub territory: u16,
    /// Where its encounter stands, metres.
    pub place: [f32; 3],
    /// Its encounter.
    pub encounter: InvasionEncounter,
    /// The claim that the mobs must break.
    pub claim: StructureRow,
    /// The fallback places.
    pub fallbacks: Vec<FallbackPlace>,
    /// Its waves, in order.
    pub waves: Vec<InvasionWave>,
    /// What a player gets after a won invasion, by points (`m_successRewards`).
    pub won: Vec<ContributionReward>,
    /// What a player gets after a lost one (`m_failureRewards`).
    pub lost: Vec<ContributionReward>,
}

impl InvasionFort {
    /// The game event of a player with `points` at the end: the last reward whose points it has.
    pub fn reward(&self, won: bool, points: u32) -> Option<&str> {
        let rewards = if won { &self.won } else { &self.lost };
        rewards
            .iter()
            .filter(|reward| reward.points <= points)
            .max_by_key(|reward| reward.points)
            .map(|reward| reward.event.as_str())
    }

    /// The claim as a structure of the fort.
    ///
    /// # Errors
    ///
    /// Returns [`WarFortsError`] when a hex field does not read.
    pub fn claim_structure(&self) -> Result<FortStructure, WarFortsError> {
        FortStructure::of_row(self.territory, self.claim.clone())
    }
}

/// The invasion forts, by territory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InvasionForts {
    table: TableFile,
}

impl InvasionForts {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`InvasionFortsError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, InvasionFortsError> {
        let path = layout.file(INVASION_FORTS);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| InvasionFortsError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`InvasionFortsError`] when the text is not the table, a fort has no wave, its
    /// claim does not read or a wave names a group that is not there.
    pub fn parse(text: &str) -> Result<Self, InvasionFortsError> {
        let mut table: TableFile = serde_json::from_str(text)?;
        for fort in &mut table.forts {
            let territory = fort.territory;
            let missing = |what| InvasionFortsError::Missing { territory, what };
            if fort.waves.is_empty() {
                return Err(missing("its waves"));
            }
            fort.claim_structure()?;
            for wave in &mut fort.waves {
                wave.spawns.sort_by_key(|spawn| spawn.after_s);
                let known = |choice: &GroupChoice| choice.group < table.groups.len();
                if !wave
                    .spawns
                    .iter()
                    .all(|spawn| !spawn.choices.is_empty() && spawn.choices.iter().all(known))
                {
                    return Err(missing("a wave group"));
                }
            }
        }
        Ok(Self { table })
    }

    /// The invasion of the fort of `territory`.
    pub fn fort(&self, territory: u16) -> Option<&InvasionFort> {
        self.table
            .forts
            .iter()
            .find(|fort| fort.territory == territory)
    }

    /// The wave group at `index` ([`GroupChoice::group`]).
    pub fn group(&self, index: usize) -> Option<&WaveGroup> {
        self.table.groups.get(index)
    }

    /// the pak paths of the slices that bring the mobs of a wave: a machine's group is the machine
    /// itself, whose mob comes at its place
    pub fn spawner_slices(&self) -> impl Iterator<Item = &str> {
        let groups = self.table.groups.iter();
        groups
            .filter(|group| group.radius_m > 0.0)
            .map(|group| group.slice.as_str())
    }

    /// The vitals ids of every mob a wave may bring, each once.
    pub fn mob_vitals(&self) -> Vec<u32> {
        let mut vitals: Vec<u32> = self
            .table
            .groups
            .iter()
            .flat_map(|group| &group.spawns)
            .flat_map(|spawn| &spawn.choices)
            .flat_map(|mob| {
                let hatched = mob.egg.iter().flat_map(|egg| &egg.choices);
                std::iter::once(mob).chain(hatched)
            })
            .map(|mob| mob.vitals)
            .collect();
        vitals.sort_unstable();
        vitals.dedup();
        vitals
    }

    /// What the slice `asset` is to the mobs; `None` for one they pass by.
    pub fn objective(&self, asset: &[u8; ID_LEN]) -> Option<&ObjectiveRule> {
        self.table
            .objectives
            .iter()
            .find(|rule| &rule.asset == asset)
    }

    /// The territories that have an invasion.
    pub fn territories(&self) -> impl Iterator<Item = u16> + '_ {
        self.table.forts.iter().map(|fort| fort.territory)
    }

    /// How many forts the table holds.
    pub fn len(&self) -> usize {
        self.table.forts.len()
    }

    /// Whether the table has no fort.
    pub fn is_empty(&self) -> bool {
        self.table.forts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSET: [u8; ID_LEN] = [7; ID_LEN];

    fn table() -> TableFile {
        let reward = |points, event: &str| ContributionReward {
            points,
            event: event.to_owned(),
        };
        let spawn = |after_s| WaveSpawn {
            after_s,
            choices: vec![GroupChoice {
                group: 0,
                percent: 100,
            }],
            ..WaveSpawn::default()
        };
        TableFile {
            forts: vec![InvasionFort {
                territory: 16,
                claim: StructureRow {
                    asset: hex::encode(ASSET),
                    ..StructureRow::default()
                },
                waves: vec![InvasionWave {
                    spawns: vec![spawn(20), spawn(4)],
                    ..InvasionWave::default()
                }],
                won: vec![reward(0, "Low"), reward(50, "High")],
                lost: vec![reward(0, "Lost")],
                ..InvasionFort::default()
            }],
            groups: vec![WaveGroup {
                spawns: [9, 3, 9]
                    .map(|vitals| GroupSpawn {
                        count: 1,
                        choices: vec![GroupMob {
                            vitals,
                            ..GroupMob::default()
                        }],
                    })
                    .to_vec(),
                ..WaveGroup::default()
            }],
            objectives: vec![ObjectiveRule {
                asset: ASSET,
                kind: ObjectiveKind::Claim,
                attackers: 2,
                guards: 1,
                attack_offsets: vec![[0.0, -1.5, 0.0]],
                guard_box: None,
            }],
        }
    }

    fn parsed(table: &TableFile) -> Result<InvasionForts, InvasionFortsError> {
        InvasionForts::parse(&serde_json::to_string(table).expect("json"))
    }

    #[test]
    fn the_table_reads_with_its_spawns_in_time_order_and_its_objectives_by_slice() {
        let forts = parsed(&table()).expect("table");
        let fort = forts.fort(16).expect("fort");
        let times: Vec<u32> = fort.waves[0].spawns.iter().map(|row| row.after_s).collect();
        assert_eq!(times, [4, 20]);
        assert_eq!(fort.claim_structure().expect("claim").asset, ASSET);
        assert_eq!(
            forts.objective(&ASSET).map(|rule| rule.kind),
            Some(ObjectiveKind::Claim)
        );
        assert!(forts.objective(&[0; ID_LEN]).is_none());
        assert_eq!(forts.territories().collect::<Vec<_>>(), [16]);
        assert!(forts.fort(5).is_none());
        assert_eq!(forts.mob_vitals(), [3, 9]);
    }

    #[test]
    fn a_machine_is_no_slice_that_brings_mobs() {
        const RAIDERS: &str = "slices/spawners/invasion_ai_elitewave_raider.dynamicslice";
        let mut table = table();
        table.groups.push(WaveGroup {
            slice: RAIDERS.to_owned(),
            radius_m: 8.0,
            ..WaveGroup::default()
        });
        let forts = parsed(&table).expect("table");
        assert_eq!(forts.spawner_slices().collect::<Vec<_>>(), [RAIDERS]);
    }

    #[test]
    fn a_fort_with_no_wave_or_an_unknown_group_is_refused() {
        let mut empty = table();
        empty.forts[0].waves.clear();
        let mut unknown = table();
        unknown.groups.clear();
        for bad in [empty, unknown] {
            assert!(matches!(
                parsed(&bad),
                Err(InvasionFortsError::Missing { territory: 16, .. })
            ));
        }
    }

    #[test]
    fn the_reward_is_the_highest_the_points_reach() {
        let fort = &table().forts[0];
        assert_eq!(fort.reward(true, 49), Some("Low"));
        assert_eq!(fort.reward(true, 50), Some("High"));
        assert_eq!(fort.reward(false, 50), Some("Lost"));
    }
}
