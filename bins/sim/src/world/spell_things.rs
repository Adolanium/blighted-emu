// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things of spells that hits break: the corruption cores, the purging blades, the living
//! bomb, the seraph's shield, the ice around a body, the boulders of a naga ([`SliceBreak`]).
//!
//! Observed (retail, five recordings, 13 cores of 13): as the health of a corruption core comes to
//! 0, the timers of its death event start in the same state; each ends after its time, and the core
//! goes 2.98 to 3.04 s after its death. None of them exploded: the death event turns its explosion
//! off. A purging blade went 0.02 s after its last hit.
//!
//! A hit takes what the same hit takes of a creature of the thing's vitals row and level. Observed
//! (47 retail hits on 15 things): the share that got through is the one on the mobs around them, for
//! the same player and damage type (0.6638, 0.6675, 0.7393), or that share without the 1.2 of a mob
//! that is weak to it (0.7017 on the core of `Tempest-f1c82522f0d1fb7d`, 0.8421 on its mobs).

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_content::player_attacks::ShapeKind;
use nw_content::spell_slices::{SliceBody, SliceBreak, SliceHealth};
use nw_formats::rigid::Rigid;
use nw_messages::combat::{DamageDealtMsg, DamageItem, HIT_TAG};
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{BundleMember, MemberState, ServerMessage, VitalsState, facet_of_raw_id};
use nw_sim_core::Position;
use nw_sim_core::combat::player_hit;
use nw_sim_core::tick::nearest_ms;

use super::attack::amount_of;
use super::hit_shape::SweptShape;
use super::ice_pylons::{HIT_CHANGE_FLAGS, NOT_RUNNING_S};
use super::mob_shot::RowHit;
use super::spell_areas::{AreaCaster, SpawnedEntity};
use super::{SimWorld, Vitals};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::{Capsule, UPRIGHT};

/// a thing of a spell that hits can break
#[derive(Debug, Clone)]
pub(super) struct SpellThing {
    /// its slot key and its id
    number: u64,
    raw_id: [u8; RAW_ID_LEN],
    caster: AreaCaster,
    /// the place of its spell
    at: Position,
    breaks: SliceBreak,
    /// its vitals and their component
    vitals: VitalsState,
    component: u64,
    broke: bool,
    /// the timers of its death that still count: component and end
    running: Vec<(u8, u64)>,
}

impl SpellThing {
    /// its slot key
    pub(super) fn number(&self) -> u64 {
        self.number
    }

    /// whether it is the thing `number` and broken
    pub(super) fn is_broken(&self, number: u64) -> bool {
        self.number == number && self.broke
    }

    /// the lowest point of `own`, a body of it, and that body
    fn placed(&self, own: SliceBody) -> (Position, Capsule) {
        let feet = Position {
            z: self.at.z + own.lift_m,
            ..self.at
        };
        let body = Capsule {
            radius_m: own.radius_m,
            height_m: own.height_m,
            half_line_m: UPRIGHT,
        };
        (feet, body)
    }
}

impl SimWorld {
    /// the thing `spawned` of a spell of `caster` stands at `at` with its first vitals `born`; one
    /// that nothing breaks stays out
    pub(super) fn add_spell_thing(
        &mut self,
        (caster, at): (AreaCaster, Position),
        spawned: &SpawnedEntity,
        (health, born): (&SliceHealth, Option<BundleMember>),
    ) {
        let Some((
            breaks,
            BundleMember {
                component,
                state: MemberState::Vitals(vitals),
            },
        )) = health.breaks.clone().zip(born)
        else {
            return;
        };
        self.spell_things.push(SpellThing {
            number: spawned.number,
            raw_id: spawned.raw_id,
            caster,
            at,
            breaks,
            vitals,
            component,
            broke: false,
            running: Vec::new(),
        });
    }

    /// the thing `number` walked to `at`
    pub(super) fn move_spell_thing(&mut self, number: u64, at: Position) {
        for thing in &mut self.spell_things {
            if thing.number == number {
                thing.at = at;
            }
        }
    }

    /// whether the thing `number` is broken
    pub(super) fn thing_broke(&self, number: u64) -> bool {
        self.spell_things
            .iter()
            .any(|thing| thing.is_broken(number))
    }

