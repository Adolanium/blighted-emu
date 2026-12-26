// SPDX-License-Identifier: AGPL-3.0-or-later
//! The raid on a PvP camp: its owner's PvP foes hit the built camp, it heals a little every
//! second, and at no health it falls and goes.
//!
//! Observed (retail `enemy_pvp_destroying_camp`, the owner's view of an enemy who destroys its
//! `CampT5_PVP`; seconds from the ledger's first record):
//!
//! - The built camp stands with its blueprint's `HP` as health and most (22000 of 22000,
//!   0.478 s; [`super::camps::BUILT_HEALTH_CHANGE_FLAGS`]).
//! - Each hit sends the vitals' health alone (`01 01`; 22000 to 20772.285 at 11.024 s, then 690
//!   to 2,250 points a hit). With a hit, each of the slice's two hit events that is not running
//!   starts: component 13 with 0.8 s and component 14 with 0.05 s; each sends its end (delay 0)
//!   after its delay (13: 11.024 to 11.820 s; 14: 11.024 to 11.090 s, 11.720 to 11.788 s).
//! - The owner's camping state (1292) says `isCampUnderAttack` at the first hit (11.024 s) and
//!   not at the fall (29.288 s).
//! - A hurt camp gains 220 health a second (11.820, 12.823, 13.821 s, ... while below its most:
//!   a hundredth of 22000).
//! - At no health (29.288 s) the camp falls: its buildable controller is state 6 with an empty
//!   committed list at the next version and ruin damage type 5, the vitals send health 0 and the
//!   dead head of their life block, and the slice's own delayed event (component 4) starts with
//!   3.0 s. The owner's home point list (3652) changes in the same tick. The event's end
//!   (completed) goes out 3.001 s later (32.289 s) and the slot stops 15 ms after it (32.304 s).
//!   Then the owner's builder state (2270) counts no placed camp and its camping state names no
//!   camp (the zero id, facet `0xffffffff`) with a bind cooldown end
//!   ([`CAMP_LOST_COOLDOWN_MS`]).
//!
//! Inferred: the attacker is a PvP foe of the owner (the owner's PvP flag is the camp's
//! `ownerPvPFlag`; [`SimWorld::pvp_foes`]); a camp that is not built yet takes no hits; a hit's
//! health is the base damage of the attacker's level times its attack row's coefficient, as a
//! hit on a siege structure ([`SimWorld::level_hit_amount`]); the attacker gets the hit's 2071
//! as on a start object that takes the players' hits (the ledger is the owner's: it holds no
//! attacker's 2071); the regeneration runs on a 1 s clock from the first hit and the camp is no
//! more under attack once whole again; the fallen camp leaves its owner's save and home points
//! at the fall (the 3652 of 29.288 s), as a demolished one, with no 6760 (none in the ledger).
//!
//! Unknown, not sent: the committed resources that left the list one by one during the raid
//! (`WoodT1` 5 to 0, then `FlintT1` 1 to 0, at 11.720 s to 28.187 s, at hits of no common size
//! or health; the slice's buildable controller holds `m_ruinHealth` 0 and `m_ruinStates`, lists
//! of its parts to show or hide, and names no such loss); the camp's second interact (component 15) that showed at
//! the fall; the placement obstruction that rose at 10.889 s.

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_messages::combat::{DamageDealtMsg, DamageItem, HIT_TAG, NEUTRAL_SCALE};
use nw_messages::keyed_list::KeyedList;
use nw_messages::{
    BuildableControllerState, BundleMember, DelayedEventState, MemberState, OwnershipState,
    ServerMessage, VitalsSlot0, VitalsState,
};
use nw_sim_core::Position;
use uuid::Uuid;

use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::{Capsule, UPRIGHT};
use crate::world::attack::amount_of;

use super::camps::{BUILT_HEALTH_CHANGE_FLAGS, CampEntity, put_member};
use super::{Player, SimWorld};

