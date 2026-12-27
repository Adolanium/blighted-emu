// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things that the trees make ([`nw_content::tree_things`]), as spell areas of the mob they come
//! from: the corrupted naga makes one vent manager at its mark, and the tree of the manager makes
//! the vents, the point of the core and the minions at the marks of its slice.
//!
//! Observed (recording 1029): a new manager stood in each of the three fights, for the whole fight.
//! The naga tells hers to go only as she dies, so ours goes with her death, and at the end of her
//! reset too (our choice: her next fight makes a new one).

use std::sync::Arc;

use nw_content::slice_signals::SliceSignals;
use nw_content::spell_slices::{SliceMark, SpellSlice};
use nw_content::tree_things::tree_thing;
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::Position;

use super::SpellArea;
use crate::mobs::{PlacedObject, SpawnMark, ThingOrder, turned_off};
use crate::world::SimWorld;

impl SimWorld {
    /// what the trees made this tick stands from `now_ms`. the things of the mobs whose reset
    /// ended go, and their own ones are whole again
    pub(in crate::world) fn make_tree_things(&mut self, now_ms: u64) {
        for mob in self.mobs.take_reset() {
            self.renew_own_things(mob);
            self.end_tree_things(|area| area.source == mob, now_ms);
            self.end_signals_of(mob, now_ms);
        }
        for order in self.mobs.take_thing_orders() {
            self.make_tree_thing(&order, now_ms);
        }
    }

    /// the thing of `order` stands from `now_ms`; a spell without a time of its own takes the place
    /// of the one before it
    fn make_tree_thing(&mut self, order: &ThingOrder, now_ms: u64) {
        let place = (order.at, order.yaw_rad);
        if self.bring_thing(&order.asset, place, order.mob, now_ms) {
            return;
        }
        let row = tree_thing(&order.asset)
            .and_then(|thing| self.combat.data.spell_by_id(thing.spell).cloned());
        let Some(spell) = row else {
            tracing::debug!(by = order.by, asset = ?order.asset, "a tree makes a slice without a card");
            return;
        };
        let place = (order.at, now_ms);
        let Some(area) = self.mob_spell_area(order.mob, &spell, None, place) else {
            return;
        };
        let stays = spell.row.lasting_ms().is_none();
        if stays {
            let old =
                |area: &SpellArea| area.made_by == Some(order.by) && area.spell.id == spell.row.id;
            self.end_tree_things(old, now_ms);
        }
        self.open_spell_area(SpellArea {
            yaw: order.yaw_rad,
            ends_ms: if stays { u64::MAX } else { area.ends_ms },
            made_by: Some(order.by),
            ..area
        });
    }

    /// where the thing `number` of a spell stands and its turn
    pub(in crate::world) fn spell_thing_place(&self, number: u64) -> Option<(Position, f32)> {
        let area = self.area_of_thing(number)?;
        Some((area.centre, area.yaw))
    }

    /// what the signals do in the slice of the thing `number` of a spell
    pub(in crate::world) fn spell_thing_signals(&self, number: u64) -> Option<Arc<SliceSignals>> {
        let area = self.area_of_thing(number)?;
        let spell = lowercase_crc32(&area.spell.id);
        let slice = self.content.spell_slices.of(area.parent, spell)?;
        (!slice.signals.is_empty()).then(|| Arc::new(slice.signals.clone()))
    }

    /// the area that the thing `number` shows
    fn area_of_thing(&self, number: u64) -> Option<&SpellArea> {
        let mut areas = self.spell_areas.iter();
        areas.find(|area| area.entity == Some(number))
    }

    /// the areas that the thing `by` made go
    pub(in crate::world) fn end_areas_by(&mut self, by: u64, now_ms: u64) {
        self.end_tree_things(|area| area.made_by == Some(by), now_ms);
    }

    /// the damage volume of `entity` in the slice of the thing `by` goes off
    pub(in crate::world) fn end_volume_by(&mut self, by: u64, entity: u64, now_ms: u64) {
        let is_it = |area: &SpellArea| {
            let mut volumes = area.spell.pulses.iter();
            area.made_by == Some(by) && volumes.any(|volume| volume.entity == Some(entity))
        };
        self.end_tree_things(is_it, now_ms);
    }

