// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells that an effect casts as it comes on a mob (`CastSpell`): the siphon of the grave
//! digger, the trail of a rush, the balls that the whirl of the fire champion throws.
//!
//! Observed (retail): the spell of an effect stands at its holder (`AI_Naga_AngryEarth_PoisonPool`
//! and four more, 0.01 m) and lasts by its own `Duration`, not by the short effect that casts it:
//! that pool 25 s, `AI_Sandstorm_Sunspots` 20 s. One with a `Duration` of -1 stands as long as the
//! effect does.

use nw_content::status_effects::StatusEffectRule;

use super::mob_buff_areas::BuffArea;
use super::pulses::Pulses;
use super::*;
use crate::mob_ai::ThrowAim;

/// the spells of the vampires' meal, which has its own rule
const MEAL_SPELLS: [&str; 4] = [
    "AI_Upyr_SpawnTaggedEntity",
    "AI_Upyr_Meatbag_SpawnTaggedEntity",
    "AI_Upyr_Consumed_Green_Meatbag",
    "AI_Upyr_Consumed_Purple_Meatbag",
];

impl SimWorld {
    /// the effects `applied`, that came on mob `mob`, cast their spells at `now_ms`
    pub(in crate::world) fn cast_mob_effects(&mut self, mob: u64, applied: &[u32], now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        for effect in applied {
            if let Some(rule) = content.status_effects.get(*effect) {
                self.cast_effect_spell(mob, rule, now_ms);
            }
        }
    }

    /// Casts the spell of `effect`, that came on mob `mob`, at `now_ms`. One that lasts as long as
    /// the effect is not cast again while it stands. An effect that a player gave casts none here:
    /// its spell is the player's; nor does one whose spell goes from target to target.
    pub(super) fn cast_effect_spell(&mut self, mob: u64, effect: &StatusEffectRule, now_ms: u64) {
        let data = std::sync::Arc::clone(&self.combat.data);
        let is_meal = |id: &str| MEAL_SPELLS.iter().any(|meal| meal.eq_ignore_ascii_case(id));
        let Some(spell) = effect
            .cast_spell
            .as_deref()
            .and_then(|spell| data.spell_by_id(spell))
            .filter(|spell| !spell.place.jumps && !is_meal(&spell.row.id))
        else {
            return;
        };
        let held = self.mob_effects.get(&mob);
        let giver = held.and_then(|held| held.source_of(effect.crc));
        let giver = giver.unwrap_or(mob);
        if self.player_by_number(giver).is_some() {
            return;
        }
        let is_givers = !effect.target_owns_spell && self.mob_lives(giver);
        let owner = if is_givers { giver } else { mob };
        let Some(at) = self.mobs.get(mob).map(|state| state.position) else {
            return;
        };
        let yaw = self.mobs.facing(mob).unwrap_or_default();
        if spell.row.thrown.is_some() {
            let cast = SpellCast {
                spell: spell.row.id.clone(),
                target: None,
                aim: false,
                throw: ThrowAim::default(),
                weapon: None,
                table: None,
            };
            self.throw_mob_spell((owner, at, yaw), spell, &cast, now_ms);
            return;
        }
        let endless = spell.row.lasting_ms().is_none()
            && (spell.row.has_volumes() || spell.row.trail.is_some());
        let lasts = spell.place.lasts_as_effect || endless;
        let held_by = (mob, effect.crc);
        if lasts && self.spell_areas.iter().any(|area| area.is_held_by(held_by)) {
            return;
        }
        let place = beside(at, yaw, spell.place.offset_m);
        let Some(area) = self.mob_spell_area(owner, spell, None, (place, now_ms)) else {
            return;
        };
        let area = SpellArea {
            held_off_m: [place.x - at.x, place.y - at.y, place.z - at.z],
            yaw,
            ..area
        };
        let area = if owner == mob {
            area
        } else {
            area.held_by(AreaHolder::Target(mob))
        };
        self.open_spell_area(if !lasts {
            SpellArea {
                ends_with_reset: true,
                ..area
            }
        } else if owner == mob && spell.row.has_volumes() && spell.row.status_effects.is_empty() {
            SpellArea {
                buff: Some(BuffArea::Pulses(Pulses { effect: effect.crc })),
                ends_ms: u64::MAX,
                ..area
            }
        } else {
            SpellArea {
                while_effect: Some(held_by),
                ends_ms: u64::MAX,
                ..area
            }
        });
    }

