// SPDX-License-Identifier: AGPL-3.0-or-later
//! Soul trials: a player who ended a story trial plays it again as its daily trial
//! ([`nw_content::soul_trials`]). Retail soul trial runs (`Soul-Trial---Tempest-Mind`,
//! `soultrialhealervg`, `Beyond-the-gates-SOUL-TRIAL`) are entered from afar (5039, 5037, 946)
//! and run the trial's daily encounter (`super::dungeon_script::trial_variant`); the trial door's
//! condition admits a player with the daily entry flag and without its done flag.
//!
//! **Inferred** (no capture shows how the server's scheduler grants the flags, nor a daily
//! reset; no ledger has one character on two days): a player who holds a trial's story end
//! achievement and asks to enter that trial gets its daily entry flag, unless it holds the daily
//! done flag; the end of a daily run sets the done flag, takes the entry flag back and fires the
//! reward game event (`DailyTrialIsabellaReward`) through its loot limit. Each reward event
//! counts on `DailySoloTrialLimit` (count 1, `LimitExpireSeconds` 86400) and, at the limit,
//! fires `SoloTrial_DailyDone` instead (data, content bundle 25810808). The done flag clears
//! when the count on the reward's loot limit has ended (the limit's daily reset): the client
//! shows "You can open this Daily Soul Trial in {timeRemaining}".

use bevy_ecs::entity::Entity;

use super::{Player, SimWorld, unix_ns};

impl SimWorld {
    /// Player `entity` asks to enter game mode `crc`: a soul trial it may play today opens for
    /// it (its daily entry flag; module text).
    pub(super) fn open_soul_trial(&mut self, entity: Entity, crc: u32) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(trial) = content
            .instances
            .by_crc(crc)
            .and_then(|mode| content.soul_trials.of(&mode.id))
        else {
            return;
        };
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let rules = &self.achievement_rules;
        let done_ended = player.flow.has_achievement(rules, &trial.done)
            && self.reward_limit_ended(player, &trial.reward_event);
        if done_ended {
            tracing::info!(player = player.number, trial = %trial.game_mode, "soul trial done flag reset");
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player
                    .flow
                    .clear_achievement(&self.achievement_rules, &trial.done);
            }
        }
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let rules = &self.achievement_rules;
        let opens = player.flow.has_achievement(rules, &trial.story_done)
            && !player.flow.has_achievement(rules, &trial.entry)
            && !player.flow.has_achievement(rules, &trial.done);
        if opens {
            let number = player.number;
            tracing::info!(player = number, trial = %trial.game_mode, "soul trial opened");
            let now_ms = self.server_ms;
            self.earn_achievement(number, &trial.entry, now_ms);
        }
    }

    /// The run of this instance sim ended: each player of a soul trial's daily run did it (its
    /// done flag, the entry flag back, the reward game event; module text).
    pub(super) fn soul_trial_ended(&mut self, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(trial) = self
            .instance_run
            .as_ref()
            .and_then(|run| content.soul_trials.of(run.game_mode()))
        else {
            return;
        };
        let rules = &self.achievement_rules;
        let daily: Vec<u64> = {
            let mut query = self.world.query::<&Player>();
            query
                .iter(&self.world)
                .filter(|player| {
                    player.flow.has_achievement(rules, &trial.entry)
                        && !player.flow.has_achievement(rules, &trial.done)
                })
                .map(|player| player.number)
                .collect()
        };
        for number in daily {
            tracing::info!(player = number, trial = %trial.game_mode, "soul trial done");
            self.earn_achievement(number, &trial.done, now_ms);
            if let Some(entity) = self.player_by_number(number)
                && let Some(mut player) = self.world.get_mut::<Player>(entity)
            {
                player
                    .flow
                    .clear_achievement(&self.achievement_rules, &trial.entry);
            }
            self.fire_limited_game_event(number, &trial.reward_event, now_ms);
        }
    }

    /// The count of `player` on the loot limit of reward event `event` has ended (its reset
    /// passed); false for an event without a loot limit or without the limit rules.
    fn reward_limit_ended(&self, player: &Player, event: &str) -> bool {
        let Some(limit) = self
            .content
            .event_grants
            .get(event)
            .and_then(|grant| grant.loot_limit.as_deref())
        else {
            return false;
        };
        self.content.loot_limits.is_some()
            && player.loot.limit_count(limit, unix_ns(self.server_ms)) == 0
    }

    /// Fires game event `event` for player `number` through its loot limit: a firing at the
    /// limit fires the limit's reached event instead ([`Self::limited_firings`]).
    fn fire_limited_game_event(&mut self, number: u64, event: &str, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let grant = content.event_grants.get(event);
        let Some(limit) = grant.and_then(|grant| grant.loot_limit.as_deref()) else {
            self.fire_game_event(number, event, now_ms);
            return;
        };
        if self.limited_firings(number, limit, ONE_FIRING) == ONE_FIRING {
            self.fire_game_event(number, event, now_ms);
        } else if let Some(reached) = grant.and_then(|grant| grant.limit_reached.as_deref()) {
            self.fire_game_event(number, reached, now_ms);
        }
    }
}