/// How often a hurt camp heals (Observed: 1.0 s between the gains).
const REGENERATION_INTERVAL_MS: u64 = 1_000;
/// A heal gives one part in this of the camp's most health (Observed: 220 of 22000).
const REGENERATION_PARTS: u32 = 100;
/// The slice's hit events: its delayed events other than its own, in component order.
const HIT_EVENTS: usize = 2;
/// The delays of the hit events (Observed: 0.8 s on component 13 and 0.05 s on 14).
const HIT_EVENT_DELAYS_S: [f32; HIT_EVENTS] = [0.8, 0.05];
const HIT_EVENT_DELAYS_MS: [u64; HIT_EVENTS] = [800, 50];
/// A delayed event's delay at its end (Observed).
const EVENT_ENDED_S: f32 = 0.0;
/// The buildable controller state of a fallen camp and its ruin damage type (Observed; the
/// type's meaning is Unknown).
pub(super) const FALLEN: u8 = 6;
pub(super) const FALLEN_RUIN_DAMAGE_TYPE: u8 = 5;
/// The delay of the slice's own delayed event at the fall (Observed: 3.0 s, its end 3.001 s
/// later).
const FALL_EVENT_S: f32 = 3.0;
const FALL_EVENT_MS: u64 = 3_000;
/// The fall event's end (Observed: `delayedEventCompleted` 1).
const FALL_EVENT_COMPLETED: bool = true;
/// How long after its camp went its owner may not bind a camp. Observed: the 1292 of 32.289 s
/// named an end 121.05 s after its record. Inferred: two minutes, the server's
/// `javelin.camp-destroy-duration-minutes`; the client registers that key with no value
/// (`FUN_1401d76f0`) and never reads it, and the retail remote config does not hold it. The
/// 1.05 s left over is Unknown.
pub(super) const CAMP_LOST_COOLDOWN_MS: u64 = 120_000;
/// The body a hit meets on a camp (Own rule: a camp's tent and fire stand about 3 m wide and
/// 2 m high; its slice's collision shape is not read).
const CAMP_BODY: Capsule = Capsule {
    radius_m: 1.5,
    height_m: 2.0,
    half_line_m: UPRIGHT,
};

/// The health of a built PvP camp and its raid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CampHealth {
    /// Its most health: its blueprint's `HP`.
    pub(super) max: u16,
    /// Its health now.
    now: u32,
    /// Its owner's foes hit it since it was last whole (the camping state's
    /// `isCampUnderAttack`).
    pub(super) under_attack: bool,
    /// Its next heal (sim ms).
    regenerates_ms: Option<u64>,
    /// When each running hit event ends (sim ms).
    hit_events_end_ms: [Option<u64>; HIT_EVENTS],
    /// Where its fall stands.
    fall: Option<Fall>,
}

/// A fallen camp's way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fall {
    /// Its fall event runs to `ends_ms` (sim ms).
    Event { ends_ms: u64 },
    /// Its fall event ended: it goes at the next tick.
    Ended,
}

impl CampHealth {
    /// A whole camp of `max` health.
    pub(super) fn whole(max: u16) -> Self {
        Self {
            max,
            now: u32::from(max),
            under_attack: false,
            regenerates_ms: None,
            hit_events_end_ms: [None; HIT_EVENTS],
            fall: None,
        }
    }

    /// It stands and takes hits.
    pub(super) const fn standing(&self) -> bool {
        self.fall.is_none()
    }

    /// It takes a hit of `amount` at `now_ms`: its health, its foes' mark, its heal clock and
    /// the hit events that start (their indexes). At no health it falls.
    fn hit(&mut self, amount: u32, now_ms: u64) -> Vec<usize> {
        self.now = self.now.saturating_sub(amount);
        if self.now == 0 {
            self.fall = Some(Fall::Event {
                ends_ms: now_ms.saturating_add(FALL_EVENT_MS),
            });
            self.regenerates_ms = None;
            self.hit_events_end_ms = [None; HIT_EVENTS];
            self.under_attack = false;
            return Vec::new();
        }
        self.under_attack = true;
        self.regenerates_ms
            .get_or_insert(now_ms.saturating_add(REGENERATION_INTERVAL_MS));
        (0..HIT_EVENTS)
            .filter(|index| {
                let idle = self.hit_events_end_ms[*index].is_none();
                if idle {
                    self.hit_events_end_ms[*index] =
                        Some(now_ms.saturating_add(HIT_EVENT_DELAYS_MS[*index]));
                }
                idle
            })
            .collect()
    }

    /// Its heal due at `now_ms`: the new health, when one is due; once whole it is no more
    /// under attack.
    fn regenerate(&mut self, now_ms: u64) -> Option<u32> {
        let due = self.regenerates_ms.filter(|due| now_ms >= *due)?;
        let max = u32::from(self.max);
        self.now = self.now.saturating_add(max / REGENERATION_PARTS).min(max);
        if self.now == max {
            self.regenerates_ms = None;
            self.under_attack = false;
        } else {
            self.regenerates_ms = Some(due.saturating_add(REGENERATION_INTERVAL_MS));
        }
        Some(self.now)
    }

