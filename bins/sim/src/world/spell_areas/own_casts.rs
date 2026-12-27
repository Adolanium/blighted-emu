// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells that the thing of a mob's spell casts by itself ([`SliceCast`]): the thorns under a
//! player that Typhon marked, the beams of the scarab's sun, the blade that the heiress leaves.
//!
//! Observed (retail): each stands where its thing is then, not where that one came (Thorpe's 198
//! puddles, up to 14 m on, as the player ran), and the thing waits its time again after each cast.

use nw_content::player_abilities::{PulseTargets, SliceCast};
use nw_formats::rigid::{Quat, rotate};

use super::pulses::Placed;
use super::*;

/// straight ahead of a thing in its slice
const AHEAD: [f32; 3] = [0.0, 1.0, 0.0];

/// the yaw of a thing turned by `rotation`
fn yaw_of(rotation: Quat) -> f32 {
    let [x, y, _] = rotate(rotation, AHEAD);
    (-x).atan2(y)
}

impl SimWorld {
    /// the thing of `area` casts what is due at `now_ms`
    pub(super) fn own_cast_pass(&mut self, area: &mut SpellArea, now_ms: u64) {
        if area.spell.casts.is_empty() || area.ended {
            return;
        }
        let since_ms = now_ms.saturating_sub(area.starts_ms);
        let casts = std::mem::take(&mut area.spell.casts);
        let mut due_ms = std::mem::take(&mut area.casts_due_ms);
        if due_ms.is_empty() {
            due_ms = casts.iter().map(|cast| cast.from_ms).collect();
        }
        for (cast, due_ms) in casts.iter().zip(&mut due_ms) {
            let over = cast.until_ms.is_some_and(|until_ms| since_ms >= until_ms);
            if over || since_ms < *due_ms || !self.sees_somebody(area, cast) {
                continue;
            }
            *due_ms = cast
                .every_ms
                .map_or(u64::MAX, |every_ms| since_ms.saturating_add(every_ms));
            self.cast_from_thing(area, cast, now_ms);
        }
        area.spell.casts = casts;
        area.casts_due_ms = due_ms;
    }

    /// whether a player stands where the thing of `area` looks for one before it casts `cast`
    fn sees_somebody(&mut self, area: &SpellArea, cast: &SliceCast) -> bool {
        let Some(near) = &cast.near else {
            return true;
        };
        let at = self.area_frame(area).then_local(&near.place);
        Placed::of(&near.shape, at, at).is_some_and(|placed| {
            let met = self.targets_met(&area.caster, &PulseTargets::Players, &placed);
            !met.is_empty()
        })
    }

