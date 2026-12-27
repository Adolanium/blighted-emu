// SPDX-License-Identifier: AGPL-3.0-or-later
//! The players' hits on the start objects that take them ([`super::ObjectFoe::Players`]: the
//! explosive barrels), and such an object as the source of a hit of its own (a barrel's
//! explosion).
//!
//! Observed (own retail capture of 2026-11-30, the pirate shore camp of Monarch's Bluffs): each
//! of the 10 barrels the player broke took one or two 2071 in one tick (16 in all, 3648140.07 s
//! to 3648515.80 s). Each names the barrel's `GdeRef` and facet entity, with no hit volume and
//! one damage item: type 14 with flags `0x29` (can crit, killed, ranged) or type 6 with `0x28`
//! (can crit, killed), `0x69` and `0x68` on a crit; 1,104 to 1,781 points at a scale of 0.944.
//! The barrel's vitals went to 0 in the state 50 ms later.
//!
//! Inferred: a swing, a shot and a spell area meet a barrel as they meet a mob
//! ([`SimWorld::attack_places`], [`OBJECT_BODY`]); a spread shot's pellets that name a barrel
//! are one hit on it. Own rule: the hit's health is the base damage of the player's level times
//! its attack row's coefficient, as a hit on a siege structure
//! ([`SimWorld::level_hit_amount`]), with no crit roll and the neutral item scale. Retail's
//! amount (the weapon's hit less the armor of a level 10 thing) is not fitted: every retail hit
//! was many times the barrel's 48 health.
//!
//! Unknown: the 2071 of a hit that does not break the object (no capture holds one).

use std::sync::Arc;

use nw_bus::ConnectionRef;
use nw_messages::combat::{DamageDealtMsg, DamageItem, HIT_TAG, NEUTRAL_SCALE};
use nw_messages::spreadshot::SpreadshotRequestMsg;
use nw_messages::{BundleMember, MemberState, ServerMessage};
use nw_sim_core::{MobAttack, Position};

use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::{Capsule, row_attack};
use crate::objectives::Event;
use crate::world::SimWorld;
use crate::world::attack::{Pace, SpreadReach, amount_of};

/// The body a hit meets on a start object that takes the players' hits (Own rule: a barrel is
/// about 1 m wide and 1.2 m high; its slice's collision shape is not read).
pub(in crate::world) const OBJECT_BODY: Capsule = Capsule {
    radius_m: 0.5,
    height_m: 1.2,
    half_line_m: crate::mobs::UPRIGHT,
};

/// the facet entity of the card among `members`
fn facet_of_card(members: &[BundleMember]) -> Option<u64> {
    members.iter().find_map(|member| match &member.state {
        MemberState::GdeMetadata(card) => card
            .gde_ref
            .map(|gde_ref| nw_messages::facet_of_raw_id(&gde_ref)),
        _ => None,
    })
}

impl SimWorld {
    /// The start objects an attack of a player can meet: the whole ones that take the players'
    /// hits, by their numbers, with their bodies.
    pub(in crate::world) fn object_places(&self) -> Vec<(u64, Position, Capsule)> {
        self.encounter_objects.player_targets().collect()
    }

    /// The start objects that take the players' hits within `radius_m` of `centre` (a spell
    /// area's pass).
    pub(in crate::world) fn objects_within(&self, centre: Position, radius_m: f32) -> Vec<u64> {
        self.encounter_objects
            .player_targets()
            .filter(|(_, at, body)| at.horizontal_distance(centre) <= radius_m + body.radius_m)
            .map(|(number, ..)| number)
            .collect()
    }

    /// A hit of the player `number` of `attacker` with its attack `damage_id` on `target` at
    /// `now_ms` (module doc): `None` when `target` is no standing start object. The object
    /// loses the hit's health and the player gets the hit's 2071; an object that takes no
    /// player's hit is no target, and a broken one is dead.
    pub(in crate::world) fn object_hit(
        &mut self,
        attacker: &ConnectionRef,
        number: u64,
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        let card = self.encounter_objects.card_id_of(target)?;
        if self.encounter_objects.broken_at(target).is_some() {
            return Some(Err(AttackRefusal::TargetDead));
        }
        if !self.encounter_objects.is_player_target(target) {
            return Some(Err(AttackRefusal::UnknownTarget));
        }
        let Some(row) = self.combat.data.attack(damage_id) else {
            return Some(Err(AttackRefusal::NotWeaponAttack));
        };
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        let amount = self.level_hit_amount(number, row.coefficient);
        self.encounter_objects.hurt(target, amount, now_ms);
        let broke = self.encounter_objects.broken_at(target).is_some();
        if broke {
            self.object_kill(number, target, now_ms);
            self.signal_thing_broken(target, number, now_ms);
        }
        let item = DamageItem {
            tag,
            amount: amount_of(amount),
            scale: NEUTRAL_SCALE,
        };
        self.send_reliable(
            attacker.clone(),
            &ServerMessage::DamageDealt(DamageDealtMsg::on_spawned_object(
                number, card, item, broke,
            )),
        );
        tracing::debug!(
            player = number,
            object = target,
            amount,
            broke,
            "object hit"
        );
        Some(Ok(AttackOutcome::Hit { target, amount }))
    }

