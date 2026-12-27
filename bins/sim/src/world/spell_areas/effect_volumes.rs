// SPDX-License-Identifier: AGPL-3.0-or-later
//! The volumes of a slice that give status effects ([`GiftVolume`]), for the spells of mobs and game
//! modes: the gas of Fulgoris, the pools of the naga, the ice that takes the immunity of its
//! commander. Client code: the enter handler `FUN_143fe6ca0` takes the volume's removes off
//! (`FUN_143ff3af0`), then gives its effects (`FUN_143fe7660`), and asks for no friend and no foe:
//! only the collision filter of the volume picks who.
//!
//! The spells of players keep to the row of their spell and the areas of
//! [`super::super::effect_areas`].

use nw_content::player_abilities::GiftVolume;
use nw_world::effect_areas::AreaRules;

use super::super::effect_areas::{self, Giver};
use super::pulses::{Placed, came_on};
use super::*;

/// who stands in the volumes of an area that give effects
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct GiftRuns {
    /// the last tick of the area
    last_ms: Option<u64>,
    /// by volume
    inside: Vec<Vec<effect_areas::Inside<u64>>>,
}

impl SimWorld {
    /// the volumes of `area` give their effects to who stands in them at `now_ms`
    pub(super) fn gift_pass(&mut self, area: &mut SpellArea, now_ms: u64) {
        if area.spell.gifts.is_empty() {
            return;
        }
        let since_ms = |at_ms: u64| at_ms.saturating_sub(area.starts_ms);
        let (is_ms, end_ms) = (since_ms(now_ms), area.pulses_end_ms().map(since_ms));
        let was_ms = area.given.last_ms.map(since_ms);
        let until_ms = end_ms.map_or(is_ms, |end_ms| end_ms.min(is_ms));
        let over = area.pulses_over(now_ms);
        area.given.last_ms = Some(now_ms);
        let frame = self.area_frame(area);
        let gifts = std::mem::take(&mut area.spell.gifts);
        let mut inside = std::mem::take(&mut area.given.inside);
        inside.resize_with(gifts.len(), Vec::new);
        for (gift, inside) in gifts.iter().zip(&mut inside) {
            let is_on = (!over && gift.is_on(is_ms)) || came_on(gift.from_ms, was_ms, until_ms);
            if !is_on && inside.is_empty() {
                continue;
            }
            let pose = gift.area.path.pose_at(is_ms.saturating_sub(gift.from_ms));
            let placed = pose
                .filter(|_| is_on)
                .map(|pose| frame.then_local(&pose))
                .and_then(|at| Placed::of(&gift.area.shape, at, at));
            let present = placed.map_or_else(Vec::new, |placed| {
                self.targets_met(&area.caster, &gift.area.hits, &placed)
            });
            self.give_in_volume(area, gift, (inside, &present), now_ms);
        }
        area.spell.gifts = gifts;
        area.given.inside = inside;
    }

    /// `area` goes at `now_ms`: nobody stands in its volumes any more
    pub(super) fn end_gifts(&mut self, area: &SpellArea, now_ms: u64) {
        let mut inside = area.given.inside.clone();
        for (gift, inside) in area.spell.gifts.iter().zip(&mut inside) {
            self.give_in_volume(area, gift, (inside, &[]), now_ms);
        }
    }

    /// `present` stand in the volume `gift` of `area` at `now_ms`, and `inside` did before
    fn give_in_volume(
        &mut self,
        area: &SpellArea,
        gift: &GiftVolume,
        (inside, present): (&mut Vec<effect_areas::Inside<u64>>, &[u64]),
        now_ms: u64,
    ) {
        let rules = AreaRules {
            remove_on_exit: gift.area.remove_on_exit,
            initial_delay_ms: gift.area.initial_delay_ms,
            reapply_ms: gift.area.reapply_ms,
        };
        let done = effect_areas::step(inside, present, rules, now_ms);
        let giver = Giver::Caster {
            source: area.source,
            hit_amount: area.hit_amount,
        };
        self.give_bodies((&gift.area.effects, &gift.area.removes), giver, &done);
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::player_abilities::{PulsePath, PulseShape, PulseTargets};
    use nw_content::player_attacks::ShapeKind;
    use nw_content::slice_signals::SignalArea;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell, stand};
    use super::super::tests::mob_spell;
    use super::*;
    use crate::world::passives::tests::{effect_row, fighting_mob, row};
    use crate::world::tests::NOW;

