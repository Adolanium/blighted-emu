// SPDX-License-Identifier: AGPL-3.0-or-later
//! The objects of the encounters that take part in the trees of the mobs ([`crate::mobs`]): the
//! core of Yonas and its marks, and the cannons that Isabella's slice sets up as she comes. The
//! tagged things of spells are places for the trees too, until they break or go: the small withered
//! of a brute run to its `Spew` and eat. so are the tagged roots of the encounters while they show:
//! Horus flies to `Horus_Teleport_Location`, which is his own encounter. the marks of an encounter
//! ([`StandingMark`]) stand as long as its root shows.
//!
//! Observed (recordings 857, 957 and 964): three cannons stand from the start of Isabella's
//! fight to its end.

use nw_messages::{RAW_ID_LEN, raw_id_of_entity};
use nw_sim_core::Position;
use nw_world::dungeon_scripts::StandingMark;

use super::SimWorld;
use super::encounter_roots::Hang;
use super::mob_links::MobLinks;
use crate::mobs::{OwnThing, PlacedObject};

impl SimWorld {
    /// Spawns an encounter object of slice `slice` at `at`, turned `yaw_deg`, for mob `owner`
    /// when that brought it; the trees of the mobs take it in.
    pub(super) fn spawn_tree_object(
        &mut self,
        slice: &str,
        at: [f32; 3],
        yaw_deg: f32,
        owner: Option<u64>,
    ) -> Option<u64> {
        let entity = self.encounter_objects.spawn(slice, at, yaw_deg)?;
        let [x, y, z] = at;
        let yaw_rad = yaw_deg.to_radians();
        let marks = self
            .encounter_objects
            .marks_of(slice, (Position { x, y, z }, yaw_rad));
        let look = self
            .encounter_objects
            .tree_look(slice, Position { x, y, z }, yaw_rad);
        if let Some((asset, tags, at)) = look {
            self.mobs.add_object(&PlacedObject {
                entity,
                asset,
                at,
                yaw_rad,
                tags: tags.to_vec(),
                owner,
                marks,
            });
        }
        Some(entity)
    }

    /// the root of encounter `encounter` came to show: its tags are places for the trees
    pub(super) fn add_root_tags(&mut self, encounter: usize) {
        if let Some((entity, place, tags)) = self.encounter_roots.tree_look(encounter) {
            self.mobs.add_tagged_thing(entity, place, tags);
        }
    }

    /// the marks of encounter `encounter` stand from now on
    pub(super) fn stand_marks(&mut self, encounter: usize, marks: &[StandingMark]) {
        let stand = marks
            .iter()
            .filter_map(|mark| {
                self.spawn_tree_object(&mark.slice, mark.position, mark.yaw_deg, None)
            })
            .collect();
        self.swap_marks(encounter, stand);
    }

    /// the marks of encounter `encounter` go
    pub(super) fn take_marks(&mut self, encounter: usize) {
        self.swap_marks(encounter, Vec::new());
    }

    /// the objects `marks` take the place of the marks of encounter `encounter`
    fn swap_marks(&mut self, encounter: usize, marks: Vec<u64>) {
        for old in self.encounter_roots.swap_marks(encounter, marks) {
            self.encounter_objects.remove(old);
        }
    }

    /// what the slice of the new mob `mob` sets up stands or hangs on it.
    ///
    /// Observed: three eyes come 34 to 82 ms after each arm of the leviathan (404), at the place and
    /// the level of the arm; a vent and its target come 0 to 165 ms after the fire naga (581). the
    /// focus of the mammoth and the flower of the broodmother are creatures
    /// ([`crate::mobs::Mobs::hang_creature`]).
    pub(super) fn set_up_own_things(&mut self, mob: u64) {
        let things = self.mobs.own_things(mob);
        let stand = things
            .iter()
            .map(|own| self.set_up_own_thing(mob, own))
            .collect();
        self.stand_own_things(mob, &things, stand);
    }

