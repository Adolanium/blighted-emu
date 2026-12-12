// SPDX-License-Identifier: AGPL-3.0-or-later
//! The rewards of game events (beach-quests note, section 1): a quest's `SuccessGameEventID`
//! names a `GameEventData` row whose `CurrencyReward` coins, `UniversalExpAmount` experience and
//! `ItemReward` the player gets at the turn-in (retail: 150 + 225 coins after the first two beach
//! quests). An event can also name a whisper, a voice line the client plays (retail 2026-09-18:
//! `01_IsabellasFirstWhisper_Isabella_01` in Amidst the Wreckage).

use std::collections::HashMap;

use crate::Tables;

/// What one game event gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reward {
    /// `CurrencyReward`: coins (a range cell `2000-5000` is rolled each time the reward is
    /// given, [`Rewards::rolled`]).
    pub coins: u64,
    /// `UniversalExpAmount`: experience points.
    pub experience: u32,
    /// `ItemReward` and `ItemRewardQty`.
    pub item: Option<(String, u32)>,
    /// `WhisperID`, else `WhisperId`: the whisper the client plays.
    pub whisper: Option<String>,
}

/// Every game event's reward by lowercase event id, with the low and high end of its coins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rewards {
    by_id: HashMap<String, (Reward, (u64, u64))>,
}

/// A coin range rolled: its low end plus `below(n)`, a random number below `n`, of the spread.
fn rolled_coins((low, high): (u64, u64), below: &mut impl FnMut(u32) -> u32) -> u64 {
    let spread = u32::try_from(high.saturating_sub(low)).unwrap_or(u32::MAX);
    low.saturating_add(u64::from(below(spread.saturating_add(1))))
}

/// A number cell (`"225"`); 0 for an empty or other cell.
fn number_of<T: std::str::FromStr + Default>(cell: Option<&str>) -> T {
    cell.and_then(|text| text.trim().parse().ok())
        .unwrap_or_default()
}

impl Rewards {
    /// The rewards of `GameEventData` in `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::of(
            tables
                .game_event_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    let item =
                        row.item_reward
                            .clone()
                            .filter(|item| !item.is_empty())
                            .map(|item| {
                                let quantity = row
                                    .item_reward_qty
                                    .and_then(|quantity| u32::try_from(quantity).ok())
                                    .filter(|quantity| *quantity > 0)
                                    .unwrap_or(1);
                                (item, quantity)
                            });
                    let coins = coin_range(row.currency_reward.as_deref());
                    (
                        row.event_id.clone(),
                        Reward {
                            coins: coins.0,
                            experience: number_of(row.universal_exp_amount.as_deref()),
                            item,
                            whisper: row
                                .whisper_id
                                .clone()
                                .or_else(|| row.whisper_id_2.clone())
                                .filter(|whisper| !whisper.is_empty()),
                        },
                        coins,
                    )
                }),
        )
    }

    /// The rewards of `events` (event id, reward, coin range); the first row of an id wins.
    pub fn of(events: impl IntoIterator<Item = (String, Reward, (u64, u64))>) -> Self {
        let mut by_id = HashMap::new();
        for (id, reward, coins) in events {
            by_id.entry(id.to_lowercase()).or_insert((reward, coins));
        }
        Self { by_id }
    }

    /// The rewards of `events` (event id, reward), each with its fixed coins.
    pub fn build(events: impl IntoIterator<Item = (String, Reward)>) -> Self {
        Self::of(events.into_iter().map(|(id, reward)| {
            let coins = (reward.coins, reward.coins);
            (id, reward, coins)
        }))
    }

    /// The experience points of event `id` (any case); 0 for an event without a reward.
    pub fn experience(&self, id: &str) -> u32 {
        self.by_id
            .get(&id.to_lowercase())
            .map_or(0, |(reward, _)| reward.experience)
    }

    /// The fixed part of event `id`'s (any case) reward: its item and whisper as the data names
    /// them, its coins at the low end of their range (unrolled); `None` for an unknown event.
    pub fn reward_of(&self, id: &str) -> Option<&Reward> {
        self.by_id.get(&id.to_lowercase()).map(|(reward, _)| reward)
    }

    /// The item that event `id` (any case) gives (`ItemReward`); `None` for an event without
    /// one.
    pub fn item_of(&self, id: &str) -> Option<&str> {
        let reward = self.reward_of(id)?;
        reward.item.as_ref().map(|(item, _)| item.as_str())
    }

    /// The reward of event `id` (any case) as it is given once: its coins rolled in their range
    /// with `below(n)`, a random number below `n`.
    pub fn rolled(&self, id: &str, below: &mut impl FnMut(u32) -> u32) -> Option<Reward> {
        let (reward, coins) = self.by_id.get(&id.to_lowercase())?;
        Some(Reward {
            coins: rolled_coins(*coins, below),
            ..reward.clone()
        })
    }
}

