// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Ice Pylon of the ice gauntlet: a thing with health that a player's spell stands up, that
//! shoots at the player's enemies, and that talks with the player's script.
//!
//! **Observed** (build 25810808, the slices `ice_pylon*.dynamicslice` and their spell rows): the
//! four spells of the ability each stand up their own slice, with the same parts but for the
//! numbers of the [`PylonKind`]. The slice tells its owner `Pylon_Spawn` at its birth and
//! `Pylon_Death` at its end, and takes `Enable_PylonBurst`, `Pylon_Dodge` and
//! `IcePylon_Manual_Destroy` from the owner. The script sends those three through the entry
//! `0xb40` of its context ([`StepAction::TellSpells`]) and reads the first two in its own state
//! (`FUN_142154530`: the mana, the cooldown and the cooldown's end).
//!
//! **Observed** (`EXP-Lazarus-Instrumentality`, pylon `a0032435…`, 641.342 s to 657.709 s): the
//! first shot came 1.10 s after the birth, the next 2.00 s after the one before while it had a
//! target; the burst timers changed each second from 1.03 s on; the parts that take it away
//! started 15.00 s after the birth and the entity went 1.37 s later. A shot 1.60 s and the next
//! 1.00 s after the one before are those of the owner's dodge (the slice: 0.1 s after the
//! message, then each second for 1.1 s). The pylon `b25b6250…` lost health to the mobs of an
//! expedition.
//!
//! Its frost ring is an effect area of its slice for friends ([`super::effect_areas`]).
//! **Observed** (three shared retail captures): a player got the frost at another player's pylon.
//!
//! **Inferred**: it shoots at the nearest enemy it sees; a pylon without health goes as one whose
//! time is over, and its frost ends then.

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_content::player_abilities::{SpellProjectile, SpellRow};
use nw_content::player_attacks::Flight;
use nw_content::slice_signals::SliceSignals;
use nw_content::spell_slices::SpellSlice;
use nw_content::town_props::ASSET_ID_LEN;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::combat::{DamageDealtMsg, DamageItem, HIT_TAG, NEUTRAL_SCALE};
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    BundleMember, MemberState, ServerMessage, VitalsData, VitalsSlot0, VitalsState, facet_of_raw_id,
};
use nw_sim_core::combat::armor_share;
use nw_sim_core::tick::nearest_ms;
use nw_sim_core::{Ground, Position};

use super::abilities::{Caster, ahead_of};
use super::attack::amount_of;
use super::camp_raids::delayed_event;
use super::camps::put_member;
use super::projectile::muzzle_of;
use super::spell_areas::{SpawnedEntity, SpellArea, born_vitals};
use super::{Player, SimWorld, Vitals};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::Capsule;

/// The `AbilityInstanceType` of a pylon (`ability-instances.json`).
pub(super) const PYLON_INSTANCE_TYPE: u8 = 1;

/// What a pylon tells its owner at its birth and at its end.
const SPAWN_MESSAGE: &str = "Pylon_Spawn";
const DEATH_MESSAGE: &str = "Pylon_Death";
/// What the owner's script tells its pylons: to burst, to shoot faster, to go.
const BURST_MESSAGE: &str = "Enable_PylonBurst";
const DODGE_MESSAGE: &str = "Pylon_Dodge";
const DESTROY_MESSAGE: &str = "IcePylon_Manual_Destroy";

/// The spell of a pylon's shot, and the flight of its slice (`icemagic_pylon_proj`) and of its
/// ranged attack (`IceMagic`, `Pylon`).
const SHOT_SPELL: &str = "IceMagic_Pylon_Projectile";
const SHOT_RANGE_M: f32 = 50.0;
const SHOT_RADIUS_M: f32 = 0.15;
const SHOT_FLIGHT: Flight = Flight {
    base_speed_mps: 100.0,
    extra_speed_mps: 25.0,
    time_for_max_speed_s: 1.0,
    gravity_mps2: 0.0,
    lifetime_s: 0.5,
    launch: None,
};
/// The spell of its burst.
const BURST_SPELL: &str = "IceMagic_Spell_PylonBurst";

/// How far it sees its targets.
const SIGHT_M: f32 = 20.0;
/// From its birth to its first shot, and from a shot to the next.
const FIRST_SHOT_MS: u64 = 1_000;
const SHOT_GAP_MS: u64 = 2_000;
/// Its faster shots after its owner's dodge: the first, the next, and how long.
const DODGE_SHOT_MS: u64 = 100;
const DODGE_SHOT_GAP_MS: u64 = 1_000;
const DODGE_LASTS_MS: u64 = 1_100;
/// From its birth to its end, and from there until the entity goes.
const LIFE_MS: u64 = 15_000;
const LEAVES_MS: u64 = 1_300;
/// After this long without a hit, a pylon that heals is whole again (`IceMagic_PylonHitCheck`,
/// `IceMagic_PylonRefresh`).
const HEALS_AFTER_MS: u64 = 5_000;

/// Its body.
const PYLON_BODY: Capsule = Capsule {
    radius_m: 0.2,
    height_m: 1.2,
    half_line_m: [0.0, 0.0],
};
/// The share of a hit its vitals row takes off (`PhysicalMitigation`, `ElementalMitigation`),
/// and its armor (`ArmorRatingOverride`).
const MITIGATION: f64 = 0.35;
const ARMOR: f64 = 496.0;
/// The change flags of a hit on it (retail pylon `b25b6250…`).
pub(super) const HIT_CHANGE_FLAGS: u8 = 3;