    /// The hit events that end at `now_ms` (their indexes).
    fn ended_hit_events(&mut self, now_ms: u64) -> Vec<usize> {
        (0..HIT_EVENTS)
            .filter(|index| {
                let ended = self.hit_events_end_ms[*index].is_some_and(|end| now_ms >= end);
                if ended {
                    self.hit_events_end_ms[*index] = None;
                }
                ended
            })
            .collect()
    }

    /// Its fall event ends at `now_ms`: it then goes at the next tick.
    fn fall_event_ends(&mut self, now_ms: u64) -> bool {
        let ends = matches!(self.fall, Some(Fall::Event { ends_ms }) if now_ms >= ends_ms);
        if ends {
            self.fall = Some(Fall::Ended);
        }
        ends
    }
}

/// A delayed event member of component `component` with delay `delay_s` (and `completed`).
pub(super) fn delayed_event(component: u8, delay_s: f32, completed: Option<bool>) -> BundleMember {
    BundleMember {
        component: u64::from(component),
        state: MemberState::DelayedEvent(DelayedEventState {
            total_delay_s: Some(delay_s),
            completed,
        }),
    }
}

/// What a camp's slice gives its raid: the vitals component, its own delayed event and its hit
/// events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RaidComponents {
    vitals: u8,
    fall_event: Option<u8>,
    hit_events: [Option<u8>; HIT_EVENTS],
}

impl SimWorld {
    /// The players with a camp that has health, with that camp.
    fn raided_camps(&mut self) -> Vec<(Entity, CampEntity)> {
        self.world
            .query::<(Entity, &Player)>()
            .iter(&self.world)
            .filter_map(|(entity, player)| {
                let camp = player.travel.camp?;
                camp.health.is_some().then_some((entity, camp))
            })
            .collect()
    }

    /// The camp of `owner` takes `health`.
    fn set_camp_health(&mut self, owner: Entity, health: CampHealth) {
        if let Some(mut player) = self.world.get_mut::<Player>(owner)
            && let Some(camp) = player.travel.camp.as_mut()
        {
            camp.health = Some(health);
        }
    }

    /// The raid components of the slice of camp `camp`; `None` for a camp without vitals.
    fn raid_components(&self, camp: &CampEntity) -> Option<RaidComponents> {
        let slice = self.camp_slice_of(camp)?;
        let vitals = slice.vitals.as_ref()?.component;
        let fall_event = slice.station.delayed_event;
        let mut others = slice
            .delayed_events
            .iter()
            .copied()
            .filter(|component| Some(*component) != fall_event);
        Some(RaidComponents {
            vitals,
            fall_event,
            hit_events: std::array::from_fn(|_| others.next()),
        })
    }