    const GAS: &str = "Test_Gas";
    const SHIELD: &str = "Test_Shield";
    /// the first delay of the gas of Fulgoris
    const DELAY_MS: u64 = 500;
    const ON_MS: u64 = 1_000;
    const OFF_MS: u64 = 4_000;
    const RADIUS_M: f32 = 4.0;

    fn volume(effects: &[&str], removes: &[&str], hits: PulseTargets) -> GiftVolume {
        let owned = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        GiftVolume {
            from_ms: ON_MS,
            until_ms: Some(OFF_MS),
            area: SignalArea {
                entity: 1,
                effects: owned(effects),
                removes: owned(removes),
                remove_on_exit: true,
                initial_delay_ms: DELAY_MS,
                reapply_ms: DELAY_MS,
                hits,
                shape: PulseShape::Solid(ShapeKind::Sphere { radius_m: RADIUS_M }),
                path: PulsePath::default(),
            },
        }
    }

    /// a spell with `gift` on the mob from [`NOW`] on, player 1 in it
    fn gas(gift: GiftVolume) -> SimWorld {
        let ability = row(serde_json::json!({ "ability_id": "Test_Ability", "on_hit": true }));
        let effects = vec![effect_row(GAS), effect_row(SHIELD)];
        let mut world = fighting_mob(ability, Vec::new(), effects);
        let own = SpellRow {
            gifts: vec![gift],
            ..spell("Test_Gas_Spell", None, 10_000, &[])
        };
        let at = mob_at(&world);
        stand(&mut world, at);
        let own = mob_spell(own, false, SpellPlace::default());
        world.cast_mob_spell(mob(), &own, None, (at, NOW));
        world
    }

    fn holds(world: &mut SimWorld, effect: &str) -> bool {
        let player = world.player_by_number(1).expect("player");
        let player = world.world.get::<Player>(player).expect("player");
        player.status_effects.holds(lowercase_crc32(effect))
    }

    /// Client data (the gas of Fulgoris): the first effects 0.5 s after the step in, off with the
    /// step out, and none before the volume is on
    #[test]
    fn a_volume_gives_after_its_delay_and_takes_back_on_the_way_out() {
        let mut world = gas(volume(&[GAS], &[], PulseTargets::Players));
        let at = |world: &mut SimWorld, after_ms: u64| {
            world.tick_spell_areas(NOW + after_ms);
            holds(world, GAS)
        };
        assert!(!at(&mut world, 0));
        assert!(!at(&mut world, ON_MS));
        assert!(!at(&mut world, ON_MS + DELAY_MS - 1));
        assert!(at(&mut world, ON_MS + DELAY_MS));
        let out = off(mob_at(&world), [3.0 * RADIUS_M, 0.0, 0.0]);
        stand(&mut world, out);
        assert!(!at(&mut world, ON_MS + DELAY_MS + 100));
        let inside = mob_at(&world);
        stand(&mut world, inside);
        at(&mut world, 2_000);
        assert!(at(&mut world, 2_000 + DELAY_MS));
        assert!(!at(&mut world, OFF_MS), "the volume is off");
    }

    #[test]
    fn the_effects_of_a_volume_go_with_the_death_of_its_mob() {
        let endless = GiftVolume {
            until_ms: None,
            ..volume(&[GAS], &[], PulseTargets::Players)
        };
        let mut world = gas(endless);
        world.tick_spell_areas(NOW + ON_MS);
        world.tick_spell_areas(NOW + ON_MS + DELAY_MS);
        assert!(holds(&mut world, GAS));
        world.spell_areas[0].ends_with_caster = true;
        kill(&mut world);
        world.tick_spell_areas(NOW + ON_MS + 2 * DELAY_MS);
        assert!(!holds(&mut world, GAS));
        assert!(world.spell_areas.is_empty());
    }

    /// Client data (`AI_Ice_Commander_Destroy_Icicle`): a volume that only takes an effect off
    #[test]
    fn a_volume_takes_an_effect_off_who_steps_in() {
        let now = GiftVolume {
            from_ms: 0,
            ..volume(&[], &[SHIELD], PulseTargets::Players)
        };
        let mut world = gas(now);
        let player = world.player_by_number(1).expect("player");
        let giver = SpellGiver::plain(mob(), 0.0);
        world.spell_effects_on_player(player, &[SHIELD.to_owned()], giver, false);
        assert!(holds(&mut world, SHIELD));
        world.tick_spell_areas(NOW);
        world.tick_spell_areas(NOW + DELAY_MS);
        assert!(!holds(&mut world, SHIELD));
    }
}