    /// The break of start object `object` by player `killer` is a kill of the object's vitals id
    /// for the kill tasks of the player's quests (Inferred: a barrel is a thing of the vitals
    /// table, and a quest that counts kills of its vitals id counts its break; Own rule: the
    /// player whose hit broke it takes the credit alone).
    fn object_kill(&mut self, killer: u64, object: u64, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let Some((vitals_id, categories)) = self
            .encounter_objects
            .defended_source(object)
            .and_then(|(_, vitals, _)| content.kill_types.of(vitals))
        else {
            return;
        };
        self.quest_event(
            killer,
            Event::Killed {
                vitals_id,
                categories,
                spawn_categories: &[],
            },
            now_ms,
        );
    }

    /// The pellets of the spread shot `request` of the player of `shooter` that name a start
    /// object that takes the players' hits, within `range_m` of the shooter, a gate that does
    /// ([`super::super::gates`]) or a spell's thing ([`super::super::spell_things`]): each such object takes one hit of the shot's row `damage_id` (module doc).
    pub(in crate::world) fn pellets_on_objects(
        &mut self,
        shooter: &ConnectionRef,
        request: &SpreadshotRequestMsg,
        (damage_id, reach): (&str, &SpreadReach),
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut objects: Vec<u64> = request
            .pellet_hits()
            .filter_map(|hit| self.encounter_objects.player_target_of(hit.facet_entity))
            .filter(|(_, at, body)| reach.meets(&*self.ground, *at, *body))
            .map(|(number, ..)| number)
            .collect();
        objects.extend(
            request
                .pellet_hits()
                .filter_map(|hit| self.gate_target_of(hit.facet_entity)),
        );
        objects.extend(
            request
                .pellet_hits()
                .filter_map(|hit| self.thing_target_of(hit.facet_entity)),
        );
        objects.sort_unstable();
        objects.dedup();
        objects
            .into_iter()
            .map(|object| self.hit_paced(shooter, object, damage_id, None, Pace::of(false), now_ms))
            .collect()
    }

    /// The attack and the place of `source` as the source of a hit: a mob, or a start object
    /// that hits (a broken barrel, or a cannon, with the attack of its vitals id and level).
    pub(in crate::world) fn hit_source(&self, source: u64) -> Option<(MobAttack, Position)> {
        if let Some(mob) = self.mobs.get(source) {
            return Some((mob.attack, mob.position));
        }
        if let Some((at, vitals_id, level)) = self.encounter_objects.defended_source(source) {
            return Some((self.mobs.gimmick_attack_of(vitals_id, level)?, at));
        }
        let (at, vitals_id, level) = self.encounter_objects.vitals_source(source)?;
        Some((self.mobs.attack_of(vitals_id, level)?, at))
    }

    /// the attack and the place of an object without vitals, whose hit has the base damage
    /// `base_damage` of its own (`galleon_explosion`)
    pub(in crate::world) fn thing_hit_source(
        &self,
        thing: u64,
        base_damage: f64,
    ) -> Option<(MobAttack, Position)> {
        let at = self.encounter_objects.place_of(thing)?;
        Some((row_attack(base_damage), at))
    }

    /// The facet entity of `entity`: a start object's by its card, any other's by its number.
    pub(in crate::world) fn facet_of(&self, entity: u64) -> u64 {
        self.encounter_objects
            .facet_of(entity)
            .or_else(|| {
                let members = self.encounter_roots.members(entity);
                facet_of_card(members.or_else(|| self.stations.members(entity))?)
            })
            .unwrap_or_else(|| nw_messages::facet::facet_entity(entity))
    }
}