/// Separates the low and high end of a `CurrencyReward` range (`2000-5000`).
const RANGE_SEPARATOR: char = '-';

/// What a game event grants besides its quest reward: the categorical progression it raises
/// and its coins as a range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventGrant {
    /// `CategoricalProgressionId` and `CategoricalProgressionReward`: the tradeskill (or other
    /// categorical progression) and the experience one firing gives it, before the remote
    /// config's progression multiplier (Observed, content bundle 25810808: `Gather_MiningT1`
    /// gives Mining 64, `Craft_CookingT1` gives Cooking 4.6).
    pub progression: Option<(String, f64)>,
    /// `CurrencyReward` as its low and high end: a single number is both (`SalvageCoinGrantT2`
    /// 25), a range rolls between them (`EventBagofJuniperBerriesLVL30` `2000-5000`).
    pub coins: (u64, u64),
    /// `TerritoryStanding`: the standing one firing gives the territory the player is in,
    /// before the remote config's multiplier of that territory (Observed, retail newchar
    /// 2026-09-18: two Light Ration crafts of `Craft_CookingT1`, standing 1, gave territory 6
    /// standing 6 under multiplier 3). 0 for an event without one.
    pub territory_standing: f64,
    /// `AchievementId`: the achievement one firing earns (Observed, content bundle 25810808:
    /// `Reward_MountReward_Box_1`, the salvage event of the mount quest's reward box, earns
    /// `AwardAchievement_Mount_Horse_1`, the achievement that owns the horse `Mount_Horse_1`).
    pub achievement: Option<String>,
    /// `LootLimitID`: the loot limit each firing counts 1 on (the mount foods'
    /// `Mount_FoodDailyXP_Limit`, 3 a day). Inferred from the column names: a firing at the
    /// limit grants nothing and fires `limit_reached` instead.
    pub loot_limit: Option<String>,
    /// `LootLimitReachedGameEventID`: the event a firing at the limit fires
    /// (`Mount_FoodDailyXP_LimitReached`, `Riding` 0).
    pub limit_reached: Option<String>,
    /// `FactionReputation`: the reputation one firing gives the player's faction (Observed,
    /// content bundle 25810808: 581 events give reputation or tokens, the faction missions and
    /// rank quests among them).
    pub faction_reputation: f64,
    /// `FactionTokens`: the tokens one firing gives the player's faction's currency
    /// (`98_M_0001_RankUp_success`, the first Marauder rank quest, 100).
    pub faction_tokens: f64,
    /// `FactionInfluenceAmount`: the influence one firing gives the player's faction in the
    /// territory of its mission (Observed, content bundle 25810808: the PvP faction mission
    /// success events, 50 for `PVPFaction-V2_*`, 100 for `PVPFactionV2_*`, 200 for
    /// `PVPFaction+V2_*`, each of `FactionInfluenceSrc` `Missions`). 0 for an event without one.
    pub faction_influence: u64,
    /// `AzothReward` rounded down, paid once on each firing when `AzothRewardChance` is above
    /// 0; 0 otherwise.
    pub azoth: f64,
    /// `PvpXp`: the PvP experience (`PvP_XP`) one firing gives. Observed (retail
    /// `fort_capping_pvp_flagged` 572.179 s): the fort take's `PvP_FortTakeover` (1,000) raised
    /// `PvP_XP` from 1,811 to 2,911 under the player's multiplier, in the bundle of its log entry.
    pub pvp_xp: f64,
    /// `AzothSalt`: the azoth salt (`AzothSalt_Currency`) one firing gives. Observed (the same
    /// bundle): `PvP_FortTakeover` (300, `AzothSaltChance` empty) raised it from 57,479 to 57,779.
    pub azoth_salt: f64,
    /// `StatusEffectId`: the status effect one firing puts on the player. Observed (retail
    /// `20261010-113829-464` 134.328 s): the song's grade event `MusicPerformance_Amazing_Result`
    /// added `MusicPerformance_Amazing_Celebration` (3 s) and the picked reward event added
    /// `MusicBuff_GatheringYield_T4_Amazing` (3,600 s) to the performer.
    pub status_effect: Option<String>,
    /// `RemoveStatusEffectCategories`, lowercase: the categories of the player's held effects a
    /// firing ends. Observed (the same ledger, 223.289 s): the next song's reward event added
    /// `MusicBuff_GatheringSpeed_T4_Amazing` and ended the `MusicBuff` effect of the song before.
    pub removes_categories: Vec<String>,
}

