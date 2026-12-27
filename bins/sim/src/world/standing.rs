// SPDX-License-Identifier: AGPL-3.0-or-later
//! The abilities of players that stand by themselves: rows that name no event and hold while
//! their conditions do ([`nw_content::passive_abilities::PassiveAbility::standing`]).
//!
//! A pass every [`PASS_MS`] tests them again (Observed, `FUN_146768520`: the client tests a row
//! again as soon as a character comes into its crowd volume or goes out of it) and keeps for each
//! player:
//! - how many characters stand in the crowd volumes of its abilities
//!   ([`nw_content::passive_abilities::CrowdVolume`]), which its hits read too;
//! - the status effects of its own rows, of the auras it casts on its group, of the volumes and
//!   the spell areas of the players near it, and of what it wears ([`Standing`]);
//! - the shares its rows add to its armor, its mana costs, its max health, the heals of its
//!   consumables, how far a hit pushes it, the time of the effects it gives and takes and the
//!   potency of those it gives; and whether its taunts are active.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_content::combat::DamageCategory;
use nw_content::passive_abilities::{
    CrowdShape, CrowdVolume, Effect, EffectMatch, Ground, PassiveAbilities, PassiveAbility, Side,
};
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::character::yaw_axes;
use nw_sim_core::{EquipLoad, Position};

use super::attack::Vitals;
use super::passives::{NO_OTHER, space_between};
use super::status_effects::{PLAIN_POTENCY, Standing};
use super::{Body, Player, SimWorld};
use crate::player_content::PlayerContent;

/// The time between two passes. Inferred: the client tests a row at each change.
const PASS_MS: u64 = 100;
/// The `TargetTypes` of an aura on its caster and the caster's group, each within its radius
/// (build 25810808: the auras of two life staff passives and the sword's).
const AURA_TARGETS: &str = "GroupNoRange";
/// How the ids of the volumes for one equip load end (`Ultimate_Flail_Eldritch`: "the range of
/// the effect is determined by your equip load").
const LOAD_ENDS: [(&str, &[EquipLoad]); 3] = [
    ("_Light", &[EquipLoad::Fast]),
    ("_Med", &[EquipLoad::Normal]),
    ("_Heavy", &[EquipLoad::Slow, EquipLoad::Overburdened]),
];

/// What the abilities of a player that stand by themselves give it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct StandingState {
    /// The characters in the crowd volumes of each ability, by lowercase id.
    pub(super) crowds: HashMap<String, u32>,
    /// The shares added to the time of the effects it gives.
    pub(super) given_times: Vec<(EffectMatch, f64)>,
    /// The share added to its armor against physical damage.
    pub(super) physical_armor: f64,
    /// The share added to its armor against elemental damage.
    pub(super) elemental_armor: f64,
    /// The max health its armor adds.
    pub(super) armor_health: u32,
    /// The share of its max health added to it.
    pub(super) max_health: f64,
    /// The shares added to the potency of the effects it gives.
    pub(super) given_potencies: Vec<(EffectMatch, f64)>,
    /// The share taken from how far a hit pushes it, and the same while it blocks.
    pub(super) knockback_taken: f64,
    pub(super) blocking_knockback_taken: f64,
    /// Its taunts are active.
    pub(super) taunts: bool,
    /// Its block stops projectiles.
    pub(super) blocks_ranged: bool,
}

impl StandingState {
    /// The multiple of how far a hit pushes the player, which `blocks` or not.
    pub(super) fn push_scale(&self, blocks: bool) -> f64 {
        let blocking = if blocks {
            self.blocking_knockback_taken
        } else {
            0.0
        };
        (1.0 - self.knockback_taken - blocking).max(0.0)
    }
}

/// What a pass finds for one player.
#[derive(Default)]
struct Found {
    state: StandingState,
    /// The shares added to the time of the effects it takes.
    taken_times: Vec<(EffectMatch, f64)>,
    /// The shares added to its mana costs, each with the costs it is for (none: all).
    mana_shares: Vec<(Vec<u32>, f64)>,
    /// The share added to the heals of its consumables.
    consumable_heal: f64,
    /// The abilities that add to its max health, by lowercase id.
    healthy: Vec<String>,
}

