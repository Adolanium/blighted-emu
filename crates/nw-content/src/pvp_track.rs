// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PvP reward track of the client's PvP screen: the rank rows (`PvPRankData`, table `PvPXP`),
//! the rewards (`RewardTrackItemData`) and the pool each stage draws from (`PvPStoreData`).
//!
//! **Observed** (every reward track state of the shared retail captures):
//! - A stage is three rewards, drawn when the `PvP_XP` points of the rank reach the stage's
//!   `Stage<n>XP`; no stage holds one reward twice (81 stages).
//! - A stage does hold two rewards of one `ExcludeTypeStage` type (12 of 81 stages), so that
//!   column does not filter inside one stage.
//! - A reward with `RollOnPresent` shows the item it gives from the moment it is drawn.
//!
//! **Our choice** (the server's draw rule is in no table and no client function; no capture shows
//! it either way): a reward the player already took on this track is not drawn again when its
//! `SelectOnceOnly` is set, and a type the player took (`ExcludeTypeStage`) is not drawn again.
//! A reward that gives nothing is passed over for the next one, and so is an entitlement the
//! account already holds (the client's scripts and text say nothing of a second one).

use std::collections::{BTreeMap, HashMap};

use crate::Tables;

/// The rank table of the PvP rank: the `RankTableId` of the `PvP_XP` progression.
pub const PVP_RANK_TABLE: &str = "PvPXP";
/// The stages of one track.
pub const STAGES: usize = 3;
/// The rewards a stage offers (Observed).
pub const REWARDS_PER_STAGE: usize = 3;

/// One PvP rank.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PvpRank {
    /// `MaximumInfluence`: the points a rank up takes.
    pub points: u64,
    /// `Stage1XP` to `Stage3XP`: the points at which each stage is drawn.
    pub stage_points: [u64; STAGES],
    /// `AzothSaltReward`: the salt of reaching this rank.
    pub salt: u64,
    /// `SkipStage1Salt` to `SkipStage3Salt`: the salt for each stage with no reward taken.
    pub skip_salt: [u64; STAGES],
    /// `GameEventId`: the event of reaching this rank.
    pub event: Option<String>,
}

/// What taking a reward gives.
#[derive(Debug, Clone, PartialEq)]
pub enum RewardGrant {
    /// `Item`: an item id, or `[LTID]` and a loot table.
    Item {
        /// The cell.
        item: String,
        /// `Quantity`.
        quantity: u32,
        /// `RollOnPresent`: the item is rolled when the reward is drawn.
        rolled_on_present: bool,
    },
    /// `GameEvent`: the event fires.
    Event {
        /// The event id.
        event: String,
        /// Its `UmbralCurrency`.
        umbral: u64,
        /// Its `EntitlementId` (the skin events).
        entitlement: Option<String>,
    },
    /// `Entitlement`: the account gets it.
    Entitlement(String),
}

/// One reward of `RewardTrackItemData`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackReward {
    /// `RewardId`.
    pub id: String,
    /// `CategoricalProgressionId`: what pays for it.
    pub currency: String,
    /// `BuyCategoricalProgressionCost` (Observed: the cost of each retail 4932).
    pub cost: u32,
    /// What it gives.
    pub grant: RewardGrant,
}

/// One entry of a stage's pool.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolEntry {
    /// `RewardId<n>`.
    pub reward: String,
    /// `RandomWeights<n>`.
    pub weight: u32,
    /// `SelectOnceOnly<n>`.
    pub once: bool,
    /// `ExcludeTypeStage<n>`.
    pub kind: Option<String>,
}

/// The reward track of the content.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PvpTrackCatalog {
    ranks: BTreeMap<u16, PvpRank>,
    rewards: HashMap<String, TrackReward>,
    pools: [Vec<PoolEntry>; STAGES],
}