impl EventGrant {
    /// Its coins, with `below(n)` a random number below `n`.
    pub fn coins_rolled(&self, below: &mut impl FnMut(u32) -> u32) -> u64 {
        rolled_coins(self.coins, below)
    }
}

/// The `AzothRewardChance` at or below which an event pays no azoth.
const NO_AZOTH_CHANCE: f64 = 0.0;
/// The azoth of an event that pays none.
const NO_AZOTH: f64 = 0.0;

/// Whether a `GameEventData` row pays azoth, by its `AzothRewardChance` `chance`: a chance
/// above 0 does, an empty cell or 0 does not. The chance is a gate, not a roll: the `KillEvent`
/// entry (chance 0.07) of the kill of retail `CTF01` 82.1 s listed azoth 15 (Observed). Every
/// quest gain of the run 15 quest captures came from a row of chance 1 (Observed; 37.5 gave 37
/// in 3 cases). Inferred: an empty cell pays none (no catacombs kill, `CatacombsKillEvent_*`
/// with an empty cell, showed azoth). Unknown: no retail capture holds a turn-in of a row with an
/// empty cell and a reward (the faction `S_*quest*_success` rows, `Mission_Success_*_T1`) or of
/// chance 0 (`9901_MSQ_TheHermit_success`, 12.5).
pub fn pays_azoth(chance: Option<f64>) -> bool {
    chance.is_some_and(|chance| chance > NO_AZOTH_CHANCE)
}

/// The azoth an event pays from its `AzothReward` cell `reward` and `AzothRewardChance`
/// `chance`: the reward rounded down when it pays ([`pays_azoth`]), up to the wallet's cap
/// (Observed, run 15 quest captures: `Azoth_Currency` rose by the floor of `AzothReward`, 37 for
/// 37.5; datasheet row `99B_MSQ_01_searchwalsham_success`: 50 with chance 1).
fn azoth_of(reward: Option<&str>, chance: Option<f64>) -> f64 {
    if pays_azoth(chance) {
        number_of::<f64>(reward).floor()
    } else {
        NO_AZOTH
    }
}

/// The grant of every game event by lowercase event id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventGrants {
    by_id: HashMap<String, EventGrant>,
    /// The token currency of each faction reputation (`CategoricalProgressionData` rows of
    /// `ProgressionType` `FactionReputation`: their `ProgressionCurrencyId`, `CovenantTokens` of
    /// `Covenant`), by lowercase reputation id.
    faction_currencies: HashMap<String, String>,
}

/// The `ProgressionType` of a faction's reputation.
const FACTION_REPUTATION_TYPE: &str = "FactionReputation";

/// A `CurrencyReward` cell as its low and high end; `(0, 0)` for an empty or other cell.
fn coin_range(cell: Option<&str>) -> (u64, u64) {
    let Some(text) = cell.map(str::trim).filter(|text| !text.is_empty()) else {
        return (0, 0);
    };
    match text.split_once(RANGE_SEPARATOR) {
        Some((low, high)) => {
            let low = number_of::<u64>(Some(low));
            (low, number_of::<u64>(Some(high)).max(low))
        }
        None => {
            let coins = number_of(Some(text));
            (coins, coins)
        }
    }
}