    /// the thing of `area` casts `cast` at its own place, for the mob of `area`
    fn cast_from_thing(&mut self, area: &SpellArea, cast: &SliceCast, now_ms: u64) {
        let Some(spell) = self.combat.data.spell_by_id(&cast.spell).cloned() else {
            tracing::debug!(spell = %cast.spell, "a thing casts a spell without a row");
            return;
        };
        let thing = self.area_frame(area).then_local(&cast.place);
        let [x, y, z] = thing.translation;
        let yaw = yaw_of(thing.rotation);
        let at = beside(Position { x, y, z }, yaw, spell.place.offset_m);
        if let Some(own) = self.mob_spell_area(area.source, &spell, None, (at, now_ms)) {
            self.open_spell_area(SpellArea { yaw, ..own });
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::player_abilities::{CastNear, PulseShape};
    use nw_content::player_attacks::ShapeKind;
    use nw_formats::rigid::Rigid;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell};
    use super::super::tests::{MOB_AT, mob_spell, world_of};
    use super::*;
    use crate::combat::test_support::test_source;
    use crate::config::TICK_MS;
    use crate::world::tests::{NOW, join, test_spawn};

    const THING: &str = "AI_Typhon_RisingThorn_Cast";
    const THORNS: &str = "AI_Typhon_RisingThorn_AOE";
    const THING_MS: i64 = 7_000;
    const THORNS_MS: i64 = 1_000;
    const UP_M: f32 = 1.0;
    const CLOSE_M: f32 = 0.01;
    const PLAYER: u64 = 1;

    /// the thorns of `typhon_spell_risingthorn_cast`
    fn thorns() -> SliceCast {
        SliceCast {
            spell: THORNS.to_owned(),
            from_ms: 2_500,
            until_ms: Some(8_000),
            every_ms: Some(2_000),
            place: Rigid::translation([0.0, 0.0, UP_M]),
            near: None,
        }
    }

    /// a world with the thing that casts `cast`; `moves` hangs it on its mob
    fn world(cast: SliceCast, moves: bool) -> SimWorld {
        let place = SpellPlace {
            ends_with_caster: true,
            ..SpellPlace::default()
        };
        let mut source = test_source();
        let small = spell(THORNS, Some(2.7), THORNS_MS, &[]);
        source.mob_spells.push(mob_spell(small, false, place));
        let mut world = world_of(source, test_spawn(MOB_AT.x));
        let thing = SpellRow {
            attach_to_owner: moves,
            casts: vec![cast],
            ..spell(THING, None, THING_MS, &[])
        };
        let thing = mob_spell(thing, false, place);
        world.cast_mob_spell(mob(), &thing, None, (mob_at(&world), NOW));
        world
    }

    /// when each spell of the thing opens until `until_ms`, ms after the thing, and where
    fn opened(world: &mut SimWorld, until_ms: u64) -> Vec<(u64, Position)> {
        let mut opened: Vec<(u64, Position)> = Vec::new();
        for since_ms in (0..=until_ms).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            world.tick_spell_areas(NOW + since_ms);
            let new = world
                .spell_areas
                .iter()
                .filter(|area| area.spell.id == THORNS && area.starts_ms == NOW + since_ms);
            opened.extend(new.map(|area| (since_ms, area.centre)));
        }
        opened
    }

    /// Retail (1018 and 981): three rounds, at 2.53 to 2.60 s, 4.53 to 4.62 s and 6.53 to 6.60 s,
    /// and the thing goes at 7.0 s
    #[test]
    fn a_thing_casts_its_spell_again_and_again_while_it_stands() {
        let mut world = world(thorns(), false);
        let from = mob_at(&world);
        let rounds = opened(&mut world, 9_000);
        assert_eq!(rounds.len(), 3, "{rounds:?}");
        for ((since_ms, at), retail_ms) in rounds.iter().zip([2_500, 4_530, 6_530]) {
            assert!(since_ms.abs_diff(retail_ms) <= 100, "{since_ms}");
            assert!((at.z - from.z - UP_M).abs() < CLOSE_M, "{at:?}");
        }
    }

    /// Retail (851, 1010 and 1025): the puddle of a player that ran came out up to 14 m from where the
    /// player got its thing
    #[test]
    fn a_thing_that_is_carried_casts_where_it_is_then() {
        let mut world = world(thorns(), true);
        let to = off(mob_at(&world), [10.0, 0.0, 0.0]);
        world.tick_spell_areas(NOW);
        world.mobs.get_mut(mob()).expect("mob").position = to;
        let (_, at) = opened(&mut world, 3_000)[0];
        assert!(at.horizontal_distance(to) < CLOSE_M, "{at:?}");
    }

    /// Retail (962 and 967): a sun with nobody in its 20 m waited until one came in
    #[test]
    fn a_thing_that_looks_for_a_player_waits_for_one() {
        const REACH_M: f32 = 20.0;
        let near = Some(CastNear {
            shape: PulseShape::Solid(ShapeKind::Sphere { radius_m: REACH_M }),
            place: Rigid::IDENTITY,
        });
        let sun = || SliceCast {
            near: near.clone(),
            ..thorns()
        };
        assert!(opened(&mut world(sun(), false), 6_900).is_empty());
        let mut world = world(sun(), false);
        join(&mut world, PLAYER, MOB_AT.x + REACH_M / 2.0);
        assert_eq!(opened(&mut world, 6_900).len(), 3);
    }

    /// `AI_Thorpe_DomainOverlord_Cast` has `EndOnCasterDeath`
    #[test]
    fn the_thing_of_a_dead_mob_casts_nothing() {
        let mut world = world(thorns(), false);
        world.tick_spell_areas(NOW);
        kill(&mut world);
        assert!(opened(&mut world, 6_900).is_empty());
    }
}