/// A player of a pass.
#[derive(Clone, Copy)]
struct Holder {
    entity: Entity,
    number: u64,
    at: Position,
    yaw: f32,
    load: Option<EquipLoad>,
}

/// The effects a pass wants on each player, by effect.
type Wanted = HashMap<Entity, BTreeMap<u32, Standing>>;

/// Wants `effect` on player `taker`: of one effect from two sources the stronger holds.
fn want(wanted: &mut Wanted, taker: Entity, effect: Standing) {
    let kept = wanted
        .entry(taker)
        .or_default()
        .entry(effect.crc)
        .or_insert(effect);
    if effect.potency > kept.potency {
        *kept = effect;
    }
}

/// The crowd volumes of the abilities `held` by `book`, each with its lowercase ability id.
fn crowd_volumes<'a>(
    book: &'a PassiveAbilities,
    held: &[&PassiveAbility],
) -> Vec<(String, &'a CrowdVolume)> {
    held.iter()
        .flat_map(|ability| {
            book.crowds(&ability.id)
                .iter()
                .map(|volume| (ability.id.to_lowercase(), volume))
        })
        .collect()
}

/// Whether volume `volume` is for a holder of equip load `load`.
fn for_load(volume: &CrowdVolume, load: Option<EquipLoad>) -> bool {
    LOAD_ENDS
        .iter()
        .find(|(end, _)| volume.spell.ends_with(end))
        .is_none_or(|(_, loads)| load.is_some_and(|load| loads.contains(&load)))
}

/// Whether `at` is in a volume of `shape` around `centre`, turned to `yaw`.
fn within(shape: CrowdShape, (centre, yaw): (Position, f32), at: Position) -> bool {
    match shape {
        CrowdShape::Sphere { radius } => space_between(centre, at) <= radius,
        CrowdShape::Box {
            half_width,
            length,
            height,
        } => {
            let (forward, right) = yaw_axes(yaw);
            let away = [at.x - centre.x, at.y - centre.y];
            let along = |way: [f32; 2]| away[0] * way[0] + away[1] * way[1];
            (0.0..=length).contains(&along(forward))
                && along(right).abs() <= half_width
                && (at.z - centre.z).abs() <= height / 2.0
        }
    }
}

impl SimWorld {
    /// Tests the standing abilities of every player when the pass is due at `now_ms`. A player at
    /// death's door counts as a living one; a dead one keeps what it had until it lives again.
    /// Observed, 19 retail quest runs with 24 deaths: the effects of the abilities end neither at
    /// the door nor at the death (but those with `RemoveOnDeath`), and no new max health goes out.
    pub(super) fn tick_standing(&mut self, now_ms: u64) {
        if now_ms < self.standing_ms.saturating_add(PASS_MS) {
            return;
        }
        self.standing_ms = now_ms;
        let content = Arc::clone(&self.content);
        let mut query = self.world.query::<(Entity, &Player, &Body, &Vitals)>();
        let mut holders: Vec<Holder> = query
            .iter(&self.world)
            .filter(|(_, _, _, vitals)| !vitals.is_dead())
            .map(|(entity, player, body, _)| Holder {
                entity,
                number: player.number,
                at: body.motion.position(),
                yaw: player.body_facing().unwrap_or_default(),
                load: player.status_effects.equip_load(),
            })
            .collect();
        holders.sort_by_key(|holder| holder.number);
        let mut wanted = Wanted::new();
        let mut found: HashMap<Entity, Found> = HashMap::new();
        for holder in holders {
            let held = self.usable_abilities(&content, holder.entity, now_ms);
            let volumes = crowd_volumes(&content.passive_abilities, &held);
            let crowds = self.crowds_of(&volumes, holder, &mut wanted, now_ms);
            if let Some(mut player) = self.world.get_mut::<Player>(holder.entity) {
                player.standing.crowds.clone_from(&crowds);
            }
            for effect in held.iter().flat_map(|ability| &ability.equip_effects) {
                let effect = Standing {
                    crc: lowercase_crc32(effect),
                    potency: PLAIN_POTENCY,
                    source: holder.number,
                };
                want(&mut wanted, holder.entity, effect);
            }
            let stands = self.stands_of(&content, holder, &mut wanted, now_ms);
            if let Some(mut player) = self.world.get_mut::<Player>(holder.entity) {
                let player = &mut *player;
                player
                    .action_list
                    .holds(&held, &stands.healthy, &crowds, &player.passives, now_ms);
            }
            self.end_lost_counts(holder.entity, now_ms);
            found.insert(
                holder.entity,
                Found {
                    state: StandingState {
                        crowds,
                        ..stands.state
                    },
                    ..stands
                },
            );
        }
        let server_ms = self.server_ms;
        let mut query = self.world.query::<(Entity, &mut Player)>();
        for (entity, mut player) in query.iter_mut(&mut self.world) {
            let player = &mut *player;
            let Some(found) = found.remove(&entity) else {
                continue;
            };
            let effects = wanted
                .remove(&entity)
                .map_or_else(Vec::new, |effects| effects.into_values().collect());
            player.standing = found.state;
            player.abilities.set_mana_shares(found.mana_shares);
            player.status_effects.set_ability_effects(
                &content.status_effects,
                effects,
                (found.taken_times, found.consumable_heal),
                server_ms,
            );
        }
    }