    /// `own` of the slice of `mob` stands or hangs on it: its number
    fn set_up_own_thing(&mut self, mob: u64, own: &OwnThing) -> Option<u64> {
        if own.creature.is_some() {
            let creature = self.mobs.hang_creature(mob, own, self.last_now_ms);
            tracing::debug!(
                mob,
                slice = own.slice,
                ?creature,
                "a creature hangs on a mob"
            );
            return creature;
        }
        let place = [own.at.x, own.at.y, own.at.z];
        let yaw_deg = own.yaw_rad.to_degrees();
        let thing = self.spawn_tree_object(&own.slice, place, yaw_deg, Some(mob));
        tracing::debug!(mob, slice = own.slice, ?thing, "a mob's own thing");
        let thing = thing?;
        if let Some(scale) = own.scale {
            self.encounter_objects.set_scale(thing, scale);
        }
        self.raise_to(mob, thing);
        if let Some(link) = own.link {
            let hang = Hang {
                bringer: mob,
                off: link.body,
            };
            let at = self.mobs.point_of(mob, hang.off).unwrap_or(own.at);
            self.encounter_objects.hang(thing, hang, at);
        }
        Some(thing)
    }

    /// the own things `things` of `mob` are the objects `stand` now, and its joints name them
    fn stand_own_things(&mut self, mob: u64, things: &[OwnThing], stand: Vec<Option<u64>>) {
        let hung = things.iter().zip(&stand);
        let hung: Vec<(usize, Option<u64>)> = hung
            .filter_map(|(own, thing)| Some((own.link?.index as usize, *thing)))
            .collect();
        let old = self.mob_links.remove(&mob);
        if let Some(last) = hung.iter().map(|(joint, _)| *joint).max() {
            let mut ids = vec![None; last + 1];
            for (joint, thing) in hung {
                ids[joint] = thing.and_then(|thing| self.card_id_of_own(thing));
            }
            let changes = old.map_or(0, |old| old.changes + 1);
            self.mob_links.insert(mob, MobLinks { ids, changes });
        }
        if !stand.is_empty() {
            self.own_things.insert(mob, stand);
        }
    }

    /// the id on the card of the own thing or creature `own` of a mob
    fn card_id_of_own(&self, own: u64) -> Option<[u8; RAW_ID_LEN]> {
        let card = self.encounter_objects.card_id_of(own);
        card.map(|(id, _)| id)
            .or_else(|| self.mobs.get(own).map(|_| raw_id_of_entity(own)))
    }

    /// mob `mob` was reset: new ones take the place of its own things that a hit or a signal
    /// changed, or that went.
    ///
    /// Observed (953, a wipe): both arms of the leviathan went with all their eyes, one of them
    /// dead, and 19.7 s later new arms came with six new, whole eyes. our choice: a mob that walks
    /// home stays itself, and so do its things that nothing changed
    pub(super) fn renew_own_things(&mut self, mob: u64) {
        let things = self.mobs.own_things(mob);
        let mut stand = self.own_things.get(&mob).cloned().unwrap_or_default();
        let is_gone =
            |thing: &u64| !self.encounter_objects.stands(*thing) && self.mobs.get(*thing).is_none();
        let is_changed = |thing: &u64| {
            is_gone(thing)
                || self.encounter_objects.was_hurt(*thing)
                || self.has_signal_thing(*thing)
                || self.mobs.was_hurt(*thing)
        };
        let changed: Vec<usize> = (0..stand.len().min(things.len()))
            .filter(|at| stand[*at].as_ref().is_some_and(is_changed))
            .collect();
        if changed.is_empty() {
            return;
        }
        for at in changed {
            if let Some(old) = stand[at] {
                self.encounter_objects.remove(old);
                self.mobs.dismiss(old);
            }
            stand[at] = self.set_up_own_thing(mob, &things[at]);
        }
        self.stand_own_things(mob, &things, stand);
    }

    /// new `thing` with vitals has the level of `mob`, which brings it, and the minion row of that
    /// when its slice shows it.
    ///
    /// Observed (retail): the mines of the acolytes at 45, 50, 60, 70 and 75 have five rows; the
    /// pylons of Isabella stood at 60 and 75, the tissues at 40 and 75, the roots of the mammoth at
    /// 17 and 70, as their boss
    pub(super) fn raise_to(&mut self, mob: u64, thing: u64) {
        let vitals = self.encounter_objects.vitals_source(thing);
        let Some(((_, own_id, own), level)) = vitals.zip(self.mobs.level(mob)) else {
            return;
        };
        let asset = self.encounter_objects.asset_of(thing);
        let minion = asset
            .zip(self.mobs.vitals_of(mob))
            .and_then(|(asset, caster)| self.mobs.ai().summoned_vitals(&asset, caster));
        let vitals_id = minion.unwrap_or(own_id);
        if (vitals_id, level) == (own_id, own) {
            return;
        }
        if let Some(health) = self.mobs.full_health_of(vitals_id, level) {
            tracing::debug!(
                thing,
                own,
                level,
                health,
                "a mob's own thing takes its level"
            );
            self.encounter_objects
                .raise(thing, (vitals_id, level), health);
        }
    }

