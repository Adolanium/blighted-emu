// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a mob's spell leaves on the way of the one that it goes with ([`SpellTrail`]): the fire
//! behind a rush, the slime behind a slime.
//!
//! Observed (retail, 1,241 steps of the slime's trail, 270 of the broodmother's, 144 of Thorpe's, 127
//! of the flamekeeper's): each lies one step from the one before, over the ground, to the
//! centimetre; the first comes with the spell, at its place. A jump of 18 m is filled at once, with
//! six 3 m apart. The eggs of the turkey stop with the move that cast their spell.

use super::*;

/// how far the trail of an area is
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Trailing {
    /// where the last one lies
    pub(super) last: Option<Position>,
    /// the move that casts it, by its start ([`crate::mobs::Mobs::move_start_of`])
    pub(super) of_move: Option<u32>,
}

impl SimWorld {
    /// `area` leaves its trail up to where the one that it goes with stands at `now_ms`
    pub(super) fn trail_pass(&mut self, area: &mut SpellArea, now_ms: u64) {
        let Some(trail) = area.spell.trail.take() else {
            return;
        };
        let start = area.trailing.of_move;
        if start.is_some() && self.mobs.move_start_of(area.source) != start {
            area.ends_ms = area.ends_ms.min(now_ms);
            area.thing_ends_ms = area.thing_ends_ms.min(now_ms);
        } else {
            let mut last = area.trailing.last.unwrap_or_else(|| {
                self.drop_on_trail(area, &trail.dropped, area.centre, now_ms);
                area.centre
            });
            if let Some(to) = self.area_owner_at(area) {
                let way_m = last.horizontal_distance(to);
                // a way of some steps
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let steps = (way_m / trail.step_m) as u32;
                let from = last;
                for step in 1..=steps {
                    // a step of a few
                    #[allow(clippy::cast_precision_loss)]
                    let share = step as f32 * trail.step_m / way_m;
                    last = Position {
                        x: from.x + (to.x - from.x) * share,
                        y: from.y + (to.y - from.y) * share,
                        z: from.z + (to.z - from.z) * share,
                    };
                    self.drop_on_trail(area, &trail.dropped, last, now_ms);
                }
            }
            area.trailing.last = Some(last);
        }
        area.spell.trail = Some(trail);
    }

    /// `area` leaves one `dropped` at `at`
    fn drop_on_trail(&mut self, area: &SpellArea, dropped: &SpellRow, at: Position, now_ms: u64) {
        self.open_spell_area(SpellArea::of(
            area.caster.clone(),
            area.source,
            dropped,
            (at, area.yaw),
            now_ms,
            area.hit_amount,
        ));
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::player_abilities::SpellTrail;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell};
    use super::super::tests::{MOB_AT, mob_spell, world_of};
    use super::*;
    use crate::combat::test_support::test_source;
    use crate::config::TICK_MS;
    use crate::world::tests::{NOW, test_spawn};

    const SLIME: &str = "AI_Slime";
    const DROP: &str = "AI_Slime_Spawn";
    const STEP_M: f32 = 3.0;
    const DROP_MS: u64 = 8_500;
    const CLOSE_M: f32 = 0.01;

    /// a slime that leaves its trail from [`NOW`] on
    fn slime() -> SimWorld {
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        let trail = SpellTrail {
            step_m: STEP_M,
            dropped: Box::new(spell(DROP, Some(2.0), 8_500, &[])),
        };
        let main = SpellRow {
            attach_to_owner: true,
            trail: Some(Box::new(trail)),
            ..spell(SLIME, Some(1.0), -1, &[])
        };
        let main = mob_spell(main, false, SpellPlace::default());
        for _ in 0..2 {
            // it stands once
            world.cast_mob_spell(mob(), &main, None, (mob_at(&world), NOW));
        }
        world.tick_spell_areas(NOW);
        world
    }

    fn count(world: &SimWorld, id: &str) -> usize {
        let is_it = |area: &&SpellArea| area.spell.id == id;
        world.spell_areas.iter().filter(is_it).count()
    }

    /// how far east of `from` the pieces of the trail lie, the first one first
    fn drops(world: &SimWorld, from: Position) -> Vec<f32> {
        let pieces = world.spell_areas.iter();
        let mut east: Vec<f32> = pieces
            .filter(|area| area.spell.id == DROP)
            .map(|area| area.centre.x - from.x)
            .collect();
        east.sort_by(f32::total_cmp);
        east
    }

    fn walk_to(world: &mut SimWorld, at: Position, now_ms: u64) {
        world.mobs.get_mut(mob()).expect("mob").position = at;
        world.tick_spell_areas(now_ms);
    }

    /// Retail: 1,241 steps of 3.00 m, and at 2,419.212 s of recording 1018 pieces 6, 12, 15 and 18 m
    /// on in one moment
    #[test]
    fn a_trail_lies_a_step_apart_and_fills_a_jump() {
        let mut world = slime();
        let from = mob_at(&world);
        assert_eq!(drops(&world, from), [0.0], "one with the spell");
        walk_to(&mut world, off(from, [2.9, 0.0, 0.0]), NOW + TICK_MS);
        assert_eq!(drops(&world, from).len(), 1);
        walk_to(&mut world, off(from, [3.2, 0.0, 0.0]), NOW + 2 * TICK_MS);
        assert_eq!(drops(&world, from).len(), 2);
        walk_to(&mut world, off(from, [21.5, 0.0, 0.0]), NOW + 3 * TICK_MS);
        let east = drops(&world, from);
        assert_eq!(east.len(), 8, "{east:?}");
        for (piece, east) in (0_u8..).zip(&east) {
            assert!((east - f32::from(piece) * STEP_M).abs() < CLOSE_M, "{east}");
        }
    }

    /// Retail: a piece of the slime's trail stands 8.5 s
    #[test]
    fn a_trail_ends_with_its_mob_and_its_pieces_stand_their_time() {
        let mut world = slime();
        assert_eq!((count(&world, SLIME), count(&world, DROP)), (1, 1));
        kill(&mut world);
        world.tick_spell_areas(NOW + TICK_MS);
        assert_eq!((count(&world, SLIME), count(&world, DROP)), (0, 1));
        world.tick_spell_areas(NOW + DROP_MS);
        assert_eq!(count(&world, DROP), 0);
    }

    /// Retail (584): the eggs of the turkey stop with the move that cast them
    #[test]
    fn the_trail_of_a_move_ends_with_the_move() {
        const ANOTHER_START: u32 = 7;
        let mut world = slime();
        assert_ne!(world.mobs.move_start_of(mob()), Some(ANOTHER_START));
        world.spell_areas[0].trailing.of_move = Some(ANOTHER_START);
        let far = off(mob_at(&world), [30.0, 0.0, 0.0]);
        let id = world.spell_areas[0].spell.id.clone();
        assert_eq!(id, SLIME);
        walk_to(&mut world, far, NOW + TICK_MS);
        assert_eq!((count(&world, SLIME), count(&world, DROP)), (0, 1));
    }
}