    /// the things of trees that `ends` picks go
    fn end_tree_things(&mut self, ends: impl Fn(&SpellArea) -> bool, now_ms: u64) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.spell_areas)
            .into_iter()
            .partition(|area| area.made_by.is_some() && ends(area));
        self.spell_areas = kept;
        for area in &gone {
            self.end_mob_area(area, now_ms);
        }
    }

    /// the trees take in the thing `number` of `area`, that the tree of `by` made: it thinks when
    /// its `slice` has a tree
    pub(super) fn tree_thing_joins(
        &mut self,
        number: u64,
        by: u64,
        area: &SpellArea,
        slice: &SpellSlice,
    ) {
        let mark = |mark: &SliceMark| SpawnMark {
            at: turned_off(area.centre, area.yaw, mark.at),
            yaw_rad: area.yaw + mark.yaw_rad,
            share: mark.share,
        };
        self.mobs.add_object(&PlacedObject {
            entity: number,
            asset: slice.asset,
            at: area.centre,
            yaw_rad: area.yaw,
            tags: slice.nw_tags.clone(),
            owner: Some(by),
            marks: slice.marks.iter().map(mark).collect(),
        });
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::player_abilities::SpellRow;
    use nw_content::spell_slices::SpellSlices;
    use nw_content::tree_things::{TREE_THINGS, TreeThing};

    use super::super::tests::{MOB_AT, bomb, mob_spell, world_of};
    use super::*;
    use crate::combat::test_support::test_source;
    use crate::mob_ai::test_support::TEST_MOB_TABLE;
    use crate::mobs::mob_entity;
    use crate::world::tests::{NOW, test_spawn};

    const MANAGER: TreeThing = TREE_THINGS[0];
    const POINT: TreeThing = TREE_THINGS[2];
    /// how long a point stood in recording 1029
    const POINT_MS: u64 = 6_000;
    const LATER_MS: u64 = 3_600_000;

    /// a world with the manager and the point of the naga
    fn naga_world() -> SimWorld {
        let slice = |thing: TreeThing, marks: serde_json::Value, tags: &[&str]| {
            serde_json::json!({
                "spell": lowercase_crc32(thing.spell),
                "asset": hex::encode(thing.asset),
                "spell_component": null,
                "ownership_component": null,
                "position_component": 3,
                "members": [],
                "nw_tags": tags,
                "marks": marks,
                "unfilled": [],
            })
        };
        let mark = serde_json::json!([{ "at": [2.0, 1.0, 0.5], "yaw_rad": 0.25, "share": 1.0 }]);
        let slices = serde_json::json!({ "spells": [
            slice(MANAGER, mark, &[]),
            slice(POINT, serde_json::json!([]), &[TEST_MOB_TABLE]),
        ]});
        let mut source = test_source();
        for (thing, duration_ms) in [(MANAGER, None), (POINT, Some(6_000))] {
            let row = SpellRow {
                id: thing.spell.to_owned(),
                duration_ms,
                ..bomb("Friend")
            };
            let place = SpellPlace {
                ends_with_caster: true,
                ..SpellPlace::default()
            };
            source.mob_spells.push(mob_spell(row, false, place));
        }
        let mut world = world_of(source, test_spawn(MOB_AT.x));
        Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::parse(&slices.to_string()).expect("slices");
        world
    }

    /// `thing` that `by` makes at the naga at `now_ms`, turned a quarter, as an entity
    fn made(world: &mut SimWorld, thing: TreeThing, by: u64, now_ms: u64) -> u64 {
        let order = ThingOrder {
            mob: mob_entity(0),
            by,
            asset: thing.asset,
            at: MOB_AT,
            yaw_rad: std::f32::consts::FRAC_PI_2,
        };
        world.make_tree_thing(&order, now_ms);
        run(world, now_ms);
        let (number, _) = world.spell_entities.last().expect("a thing");
        *number
    }

    fn run(world: &mut SimWorld, now_ms: u64) {
        world.tick_spell_areas(now_ms);
        world.forget_gone_objects();
    }

    /// Retail (recording 1029): the manager stood the whole fight, and the point 6.0 s
    #[test]
    fn a_manager_stays_for_the_fight_and_its_point_goes() {
        let naga = mob_entity(0);
        let mut world = naga_world();
        let manager = made(&mut world, MANAGER, naga, NOW);
        assert_eq!(world.mobs.objects_of(naga), [manager]);
        let [mark] = world.mobs.marks_of(manager) else {
            panic!("its mark");
        };
        let off = turned_off(MOB_AT, std::f32::consts::FRAC_PI_2, [2.0, 1.0, 0.5]);
        assert_eq!(mark.at, off, "it turns with the manager");

        let point = made(&mut world, POINT, manager, NOW);
        assert_eq!(world.mobs.objects_of(manager), [point]);
        assert_eq!(world.mobs.tagged(TEST_MOB_TABLE), [(point, MOB_AT)]);
        run(&mut world, NOW + POINT_MS - 1);
        assert_eq!(world.mobs.objects_of(manager), [point]);
        run(&mut world, NOW + POINT_MS);
        assert!(world.mobs.objects_of(manager).is_empty());

        run(&mut world, NOW + LATER_MS);
        assert_eq!(world.mobs.objects_of(naga), [manager]);
    }

    #[test]
    fn a_manager_goes_with_its_naga_her_reset_and_the_next_one() {
        let naga = mob_entity(0);
        let mut world = naga_world();
        made(&mut world, MANAGER, naga, NOW);
        let second = made(&mut world, MANAGER, naga, NOW + 1);
        run(&mut world, NOW + 2);
        assert_eq!(world.mobs.objects_of(naga), [second], "one at a time");
        world.end_tree_things(|area| area.source == naga, NOW + 3);
        run(&mut world, NOW + 3);
        assert!(world.mobs.objects_of(naga).is_empty(), "her reset ended");

        made(&mut world, MANAGER, naga, NOW + 4);
        let state = world.mobs.get_mut(naga).expect("the naga");
        state.health.take(state.health.max());
        run(&mut world, NOW + 5);
        assert!(world.mobs.objects_of(naga).is_empty(), "she is dead");
        assert!(world.spell_areas.is_empty());
    }
}