    /// what hangs on the mobs goes where they went
    pub(super) fn move_hung_things(&mut self) {
        let mobs = &self.mobs;
        self.encounter_objects
            .move_hung(|hang| mobs.point_of(hang.bringer, hang.off));
    }

    /// what the slice of mob `mob` set up goes with it
    pub(super) fn take_own_things_of(&mut self, mob: u64) {
        self.mob_links.remove(&mob);
        for own in self.own_things.remove(&mob).into_iter().flatten().flatten() {
            self.mobs.dismiss(own);
        }
        for entity in self.mobs.objects_of(mob) {
            self.encounter_objects.remove(entity);
        }
    }

    /// The trees forget the objects that went.
    pub(super) fn forget_gone_objects(&mut self) {
        let (objects, roots) = (&self.encounter_objects, &self.encounter_roots);
        let (shown, things) = (&self.spell_entities, &self.spell_things);
        self.mobs.keep_objects(|entity| {
            objects.stands(entity)
                || roots.is_tree_place(entity)
                || shown.iter().any(|(number, _)| *number == entity)
                    && !things.iter().any(|thing| thing.is_broken(entity))
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use nw_ai::data::{Creature, OwnLauncher, OwnLink};
    use nw_content::town_props::TownProps;
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::encounter_roots::EncounterObjects;
    use super::super::encounter_roots::tests::{
        EYE_SLICE, SUPPLIES_SLICE, eye_table, supplies_table,
    };
    use super::super::spell_areas::tests::{MOB_AT, world_with_ai};
    use super::super::tests::{NOW, test_spawn};
    use super::*;
    use crate::combat::test_support::{TEST_MOB, test_source};
    use crate::mob_ai::SliceVitals;
    use crate::mob_ai::test_support::{test_ai_data, test_ai_with};
    use crate::mobs::mob_entity;

    const PLAYER: u64 = 7;
    const EYES: u32 = 3;

    /// a world with an arm of the leviathan that has its three eyes
    fn arm_world() -> SimWorld {
        world_with_own(EYE_SLICE, &eye_table(None, "{}"))
    }

    /// a world with a mob that has three things of `slice`, whose table is `table`
    fn world_with_own(slice: &str, table: &TownProps) -> SimWorld {
        let mut data = test_ai_data();
        let slice = data.intern(slice);
        let eye = |index| OwnLauncher {
            slice,
            at: [0.0; 3],
            yaw_rad: 0.0,
            scale: None,
            link: Some(OwnLink {
                index,
                body: [0.0, 1.0, 3.5],
                stays_on_body: true,
            }),
            creature: None,
        };
        data.archetypes[0].own_launchers = (0..EYES).map(eye).collect();
        let ai = Arc::new(test_ai_with(data, &[TEST_MOB]));
        let mut world = world_with_ai(test_source(), test_spawn(MOB_AT.x), ai);
        world.encounter_objects = EncounterObjects::build(table);
        world.set_up_own_things(mob_entity(0));
        world
    }

    /// the eyes of the arm, by joint
    fn eyes(world: &SimWorld) -> Vec<u64> {
        let stand = &world.own_things[&mob_entity(0)];
        stand.iter().map(|eye| eye.expect("an eye")).collect()
    }

    /// retail (953): one eye of the right arm was dead and the others whole as the group died; in the
    /// next try six new eyes had their whole health, 2,674
    #[test]
    fn broken_and_hurt_eyes_are_whole_after_the_reset_and_a_whole_one_stays() {
        let arm = mob_entity(0);
        let mut world = arm_world();
        let before = eyes(&world);
        let [broken, hurt, whole] = before[..] else {
            panic!("three eyes: {before:?}");
        };
        world.encounter_objects.hurt(broken, u32::MAX, NOW);
        world.signal_thing_broken(broken, PLAYER, NOW);
        world.encounter_objects.hurt(hurt, 1, NOW);
        world.renew_own_things(arm);

        let after = eyes(&world);
        assert_eq!(after[2], whole, "nothing changed it");
        for (new, old) in after[..2].iter().zip([broken, hurt]) {
            assert_ne!(*new, old);
            assert!(!world.encounter_objects.stands(old));
            assert!(world.encounter_objects.is_player_target(*new));
            assert!(!world.encounter_objects.was_hurt(*new));
        }
        let links = &world.mob_links[&arm];
        let cards = after
            .iter()
            .map(|eye| world.encounter_objects.card_id_of(*eye).map(|(id, _)| id));
        assert_eq!(links.ids, cards.collect::<Vec<_>>());
        assert_eq!(links.changes, 1);

        world.renew_own_things(arm);
        assert_eq!(eyes(&world), after, "a second reset finds them whole");
        assert_eq!(world.mob_links[&arm].changes, 1);
    }

    /// the supplies go 3.0 s after they break, long before a reset
    #[test]
    fn a_thing_that_went_after_its_break_is_made_again_at_the_reset() {
        const WENT_MS: u64 = 3_000;
        let mob = mob_entity(0);
        let mut world = world_with_own(SUPPLIES_SLICE, &supplies_table());
        let before = eyes(&world);
        world.encounter_objects.hurt(before[0], u32::MAX, NOW);
        world.encounter_objects.tick(NOW + WENT_MS, 0);
        world.encounter_objects.tick(NOW + WENT_MS + 1, 0);
        assert!(!world.encounter_objects.stands(before[0]), "it went");

        world.mobs.end_reset(mob);
        world.cast_mob_spells(NOW + 2 * WENT_MS);
        let after = eyes(&world);
        assert_ne!(after[0], before[0]);
        assert!(world.encounter_objects.stands(after[0]));
        assert!(!world.encounter_objects.was_hurt(after[0]));
        assert_eq!(after[1..], before[1..], "nothing changed them");
        let card = world.encounter_objects.card_id_of(after[0]);
        assert_eq!(world.mob_links[&mob].ids[0], card.map(|(id, _)| id));
    }

    /// retail (999, a wipe): the new broodmother came with a new, whole flower; her joint names it
    #[test]
    fn a_creature_on_a_joint_is_on_the_card_and_whole_after_the_reset() {
        const FLOWER: [u8; 16] = [0xb8; 16];
        let mother = mob_entity(0);
        let mut data = test_ai_data();
        let slice = data.intern("slices/flower.dynamicslice");
        let archetype = u32::try_from(data.archetypes.len()).expect("a few");
        data.archetypes.push(data.archetypes[0].clone());
        data.creatures.push(Creature {
            asset: FLOWER,
            archetype,
        });
        data.archetypes[0].own_launchers = vec![OwnLauncher {
            slice,
            at: [0.0; 3],
            yaw_rad: 0.0,
            scale: None,
            link: Some(OwnLink {
                index: 0,
                body: [-0.15, -0.7, 2.92],
                stays_on_body: true,
            }),
            creature: Some(FLOWER),
        }];
        let rows = [(lowercase_crc32(TEST_MOB), FLOWER, true)];
        let ai = test_ai_with(data, &[TEST_MOB])
            .with_slice_vitals(SliceVitals::of(rows, HashMap::new()));
        let mut world = world_with_ai(test_source(), test_spawn(MOB_AT.x), Arc::new(ai));
        world.set_up_own_things(mother);
        let flower = |world: &SimWorld| world.own_things[&mother][0].expect("a flower");
        let first = flower(&world);
        assert_eq!(
            world.mob_links[&mother].ids,
            [Some(raw_id_of_entity(first))]
        );

        world.renew_own_things(mother);
        assert_eq!(flower(&world), first, "a whole one stays");
        let mob = world.mobs.get_mut(first).expect("the flower");
        mob.health.take(1);
        world.renew_own_things(mother);
        let second = flower(&world);
        assert_ne!(second, first);
        assert!(world.mobs.get(first).is_none());
        assert!(!world.mobs.was_hurt(second));
        assert_eq!(
            world.mob_links[&mother].ids,
            [Some(raw_id_of_entity(second))]
        );
        assert_eq!(world.mob_links[&mother].changes, 1);

        world.take_own_things_of(mother);
        assert!(world.mobs.get(second).is_none());
    }
}