/// One firing of a reward event.
const ONE_FIRING: u32 = 1;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::Tables;
    use nw_content::achievements::AchievementIndexes;
    use nw_content::generated::GameModeSchedulerStaticData;
    use nw_content::instances::{InstanceCatalog, InstanceKind};
    use nw_content::soul_trials::SoulTrials;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::level_flow::AchievementRules;
    use crate::world::tests::{join, world_with_spawns};

    const PLAYER: u64 = 51;
    const MODE: &str = "QuestIsabella";
    const STORY_DONE: &str = "Trial_Quest_Isabella_Complete";
    const ENTRY: &str = "DailyTrialIsabella";
    const DONE: &str = "DailyTrialIsabellaComplete";

    /// A world with the Isabella trial, its scheduler row and its three achievements, and a
    /// player in it.
    fn world() -> (SimWorld, Entity, u32) {
        let mode = crate::world::instances::tests::mode(
            MODE,
            "nw_ori_sm_questisabella",
            InstanceKind::SoloTrial,
        );
        let crc = mode.crc;
        let mut tables = Tables::default();
        tables
            .game_mode_scheduler_static_data
            .push(nw_content::table::Table {
                source_path: "javelindata_gamemodescheduler.datasheet".to_owned(),
                unique_id: "GameModeScheduler".to_owned(),
                rows: vec![GameModeSchedulerStaticData {
                    category: "Trial".to_owned(),
                    game_mode_id: MODE.to_owned(),
                    quest_active_achievement_id: "Quest_Isabella_Active".to_owned(),
                    quest_completion_achievement_id: STORY_DONE.to_owned(),
                    scheduled_gm_completion_achievement_id: DONE.to_owned(),
                    scheduled_gm_completion_game_event: "DailyTrialIsabellaReward".to_owned(),
                    scheduled_gm_entry_achievement_id: ENTRY.to_owned(),
                }],
            });
        let indexes = AchievementIndexes::build(
            [(STORY_DONE, 1), (ENTRY, 2), (DONE, 3)].map(|(id, bit)| (id.to_owned(), bit)),
        );
        let mut world = world_with_spawns(Vec::new());
        world.achievement_rules = AchievementRules::of(&indexes, &[]);
        world.content = Arc::new(PlayerContent {
            instances: InstanceCatalog::build([mode]),
            soul_trials: SoulTrials::from_tables(&tables),
            achievements: indexes,
            ..PlayerContent::default()
        });
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        (world, entity, crc)
    }

    fn has(world: &SimWorld, entity: Entity, id: &str) -> bool {
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .flow
            .has_achievement(&world.achievement_rules, id)
    }

    fn set(world: &mut SimWorld, entity: Entity, id: &str) {
        let rules = world.achievement_rules.clone();
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .flow
            .set_achievement(&rules, id);
    }

    #[test]
    fn a_player_who_ended_the_story_trial_gets_its_daily_entry_when_it_asks() {
        let (mut world, entity, crc) = world();
        world.open_soul_trial(entity, crc);
        assert!(!has(&world, entity, ENTRY), "the story trial is not done");
        set(&mut world, entity, STORY_DONE);
        world.open_soul_trial(entity, crc);
        assert!(has(&world, entity, ENTRY), "the daily trial opens");
    }

    /// The daily reward counts on its loot limit; a second firing that day fires the limit's
    /// reached event, and after the limit's reset the done flag clears and the trial opens again.
    #[test]
    fn the_done_flag_clears_when_the_reward_limit_resets() {
        use nw_content::loot_limits::{LimitRow, LootLimitRules, LootLimits};
        use nw_content::resets::{ResetClock, ServerRegion};
        use nw_content::rewards::{EventGrant, EventGrants};
        // Retail rows (content bundle 25810808).
        const REWARD: &str = "DailyTrialIsabellaReward";
        const LIMIT: &str = "DailySoloTrialLimit";
        const REACHED: &str = "SoloTrial_DailyDone";
        const DAILY_COUNT: i64 = 1;
        const DAILY_EXPIRE_S: i64 = 86_400;
        /// Past the next daily reset.
        const TWO_DAYS_MS: u64 = 2 * 86_400_000;
        let (mut world, entity, crc) = world();
        let content = Arc::make_mut(&mut world.content);
        content.event_grants = EventGrants::build([(
            REWARD.to_owned(),
            EventGrant {
                loot_limit: Some(LIMIT.to_owned()),
                limit_reached: Some(REACHED.to_owned()),
                ..EventGrant::default()
            },
        )]);
        content.loot_limits = Some(LootLimitRules {
            limits: LootLimits::build([LimitRow {
                id: LIMIT,
                count_limit: DAILY_COUNT,
                expire_seconds: DAILY_EXPIRE_S,
                max_limit_mult: 0,
                replicated: true,
            }]),
            clock: ResetClock {
                region: ServerRegion::EuCentral,
            },
        });
        set(&mut world, entity, STORY_DONE);
        set(&mut world, entity, DONE);
        let now_ms = world.server_ms;
        world.fire_limited_game_event(PLAYER, REWARD, now_ms);
        world.fire_limited_game_event(PLAYER, REWARD, now_ms);
        let now_ns = unix_ns(world.server_ms);
        let count = |world: &SimWorld, now_ns| {
            world
                .world
                .get::<Player>(entity)
                .expect("player")
                .loot
                .limit_count(LIMIT, now_ns)
        };
        assert_eq!(count(&world, now_ns), 1, "the second firing is held back");
        world.open_soul_trial(entity, crc);
        assert!(has(&world, entity, DONE) && !has(&world, entity, ENTRY));
        world.server_ms += TWO_DAYS_MS;
        world.open_soul_trial(entity, crc);
        assert!(!has(&world, entity, DONE), "the done flag reset");
        assert!(has(&world, entity, ENTRY), "the daily trial opens again");
    }

    #[test]
    fn a_player_who_did_the_daily_trial_gets_no_entry() {
        let (mut world, entity, crc) = world();
        set(&mut world, entity, STORY_DONE);
        set(&mut world, entity, DONE);
        world.open_soul_trial(entity, crc);
        assert!(!has(&world, entity, ENTRY));
    }
}
