// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells that an effect of a mob casts from the player who gets it (`CastSpell`): the ring of
//! an arc, the lightning of the undead shaman, the bomb or the pool that a mark leaves.
//!
//! Observed (retail, 574 casts of 23 such spells): the spell opened at the player (19 of them within
//! a median 0.4 m), was the mob's, or the player's with `TargetOwnsSpell` (106 of 109 rings and
//! explosions, the others of someone out of view), hung on the player with `AttachToOwner` and
//! stayed where it was without.

use super::*;

/// Its spell ends the whole fight (`AI_Boss_Victory_Wipe`), and no retail recording shows it: it
/// casts nothing.
const UNSEEN: &str = "AI_Yonas_TimeBomb";

impl SimWorld {
    /// The effects `applied` (CRC-32 of the lowercase id) came on player `entity`: those that a mob
    /// gave cast their spells at `now_ms`.
    pub(in crate::world) fn cast_player_effects(
        &mut self,
        entity: Entity,
        applied: &[u32],
        now_ms: u64,
    ) {
        let content = std::sync::Arc::clone(&self.content);
        let data = std::sync::Arc::clone(&self.combat.data);
        for effect in applied
            .iter()
            .filter_map(|crc| content.status_effects.get(*crc))
        {
            let spell = effect.cast_spell.as_deref();
            let Some(spell) = spell
                .filter(|_| !effect.id.eq_ignore_ascii_case(UNSEEN))
                .and_then(|spell| data.spell_by_id(spell))
            else {
                continue;
            };
            let Some((player, body)) = self
                .world
                .get::<Player>(entity)
                .zip(self.world.get::<Body>(entity))
            else {
                return;
            };
            let Some(giver) = player.status_effects.source_of(effect.crc) else {
                continue;
            };
            let held = (entity, effect.crc);
            let stands = |area: &SpellArea| area.while_held == Some(held);
            if self.spell_areas.iter().any(stands) {
                continue;
            }
            let number = player.number;
            let yaw = self.mobs.facing(giver).unwrap_or_default();
            let at = beside(body.motion.position(), yaw, spell.place.offset_m);
            let Some(area) = self.mob_spell_area(giver, spell, None, (at, now_ms)) else {
                continue;
            };
            let lasts = spell.place.lasts_as_effect;
            self.open_spell_area(SpellArea {
                owned_by: effect.target_owns_spell.then_some(number),
                while_held: lasts.then_some(held),
                ends_ms: if lasts { u64::MAX } else { area.ends_ms },
                ..area.held_by(AreaHolder::Target(number))
            });
        }
    }