    /// whether player `entity` breaks the things of `caster`: those of a creature and of its PvP foes
    fn breaks_things_of(&self, entity: Entity, caster: &AreaCaster) -> bool {
        match caster {
            AreaCaster::Player { entity: owner, .. } => self.pvp_foes(entity, *owner),
            AreaCaster::Mob { .. } | AreaCaster::GameMode => true,
        }
    }

    /// the whole things that an attack of player `entity` can meet
    pub(super) fn thing_places(&self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        self.spell_things
            .iter()
            .filter(|thing| !thing.broke && thing.breaks.category.is_none())
            .filter(|thing| self.breaks_things_of(entity, &thing.caster))
            .map(|thing| {
                let (feet, body) = thing.placed(thing.breaks.body);
                (thing.number, feet, body)
            })
            .collect()
    }

    /// whether `number` is a thing of a spell
    pub(super) fn is_spell_thing(&self, number: u64) -> bool {
        self.spell_things.iter().any(|thing| thing.number == number)
    }

    /// the whole things that count among the mobs of `category` and whose body `meets` a volume
    pub(super) fn things_met(
        &self,
        category: &str,
        meets: impl Fn(Position, Capsule) -> bool,
    ) -> Vec<u64> {
        self.whole_things(meets)
            .filter(|thing| thing.breaks.category.as_deref() == Some(category))
            .map(|thing| thing.number)
            .collect()
    }

    /// the whole things that a swing breaks, of the foes of `caster`, whose body `meets` a volume
    pub(super) fn foe_things_met(
        &self,
        caster: &AreaCaster,
        meets: impl Fn(Position, Capsule) -> bool,
    ) -> Vec<u64> {
        self.whole_things(meets)
            .filter(|thing| thing.breaks.category.is_none())
            .filter(|thing| match (caster, &thing.caster) {
                (AreaCaster::Player { entity, .. }, _) => {
                    self.breaks_things_of(*entity, &thing.caster)
                }
                (_, owner) => matches!(owner, AreaCaster::Player { .. }),
            })
            .map(|thing| thing.number)
            .collect()
    }

    /// the whole things whose body `meets` a volume
    fn whole_things(
        &self,
        meets: impl Fn(Position, Capsule) -> bool,
    ) -> impl Iterator<Item = &SpellThing> {
        self.spell_things.iter().filter(move |thing| {
            let (feet, body) = thing.placed(thing.breaks.body);
            !thing.broke && meets(feet, body)
        })
    }

    /// whether the solid of a whole thing stands on the straight line from `from` to `to`
    pub(super) fn is_covered(&self, from: Position, to: Position) -> bool {
        let end = |at: Position| Rigid {
            translation: [at.x, at.y, at.z],
            ..Rigid::IDENTITY
        };
        let line = SweptShape {
            shape: ShapeKind::Sphere { radius_m: 0.0 },
            from: end(from),
            to: end(to),
        };
        self.spell_things
            .iter()
            .filter(|thing| !thing.broke)
            .filter_map(|thing| Some(thing.placed(thing.breaks.cover?)))
            .any(|(feet, body)| line.touches(feet, body))
    }

    /// the hit `row` of mob `mob` on the thing `target`, from `at`
    pub(super) fn mob_area_hit_on_thing(
        &mut self,
        mob: u64,
        (target, at): (u64, Position),
        row: RowHit<'_>,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let (amount, _, _) = self.mob_intent_hit(&row.intent(mob, target, at), None, None)?;
        let things = &self.spell_things;
        let index = things.iter().position(|thing| thing.number == target)?;
        let slot = things[index].vitals.slot_0?;
        let left = (slot.health_amount? - amount_of(amount)).max(0.0);
        self.hurt_thing(index, left, now_ms);
        tracing::debug!(
            mob,
            thing = target,
            amount,
            left,
            "spell thing hit by a mob"
        );
        Some(AttackOutcome::Hit { target, amount })
    }