fn whole(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn small(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

fn cell(value: Option<&String>) -> Option<String> {
    value
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl PvpTrackCatalog {
    /// The track of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let ranks = tables
            .pv_p_rank_data
            .iter()
            .filter(|table| table.unique_id.eq_ignore_ascii_case(PVP_RANK_TABLE))
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let rank = PvpRank {
                    points: whole(row.maximum_influence),
                    stage_points: [row.stage1_xp, row.stage2_xp, row.stage3_xp].map(whole),
                    salt: row.azoth_salt_reward.map_or(0, whole),
                    skip_salt: [
                        row.skip_stage1_salt,
                        row.skip_stage2_salt,
                        row.skip_stage3_salt,
                    ]
                    .map(whole),
                    event: cell(row.game_event_id.as_ref()),
                };
                Some((u16::try_from(row.level).ok()?, rank))
            });
        let events: HashMap<String, (Option<String>, u64)> = tables
            .game_event_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| {
                (
                    row.event_id.to_lowercase(),
                    (
                        cell(row.entitlement_id.as_ref()),
                        row.umbral_currency.map_or(0, whole),
                    ),
                )
            })
            .collect();
        let rewards = tables
            .reward_track_item_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let grant = if let Some(entitlement) = cell(row.entitlement.as_ref()) {
                    RewardGrant::Entitlement(entitlement)
                } else if let Some(event) = cell(row.game_event.as_ref()) {
                    let (entitlement, umbral) = events
                        .get(&event.to_lowercase())
                        .cloned()
                        .unwrap_or_default();
                    RewardGrant::Event {
                        event,
                        umbral,
                        entitlement,
                    }
                } else {
                    RewardGrant::Item {
                        item: cell(row.item.as_ref())?,
                        quantity: small(row.quantity),
                        rolled_on_present: row.roll_on_present == Some(true),
                    }
                };
                Some(TrackReward {
                    id: row.reward_id.clone(),
                    currency: row.categorical_progression_id.clone(),
                    cost: small(row.buy_categorical_progression_cost),
                    grant,
                })
            });
        let mut pools: [Vec<PoolEntry>; STAGES] = Default::default();
        for row in tables.pv_p_store_data.iter().flat_map(|table| &table.rows) {
            let columns = [
                (
                    &row.reward_id1,
                    row.random_weights1,
                    row.select_once_only1,
                    &row.exclude_type_stage1,
                ),
                (
                    &row.reward_id2,
                    row.random_weights2,
                    row.select_once_only2,
                    &row.exclude_type_stage2,
                ),
                (
                    &row.reward_id3,
                    row.random_weights3,
                    row.select_once_only3,
                    &row.exclude_type_stage3,
                ),
            ];
            for (pool, (reward, weight, once, kind)) in pools.iter_mut().zip(columns) {
                if let Some(reward) = cell(reward.as_ref()) {
                    pool.push(PoolEntry {
                        reward,
                        weight: weight.map_or(0, small),
                        once: once == Some(true),
                        kind: cell(kind.as_ref()),
                    });
                }
            }
        }
        Self::build(ranks, rewards, pools)
    }

    /// The track of the ranks `ranks`, the rewards `rewards` and the stage pools `pools`.
    pub fn build(
        ranks: impl IntoIterator<Item = (u16, PvpRank)>,
        rewards: impl IntoIterator<Item = TrackReward>,
        pools: [Vec<PoolEntry>; STAGES],
    ) -> Self {
        Self {
            ranks: ranks.into_iter().collect(),
            rewards: rewards
                .into_iter()
                .map(|reward| (reward.id.to_lowercase(), reward))
                .collect(),
            pools,
        }
    }

    /// The row of rank `rank`; the top row for a higher rank; `None` without rank rows.
    pub fn rank(&self, rank: u16) -> Option<&PvpRank> {
        self.ranks.range(..=rank).next_back().map(|(_, row)| row)
    }

    /// The highest rank (`MaxLevel` of `PvP_XP`: 200; with `RepeatMaxLevel` the track goes on at
    /// it).
    pub fn top_rank(&self) -> u16 {
        self.ranks.keys().next_back().copied().unwrap_or_default()
    }

    /// The reward `id` (any case).
    pub fn reward(&self, id: &str) -> Option<&TrackReward> {
        self.rewards.get(&id.to_lowercase())
    }

    /// The rewards of stage `stage` (from 0) for a player who took the rewards `taken` on this
    /// track, each once, in the order they are drawn by their weights, with `below(n)` a random
    /// number below `n`: the stage shows the first [`REWARDS_PER_STAGE`] of them that it can
    /// give (module note).
    pub fn draw_order(
        &self,
        stage: usize,
        taken: &[&str],
        below: &mut impl FnMut(u32) -> u32,
    ) -> Vec<&TrackReward> {
        let Some(pool) = self.pools.get(stage) else {
            return Vec::new();
        };
        let has = |id: &str| taken.iter().any(|taken| taken.eq_ignore_ascii_case(id));
        let taken_kinds: Vec<&str> = self
            .pools
            .iter()
            .flatten()
            .filter(|entry| has(&entry.reward))
            .filter_map(|entry| entry.kind.as_deref())
            .collect();
        let mut open: Vec<(&PoolEntry, &TrackReward)> = pool
            .iter()
            .filter(|entry| entry.weight > 0 && !(entry.once && has(&entry.reward)))
            .filter(|entry| {
                entry
                    .kind
                    .as_deref()
                    .is_none_or(|kind| !taken_kinds.contains(&kind))
            })
            .filter_map(|entry| Some((entry, self.reward(&entry.reward)?)))
            .collect();
        let mut drawn = Vec::new();
        loop {
            let total = open
                .iter()
                .fold(0_u32, |sum, (entry, _)| sum.saturating_add(entry.weight));
            if total == 0 {
                break;
            }
            let mut roll = below(total);
            let Some(index) = open.iter().position(|(entry, _)| {
                let hit = roll < entry.weight;
                roll = roll.saturating_sub(entry.weight);
                hit
            }) else {
                break;
            };
            drawn.push(open.remove(index).1);
        }
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reward(id: &str) -> TrackReward {
        TrackReward {
            id: id.to_owned(),
            currency: "AzothSalt_Currency".to_owned(),
            cost: 0,
            grant: RewardGrant::Entitlement(id.to_owned()),
        }
    }

    fn entry(id: &str, weight: u32, once: bool, kind: Option<&str>) -> PoolEntry {
        PoolEntry {
            reward: id.to_owned(),
            weight,
            once,
            kind: kind.map(str::to_owned),
        }
    }

    fn catalog(pool: Vec<PoolEntry>) -> PvpTrackCatalog {
        let rewards: Vec<TrackReward> = pool.iter().map(|entry| reward(&entry.reward)).collect();
        PvpTrackCatalog::build([], rewards, [pool.clone(), pool, Vec::new()])
    }

    fn ids(drawn: &[&TrackReward]) -> Vec<String> {
        drawn.iter().map(|reward| reward.id.clone()).collect()
    }

    #[test]
    fn a_stage_holds_three_different_rewards_by_weight() {
        let catalog = catalog(vec![
            entry("a", 10, false, None),
            entry("b", 10, false, None),
            entry("c", 10, false, None),
            entry("d", 0, false, None),
        ]);
        let drawn = catalog.draw_order(0, &[], &mut |total| total - 1);
        assert_eq!(ids(&drawn), ["c", "b", "a"]);
        assert!(catalog.draw_order(2, &[], &mut |_| 0).is_empty());
    }

    #[test]
    fn a_taken_once_reward_and_a_taken_type_stay_out() {
        let catalog = catalog(vec![
            entry("once", 1, true, None),
            entry("again", 1, false, None),
            entry("first", 1, false, Some("Artifact")),
            entry("second", 1, false, Some("Artifact")),
        ]);
        let drawn = catalog.draw_order(1, &["once", "first"], &mut |_| 0);
        assert_eq!(ids(&drawn), ["again"]);
        // with nothing taken, two of one type may show
        let drawn = catalog.draw_order(1, &[], &mut |total| total - 1);
        assert_eq!(ids(&drawn), ["second", "first", "again", "once"]);
    }

    #[test]
    fn a_rank_past_the_top_takes_the_top_row() {
        let row = |points| PvpRank {
            points,
            ..PvpRank::default()
        };
        let catalog =
            PvpTrackCatalog::build([(0, row(1)), (200, row(10_000))], [], Default::default());
        assert_eq!(catalog.top_rank(), 200);
        assert_eq!(catalog.rank(7).map(|row| row.points), Some(1));
        assert_eq!(catalog.rank(201).map(|row| row.points), Some(10_000));
    }
}