/// The components of a pylon's slice that all kinds share.
const VITALS_COMPONENT: u8 = 1;
const SPELL_COMPONENT: u64 = 4;
const OWNERSHIP_COMPONENT: u64 = 5;
/// The vitals and the damage receiver of a retail pylon at its birth.
const VITALS_STATE: &[u8] = &[
    0x01, 0x0f, 0x01, 0xff, 0x45, 0x01, 0xdf, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0b, 0xbb, 0x2e,
    0xb5, 0x3b, 0x3a, 0x6d, 0xcf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x45,
    0x01, 0xdf, 0x07, 0x00, 0x00, 0x3f, 0x80, 0x00, 0x00, 0x4b, 0x00, 0x00, 0x3b, 0x7b, 0xd3, 0x5b,
    0x00, 0x00, 0x00, 0x14, 0x08, 0x1e,
];
const DAMAGE_RECEIVER_STATE: &[u8] = &[0x03, 0xb8, 0x17, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x20];

/// A timed part of the slice: its component and how long it runs, s.
pub(super) type Timer = (u8, f32);
/// The timer of no run.
pub(super) const NOT_RUNNING_S: f32 = 0.0;
/// The first timed part of a slice.
const FIRST_TIMER: u8 = 9;
/// The longest life of a slice, which its own end is always before.
const LIFE_LIMIT: Timer = (11, 45.0);
/// The parts that a slice's end starts, of the kinds with 13 of them.
const END_TIMERS: &[Timer] = &[
    (9, 0.1),
    (10, 0.1),
    (12, 1.3),
    (13, 0.15),
    (14, 0.1),
    (15, 0.1),
    (16, 0.15),
    (17, 0.1),
    (18, 0.1),
    (19, 0.1),
    (20, 0.15),
    (21, 0.1),
];
/// The same of the ultimate, which has one more.
const ULTIMATE_END_TIMERS: &[Timer] = &[
    (9, 0.1),
    (10, 0.1),
    (12, 1.3),
    (13, 0.15),
    (14, 0.1),
    (15, 0.1),
    (16, 0.15),
    (17, 0.15),
    (18, 0.1),
    (19, 0.1),
    (20, 0.1),
    (21, 0.15),
    (22, 0.1),
];
/// How long the charge at its birth, the two parts of a shot and a half turn of the burst take.
const CHARGE_S: f32 = 1.0;
const SHOT_S: [f32; 2] = [0.05, 1.25];
const BURST_HALF_S: f32 = 1.0;

/// The timed parts of a slice after those of its end.
#[derive(Debug, PartialEq)]
struct WorkTimers {
    /// The part with no state, between those of the end and these.
    marker: u8,
    shot: [u8; 2],
    charge: u8,
    /// The first half turn of the burst, which ends with a burst, and the second.
    burst: [u8; 2],
    burst_pause: u8,
    /// The burst's effect, which has a state and never runs.
    burst_effect: u8,
}

/// One of the pylons.
#[derive(Debug, PartialEq)]
struct PylonKind {
    spell: &'static str,
    asset: [u8; ASSET_ID_LEN],
    /// Its health as a share of its owner's most.
    health_share: f32,
    /// The CRC-32 of its vitals row.
    vitals_id: u32,
    /// It is whole again [`HEALS_AFTER_MS`] after its last hit.
    heals: bool,
    end_timers: &'static [Timer],
    work: WorkTimers,
}

/// The working parts of the kinds with 13 parts of the end.
const WORK_TIMERS: WorkTimers = WorkTimers {
    marker: 22,
    shot: [23, 24],
    charge: 25,
    burst: [28, 29],
    burst_pause: 26,
    burst_effect: 27,
};
/// The vitals rows `IceMagicPylon` and `IceMagicPylonUltimate`.
const VITALS_ID: u32 = 997_970_779;
const ULTIMATE_VITALS_ID: u32 = 448_010_710;

const PYLON_KINDS: [PylonKind; 4] = [
    PylonKind {
        spell: "IceMagic_Spell_Pylon",
        asset: 0x4be0_c5be_7fee_5444_aa10_b3e6_f1b2_f76f_u128.to_be_bytes(),
        health_share: 0.2,
        vitals_id: VITALS_ID,
        heals: false,
        end_timers: END_TIMERS,
        work: WORK_TIMERS,
    },
    PylonKind {
        spell: "IceMagic_Spell_Pylon_Regen",
        asset: 0x4482_b7c1_5608_5ddb_9529_b628_75c6_9e7f_u128.to_be_bytes(),
        health_share: 0.2,
        vitals_id: VITALS_ID,
        heals: true,
        end_timers: END_TIMERS,
        work: WORK_TIMERS,
    },
    PylonKind {
        spell: "IceMagic_Spell_Pylon_Refresh",
        asset: 0xf16c_ca73_cbb3_50d0_86b2_30da_ad72_8b02_u128.to_be_bytes(),
        health_share: 0.2,
        vitals_id: VITALS_ID,
        heals: true,
        end_timers: END_TIMERS,
        work: WORK_TIMERS,
    },
    PylonKind {
        spell: "IceMagic_Spell_Pylon_Ultimate",
        asset: 0xd203_259b_8907_533f_8aa8_0285_851f_73ef_u128.to_be_bytes(),
        health_share: 0.4,
        vitals_id: ULTIMATE_VITALS_ID,
        heals: true,
        end_timers: ULTIMATE_END_TIMERS,
        work: WorkTimers {
            marker: 23,
            shot: [24, 25],
            charge: 26,
            burst: [29, 30],
            burst_pause: 27,
            burst_effect: 28,
        },
    },
];