    /// the same within `radius_m` of `centre` (a spell area's pass)
    pub(super) fn things_within(
        &self,
        entity: Entity,
        centre: Position,
        radius_m: f32,
    ) -> Vec<u64> {
        self.thing_places(entity)
            .into_iter()
            .filter(|(_, at, body)| at.horizontal_distance(centre) <= radius_m + body.radius_m)
            .map(|(number, ..)| number)
            .collect()
    }

    /// the thing of facet entity `facet` (a pellet's hit names it so)
    pub(super) fn thing_target_of(&self, facet: u64) -> Option<u64> {
        self.spell_things
            .iter()
            .find(|thing| facet_of_raw_id(&thing.raw_id) == facet)
            .map(|thing| thing.number)
    }

    /// a hit of player `entity` (`number`, on `attacker`) with its attack `damage_id` on `target`
    /// at `now_ms`; `None` when `target` is no thing of a spell
    pub(super) fn thing_hit(
        &mut self,
        (entity, number, attacker): (Entity, u64, &ConnectionRef),
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        let index = self
            .spell_things
            .iter()
            .position(|thing| thing.number == target)?;
        let thing = self.spell_things[index].clone();
        if thing.broke {
            return Some(Err(AttackRefusal::TargetDead));
        }
        if !self.breaks_things_of(entity, &thing.caster) {
            return Some(Err(AttackRefusal::OwnSide));
        }
        let Some(row) = self.combat.data.attack(damage_id).cloned() else {
            return Some(Err(AttackRefusal::NotWeaponAttack));
        };
        let slot = thing.vitals.slot_0.unwrap_or_default();
        let held = self.held_weapon(entity);
        let weapon = held.map_or_else(|| self.bare_hands(entity), |(weapon, _)| weapon);
        let gear_score = held.map(|(_, gear_score)| gear_score);
        let armor_share =
            self.level_armor_share(held, slot.vitals_level.unwrap_or_default(), row.category);
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        let taken = slot
            .vitals_id
            .and_then(|vitals| self.combat.data.mob_type(vitals))
            .map_or(1.0, |kind| kind.taken_share(tag));
        let crit = self.player_crit(entity, &weapon);
        let attack = self.weapon_attack(entity, (&weapon, gear_score), &row, crit);
        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
            vitals.last_attack_ms = Some(now_ms);
        }
        let crit = attack.rolls_crit(&mut self.dice);
        let modifier = self.equip_load_damage(entity);
        let hit = player_hit(&attack, crit, modifier, armor_share);
        // a hit of a few thousand points
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let amount = (f64::from(hit.amount) * taken).round() as u32;
        let left = (slot.health_amount.unwrap_or_default() - amount_of(amount)).max(0.0);
        let broke = left <= 0.0;
        self.hurt_thing(index, left, now_ms);
        // the share of the hit that got through
        #[allow(clippy::cast_possible_truncation)]
        let scale = ((1.0 - armor_share) * taken) as f32;
        let item = DamageItem {
            tag,
            amount: amount_of(amount),
            scale,
        };
        let id = (thing.raw_id, facet_of_raw_id(&thing.raw_id));
        let dealt = DamageDealtMsg::on_spawned_object(number, id, item, broke);
        let dealt = if crit { dealt.critical() } else { dealt };
        self.send_reliable(attacker.clone(), &ServerMessage::DamageDealt(dealt));
        tracing::debug!(
            player = number,
            thing = target,
            amount,
            left,
            "spell thing hit"
        );
        Some(Ok(AttackOutcome::Hit { target, amount }))
    }

    /// the thing `index` has `left` health at `now_ms`; at 0 its death event runs
    fn hurt_thing(&mut self, index: usize, left: f32, now_ms: u64) {
        let mut thing = self.spell_things[index].clone();
        let state = (thing.number, thing.component);
        self.set_thing_health(state, &mut thing.vitals, left, Some(HIT_CHANGE_FLAGS));
        if left <= 0.0 {
            thing.broke = true;
            for timer in &thing.breaks.timers {
                self.change_timer(thing.number, (timer.component, timer.runs_s), false, None);
                let ends_ms = now_ms.saturating_add(nearest_ms(f64::from(timer.runs_s)));
                thing.running.push((timer.component, ends_ms));
            }
            let gone_ms = now_ms.saturating_add(thing.breaks.gone_ms);
            self.keep_spell_entity(thing.number, gone_ms);
        }
        self.spell_things[index] = thing;
    }

    /// the things go with their spells, and the timers of the broken ones end
    pub(super) fn tick_spell_things(&mut self, now_ms: u64) {
        let mut things = std::mem::take(&mut self.spell_things);
        for thing in &mut things {
            if let Some(at) = self.area_centre_of(thing.number) {
                thing.at = at;
            }
            let (over, running): (Vec<_>, Vec<_>) = std::mem::take(&mut thing.running)
                .into_iter()
                .partition(|(_, end_ms)| now_ms >= *end_ms);
            thing.running = running;
            for (component, _) in over {
                self.change_timer(thing.number, (component, NOT_RUNNING_S), true, Some(true));
            }
        }
        self.spell_things = things;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::SpellPlace;
    use nw_content::player_attacks::AttackKind;
    use nw_content::spell_slices::{SliceTimer, SpellSlices};
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::spell_areas::tests::{MOB_AT, bomb, mob_spell, world_of};
    use super::super::tests::{NOW, connection, join, test_spawn};
    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB, test_source, test_stances};
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::mob_entity;

    const PLAYER: u64 = 7;
    const CORE: &str = "Dryad_Bomb";
    const SHORT: SliceTimer = SliceTimer {
        component: 6,
        runs_s: 0.1,
    };
    const LAST: SliceTimer = SliceTimer {
        component: 12,
        runs_s: 3.0,
    };
    const GONE_MS: u64 = 3_000;
    const MOST_HITS: usize = 1_000;

    /// a corruption core
    fn core() -> SliceBreak {
        SliceBreak {
            body: SliceBody {
                lift_m: -1.0,
                radius_m: 1.0,
                height_m: 2.0,
            },
            category: None,
            cover: None,
            timers: vec![SHORT, LAST],
            gone_ms: GONE_MS,
        }
    }

    /// a world with a thing of a mob that breaks as `breaks` on the mob, and a player beside it
    fn thing_world(breaks: SliceBreak) -> (SimWorld, Entity) {
        const STATE: &str = "010f01ff45dc1161000000000000000000000000000000000000000000ff0045dc1161\
            00003f8000004b0000b267e85f0000003c1b83";
        let (mut born, _) =
            BundleMember::read_from(&hex::decode(STATE).expect("hex")).expect("a member");
        let MemberState::Vitals(VitalsState {
            slot_0: Some(slot), ..
        }) = &mut born.state
        else {
            panic!("a vitals state");
        };
        slot.vitals_id = Some(lowercase_crc32(TEST_MOB));
        slot.vitals_level = Some(TEST_LEVEL);
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32(CORE),
            "asset": "936323a80c2d52a4b3676921668fd72b",
            "spell_component": 4,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "nw_tags": [TEST_MOB_TABLE],
            "health": {
                "state": hex::encode(born.encode().expect("bytes")),
                "breaks": breaks,
            },
            "unfilled": [],
        }]});
        let slices = SpellSlices::parse(&slices.to_string()).expect("slices");
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        Arc::make_mut(&mut world.content).spell_slices = slices;
        join(&mut world, PLAYER, MOB_AT.x);
        let player = world.player_by_number(PLAYER).expect("player");
        let spell = mob_spell(bomb("Enemy"), false, SpellPlace::default());
        world.cast_mob_spell(mob_entity(0), &spell, None, (MOB_AT, NOW));
        world.tick_spell_areas(NOW);
        (world, player)
    }

    /// retail: a core goes 3.0 s after its health ends, its timers start with its death, and it
    /// does not explode
    #[test]
    fn players_break_a_core_and_it_goes_after_its_last_timer() {
        let (mut world, player) = thing_world(core());
        let [(core, _, body)] = world.thing_places(player)[..] else {
            panic!("one core");
        };
        assert_eq!((body.radius_m, body.height_m), (1.0, 2.0));
        assert!(
            world
                .attack_places(player)
                .iter()
                .any(|(target, ..)| *target == core),
            "a swing meets it"
        );
        // the table has no order, and not every stance has a light attack
        let row = test_stances()
            .iter()
            .find_map(|stance| Some(stance.attack(AttackKind::Light)?.damage_row.clone()))
            .expect("a swing");
        let hit = |world: &mut SimWorld, now_ms: u64| {
            let by = connection(PLAYER);
            world.thing_hit((player, PLAYER, &by), core, &row, now_ms)
        };
        let hits = (0..MOST_HITS)
            .take_while(|_| matches!(hit(&mut world, NOW), Some(Ok(AttackOutcome::Hit { .. }))))
            .count();
        assert!((1..MOST_HITS).contains(&hits), "{hits} hits");
        assert!(world.thing_broke(core));
        assert_eq!(hit(&mut world, NOW), Some(Err(AttackRefusal::TargetDead)));
        assert!(world.thing_places(player).is_empty());
        let thing = &world.spell_things[0];
        assert_eq!(thing.running, [(6, NOW + 100), (12, NOW + GONE_MS)]);
        world.tick_spell_areas(NOW + 100);
        assert!(world.spell_areas.is_empty(), "its explosion is off");
        assert_eq!(world.spell_things[0].running, [(12, NOW + GONE_MS)]);
        assert!(world.has_spell_entity(core));
        world.tick_spell_areas(NOW + GONE_MS);
        assert!(!world.has_spell_entity(core));
        assert!(world.spell_things.is_empty());
    }

    /// a tree finds a core by its tag until the core breaks
    #[test]
    fn a_tagged_core_is_a_place_for_the_trees_until_it_breaks() {
        let (mut world, player) = thing_world(core());
        world.forget_gone_objects();
        let [(core, ..)] = world.thing_places(player)[..] else {
            panic!("one core");
        };
        let at = world.spell_things[0].at;
        assert_eq!(world.mobs.tagged(TEST_MOB_TABLE), [(core, at)]);
        world.spell_things[0].broke = true;
        world.forget_gone_objects();
        assert!(world.has_spell_entity(core));
        assert!(world.mobs.tagged(TEST_MOB_TABLE).is_empty());
    }

    /// the boulder of the angry earth naga: a blast for its category breaks it, no swing does, and
    /// its solid keeps the others from a player behind it
    #[test]
    fn a_boulder_breaks_by_a_blast_for_its_category_and_gives_cover() {
        const GUARDIAN: &str = "AncientGuardian";
        const SOLID_M: f32 = 3.25;
        let solid = SliceBody {
            lift_m: -SOLID_M,
            radius_m: SOLID_M,
            height_m: SOLID_M * 2.0,
        };
        let (mut world, player) = thing_world(SliceBreak {
            body: solid,
            category: Some(GUARDIAN.to_owned()),
            cover: Some(solid),
            ..core()
        });
        assert!(world.thing_places(player).is_empty(), "no swing meets it");
        assert!(world.things_met("AngryEarth", |_, _| true).is_empty());
        let mob = AreaCaster::Mob { table: None };
        assert!(world.foe_things_met(&mob, |_, _| true).is_empty());
        let [boulder] = world.things_met(GUARDIAN, |_, _| true)[..] else {
            panic!("one boulder");
        };
        let beside = |dx: f32, dy: f32| Position {
            x: MOB_AT.x + dx,
            y: MOB_AT.y + dy,
            ..MOB_AT
        };
        let seen_past = (beside(-8.0, 5.0), beside(8.0, 5.0));
        assert!(world.is_covered(beside(-8.0, 0.0), beside(8.0, 0.0)));
        assert!(!world.is_covered(seen_past.0, seen_past.1));
        let row = RowHit {
            base_damage: Some(1_000_000),
            ..RowHit::of(TEST_MOB_TABLE, TEST_MOB_ROW)
        };
        world.mob_area_hit_on_thing(mob_entity(0), (boulder, MOB_AT), row, NOW);
        assert!(world.thing_broke(boulder));
        assert!(world.things_met(GUARDIAN, |_, _| true).is_empty());
        assert!(!world.is_covered(beside(-8.0, 0.0), beside(8.0, 0.0)));
        world.tick_spell_areas(NOW + GONE_MS);
        assert!(!world.has_spell_entity(boulder));
    }
}
