// SPDX-License-Identifier: AGPL-3.0-or-later
//! The objects of the encounters that take part in the trees of the mobs ([`crate::mobs`]): the
//! core of Yonas and its marks, and the cannons that Isabella's slice sets up as she comes. The
//! tagged things of spells are places for the trees too, until they break or go: the small withered
//! of a brute run to its `Spew` and eat.
//!
//! Observed (recordings 857, 957 and 964): three cannons stand from the start of Isabella's
//! fight to its end.

use nw_sim_core::Position;

use super::SimWorld;
use crate::mobs::PlacedObject;

impl SimWorld {
    /// Spawns an encounter object of slice `slice` at `at`, turned `yaw_deg`, for mob `owner`
    /// when its slice did it; the trees of the mobs take it in.
    pub(super) fn spawn_tree_object(
        &mut self,
        slice: &str,
        at: [f32; 3],
        yaw_deg: f32,
        owner: Option<u64>,
    ) -> Option<u64> {
        let entity = self.encounter_objects.spawn(slice, at, yaw_deg)?;
        if let Some((asset, tags)) = self.encounter_objects.tree_look(slice) {
            let [x, y, z] = at;
            self.mobs.add_object(&PlacedObject {
                entity,
                asset,
                at: Position { x, y, z },
                yaw_rad: yaw_deg.to_radians(),
                tags: tags.to_vec(),
                owner,
                marks: Vec::new(),
            });
        }
        Some(entity)
    }

    /// The launchers that the slice of the new mob `mob` sets up stand.
    pub(super) fn set_up_launchers(&mut self, mob: u64) {
        for (slice, at, yaw_rad) in self.mobs.own_launchers(mob) {
            let place = [at.x, at.y, at.z];
            let launcher = self.spawn_tree_object(&slice, place, yaw_rad.to_degrees(), Some(mob));
            tracing::debug!(mob, slice, ?launcher, "a mob's own launcher");
        }
    }

    /// The launchers of mob `mob` go with it.
    pub(super) fn take_launchers_of(&mut self, mob: u64) {
        for entity in self.mobs.objects_of(mob) {
            self.encounter_objects.remove(entity);
        }
    }

    /// The trees forget the objects that went.
    pub(super) fn forget_gone_objects(&mut self) {
        let objects = &self.encounter_objects;
        let (shown, things) = (&self.spell_entities, &self.spell_things);
        self.mobs.keep_objects(|entity| {
            objects.stands(entity)
                || shown.iter().any(|(number, _)| *number == entity)
                    && !things.iter().any(|thing| thing.is_broken(entity))
        });
    }
}