impl PylonKind {
    fn of(spell: &str) -> Option<&'static Self> {
        PYLON_KINDS
            .iter()
            .find(|kind| kind.spell.eq_ignore_ascii_case(spell))
    }

    /// The states of its slice at its birth, but for the card, the spell and the owner.
    fn birth_states(&self, vitals: &VitalsState) -> Vec<BundleMember> {
        let timers = FIRST_TIMER..=self.work.burst[1];
        let mut states = vec![vitals_member(vitals.clone())];
        states.extend(BundleMember::read_from(DAMAGE_RECEIVER_STATE).map(|(member, _)| member));
        states.extend(
            timers
                .filter(|component| *component != self.work.marker)
                .map(|component| {
                    let delay_s = match component {
                        _ if component == LIFE_LIMIT.0 => LIFE_LIMIT.1,
                        _ if component == self.work.charge => CHARGE_S,
                        _ => NOT_RUNNING_S,
                    };
                    delayed_event(component, delay_s, Some(false))
                }),
        );
        states
    }
}

fn vitals_member(state: VitalsState) -> BundleMember {
    BundleMember {
        component: u64::from(VITALS_COMPONENT),
        state: MemberState::Vitals(state),
    }
}

/// The vitals of a new pylon of `kind` with `health` at `server_ms`.
fn birth_vitals(kind: &PylonKind, health: f32, server_ms: u64) -> Option<VitalsState> {
    let member = born_vitals(VITALS_STATE, Some(health), server_ms)?;
    let MemberState::Vitals(VitalsState { slot_0, slot_1 }) = member.state else {
        return None;
    };
    Some(VitalsState {
        slot_0: Some(VitalsSlot0 {
            vitals_id: Some(kind.vitals_id),
            ..slot_0?
        }),
        slot_1,
    })
}

/// A pylon in the world.
#[derive(Debug, Clone)]
pub(super) struct IcePylon {
    kind: &'static PylonKind,
    /// Its slot key and its id.
    number: u64,
    raw_id: [u8; RAW_ID_LEN],
    /// The player who made it, and its number.
    owner: Entity,
    owner_number: u64,
    at: Position,
    health: f32,
    max_health: f32,
    vitals: VitalsState,
    /// When it takes itself away, and once it does, when the entity goes.
    ends_ms: u64,
    leaves: bool,
    next_shot_ms: u64,
    /// Until when it shoots faster.
    fast_until_ms: u64,
    /// It bursts.
    bursts: bool,
    /// When it was last hit, while it can heal.
    hit_ms: Option<u64>,
    /// its spell, whose slice holds its frost ring
    area: SpellArea,
    /// The timers that run (component, end), and those that ran to an end before.
    running: Vec<(u8, u64)>,
    completed: Vec<u8>,
}

impl IcePylon {
    /// It stands and works.
    fn stands(&self) -> bool {
        !self.leaves
    }

    pub(super) const fn area_mut(&mut self) -> &mut SpellArea {
        &mut self.area
    }

    /// its spell while it stands, for the effect areas of its slice
    pub(super) fn open_area(&self) -> Option<&SpellArea> {
        self.stands().then_some(&self.area)
    }
}

impl SimWorld {
    /// The pylon of `caster`'s spell `spell` stands up at `now_ms`; `false` for another spell.
    ///
    /// The place is `CastDistance` ahead of the caster, on the ground (`NoTargetSpawnFromRaycast`,
    /// `CharRelPosOffsetY` the same 2 m), or before the solid that is nearer (Inferred). Observed:
    /// the caster of the two pylons of `EXP-Lazarus-Instrumentality` was 1.75 m (622.843 s) and
    /// 1.89 m (641.342 s) behind them, and each pylon's turn was the way from the caster to it
    /// (33.3 degrees against 33.8, and 174 against 173).
    pub(super) fn place_pylon(&mut self, caster: &Caster, spell: &SpellRow, now_ms: u64) -> bool {
        let Some(kind) = PylonKind::of(&spell.id) else {
            return false;
        };
        let most = self
            .world
            .get::<Vitals>(caster.entity)
            .map_or(0, |vitals| vitals.health.max());
        let health = amount_of(most) * kind.health_share;
        let Some(vitals) = birth_vitals(kind, health, self.server_ms) else {
            tracing::error!(spell = %spell.id, "a pylon's vitals do not read");
            return true;
        };
        let from = caster.from();
        let ahead = ahead_of(
            from,
            caster.yaw(),
            spell.cast_distance_m.unwrap_or_default(),
        );
        let ahead = self
            .level_stop(muzzle_of(from), muzzle_of(ahead))
            .map_or(ahead, |stop| Position {
                z: from.z,
                ..stop.at
            });
        let at = Position {
            z: self
                .ground
                .floor_at(ahead.x, ahead.y, ahead.z)
                .unwrap_or(ahead.z),
            ..ahead
        };
        let hit_amount = self.spell_heal_base(caster.entity);
        let area = SpellArea::new(caster, spell, at, now_ms, hit_amount);
        let slice = SpellSlice {
            asset: kind.asset,
            spell_component: Some(SPELL_COMPONENT),
            ownership_component: Some(OWNERSHIP_COMPONENT),
            position_component: None,
            members: Vec::new(),
            health: None,
            walk: None,
            shot: None,
            nw_tags: Vec::new(),
            marks: Vec::new(),
            signals: SliceSignals::default(),
            unfilled: Vec::new(),
        };
        let ends_ms = now_ms.saturating_add(LIFE_MS);
        let gone_ms = ends_ms.saturating_add(LEAVES_MS);
        let Some(SpawnedEntity {
            number,
            raw_id,
            evicted,
        }) = self.place_spell_entity(&area, &slice, kind.birth_states(&vitals), gone_ms)
        else {
            return true;
        };
        self.end_evicted_instances(evicted.as_slice(), now_ms);
        tracing::debug!(
            player = caster.number,
            pylon = number,
            spell = %spell.id,
            ?at,
            health,
            "ice pylon placed"
        );
        self.ice_pylons.push(IcePylon {
            kind,
            number,
            raw_id,
            owner: caster.entity,
            owner_number: caster.number,
            at,
            health,
            max_health: health,
            vitals,
            ends_ms,
            leaves: false,
            next_shot_ms: now_ms.saturating_add(FIRST_SHOT_MS),
            fast_until_ms: now_ms,
            bursts: false,
            hit_ms: None,
            area,
            running: vec![(
                kind.work.charge,
                now_ms.saturating_add(nearest_ms(f64::from(CHARGE_S))),
            )],
            completed: Vec::new(),
        });
        self.tell_owner(caster.entity, SPAWN_MESSAGE);
        true
    }