impl EventGrants {
    /// The grants of `GameEventData` in `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .game_event_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    let progression = row
                        .categorical_progression_id
                        .clone()
                        .filter(|id| !id.is_empty())
                        .zip(row.categorical_progression_reward)
                        .filter(|(_, amount)| *amount > 0.0);
                    (
                        row.event_id.clone(),
                        EventGrant {
                            progression,
                            coins: coin_range(row.currency_reward.as_deref()),
                            territory_standing: number_of(row.territory_standing.as_deref()),
                            achievement: row
                                .achievement_id
                                .clone()
                                .filter(|id| !id.trim().is_empty()),
                            loot_limit: row
                                .loot_limit_id
                                .clone()
                                .filter(|id| !id.trim().is_empty()),
                            limit_reached: row
                                .loot_limit_reached_game_event_id
                                .clone()
                                .filter(|id| !id.trim().is_empty()),
                            // Reputation and tokens of a few hundred.
                            faction_reputation: row.faction_reputation.unwrap_or_default() as f64,
                            faction_tokens: row.faction_tokens.unwrap_or_default() as f64,
                            faction_influence: row
                                .faction_influence_amount
                                .and_then(|amount| u64::try_from(amount).ok())
                                .unwrap_or_default(),
                            azoth: azoth_of(row.azoth_reward.as_deref(), row.azoth_reward_chance),
                            // PvP experience and salt of a few thousand.
                            pvp_xp: row.pvp_xp.unwrap_or_default() as f64,
                            azoth_salt: row.azoth_salt.unwrap_or_default() as f64,
                            status_effect: row
                                .status_effect_id
                                .clone()
                                .filter(|id| !id.trim().is_empty()),
                            removes_categories: crate::status_effects::names(
                                row.remove_status_effect_categories.as_deref(),
                            ),
                        },
                    )
                }),
        )
        .with_faction_currencies(
            tables
                .categorical_progression_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.progression_type.as_deref() == Some(FACTION_REPUTATION_TYPE))
                .filter_map(|row| {
                    Some((
                        row.categorical_progression_id.clone(),
                        row.progression_currency_id.clone()?,
                    ))
                }),
        )
    }

    /// The same grants with `currencies` (reputation id, token currency id).
    #[must_use]
    pub fn with_faction_currencies(
        mut self,
        currencies: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.faction_currencies = currencies
            .into_iter()
            .map(|(reputation, tokens)| (reputation.to_lowercase(), tokens))
            .collect();
        self
    }

    /// The token currency of faction reputation `reputation` (any case).
    pub fn faction_currency(&self, reputation: &str) -> Option<&str> {
        self.faction_currencies
            .get(&reputation.to_lowercase())
            .map(String::as_str)
    }

    /// The grants of `events` (event id, grant); the first row of an id wins.
    pub fn build(events: impl IntoIterator<Item = (String, EventGrant)>) -> Self {
        let mut by_id = HashMap::new();
        for (id, grant) in events {
            by_id.entry(id.to_lowercase()).or_insert(grant);
        }
        Self {
            by_id,
            faction_currencies: HashMap::new(),
        }
    }

    /// The grant of event `id` (any case).
    pub fn get(&self, id: &str) -> Option<&EventGrant> {
        self.by_id.get(&id.to_lowercase())
    }
}

/// The experience of a mob kill by the mob's level: `RewardData.KillExperience` (Observed,
/// content bundle 25810808: 10 at level 1, 11 at level 2). Retail gave 20 for each level 1 kill
/// of the tutorial (tutorial note, section 8): this base times
/// `javelin.xp-multipliers.character` 2 (Inferred).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillExperience {
    by_level: HashMap<u32, u32>,
}