    /// whether mob `mob` lives and holds effect `effect`
    pub(super) fn mob_holds(&self, (mob, effect): (u64, u32)) -> bool {
        let held = self.mob_effects.get(&mob);
        held.is_some_and(|held| held.holds(effect)) && self.mob_lives(mob)
    }
}

impl SpellArea {
    /// whether it stands as long as the mob of `held_by` holds the effect of it
    fn is_held_by(&self, held_by: (u64, u32)) -> bool {
        let (mob, effect) = held_by;
        let by_buff =
            |buff: &BuffArea| matches!(buff, BuffArea::Pulses(own) if own.effect == effect);
        self.while_effect == Some(held_by)
            || (self.source == mob && self.buff.as_ref().is_some_and(by_buff))
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::status_effects::EffectSourceRow;

    use super::super::mob_buff_areas::tests::{mob, spell};
    use super::super::tests::mob_spell;
    use super::*;
    use crate::combat::test_support::{test_data_of, test_source};
    use crate::config::TICK_MS;
    use crate::world::passives::tests::{effect_row, fighting_mob, row};
    use crate::world::tests::NOW;

    const POOL: &str = "AI_Naga_AngryEarth_PoisonPool";
    const POOL_MS: u64 = 25_000;
    const TURRET: &str = "Dungeon_BrimstoneSands00_SunTurretAlert";
    const PLAYER: u64 = 1;

    /// a mob, with an effect of 1 s that casts the pool of 25 s and one that casts a spell with no
    /// end of its own
    fn world() -> SimWorld {
        let ability = row(serde_json::json!({ "ability_id": "Test_Ability", "on_hit": true }));
        let casts = |id: &str| EffectSourceRow {
            cast_spell: Some(id.to_owned()),
            base_duration_s: Some(1.0),
            ..effect_row(id)
        };
        let pool = spell(POOL, Some(3.0), 25_000, &[]);
        let turret = spell(TURRET, Some(3.0), -1, &[]);
        let effects = vec![casts(POOL), casts(TURRET)];
        let mut world = fighting_mob(ability, Vec::new(), effects);
        let as_effect = SpellPlace {
            lasts_as_effect: true,
            ..SpellPlace::default()
        };
        let mut source = test_source();
        source.mob_spells.extend([
            mob_spell(pool, false, SpellPlace::default()),
            mob_spell(turret, false, as_effect),
        ]);
        world.combat.data = std::sync::Arc::new(test_data_of(source));
        world
    }

    fn give(world: &mut SimWorld, effect: &str, source: u64) {
        let rules = world.content.status_effects.clone();
        let server_ms = world.server_ms;
        let held = world.mob_effects.entry(mob()).or_default();
        assert!(held.add_by_id(&rules, effect, 1.0, source, server_ms));
        world.cast_mob_effects(mob(), &[lowercase_crc32(effect)], NOW);
    }

    /// Retail (14 pools of three recordings): 25 s, from an effect of 1 s
    #[test]
    fn a_spell_of_a_short_effect_stands_its_own_time() {
        let mut world = world();
        give(&mut world, POOL, mob());
        let effects = world.mob_effects.get_mut(&mob()).expect("effects");
        effects.remove(lowercase_crc32(POOL));
        world.tick_spell_areas(NOW + POOL_MS - 1);
        assert_eq!(world.spell_areas.len(), 1);
        world.tick_spell_areas(NOW + POOL_MS);
        assert!(world.spell_areas.is_empty());
    }

    /// Retail: 237 alerts of the turrets stood 0.05 to 1 s, as long as their effect
    #[test]
    fn a_spell_without_an_end_stands_as_long_as_its_effect() {
        let mut world = world();
        give(&mut world, TURRET, mob());
        give(&mut world, TURRET, mob());
        world.tick_spell_areas(NOW);
        assert_eq!(world.spell_areas.len(), 1, "once");
        let effects = world.mob_effects.get_mut(&mob()).expect("effects");
        effects.remove(lowercase_crc32(TURRET));
        world.tick_spell_areas(NOW + TICK_MS);
        assert!(world.spell_areas.is_empty());
    }

    #[test]
    fn the_effect_of_a_player_casts_nothing_as_the_mob() {
        let mut world = world();
        give(&mut world, POOL, PLAYER);
        assert!(world.spell_areas.is_empty());
    }
}