    /// The script of `owner` hears `message` of a thing it placed in its next record.
    fn tell_owner(&mut self, owner: Entity, message: &str) {
        if let Some(mut player) = self.world.get_mut::<Player>(owner) {
            player.script.messages.push(lowercase_crc32(message));
        }
    }

    /// The script of `owner` tells the pylons it placed the message of CRC-32 `message`.
    pub(super) fn tell_pylons(&mut self, owner: Entity, message: u32, now_ms: u64) {
        let mut pylons = std::mem::take(&mut self.ice_pylons);
        for pylon in pylons
            .iter_mut()
            .filter(|pylon| pylon.owner == owner && pylon.stands())
        {
            if message == lowercase_crc32(DESTROY_MESSAGE) {
                self.end_pylon(pylon, now_ms);
            } else if message == lowercase_crc32(DODGE_MESSAGE) {
                pylon.next_shot_ms = now_ms.saturating_add(DODGE_SHOT_MS);
                pylon.fast_until_ms = now_ms.saturating_add(DODGE_LASTS_MS);
            } else if message == lowercase_crc32(BURST_MESSAGE) && !pylon.bursts {
                pylon.bursts = true;
                let halves = pylon.kind.work.burst;
                self.start_timers(pylon, halves.map(|half| (half, BURST_HALF_S)), now_ms);
            }
        }
        self.ice_pylons = pylons;
    }

    /// The timers `timers` of `pylon` start at `now_ms`.
    fn start_timers(
        &mut self,
        pylon: &mut IcePylon,
        timers: impl IntoIterator<Item = Timer>,
        now_ms: u64,
    ) {
        for (component, run_s) in timers {
            pylon.running.retain(|(running, _)| *running != component);
            pylon.running.push((
                component,
                now_ms.saturating_add(nearest_ms(f64::from(run_s))),
            ));
            let completed = pylon.completed.contains(&component);
            self.change_timer(pylon.number, (component, run_s), completed, None);
        }
    }

    /// The timer `component` of the pylon `number` goes out with its new time and `sent`, and a
    /// later viewer gets it with `completed`.
    pub(super) fn change_timer(
        &mut self,
        number: u64,
        (component, run_s): Timer,
        completed: bool,
        sent: Option<bool>,
    ) {
        let whole = delayed_event(component, run_s, Some(completed));
        self.stations.change_camp(
            number,
            |members| put_member(members, whole),
            vec![delayed_event(component, run_s, sent)],
        );
    }

    /// The timers of `pylon` that are over at `now_ms` stop; gives their components.
    fn stop_timers(&mut self, pylon: &mut IcePylon, now_ms: u64) -> Vec<u8> {
        let (over, running): (Vec<_>, Vec<_>) = std::mem::take(&mut pylon.running)
            .into_iter()
            .partition(|(_, end_ms)| now_ms >= *end_ms);
        pylon.running = running;
        over.into_iter()
            .map(|(component, _)| {
                let first = !pylon.completed.contains(&component);
                if first {
                    pylon.completed.push(component);
                }
                self.change_timer(
                    pylon.number,
                    (component, NOT_RUNNING_S),
                    true,
                    first.then_some(true),
                );
                component
            })
            .collect()
    }

    /// `pylon` takes itself away from `now_ms` on, and tells its owner.
    fn end_pylon(&mut self, pylon: &mut IcePylon, now_ms: u64) {
        pylon.leaves = true;
        pylon.ends_ms = now_ms;
        self.start_timers(pylon, pylon.kind.end_timers.iter().copied(), now_ms);
        self.keep_spell_entity(pylon.number, now_ms.saturating_add(LEAVES_MS));
        self.tell_owner(pylon.owner, DEATH_MESSAGE);
        tracing::debug!(
            player = pylon.owner_number,
            pylon = pylon.number,
            health = pylon.health,
            "ice pylon ends"
        );
    }