    /// The characters in the crowd volumes of each ability of `holder` at `now_ms`; the volumes'
    /// own effects go to `wanted`.
    fn crowds_of(
        &mut self,
        volumes: &[(String, &CrowdVolume)],
        holder: Holder,
        wanted: &mut Wanted,
        now_ms: u64,
    ) -> HashMap<String, u32> {
        if volumes.is_empty() {
            return HashMap::new();
        }
        let foes = self.foe_places(holder.entity);
        let enemies: Vec<Position> = self
            .mob_states()
            .filter(|(_, _, state)| state.health > 0)
            .map(|(_, at, _)| at)
            .chain(foes.into_iter().map(|(_, at, _)| at))
            .collect();
        let friends = self.friend_places(holder.entity);
        let mut crowds: HashMap<String, u32> = HashMap::new();
        for (ability, volume) in volumes {
            let count = crowds.entry(ability.clone()).or_default();
            if !for_load(volume, holder.load) {
                continue;
            }
            let centres: Vec<Position> = if volume.always {
                vec![holder.at]
            } else {
                self.own_areas(holder.number, now_ms, |spell| spell == volume.spell)
                    .into_iter()
                    .map(|(centre, _)| centre)
                    .collect()
            };
            let inside = |at: Position| {
                centres
                    .iter()
                    .any(|centre| within(volume.shape, (*centre, holder.yaw), at))
            };
            if !volume.friends {
                // A few dozen characters.
                *count += enemies.iter().filter(|at| inside(**at)).count() as u32;
                continue;
            }
            let takers = friends
                .iter()
                .filter(|(_, at, _)| inside(*at))
                .map(|(friend, _, _)| Entity::from_bits(*friend))
                .chain((!volume.ignores_self && inside(holder.at)).then_some(holder.entity));
            for taker in takers {
                *count += 1;
                for effect in &volume.effects {
                    want(
                        wanted,
                        taker,
                        Standing {
                            crc: lowercase_crc32(effect),
                            potency: PLAIN_POTENCY,
                            source: holder.number,
                        },
                    );
                }
            }
        }
        crowds
    }

    /// The centre and the radius of each open spell area of player `number` at `now_ms` whose
    /// spell id `picks` picks.
    fn own_areas(
        &self,
        number: u64,
        now_ms: u64,
        picks: impl Fn(&str) -> bool,
    ) -> Vec<(Position, f32)> {
        self.spell_areas
            .iter()
            .filter_map(|area| {
                let (source, spell, _, centre) = area.open_slice(now_ms)?;
                (source == number && picks(spell)).then_some((centre, area.radius_m()))
            })
            .collect()
    }