    /// Whether `area` stands with an effect that its player holds no more.
    pub(super) fn lost_its_effect(&self, area: &SpellArea) -> bool {
        area.while_held.is_some_and(|(entity, effect)| {
            let player = self.world.get::<Player>(entity);
            !player.is_some_and(|player| player.status_effects.holds(effect))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::SpellPlace;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};

    use super::super::mob_buff_areas::tests::{off, spell, stand};
    use super::super::tests::mob_spell;
    use super::*;
    use crate::combat::test_support::{test_data_of, test_source};
    use crate::mobs::mob_entity;
    use crate::world::passives::tests::effect_row;
    use crate::world::tests::{CELL_M, NOW, join, table, test_spawn, world_with_spawns};

    const POOL_MARK: &str = "AI_Naga_AngryEarth_Spawn_PoisonPool";
    const POOL: &str = "AI_Naga_AngryEarth_Poison_Pool";
    const CHAIN_MARK: &str = "AI_UndeadShamanCastChain";
    const CHAIN: &str = "Undead_Shaman_Chain_Lightning";
    const ALERT_MARK: &str = "Dungeon_SunTurretAlert";
    const ALERT: &str = "Dungeon_BrimstoneSands00_SunTurretAlert";
    const POOL_MS: i64 = 25_000;
    const MOB_X: f32 = CELL_M / 2.0;
    const PLAYER_AWAY_M: f32 = 6.0;

    fn mob() -> u64 {
        mob_entity(0)
    }

    /// Player 1 near a mob whose effects cast a pool, a chain that hangs on the player, and an alert
    /// that stands as long as its effect; `UNSEEN` casts the pool too.
    fn marked_world() -> SimWorld {
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + PLAYER_AWAY_M);
        let hangs = |id: &str, duration_ms: i64| SpellRow {
            attach_to_owner: true,
            ..spell(id, Some(8.0), duration_ms, &[])
        };
        let alert = SpellPlace {
            lasts_as_effect: true,
            ..SpellPlace::default()
        };
        let mut source = test_source();
        source.mob_spells.extend([
            mob_spell(
                spell(POOL, Some(8.0), POOL_MS, &[]),
                true,
                SpellPlace::default(),
            ),
            mob_spell(hangs(CHAIN, 1_000), false, SpellPlace::default()),
            mob_spell(hangs(ALERT, -1), false, alert),
        ]);
        world.combat.data = Arc::new(test_data_of(source));
        let casts = |id: &str, spell: &str| EffectSourceRow {
            cast_spell: Some(spell.to_owned()),
            base_duration_s: Some(1.0),
            ..effect_row(id)
        };
        let content = Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                casts(POOL_MARK, POOL),
                casts(CHAIN_MARK, CHAIN),
                casts(UNSEEN, POOL),
                EffectSourceRow {
                    target_owns_spell: true,
                    ..casts(ALERT_MARK, ALERT)
                },
            ],
            ..StatusEffectSource::default()
        });
        world.mobs.wake(mob());
        world
    }

    fn player(world: &mut SimWorld) -> Entity {
        world.player_by_number(1).expect("player")
    }

    fn player_at(world: &mut SimWorld) -> Position {
        let entity = player(world);
        let body = world.world.get::<Body>(entity).expect("body");
        body.motion.position()
    }

    /// `giver` puts `effect` on player 1; the spells that are open then.
    fn mark(world: &mut SimWorld, effect: &str, giver: u64) -> Vec<SpellArea> {
        let entity = player(world);
        let content = Arc::clone(&world.content);
        let server_ms = world.server_ms;
        let mut held = world.world.get_mut::<Player>(entity).expect("player");
        assert!(held.status_effects.add_by_id(
            &content.status_effects,
            effect,
            1.0,
            giver,
            server_ms
        ));
        world.run_applied_effects(NOW);
        world.spell_areas.clone()
    }

    /// Retail: the pool stays where the player stood and is the naga's, the lightning goes with the
    /// player and is the shaman's.
    #[test]
    fn a_mark_of_a_mob_casts_its_spell_at_the_player() {
        for (effect, spell, hangs_on) in [(POOL_MARK, POOL, None), (CHAIN_MARK, CHAIN, Some(1))] {
            let mut world = marked_world();
            let at = player_at(&mut world);
            let areas = mark(&mut world, effect, mob());
            let [area] = &areas[..] else {
                panic!("{spell}: {} areas", areas.len());
            };
            assert_eq!(area.spell.id, spell);
            assert_eq!((area.source, area.owned_by), (mob(), None));
            assert_eq!(area.centre, at, "{spell}");
            assert_eq!(world.area_owner(area), hangs_on, "{spell}");
            stand(&mut world, off(at, [0.0, 3.0, 0.0]));
            world.tick_spell_areas(NOW);
            let moved = world.spell_areas[0].centre != at;
            assert_eq!(moved, hangs_on.is_some(), "{spell}");
        }
    }

    /// The mark of a player casts nothing here, nor does the one that ends the whole fight.
    #[test]
    fn only_a_seen_mark_of_a_mob_casts() {
        let own = 1;
        for (effect, giver) in [(POOL_MARK, own), (UNSEEN, mob())] {
            let mut world = marked_world();
            assert!(mark(&mut world, effect, giver).is_empty(), "{effect}");
        }
    }

    /// Retail: 237 alerts stood as long as the light met the player, each the player's own.
    #[test]
    fn an_alert_stands_as_long_as_its_mark() {
        let mut world = marked_world();
        let areas = mark(&mut world, ALERT_MARK, mob());
        assert_eq!(areas[0].owned_by, Some(1));
        assert_eq!(
            mark(&mut world, ALERT_MARK, mob()).len(),
            1,
            "one at a time"
        );
        world.tick_spell_areas(NOW);
        assert_eq!(world.spell_areas.len(), 1);
        let entity = player(&mut world);
        let mut held = world.world.get_mut::<Player>(entity).expect("player");
        held.status_effects.remove(lowercase_crc32(ALERT_MARK));
        world.tick_spell_areas(NOW);
        assert!(world.spell_areas.is_empty());
    }
}