    /// Runs the pylons at `now_ms`; gives their hits.
    pub(super) fn tick_pylons(&mut self, now_ms: u64) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut results = Vec::new();
        for mut pylon in std::mem::take(&mut self.ice_pylons) {
            // the entity went: its time was over, or a newer pylon took its slot
            if !self.has_spell_entity(pylon.number) {
                if pylon.stands() {
                    self.tell_owner(pylon.owner, DEATH_MESSAGE);
                }
                continue;
            }
            let over = self.stop_timers(&mut pylon, now_ms);
            let owner = self.caster(pylon.owner);
            if pylon.stands() && (now_ms >= pylon.ends_ms || owner.is_none()) {
                self.end_pylon(&mut pylon, now_ms);
            }
            let burst_over = over.contains(&pylon.kind.work.burst[0]);
            if burst_over {
                let pause = [(pylon.kind.work.burst_pause, BURST_HALF_S)];
                self.start_timers(&mut pylon, pause, now_ms);
            }
            if over.contains(&pylon.kind.work.burst_pause) {
                let halves = pylon.kind.work.burst.map(|half| (half, BURST_HALF_S));
                self.start_timers(&mut pylon, halves, now_ms);
            }
            if let Some(owner) = owner.filter(|_| pylon.stands()) {
                if burst_over {
                    self.pylon_burst(&pylon, &owner, now_ms);
                }
                results.extend(self.pylon_shot(&mut pylon, &owner, now_ms));
                self.heal_pylon(&mut pylon, now_ms);
            }
            self.ice_pylons.push(pylon);
        }
        results
    }

    /// `pylon` of `owner` hits the enemies around it.
    fn pylon_burst(&mut self, pylon: &IcePylon, owner: &Caster, now_ms: u64) {
        let Some(row) = self
            .combat
            .data
            .spell_by_id(BURST_SPELL)
            .map(|spell| spell.row.clone())
        else {
            tracing::warn!(spell = BURST_SPELL, "a pylon's spell has no row");
            return;
        };
        let hit_amount = self.spell_heal_base(owner.entity);
        self.open_spell_area(SpellArea::new(owner, &row, pylon.at, now_ms, hit_amount));
    }

    /// `pylon` of `owner` shoots at the nearest enemy it sees, once its next shot is due.
    fn pylon_shot(
        &mut self,
        pylon: &mut IcePylon,
        owner: &Caster,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        if now_ms < pylon.next_shot_ms {
            return Vec::new();
        }
        let Some(target) = self.pylon_target(pylon) else {
            return Vec::new();
        };
        let Some(row) = self
            .combat
            .data
            .spell_by_id(SHOT_SPELL)
            .map(|spell| spell.row.clone())
        else {
            tracing::warn!(spell = SHOT_SPELL, "a pylon's spell has no row");
            return Vec::new();
        };
        let gap_ms = if now_ms < pylon.fast_until_ms {
            DODGE_SHOT_GAP_MS
        } else {
            SHOT_GAP_MS
        };
        pylon.next_shot_ms = now_ms.saturating_add(gap_ms);
        let [charge, idle] = pylon.kind.work.shot;
        let timers = [(charge, SHOT_S[0]), (idle, SHOT_S[1])];
        self.start_timers(pylon, timers, now_ms);
        let projectile = SpellProjectile {
            range_m: SHOT_RANGE_M,
            radius_m: SHOT_RADIUS_M,
            drop_after_m: 0.0,
            flight: Some(SHOT_FLIGHT),
            falloff: None,
            bounce: None,
        };
        let shooter = owner.shooting_at(pylon.at, target, now_ms);
        self.fire_ability_spell(&shooter, &row, projectile, now_ms)
    }

    /// The middle of the nearest enemy of `pylon`'s owner that `pylon` sees.
    fn pylon_target(&mut self, pylon: &IcePylon) -> Option<Position> {
        let mobs = self.living_mobs_within(pylon.at, SIGHT_M);
        let mut enemies: Vec<(Position, Capsule)> = mobs
            .into_iter()
            .filter_map(|mob| Some((self.target_at(mob)?, self.mobs.capsule(mob))))
            .collect();
        enemies.extend(
            self.foe_places(pylon.owner)
                .into_iter()
                .map(|(_, at, body)| (at, body)),
        );
        enemies.retain(|(at, _)| at.horizontal_distance(pylon.at) <= SIGHT_M);
        enemies.sort_by(|(one, _), (other, _)| {
            one.horizontal_distance(pylon.at)
                .total_cmp(&other.horizontal_distance(pylon.at))
        });
        enemies
            .into_iter()
            .map(|(at, body)| Position {
                z: at.z + body.height_m / 2.0,
                ..at
            })
            .find(|middle| self.level_stop(muzzle_of(pylon.at), *middle).is_none())
    }

    /// `pylon` is whole again some time after its last hit, when its kind heals.
    fn heal_pylon(&mut self, pylon: &mut IcePylon, now_ms: u64) {
        let due = pylon
            .hit_ms
            .is_some_and(|hit_ms| now_ms >= hit_ms.saturating_add(HEALS_AFTER_MS));
        if pylon.kind.heals && due {
            pylon.hit_ms = None;
            self.set_pylon_health(pylon, pylon.max_health, None);
        }
    }

    /// The health of `pylon` is `health` now, and its viewers get it with `flags`.
    fn set_pylon_health(&mut self, pylon: &mut IcePylon, health: f32, flags: Option<u8>) {
        pylon.health = health;
        self.set_thing_health(
            (pylon.number, u64::from(VITALS_COMPONENT)),
            &mut pylon.vitals,
            health,
            flags,
        );
    }

    /// The health of the thing `number` is `health` now: `vitals`, the state of its `component`,
    /// takes it, and its viewers get it with `flags`.
    pub(super) fn set_thing_health(
        &mut self,
        (number, component): (u64, u64),
        vitals: &mut VitalsState,
        health: f32,
        flags: Option<u8>,
    ) {
        let whole = vitals.slot_0.unwrap_or_default();
        let change = VitalsSlot0 {
            health_amount: Some(health),
            health_change_flags: flags,
            vitals_data: (health <= 0.0)
                .then(|| whole.vitals_data.map(VitalsData::broken))
                .flatten(),
            ..VitalsSlot0::default()
        };
        vitals.slot_0 = Some(VitalsSlot0 {
            health_amount: change.health_amount,
            vitals_data: change.vitals_data.or(whole.vitals_data),
            ..whole
        });
        let member = |state| BundleMember {
            component,
            state: MemberState::Vitals(state),
        };
        let whole = member(vitals.clone());
        let sent = member(VitalsState {
            slot_0: Some(change),
            slot_1: None,
        });
        self.stations
            .change_camp(number, |members| put_member(members, whole), vec![sent]);
    }

    /// A hit of `attacker` for `amount`, before the pylon's own armor, lands on the pylon
    /// `number`; gives what it took, and whether the pylon fell.
    fn hurt_pylon(
        &mut self,
        number: u64,
        attacker: u64,
        amount: u32,
        now_ms: u64,
    ) -> Option<(u32, bool)> {
        let gear_score = self.attacker_gear_score(attacker);
        let mut pylons = std::mem::take(&mut self.ice_pylons);
        let hurt = pylons
            .iter_mut()
            .find(|pylon| pylon.number == number && pylon.stands())
            .map(|pylon| {
                let through = (1.0 - MITIGATION) * (1.0 - armor_share(ARMOR, gear_score));
                // A hit of some thousands at most.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let took = (f64::from(amount) * through).round() as u32;
                let health = (pylon.health - amount_of(took)).max(0.0);
                pylon.hit_ms = Some(now_ms);
                self.set_pylon_health(pylon, health, Some(HIT_CHANGE_FLAGS));
                let fell = health <= 0.0;
                if fell {
                    self.end_pylon(pylon, now_ms);
                }
                (took, fell)
            });
        self.ice_pylons = pylons;
        hurt
    }

    /// The pylons that an attack of player `entity` can meet: those of its PvP foes.
    pub(super) fn pylon_places(&self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        self.ice_pylons
            .iter()
            .filter(|pylon| pylon.stands() && self.pvp_foes(entity, pylon.owner))
            .map(|pylon| (pylon.number, pylon.at, PYLON_BODY))
            .collect()
    }

    /// The pylons that stand, for the swings of the mobs.
    pub(super) fn standing_pylons(&self) -> Vec<(u64, Position)> {
        self.ice_pylons
            .iter()
            .filter(|pylon| pylon.stands())
            .map(|pylon| (pylon.number, pylon.at))
            .collect()
    }

    /// A hit of player `entity` (`number`, on `attacker`) with its attack `damage_id` on
    /// `target` at `now_ms`; `None` when `target` is no pylon.
    pub(super) fn pylon_hit(
        &mut self,
        (entity, number, attacker): (Entity, u64, &ConnectionRef),
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        let pylon = self
            .ice_pylons
            .iter()
            .find(|pylon| pylon.number == target)?;
        let raw_id = pylon.raw_id;
        if !pylon.stands() {
            return Some(Err(AttackRefusal::TargetDead));
        }
        if !self.pvp_foes(entity, pylon.owner) {
            return Some(Err(AttackRefusal::OwnSide));
        }
        let Some(row) = self.combat.data.attack(damage_id) else {
            return Some(Err(AttackRefusal::NotWeaponAttack));
        };
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        let coefficient = row.coefficient;
        let amount = self.level_hit_amount(number, coefficient);
        let (amount, fell) = self.hurt_pylon(target, number, amount, now_ms)?;
        let item = DamageItem {
            tag,
            amount: amount_of(amount),
            scale: NEUTRAL_SCALE,
        };
        let dealt = DamageDealtMsg::on_spawned_object(
            number,
            (raw_id, facet_of_raw_id(&raw_id)),
            item,
            fell,
        );
        self.send_reliable(attacker.clone(), &ServerMessage::DamageDealt(dealt));
        Some(Ok(AttackOutcome::Hit { target, amount }))
    }

    /// A swing of mob `mob` for `amount` lands on the pylon `number` at `now_ms`.
    pub(super) fn mob_hits_pylon(&mut self, mob: u64, number: u64, amount: u32, now_ms: u64) {
        let hurt = self.hurt_pylon(number, mob, amount, now_ms);
        tracing::debug!(mob, pylon = number, ?hurt, "mob hit an ice pylon");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::ability_instances::InstanceSlice;
    use nw_content::combat::{AttackRow, MobSpell};
    use nw_formats::mannequin::CastKind;

    use super::super::Body;
    use super::super::tests::{
        MANY, MAX_PLAYERS, NOW, connection, join, settings, world_with_combat,
    };
    use super::*;
    use crate::combat::test_support::{test_data_of, test_source};
    use crate::combat::tests::test_combat;
    use crate::player_content::PlayerContent;

    const OWNER: u64 = 1;
    const FOE: u64 = 2;
    /// The foe is this far east of the owner.
    const FOE_X: f32 = 8.0;
    /// Two factions of `FactionData`.
    const FACTIONS: [(u64, u8); 2] = [(OWNER, 1), (FOE, 2)];
    /// A shot flies the few metres to the foe in this time.
    const FLIGHT_MS: u64 = 200;
    const REGEN: &str = "IceMagic_Spell_Pylon_Regen";
    const NEW_PLAYER_LEVEL: u32 = 1;

    /// The row of `SpellData` (build 25810808) as far as the pylon reads it.
    fn spell(id: &str, radius_m: f32, distance_m: f32, row: &str) -> SpellRow {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "types": "Elemental",
            "shape": null,
            "radius_m": radius_m,
            "cast_distance_m": distance_m,
            "duration_ms": 100,
            "damage_row": row,
            "status_effects": [],
            "target_types": "Enemy",
            "mana_cost": null,
        }))
        .expect("spell row")
    }

    /// An owner with a pylon of `REGEN` and a PvP foe beside it.
    fn pylon_world() -> (SimWorld, Entity, Entity) {
        const SHOT_ROW: &str = "IceMagic_Pylon";
        const BURST_ROW: &str = "IceMagic_PylonBurst";
        let mut source = test_source();
        // a hit on a pylon goes by the attacker's level, and a new player is level 1
        let level = source.levels[0].1;
        source.levels.push((NEW_PLAYER_LEVEL, level));
        let pattern = source.attacks[0].clone();
        source
            .attacks
            .extend([SHOT_ROW, BURST_ROW].map(|row| AttackRow {
                damage_id: row.to_owned(),
                ..pattern.clone()
            }));
        source.mob_spells = [
            (spell(SHOT_SPELL, 0.0, 20.0, SHOT_ROW), true),
            (spell(BURST_SPELL, 3.0, 1.0, BURST_ROW), false),
        ]
        .map(|(row, ranged)| MobSpell {
            row,
            ranged,
            table: None,
            channel_s: None,
            place: nw_content::combat::SpellPlace::default(),
        })
        .into();
        let mut combat = test_combat();
        combat.data = Arc::new(test_data_of(source));
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        let mut content = PlayerContent::default();
        content.ability_instances.slices = PYLON_KINDS
            .iter()
            .map(|kind| {
                let slice = InstanceSlice {
                    path: kind.spell.to_owned(),
                    instance_type: PYLON_INSTANCE_TYPE,
                };
                (hex::encode(kind.asset), slice)
            })
            .collect();
        world.content = Arc::new(content);
        join(&mut world, OWNER, 0.0);
        join(&mut world, FOE, FOE_X);
        let [owner, foe] = FACTIONS.map(|(number, faction)| {
            let entity = world.player_by_number(number).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.pvp_flagged = true;
            player.faction.faction = faction;
            entity
        });
        let row = spell(REGEN, SIGHT_M, 2.0, SHOT_ROW);
        world.cast_ability_spell(owner, "", &row, CastKind::Plain, NOW);
        (world, owner, foe)
    }

    fn messages(world: &mut SimWorld, owner: Entity) -> Vec<u32> {
        let mut player = world.world.get_mut::<Player>(owner).expect("owner");
        std::mem::take(&mut player.script.messages)
    }

    fn tracked(world: &SimWorld, owner: Entity) -> bool {
        let player = world.world.get::<Player>(owner).expect("owner");
        player.abilities.instances.holds(PYLON_INSTANCE_TYPE)
    }

    fn body(world: &SimWorld, entity: Entity) -> Position {
        let body = world.world.get::<Body>(entity).expect("body");
        body.motion.position()
    }

    /// The pylon stands 2 m ahead of its caster with the states of the retail one, tells the
    /// script, and shoots a foe 1 s after its birth and each 2 s, or sooner after a dodge.
    #[test]
    fn a_pylon_stands_ahead_and_shoots_a_foe() {
        let (mut world, owner, _) = pylon_world();
        let pylon = world.ice_pylons[0].clone();
        let from = body(&world, owner);
        assert!((pylon.at.horizontal_distance(from) - 2.0).abs() < 1e-3);
        assert_eq!(
            messages(&mut world, owner),
            [lowercase_crc32(SPAWN_MESSAGE)]
        );
        assert!(tracked(&world, owner));
        let members = world.stations.members(pylon.number).expect("members");
        let components: Vec<u64> = members.iter().map(|member| member.component).collect();
        for component in [0, 1, 3, 4, 5].into_iter().chain(9..=21).chain(23..=29) {
            assert!(components.contains(&component), "{component}");
        }
        let limit = members.iter().find(|member| member.component == 11);
        assert_eq!(limit, Some(&delayed_event(11, 45.0, Some(false))));

        world.tick_pylons(NOW + FIRST_SHOT_MS - 1);
        assert_eq!(world.ice_pylons[0].next_shot_ms, NOW + FIRST_SHOT_MS);
        let shot_ms = NOW + FIRST_SHOT_MS;
        world.tick_pylons(shot_ms);
        assert_eq!(world.ice_pylons[0].next_shot_ms, shot_ms + SHOT_GAP_MS);
        let hits = world.projectile_flights_due(shot_ms + FLIGHT_MS);
        assert!(
            hits.iter()
                .any(|hit| matches!(hit, Ok(AttackOutcome::Hit { target: FOE, .. }))),
            "{hits:?}"
        );

        world.tell_pylons(owner, lowercase_crc32(DODGE_MESSAGE), shot_ms);
        let sooner_ms = shot_ms + DODGE_SHOT_MS;
        world.tick_pylons(sooner_ms);
        let next_ms = world.ice_pylons[0].next_shot_ms;
        assert_eq!(next_ms, sooner_ms + DODGE_SHOT_GAP_MS);
    }

    /// a friend in the frost ring holds the frost as the owner does, until the pylon goes
    #[test]
    fn a_pylon_s_ground_takes_its_owner_and_a_friend() {
        use nw_world::effect_areas::{AreaPlay, AreaTargets};

        use super::super::spell_areas::tests::{on_ground, with_ground};
        const FRIEND: u64 = 3;
        const FRIEND_X: f32 = 0.5;
        // the ball lies over the owner, 2 m behind the pylon
        const OWNER_AHEAD_M: f32 = -2.0;
        let (mut world, owner, foe) = pylon_world();
        join(&mut world, FRIEND, FRIEND_X);
        let friend = world.player_by_number(FRIEND).expect("friend");
        let ground = (REGEN, OWNER_AHEAD_M);
        with_ground(
            &mut world,
            ground,
            AreaTargets::Friends,
            AreaPlay::default(),
        );
        world.server_ms = NOW;
        let held = |world: &SimWorld| {
            [owner, friend, foe].map(|entity| on_ground(world, entity).is_some())
        };
        world.tick_effect_areas();
        assert_eq!(held(&world), [true, true, false]);
        world.tell_pylons(owner, lowercase_crc32(DESTROY_MESSAGE), NOW);
        world.tick_effect_areas();
        assert_eq!(held(&world), [false; 3]);
    }

    /// The burst message starts the two half turns of the burst: a burst each 2 s.
    #[test]
    fn a_pylon_bursts_after_its_owners_message() {
        let (mut world, owner, _) = pylon_world();
        world.tell_pylons(owner, lowercase_crc32(BURST_MESSAGE), NOW);
        let mut bursts = Vec::new();
        for second in 1..=5 {
            let open = world.spell_areas.len();
            world.tick_pylons(NOW + second * 1_000);
            if world.spell_areas.len() > open {
                bursts.push(second);
            }
        }
        assert_eq!(bursts, [1, 3, 5]);
    }

    /// Only a foe hurts a pylon; one that heals is whole again 5 s later. The script's own end,
    /// and its time, take it away and tell the script.
    #[test]
    fn a_pylon_is_hurt_and_goes() {
        const ROW: &str = "IceMagic_Pylon";
        const HIT_MS: u64 = NOW + 10;
        let (mut world, owner, foe) = pylon_world();
        let number = world.ice_pylons[0].number;
        let whole = world.ice_pylons[0].health;
        let own = world.pylon_hit((owner, OWNER, &connection(OWNER)), number, ROW, HIT_MS);
        assert_eq!(own, Some(Err(AttackRefusal::OwnSide)));
        assert_eq!(world.pylon_places(foe).len(), 1);
        assert!(world.pylon_places(owner).is_empty());
        let hit = world.pylon_hit((foe, FOE, &connection(FOE)), number, ROW, HIT_MS);
        assert!(
            matches!(hit, Some(Ok(AttackOutcome::Hit { .. }))),
            "{hit:?}"
        );
        assert!(world.ice_pylons[0].health < whole);
        world.tick_pylons(HIT_MS + HEALS_AFTER_MS);
        assert!((world.ice_pylons[0].health - whole).abs() < f32::EPSILON);
        messages(&mut world, owner);

        let end_ms = NOW + LIFE_MS;
        world.tick_pylons(end_ms);
        assert_eq!(
            messages(&mut world, owner),
            [lowercase_crc32(DEATH_MESSAGE)]
        );
        assert!(world.pylon_places(foe).is_empty());
        world.tick_spell_areas(end_ms + LEAVES_MS - 1);
        assert!(tracked(&world, owner));
        world.tick_spell_areas(end_ms + LEAVES_MS);
        world.tick_pylons(end_ms + LEAVES_MS + 1);
        assert!(world.ice_pylons.is_empty() && !tracked(&world, owner));
        assert!(world.stations.members(number).is_none());
        assert!(messages(&mut world, owner).is_empty(), "told once");

        let row = spell(REGEN, SIGHT_M, 2.0, ROW);
        world.cast_ability_spell(owner, "", &row, CastKind::Plain, end_ms);
        messages(&mut world, owner);
        world.tell_pylons(owner, lowercase_crc32(DESTROY_MESSAGE), end_ms);
        assert_eq!(
            messages(&mut world, owner),
            [lowercase_crc32(DEATH_MESSAGE)]
        );
    }

    /// the most health of a pylon goes out rounded up (retail: 2021.121 with 2022)
    #[test]
    fn a_pylon_s_most_health_rounds_up() {
        const RETAIL: (f32, u16) = (2_021.121, 2_022);
        let kind = PylonKind::of(REGEN).expect("kind");
        let vitals = birth_vitals(kind, RETAIL.0, 0).expect("vitals");
        let slot = vitals.slot_0.expect("slot");
        assert_eq!(slot.max_health, Some(RETAIL.1));
    }

    /// The states of a new pylon are the bytes of the retail one (`b25b6250…` at 622.843 s).
    #[test]
    fn a_new_pylon_has_the_retail_states() {
        const RETAIL: [(u64, &str); 5] = [
            (3, "03b81701030000000020"),
            (9, "0983310103000000"),
            (11, "0b8331010351a000"),
            (25, "19833101033c0000"),
            (29, "1d83310103000000"),
        ];
        const HEALTH: f32 = 2_077.939;
        let kind = PylonKind::of(REGEN).expect("kind");
        let vitals = birth_vitals(kind, HEALTH, 0).expect("vitals");
        let states = kind.birth_states(&vitals);
        for (component, bytes) in RETAIL {
            let retail = hex::decode(bytes).expect("hex");
            let (retail, _) = BundleMember::read_from(&retail).expect("member");
            let ours = states.iter().find(|state| state.component == component);
            assert_eq!(ours, Some(&retail));
        }
    }
}