impl KillExperience {
    /// The kill experience of `RewardData` in `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .reward_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.level, row.kill_experience)),
        )
    }

    /// The kill experience of `rows` (level, points); the first row of a level wins, and rows
    /// out of range are left out.
    pub fn build(rows: impl IntoIterator<Item = (i64, i64)>) -> Self {
        let mut by_level = HashMap::new();
        for (level, points) in rows {
            if let (Ok(level), Ok(points)) = (u32::try_from(level), u32::try_from(points)) {
                by_level.entry(level).or_insert(points);
            }
        }
        Self { by_level }
    }

    /// The experience of a kill of a level `level` mob, before the multipliers.
    pub fn of(&self, level: u32) -> Option<u32> {
        self.by_level.get(&level).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_gives_its_coins_experience_and_item() {
        let rewards = Rewards::build([(
            "01_skinningknife_success".to_owned(),
            Reward {
                coins: number_of(Some("225")),
                experience: number_of(Some("275")),
                item: Some(("QuestReward_MB_Meat_Pouch".to_owned(), 1)),
                whisper: None,
            },
        )]);
        let reward = rewards
            .rolled("01_SkinningKnife_Success", &mut |_| 0)
            .expect("reward");
        assert_eq!(reward.coins, 225);
        assert_eq!(reward.experience, 275);
        assert_eq!(number_of::<u64>(Some("")), 0);
        assert!(rewards.rolled("other", &mut |_| 0).is_none());
        assert_eq!(
            rewards.item_of("01_SKINNINGKNIFE_success"),
            Some("QuestReward_MB_Meat_Pouch")
        );
        assert_eq!(rewards.item_of("other"), None);
        assert_eq!(
            rewards
                .reward_of("01_SkinningKnife_SUCCESS")
                .map(|reward| reward.experience),
            Some(275)
        );
        assert!(rewards.reward_of("other").is_none());
    }

    #[test]
    fn a_reward_of_a_coin_range_rolls_in_it_each_time() {
        let rewards = Rewards::of([(
            "EventBagofJuniperBerriesLVL30".to_owned(),
            Reward::default(),
            coin_range(Some("2000-5000")),
        )]);
        let mut asked = Vec::new();
        let low = rewards
            .rolled("eventbagofjuniperberrieslvl30", &mut |below| {
                asked.push(below);
                0
            })
            .expect("reward");
        let high = rewards
            .rolled("eventbagofjuniperberrieslvl30", &mut |below| below - 1)
            .expect("reward");
        assert_eq!((low.coins, high.coins), (2000, 5000));
        assert_eq!(asked, [3001], "every coin of the range may come");
    }

    #[test]
    fn an_event_grants_its_progression_and_a_coin_range() {
        assert_eq!(coin_range(Some("25")), (25, 25));
        assert_eq!(coin_range(Some("2000-5000")), (2000, 5000));
        assert_eq!(coin_range(Some("")), (0, 0));
        assert_eq!(coin_range(None), (0, 0));
        let grants = EventGrants::build([
            (
                "Gather_MiningT1".to_owned(),
                EventGrant {
                    progression: Some(("Mining".to_owned(), 64.0)),
                    coins: (0, 0),
                    territory_standing: 0.0,
                    achievement: None,
                    ..EventGrant::default()
                },
            ),
            (
                "EventBagofJuniperBerriesLVL30".to_owned(),
                EventGrant {
                    progression: None,
                    coins: coin_range(Some("2000-5000")),
                    territory_standing: number_of(Some("1")),
                    achievement: None,
                    ..EventGrant::default()
                },
            ),
        ]);
        let mining = grants.get("gather_miningt1").expect("mining");
        assert_eq!(mining.progression, Some(("Mining".to_owned(), 64.0)));
        let bag = grants.get("EVENTBAGOFJUNIPERBERRIESLVL30").expect("bag");
        assert_eq!(bag.coins_rolled(&mut |_| 0), 2000);
        assert_eq!(bag.coins_rolled(&mut |below| below - 1), 5000);
        assert_eq!(bag.territory_standing, 1.0);
        assert_eq!(mining.territory_standing, 0.0);
        assert!(grants.get("other").is_none());
    }

    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn the_retail_take_and_song_events_grant_pvp_salt_and_effects() {
        let bundle =
            crate::bundle::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let grants = EventGrants::from_tables(&bundle.tables);
        let fort = grants.get("PvP_FortTakeover").expect("fort");
        assert_eq!((fort.pvp_xp, fort.azoth_salt), (1_000.0, 300.0));
        assert_eq!(fort.loot_limit.as_deref(), Some("PvP_FortTakeover_Limit"));
        let tower = grants.get("PvP_InfluenceTowerTakeover").expect("tower");
        assert_eq!((tower.pvp_xp, tower.azoth_salt), (500.0, 150.0));
        let buff = grants.get("MusicReward_Amazing_Buff_05").expect("buff");
        assert_eq!(
            buff.status_effect.as_deref(),
            Some("MusicBuff_GatheringYield_T4_Amazing")
        );
        assert_eq!(buff.removes_categories, ["musicbuff"]);
        let grade = grants
            .get("MusicPerformance_Amazing_Result")
            .expect("grade");
        assert_eq!(
            grade.status_effect.as_deref(),
            Some("MusicPerformance_Amazing_Celebration")
        );
        assert!(grade.removes_categories.is_empty());
    }

    #[test]
    fn a_chance_above_0_pays_azoth_and_an_empty_or_0_chance_does_not() {
        // `KillEvent` 0.07 listed azoth (retail `CTF01` 82.1 s); chance 1 quest rows paid (run 15).
        assert!(pays_azoth(Some(0.07)));
        assert!(pays_azoth(Some(1.0)));
        // `CatacombsKillEvent_*` (empty, Inferred); `9901_MSQ_TheHermit_success` (0, Unknown).
        assert!(!pays_azoth(None));
        assert!(!pays_azoth(Some(0.0)));
    }

    #[test]
    fn an_event_pays_its_azoth_rounded_down_only_with_a_chance() {
        assert_eq!(azoth_of(Some("50"), Some(1.0)), 50.0);
        assert_eq!(azoth_of(Some("37.5"), Some(1.0)), 37.0);
        assert_eq!(azoth_of(Some("12.5"), Some(0.0)), 0.0);
        assert_eq!(azoth_of(Some("25"), None), 0.0);
        assert_eq!(azoth_of(None, Some(1.0)), 0.0);
    }

    #[test]
    fn a_kill_gives_the_experience_of_the_mob_level() {
        let kills = KillExperience::build([(1, 10), (2, 11), (1, 99), (-1, 5)]);
        assert_eq!(kills.of(1), Some(10), "the first row of a level wins");
        assert_eq!(kills.of(2), Some(11));
        assert_eq!(kills.of(3), None);
    }
}