    /// The vitals (component `component`) of camp `camp`.
    fn camp_vitals(&self, camp: &CampEntity, component: u8) -> Option<VitalsSlot0> {
        self.stations
            .members(camp.number)?
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Vitals(VitalsState {
                    slot_0: Some(slot), ..
                }) if member.component == u64::from(component) => Some(*slot),
                _ => None,
            })
    }

    /// The vitals (component `component`) of camp `camp` take `change`: its set fields go into
    /// the group's whole vitals, and all but `maxHealth` go to the viewers.
    pub(super) fn change_camp_vitals(
        &mut self,
        camp: &CampEntity,
        component: u8,
        change: VitalsSlot0,
    ) {
        let Some(mut whole) = self.camp_vitals(camp, component) else {
            return;
        };
        whole.health_amount = change.health_amount.or(whole.health_amount);
        whole.vitals_data = change.vitals_data.or(whole.vitals_data);
        whole.health_change_flags = change.health_change_flags.or(whole.health_change_flags);
        whole.health_max = change.health_max.or(whole.health_max);
        whole.max_health = change.max_health.or(whole.max_health);
        let member = |slot| BundleMember {
            component: u64::from(component),
            state: MemberState::Vitals(VitalsState {
                slot_0: Some(slot),
                slot_1: None,
            }),
        };
        let merged = member(whole);
        self.stations.change_camp(
            camp.number,
            |members| put_member(members, merged),
            vec![member(VitalsSlot0 {
                max_health: None,
                ..change
            })],
        );
    }

    /// The built PvP camp `camp` (vitals component `component`) is whole with `max` health
    /// (Observed: `Hivecamp` 102.939 s, `01 19`: health, flags 3 and most; its later group
    /// holds `maxHealth` 22000 too).
    pub(super) fn camp_whole(&mut self, camp: &CampEntity, component: u8, max: u16) {
        self.change_camp_vitals(
            camp,
            component,
            VitalsSlot0 {
                health_amount: Some(f32::from(max)),
                health_change_flags: Some(BUILT_HEALTH_CHANGE_FLAGS),
                health_max: Some(f32::from(max)),
                max_health: Some(max),
                ..VitalsSlot0::default()
            },
        );
    }

    /// The standing PvP camps an attack of player `entity` can meet: those of its PvP foes, by
    /// their slot keys, with [`CAMP_BODY`].
    pub(super) fn camp_places(&mut self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        self.raided_camps()
            .into_iter()
            .filter(|(owner, camp)| {
                camp.health.is_some_and(|health| health.standing()) && self.pvp_foes(entity, *owner)
            })
            .map(|(_, camp)| (camp.number, camp.position, CAMP_BODY))
            .collect()
    }

    /// The player whose camp is `number`, with that camp.
    fn camp_owner_of(&mut self, number: u64) -> Option<(Entity, CampEntity)> {
        self.world
            .query::<(Entity, &Player)>()
            .iter(&self.world)
            .find_map(|(entity, player)| {
                let camp = player.travel.camp?;
                (camp.number == number).then_some((entity, camp))
            })
    }

    /// A hit of player `entity` (`number`, on `attacker`) with its attack `damage_id` on
    /// `target` at `now_ms` (module doc): `None` when `target` is no camp. A camp that takes no
    /// hits is no target, a fallen one is dead, and one of a player who is no PvP foe of the
    /// attacker is of its side.
    pub(super) fn camp_hit(
        &mut self,
        (entity, number, attacker): (Entity, u64, &ConnectionRef),
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        let (owner, camp) = self.camp_owner_of(target)?;
        let (Some(mut health), Some(components)) = (camp.health, self.raid_components(&camp))
        else {
            return Some(Err(AttackRefusal::UnknownTarget));
        };
        if !health.standing() {
            return Some(Err(AttackRefusal::TargetDead));
        }
        if !self.pvp_foes(entity, owner) {
            return Some(Err(AttackRefusal::OwnSide));
        }
        let Some(row) = self.combat.data.attack(damage_id) else {
            return Some(Err(AttackRefusal::NotWeaponAttack));
        };
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        let amount = self.level_hit_amount(number, row.coefficient);
        let was_under_attack = health.under_attack;
        let started = health.hit(amount, now_ms);
        self.set_camp_health(owner, health);
        let fell = !health.standing();
        if fell {
            self.fell_camp(owner, &camp, components);
        } else {
            if !was_under_attack {
                self.camping_changed(owner);
            }
            self.change_camp_vitals(&camp, components.vitals, health_change(health.now));
            let events = started
                .into_iter()
                .filter_map(|index| {
                    components.hit_events[index]
                        .map(|component| delayed_event(component, HIT_EVENT_DELAYS_S[index], None))
                })
                .collect();
            self.change_camp_members(&camp, events);
        }
        let item = DamageItem {
            tag,
            amount: amount_of(amount),
            scale: NEUTRAL_SCALE,
        };
        self.send_reliable(
            attacker.clone(),
            &ServerMessage::DamageDealt(DamageDealtMsg::on_spawned_object(
                number,
                (camp.gde_ref, camp.facet()),
                item,
                fell,
            )),
        );
        tracing::debug!(player = number, camp = target, amount, fell, "camp hit");
        Some(Ok(AttackOutcome::Hit { target, amount }))
    }

    /// The camping state of player `owner` goes out again.
    fn camping_changed(&mut self, owner: Entity) {
        if let Some(mut player) = self.world.get_mut::<Player>(owner) {
            player.travel.camping_changed();
        }
    }

    /// The camp `camp` of player `owner` falls (module doc): state 6 with no committed
    /// resources, its vitals dead, its own delayed event runs; its owner's save forgets it.
    fn fell_camp(&mut self, owner: Entity, camp: &CampEntity, components: RaidComponents) {
        if let Some(mut player) = self.world.get_mut::<Player>(owner) {
            player.travel.forget_placed_camp();
        }
        let version = self.stations.members(camp.number).and_then(|members| {
            members.iter().find_map(|member| match &member.state {
                MemberState::BuildableController(BuildableControllerState {
                    committed_resources: Some(KeyedList::Full(list)),
                    ..
                }) => list.version,
                _ => None,
            })
        });
        let fallen = BuildableControllerState {
            current_state: Some(FALLEN),
            committed_resources: Some(KeyedList::full(
                version.unwrap_or_default().saturating_add(1),
                Vec::new(),
            )),
            ruin_damage_type: Some(FALLEN_RUIN_DAMAGE_TYPE),
            ..BuildableControllerState::default()
        };
        let merged = fallen.clone();
        self.change_buildable(
            camp,
            |state| {
                state.current_state = merged.current_state;
                state.committed_resources = merged.committed_resources;
                state.ruin_damage_type = merged.ruin_damage_type;
            },
            Some(fallen),
        );
        let life = self
            .camp_vitals(camp, components.vitals)
            .and_then(|slot| slot.vitals_data);
        self.change_camp_vitals(
            camp,
            components.vitals,
            VitalsSlot0 {
                health_amount: Some(0.0),
                vitals_data: life.map(nw_messages::VitalsData::broken),
                ..VitalsSlot0::default()
            },
        );
        if let Some(component) = components.fall_event {
            self.change_camp_members(camp, vec![delayed_event(component, FALL_EVENT_S, None)]);
        }
        tracing::info!(camp = camp.number, "camp fell");
    }

    /// The raids at `now_ms` (module doc): hit events that end send their end, hurt camps heal,
    /// a fall event that ends sends its completion, and a camp whose fall event ended goes.
    pub(super) fn tick_camp_raids(&mut self, now_ms: u64) {
        for (owner, camp) in self.raided_camps() {
            let Some(mut health) = camp.health else {
                continue;
            };
            if health.fall == Some(Fall::Ended) {
                self.camp_gone(owner);
                continue;
            }
            let Some(components) = self.raid_components(&camp) else {
                continue;
            };
            let ended = health.ended_hit_events(now_ms);
            let was_under_attack = health.under_attack;
            let healed = health.regenerate(now_ms);
            let fall_ended = health.fall_event_ends(now_ms);
            self.set_camp_health(owner, health);
            if was_under_attack && !health.under_attack {
                self.camping_changed(owner);
            }
            let mut changes: Vec<BundleMember> = ended
                .into_iter()
                .filter_map(|index| components.hit_events[index])
                .map(|component| delayed_event(component, EVENT_ENDED_S, None))
                .collect();
            if fall_ended && let Some(component) = components.fall_event {
                changes.push(delayed_event(
                    component,
                    FALL_EVENT_S,
                    Some(FALL_EVENT_COMPLETED),
                ));
            }
            self.change_camp_members(&camp, changes);
            if let Some(now) = healed {
                self.change_camp_vitals(&camp, components.vitals, health_change(now));
            }
        }
    }

    /// The fallen camp of player `owner` goes: its entity leaves the world and the camping state
    /// names no camp with the cooldown ([`CAMP_LOST_COOLDOWN_MS`]).
    fn camp_gone(&mut self, owner: Entity) {
        let unix_ms = self.unix_ms();
        self.despawn_camp(owner);
        if let Some(mut player) = self.world.get_mut::<Player>(owner) {
            player.travel.camp_lost(unix_ms);
        }
    }

    /// The companies `read` got their look: the camps of their members name it
    /// ([`super::camps::CampOwner`]).
    pub(super) fn show_camp_owners(&mut self, read: &[Uuid]) {
        let owners: Vec<(Entity, CampEntity)> = self
            .world
            .query::<(Entity, &Player)>()
            .iter(&self.world)
            .filter_map(|(entity, player)| {
                let company = player.social.company()?;
                let camp = player.travel.camp?;
                read.contains(&Uuid::from_bytes(company))
                    .then_some((entity, camp))
            })
            .collect();
        for (owner, camp) in owners {
            let Some(component) = self
                .camp_slice_of(&camp)
                .and_then(|slice| slice.station.ownership)
                .map(|(component, _)| component)
            else {
                continue;
            };
            let Some(shown) = self.camp_owner(owner).map(|owner| owner.ownership()) else {
                continue;
            };
            let Some(state) = self.stations.members(camp.number).and_then(|members| {
                members.iter().find_map(|member| match &member.state {
                    MemberState::Ownership(state) if member.component == u64::from(component) => {
                        Some(state.clone())
                    }
                    _ => None,
                })
            }) else {
                continue;
            };
            self.change_camp_members(
                &camp,
                vec![BundleMember {
                    component: u64::from(component),
                    state: MemberState::Ownership(OwnershipState {
                        guild_id: shown.guild_id,
                        guild_owner: shown.guild_owner,
                        guild_crest: shown.guild_crest,
                        faction_type: shown.faction_type,
                        ..state
                    }),
                }],
            );
        }
    }
}

