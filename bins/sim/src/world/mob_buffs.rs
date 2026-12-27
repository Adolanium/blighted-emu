// SPDX-License-Identifier: AGPL-3.0-or-later
//! The buffs of new mobs: each mob rolls the buff buckets of its vitals row and of its point
//! spawner once per life ([`nw_content::buff_buckets::BuffBuckets::of_spawn`]), holds the status
//! effects, and shows them and the health they give from its first card on.
//!
//! In a mutated run the mutation's buckets stand in place of the mob's own
//! ([`MutationCatalog::replaces_buckets`]).

use std::sync::Arc;

use nw_content::mutations::MutationCatalog;

use super::SimWorld;

impl SimWorld {
    /// Rolls the buffs of the mobs made since the last call, and what their slices set up stands. An instance waits for its first
    /// player, who brings the mutation of the run.
    pub(super) fn buff_new_mobs(&mut self) {
        if self.instance_run.is_some() && self.by_connection.is_empty() {
            return;
        }
        let made = self.mobs.take_made();
        if made.is_empty() {
            return;
        }
        for entity in made {
            self.buff_mob(entity);
            self.set_up_own_things(entity);
        }
        self.share_mob_effects();
    }

    /// Rolls the buffs of mob `entity`; none for a mob without a bucket.
    fn buff_mob(&mut self, entity: u64) {
        let content = Arc::clone(&self.content);
        let Some(vitals) = self.mobs.vitals_of(entity) else {
            return;
        };
        if self.instance_mutation().is_some()
            && MutationCatalog::replaces_buckets(content.kill_rewards.creature_type(vitals))
        {
            return;
        }
        let dice = &mut self.dice;
        let effects = content.buff_buckets.of_spawn(
            vitals,
            self.mobs.spawner_buckets(entity),
            &mut |below| dice.below(below),
        );
        if effects.is_empty() {
            return;
        }
        let held = self.mob_effects.entry(entity).or_default();
        for effect in effects {
            held.add_by_id(
                &content.status_effects,
                &effect.status_id,
                effect.potency,
                entity,
                self.server_ms,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::buff_buckets::{BuffBuckets, SpawnerBuckets};
    use nw_content::generated::Tables;
    use nw_content::status_effects::StatusEffectRules;
    use nw_content::table::Table;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_sim_core::Health;
    use nw_sim_core::test_support::NoGround;

    use super::*;
    use crate::combat::test_support::TEST_MOB;
    use crate::combat::tests::test_combat;
    use crate::mobs::mob_entity;
    use crate::player_content::PlayerContent;
    use crate::world::WorldIds;
    use crate::world::tests::{CELL_M, NOW, settings, slot, table as cells, test_spawn, tick};

    const HEALTH_BUFF: &str = "Test_Health_Buff";
    const SPAWNER_BUFF: &str = "Test_Spawner_Buff";
    const SPAWNER_BUCKET: &str = "Test_Spawner_Bucket";
    const HEALTH_MOD: f64 = 0.25;
    const PLAYERS: u32 = 1;

    fn table<T: serde::de::DeserializeOwned>(rows: serde_json::Value) -> Vec<Table<T>> {
        vec![Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows: serde_json::from_value(rows).expect("rows"),
        }]
    }

    /// A world with one mob whose row always rolls [`HEALTH_BUFF`].
    fn world() -> SimWorld {
        let bucket = |id: &str, buff: &str| {
            serde_json::json!({
                "buff_bucket_id": id, "table_type": "AND",
                "buff1": buff, "buff_type1": "StatusEffect", "buff_potency1": 1,
            })
        };
        let always = |id: &str| {
            serde_json::json!({
                "buff_bucket_id": format!("{id}_Probs"), "max_roll": 100, "buff1": "0",
            })
        };
        let own = "Test_Own_Bucket";
        let tables = Tables {
            buff_bucket_data: table(serde_json::json!([
                bucket(own, HEALTH_BUFF),
                always(own),
                bucket(SPAWNER_BUCKET, SPAWNER_BUFF),
                always(SPAWNER_BUCKET),
            ])),
            status_effect_data: table(serde_json::json!([
                { "status_id": HEALTH_BUFF, "max_health_mod": HEALTH_MOD },
                { "status_id": SPAWNER_BUFF },
            ])),
            vitals_base_data: table(serde_json::json!([{
                "vitals_id": TEST_MOB, "buff_buckets": own,
                "can_drop_loot": true, "health_initial": "1", "health_min": 0,
            }])),
            ..Tables::default()
        };
        let content = PlayerContent {
            buff_buckets: BuffBuckets::from_tables(&tables),
            status_effects: StatusEffectRules::from_tables(&tables),
            ..PlayerContent::default()
        };
        let mut combat = test_combat();
        combat.spawns = vec![test_spawn(CELL_M / 2.0)].into();
        let mut world = SimWorld::new(
            settings(PLAYERS as usize, PLAYERS),
            WorldIds::random(0).expect("ids"),
            Arc::new(NoGround),
            slot("sim-a"),
            combat,
            Arc::new(content),
        );
        world.set_table(&cells(&["sim-a"])).expect("table");
        world
    }

    fn holds(world: &SimWorld, entity: u64, effect: &str) -> bool {
        world
            .mob_effects
            .get(&entity)
            .is_some_and(|held| held.holds(lowercase_crc32(effect)))
    }

    fn health(world: &SimWorld, entity: u64) -> u32 {
        world.mobs.get(entity).expect("mob").health.current()
    }

    fn max_health(world: &SimWorld, entity: u64) -> u32 {
        world.mobs.get(entity).expect("mob").health.max()
    }

    /// An effect of a fight raises the max health of a hurt mob and its health with it, and its
    /// end takes both back; a mutation's share adds to it (Observed: 4.75 for 4.5 and 0.25). The
    /// dead stay dead.
    #[test]
    fn an_effect_in_a_fight_moves_the_max_health_of_a_mob() {
        const MUTATED_HEALTH: f64 = 3.5;
        const PLAIN_DAMAGE: f64 = 1.0;
        let mob = mob_entity(0);
        let mut world = world();
        tick(&mut world, NOW);
        let end = |world: &mut SimWorld| {
            let held = world.mob_effects.entry(mob).or_default();
            held.remove(lowercase_crc32(HEALTH_BUFF));
            world.share_mob_effects();
        };
        end(&mut world);
        let plain = max_health(&world, mob);
        let half = plain / 2;
        world.mobs.get_mut(mob).expect("mob").health = Health::at(half, plain);
        let begin = |world: &mut SimWorld| {
            let rules = &world.content.status_effects;
            let held = world.mob_effects.entry(mob).or_default();
            held.add_by_id(rules, HEALTH_BUFF, 1.0, mob, NOW);
            world.share_mob_effects();
        };
        let near = |health: u32, of: u32, factor: f64| {
            (f64::from(health) - f64::from(of) * factor).abs() <= 1.0
        };
        begin(&mut world);
        assert!(near(max_health(&world, mob), plain, 1.0 + HEALTH_MOD));
        assert!(near(health(&world, mob), half, 1.0 + HEALTH_MOD));
        world.mobs.mutate(mob, MUTATED_HEALTH, PLAIN_DAMAGE);
        let both = 1.0 + HEALTH_MOD + MUTATED_HEALTH;
        assert!(near(max_health(&world, mob), plain, both));
        end(&mut world);
        assert!(near(max_health(&world, mob), plain, 1.0 + MUTATED_HEALTH));
        let dead = Health::at(0, plain);
        world.mobs.get_mut(mob).expect("mob").health = dead;
        begin(&mut world);
        assert_eq!(world.mobs.get(mob).expect("mob").health, dead);
    }

    /// A new mob holds its buffs and their health once, however often the beat runs; the buckets
    /// of its spawner come with them.
    #[test]
    fn a_new_mob_rolls_its_buckets_one_time() {
        let mob = mob_entity(0);
        let mut world = world();
        tick(&mut world, NOW);
        assert!(holds(&world, mob, HEALTH_BUFF));
        assert!(!holds(&world, mob, SPAWNER_BUFF));
        let buffed = max_health(&world, mob);
        let plain = f64::from(buffed) / (1.0 + HEALTH_MOD);
        world.buff_new_mobs();
        assert_eq!(max_health(&world, mob), buffed, "not twice");

        let spawned = world
            .mobs
            .spawn_gm(test_spawn(CELL_M / 2.0), None, None)
            .expect("mob");
        assert!((f64::from(max_health(&world, spawned)) - plain).abs() <= 1.0);
        world.mobs.set_gm_buckets(
            spawned,
            SpawnerBuckets {
                ids: vec![SPAWNER_BUCKET.to_owned()],
                replaces_own: true,
            },
        );
        world.buff_new_mobs();
        assert!(holds(&world, spawned, SPAWNER_BUFF));
        assert!(!holds(&world, spawned, HEALTH_BUFF));
        assert!((f64::from(max_health(&world, spawned)) - plain).abs() <= 1.0);
    }
}