    /// The players that stand in the areas `ground` of `holder` at `now_ms` and take its effect.
    fn on_ground(&mut self, holder: Holder, ground: Ground, now_ms: u64) -> Vec<Entity> {
        let areas = self.own_areas(holder.number, now_ms, |spell| ground.is_of(spell));
        if areas.is_empty() {
            return Vec::new();
        }
        let friends = if ground.friends {
            self.friend_places(holder.entity)
        } else {
            Vec::new()
        };
        friends
            .into_iter()
            .map(|(friend, at, _)| (Entity::from_bits(friend), at))
            .chain([(holder.entity, holder.at)])
            .filter(|(_, at)| {
                areas
                    .iter()
                    .any(|(centre, radius)| at.horizontal_distance(*centre) <= *radius)
            })
            .map(|(taker, _)| taker)
            .collect()
    }

    /// What the standing abilities of `holder` give it at `now_ms`; the effects they put on
    /// players go to `wanted`.
    fn stands_of(
        &mut self,
        content: &PlayerContent,
        holder: Holder,
        wanted: &mut Wanted,
        now_ms: u64,
    ) -> Found {
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        let data = Arc::clone(&self.combat.data);
        let mut found = Found::default();
        let mut armor_share = 0.0;
        for fired in self.standing_on_player(content, (holder.entity, NO_OTHER), now_ms) {
            let ability = fired.ability;
            let share = fired.share();
            for effect in &ability.effects {
                match effect {
                    Effect::Apply {
                        side: Side::Holder,
                        ids,
                    } if ability.holds_on(effect) => {
                        let potency = fired.potency;
                        if ability.cooldown_ms > 0 {
                            if let Some(mut player) = self.world.get_mut::<Player>(holder.entity) {
                                for id in ids {
                                    player.status_effects.add_by_id(
                                        rules,
                                        id,
                                        potency,
                                        holder.number,
                                        server_ms,
                                    );
                                }
                                player.passives.fired(ability, now_ms);
                                player.action_list.fired(ability, 0);
                            }
                            continue;
                        }
                        let takers = ability.ground.map_or_else(
                            || vec![holder.entity],
                            |ground| self.on_ground(holder, ground, now_ms),
                        );
                        for taker in takers {
                            for id in ids {
                                let effect = Standing {
                                    crc: lowercase_crc32(id),
                                    potency,
                                    source: holder.number,
                                };
                                want(wanted, taker, effect);
                            }
                        }
                    }
                    Effect::CastSpell(id) if ability.holds_on(effect) => {
                        let Some(aura) = data.spell_by_id(id).filter(|spell| {
                            spell.row.target_types.as_deref() == Some(AURA_TARGETS)
                        }) else {
                            continue;
                        };
                        let radius = aura.row.radius_m.unwrap_or_default();
                        let near = self.players_within(holder.at, radius);
                        for taker in near {
                            if !self.group_mates(holder.entity, taker) {
                                continue;
                            }
                            for id in &aura.row.status_effects {
                                let effect = Standing {
                                    crc: lowercase_crc32(id),
                                    potency: PLAIN_POTENCY,
                                    source: holder.number,
                                };
                                want(wanted, taker, effect);
                            }
                        }
                    }
                    Effect::EffectTime {
                        side,
                        matched,
                        share: time,
                        ..
                    } if ability.holds_on(effect) => {
                        let times = match side {
                            Side::Holder => &mut found.taken_times,
                            Side::Other => &mut found.state.given_times,
                        };
                        times.push((matched.clone(), time * share));
                    }
                    Effect::Armor {
                        physical,
                        elemental,
                    } => {
                        found.state.physical_armor += physical * share;
                        found.state.elemental_armor += elemental * share;
                    }
                    Effect::ManaCostShare { share: cost, costs } => {
                        found.mana_shares.push((costs.clone(), cost * share));
                    }
                    Effect::ArmorHealth(health) => armor_share += health * share,
                    Effect::BlocksRanged => found.state.blocks_ranged = true,
                    Effect::MaxHealth(health) => {
                        found.state.max_health += health * share;
                        found.healthy.push(ability.id.to_lowercase());
                    }
                    Effect::ConsumableHeal(heal) => found.consumable_heal += heal * share,
                    Effect::KnockbackTaken {
                        share: taken,
                        blocking,
                    } => {
                        let sum = if *blocking {
                            &mut found.state.blocking_knockback_taken
                        } else {
                            &mut found.state.knockback_taken
                        };
                        *sum += taken * share;
                    }
                    Effect::GivenPotency {
                        matched,
                        share: potency,
                    } => {
                        let given = (matched.clone(), potency * share);
                        found.state.given_potencies.push(given);
                    }
                    Effect::Taunts => found.state.taunts = true,
                    _ => {}
                }
            }
        }
        if armor_share > 0.0 {
            let armor = self.player_armor(holder.number, DamageCategory::Physical);
            // An armor rating of a few thousand points.
            found.state.armor_health = (armor * armor_share).round() as u32;
        }
        found
    }