/// The vitals change of a hurt camp's health `health` (Observed: `01 01`, the health alone).
#[allow(
    clippy::cast_precision_loss,
    reason = "a camp's health stays below 2^16"
)]
fn health_change(health: u32) -> VitalsSlot0 {
    VitalsSlot0 {
        health_amount: Some(health as f32),
        ..VitalsSlot0::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The retail camp's health (`CampT5_PVP` `HP`).
    const RETAIL_MAX: u16 = 22_000;
    /// The retail first hit (22000 to 20772.285 at 11.024 s).
    const RETAIL_FIRST_HIT: u32 = 1_228;
    const HIT_MS: u64 = 11_024;

    #[test]
    fn a_hit_starts_the_idle_hit_events_and_the_heal_clock() {
        let mut health = CampHealth::whole(RETAIL_MAX);
        assert_eq!(
            health.hit(RETAIL_FIRST_HIT, HIT_MS),
            [0, 1],
            "both events start"
        );
        assert!(health.under_attack);
        assert_eq!(health.now, u32::from(RETAIL_MAX) - RETAIL_FIRST_HIT);
        let short = HIT_MS + HIT_EVENT_DELAYS_MS[1];
        assert_eq!(
            health.hit(RETAIL_FIRST_HIT, short - 1),
            Vec::<usize>::new(),
            "running events do not start again"
        );
        assert_eq!(
            health.ended_hit_events(short),
            [1],
            "the 0.05 s event ends first"
        );
        assert_eq!(
            health.hit(RETAIL_FIRST_HIT, short),
            [1],
            "an ended event starts again"
        );
        assert_eq!(
            health.ended_hit_events(HIT_MS + HIT_EVENT_DELAYS_MS[0]),
            [0, 1]
        );
    }

    #[test]
    fn a_hurt_camp_heals_a_hundredth_a_second_until_whole() {
        let mut health = CampHealth::whole(RETAIL_MAX);
        health.hit(RETAIL_FIRST_HIT, HIT_MS);
        assert_eq!(
            health.regenerate(HIT_MS + REGENERATION_INTERVAL_MS - 1),
            None
        );
        let first =
            u32::from(RETAIL_MAX) - RETAIL_FIRST_HIT + u32::from(RETAIL_MAX) / REGENERATION_PARTS;
        assert_eq!(
            health.regenerate(HIT_MS + REGENERATION_INTERVAL_MS),
            Some(first),
            "220 of 22000 (retail 11.820 s)"
        );
        let mut at = HIT_MS + REGENERATION_INTERVAL_MS;
        while health.under_attack {
            at += REGENERATION_INTERVAL_MS;
            health.regenerate(at).expect("a heal each second");
        }
        assert_eq!(
            health.now,
            u32::from(RETAIL_MAX),
            "whole and no more under attack"
        );
        assert_eq!(health.regenerate(at + REGENERATION_INTERVAL_MS), None);
    }

    #[test]
    fn a_camp_at_no_health_falls_and_its_event_ends_after_three_seconds() {
        let mut health = CampHealth::whole(RETAIL_MAX);
        health.hit(RETAIL_FIRST_HIT, HIT_MS);
        assert_eq!(health.hit(u32::MAX, HIT_MS + 1), Vec::<usize>::new());
        assert!(!health.standing());
        assert!(
            !health.under_attack,
            "retail 29.288 s: no more under attack"
        );
        assert_eq!(health.regenerate(HIT_MS + REGENERATION_INTERVAL_MS), None);
        assert!(!health.fall_event_ends(HIT_MS + FALL_EVENT_MS));
        assert!(health.fall_event_ends(HIT_MS + 1 + FALL_EVENT_MS));
        assert_eq!(health.fall, Some(Fall::Ended));
    }
}