    /// The share the abilities of player `healer` add to its heals of player `target`
    /// (`HealScalingValueMultiplier`).
    pub(super) fn heal_share(&self, healer: Entity, target: u64) -> f64 {
        let content = Arc::clone(&self.content);
        self.standing_on_player(&content, (healer, target), self.standing_ms)
            .iter()
            .flat_map(|fired| {
                fired.ability.effects.iter().map(|effect| match effect {
                    Effect::HealShare(share) => share * fired.share(),
                    _ => 0.0,
                })
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLDER: Position = Position {
        x: 10.0,
        y: 20.0,
        z: 30.0,
    };

    fn at(right: f32, ahead: f32, up: f32) -> Position {
        Position {
            x: HOLDER.x + right,
            y: HOLDER.y + ahead,
            z: HOLDER.z + up,
        }
    }

    /// The volume of `Ultimate_Greataxe_Reaper` (build 25810808: `Radius` 1.25, `Length` 7,
    /// `Height` 5) lies ahead of a holder that faces north (yaw 0).
    #[test]
    fn a_box_volume_lies_ahead_of_its_holder() {
        let reaper = CrowdShape::Box {
            half_width: 1.25,
            length: 7.0,
            height: 5.0,
        };
        let inside = |place| within(reaper, (HOLDER, 0.0), place);
        assert!(inside(at(1.0, 6.5, 0.0)));
        assert!(!inside(at(1.0, 7.5, 0.0)), "too far ahead");
        assert!(!inside(at(1.5, 6.5, 0.0)), "beside it");
        assert!(!inside(at(0.0, -1.0, 0.0)), "behind");
        assert!(!inside(at(0.0, 3.0, 3.0)), "above");
    }

    /// `Ultimate_Flail_Eldritch`: "Range of heal aura varies based on what equip load the player
    /// is".
    #[test]
    fn a_volume_for_a_load_counts_at_that_load_alone() {
        let volume = CrowdVolume {
            spell: "Spell_Flail_Ultimate_PerNearby_Detection_Med".to_owned(),
            shape: CrowdShape::Sphere { radius: 4.0 },
            friends: true,
            ignores_self: true,
            always: true,
            effects: Vec::new(),
        };
        assert!(for_load(&volume, Some(EquipLoad::Normal)));
        assert!(!for_load(&volume, Some(EquipLoad::Fast)));
        assert!(!for_load(&volume, None));
        let plain = CrowdVolume {
            spell: "Spell_Passive_Greataxe_Mauler_ArmorWhenFoesNear".to_owned(),
            ..volume
        };
        assert!(for_load(&plain, None));
    }

    /// Of one effect from two givers the stronger holds.
    #[test]
    fn the_stronger_of_two_givers_holds() {
        const EFFECT: u32 = 7;
        let taker = Entity::from_bits(1);
        let mut wanted = Wanted::new();
        for (potency, source) in [(1.0, 1), (2.0, 2), (1.5, 3)] {
            let effect = Standing {
                crc: EFFECT,
                potency,
                source,
            };
            want(&mut wanted, taker, effect);
        }
        assert_eq!(wanted[&taker][&EFFECT].source, 2);
    }
}
