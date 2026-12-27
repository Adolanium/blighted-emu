// SPDX-License-Identifier: AGPL-3.0-or-later
//! The combat messages (damage note sections 1 and 2, death note sections 2 and 3). Every field
//! is kept, by position, with a neutral name where its meaning is Unknown, so a captured body
//! encodes back to the same bytes. Counts use the wide prefix (`FUN_14087b5c0`); strings use the
//! prefix-coded length of `FUN_14087a3d0`, as in the client input.

use crate::appearance::PlayerIconData;
use crate::buildables::GuildCrest;
use crate::facet::{FacetHeader, component, facet_entity};
use crate::item_descriptor::ItemDescriptor;
use crate::wire::{BodyCodec, MessageError, Reader, Writer, raw_id_of_entity};

/// `DamageReceiverComponentClientFacet_OnDamageDealt`.
pub const DAMAGE_DEALT_TYPE_INDEX: u64 = 2071;
/// `VitalsComponentClientFacet_OnDamage`.
pub const ON_DAMAGE_TYPE_INDEX: u64 = 3601;
/// `DamageReceiverComponentClientFacet_HandleMeleeDamage`.
pub const MELEE_HIT_TYPE_INDEX: u64 = 2218;
/// `VitalsComponentClientFacet_ClientSyncDeathRecap`.
pub const DEATH_RECAP_TYPE_INDEX: u64 = 4299;
/// `VitalsComponentClientFacet_OnHealedPlayer`.
pub const ON_HEALED_TYPE_INDEX: u64 = 4298;
/// `PlayerComponentServerFacet_RequestRespawn` (client to server).
pub const REQUEST_RESPAWN_TYPE_INDEX: u64 = 1938;
/// The item tag of 86 of 93 captured training-dummy hits (`DamageTypeData` `Corruption`), and of a
/// hit whose attack row names no damage type.
pub const HIT_TAG: u8 = 11;
/// The scale of a hit on a training dummy.
pub const NEUTRAL_SCALE: f32 = 1.0;
/// Longest respawn payload: a count below 33 (`FUN_14669cc70`).
pub const MAX_RESPAWN_PAYLOAD: usize = 32;
/// Longest string (`FUN_14087a3d0`: a length below `0x30000`).
const MAX_STRING: u64 = 0x2_FFFF;
/// Lists of the recap: counts below 6, then below 4 (`FUN_142db7920`).
pub(crate) const RECAP_LIST_LIMIT: usize = 6;
pub(crate) const RECAP_LAST_LIST_LIMIT: usize = 4;
/// Quantity of the weapon in a recap; retail sends 1 for no weapon too.
const RECAP_WEAPONS: u32 = 1;
/// Bytes of one damage item.
const ITEM_LEN: usize = 9;
/// The hit volume of a hit: the lowercase CRC-32 of `torso` (mob-cards note, section 4.3).
const HIT_VOLUME_TORSO: u32 = 0x275f_bc85;
/// The hit volume of a head shot: the lowercase CRC-32 of `head` (Observed: 346 retail ranged
/// hits flagged `Headshot` in 160 open world ledgers, all on the volumes `0xa7f3f69c` (293) and
/// `0xd100f0ff`).
const HIT_VOLUME_HEAD: u32 = 0xa7f3_f69c;
/// Hit flags: a head shot (`Headshot`, the ninth name of `eDamageDealtInfo_NetworkData_Flags`;
/// Observed: never with `Crit` on the 346 retail head shots).
const HIT_FLAG_HEADSHOT: u16 = 0x0100;
/// The camera shake of a hit: the lowercase CRC-32 of `small`.
const CAMERA_SHAKE_SMALL: u32 = 0x7545_ea13;
/// Hit flags (little-endian `u16`): the hit can crit.
const HIT_FLAG_CAN_CRIT: u16 = 0x0020;
/// Hit flags: the hit killed the target.
const HIT_FLAG_KILLED: u16 = 0x0008;
/// Hit flags: the target absorbed the hit (retail Thorpe intermission: `0x0420`).
const HIT_FLAG_ABSORBED: u16 = 0x0400;
/// The camera shake of an absorbed hit and of a melee crit (retail Thorpe intermission, and all
/// 10 melee crits of the newchar retail capture of 2026-09-18; name Unknown).
const CAMERA_SHAKE_STRONG: u32 = 0x664b_2673;
/// The item tag of an absorbed hit (retail Thorpe intermission; meaning Unknown).
const ABSORBED_TAG: u8 = 6;
/// Hit flags: a ranged hit, a pellet of a spread shot among them (ranged note: `0x21` on every
/// pellet 2071; the client names the bit `Ranged`, `eDamageDealtInfo_NetworkData_Flags` in
/// `FUN_1468e36f0`).
const HIT_FLAG_PELLET: u16 = 0x0001;
/// Hit flags: the target resisted the hit (`Resisted`, the eighth name of
/// `eDamageDealtInfo_NetworkData_Flags`). Observed (all-capture sweep 2026-11-09): retail sent
/// 3,315 of 4,586 direct player hits on a mob whose block was up with this flag and 0 damage.
const HIT_FLAG_RESISTED: u16 = 0x0080;
/// Hit flags: the hit was a crit (ranged note: `0x61` on crit pellets).
const HIT_FLAG_CRIT: u16 = 0x0040;
/// The item tag of a pellet (ranged note: tag 5 on most pellet hits).
const PELLET_TAG: u8 = 5;
/// The camera shake of a pellet: none.
const NO_CAMERA_SHAKE: u32 = 0;
/// Flags (little-endian `u16`) of every retail 3601 of a creature's melee hit (swing note:
/// `02 00` on all tutorial hits; the packet catalog names it a direct hit).
const MELEE_HIT_FLAGS: u16 = 0x0002;

/// The `DamageTypeData` `IntID` of `Falling` (run-15 fall study: the item tag of all 385
/// retail fall hits).
pub const FALLING_TAG: u8 = 2;
/// Flags of a retail fall 3601 (385 of 385: `12 00`).
const FALL_DAMAGE_FLAGS: u16 = 0x0012;
/// Flags of the 2071 a fall sends its own player (385 of 385: `22 00`).
const FALL_DEALT_FLAGS: u16 = 0x0022;
/// Flags of a retail 3601 of a damage-over-time tick (`08 00`; catacombs capture: 79 ticks two
/// seconds apart, `AI_Bleed`/`AI_Poison` `TickRate` 2).
const OVER_TIME_FLAGS: u16 = 0x0008;
/// No hit volume and no camera shake (retail fall 2071).
const NO_HIT_VOLUME: u32 = 0;
/// Hit flags: the damage came from a status effect (`IsFromStatusEffect`, the tenth name of
/// `eDamageDealtInfo_NetworkData_Flags`; retail pairs it with the over-time 3601).
const HIT_FLAG_FROM_STATUS_EFFECT: u16 = 0x0200;

/// One damage item (`FUN_145b56640`, `FUN_145ce6260`): a tag byte and two big-endian `f32`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageItem {
    /// The damage type: the `IntID` of its `DamageTypeData` row (Observed: newchar retail
    /// capture of 2026-09-18, light sword `Slash` 4, heavy sword `Thrust` 5, greatsword `Slash` 4,
    /// blunderbuss `Thrust` 5, Thorpe's fire part `Fire` 9).
    pub tag: u8,
    /// The hit amount (Inferred).
    pub amount: f32,
    /// The share of the raw damage the armor let through: 1 on a training dummy.
    pub scale: f32,
}

fn read_items(reader: &mut Reader<'_>) -> Result<Vec<DamageItem>, MessageError> {
    let count = reader.wide_prefixed()?;
    let fits = reader.remaining() / ITEM_LEN;
    if count > fits as u64 {
        return Err(MessageError::CountTooLarge {
            count,
            limit: fits as u64,
        });
    }
    (0..count)
        .map(|_| {
            Ok(DamageItem {
                tag: reader.u8()?,
                amount: reader.f32()?,
                scale: reader.f32()?,
            })
        })
        .collect()
}

fn write_items(writer: &mut Writer, items: &[DamageItem]) {
    writer.wide_prefixed(items.len() as u64);
    for item in items {
        writer.u8(item.tag).f32(item.amount).f32(item.scale);
    }
}

/// One hit of `amount` for the builders.
fn one_hit(amount: f32) -> Vec<DamageItem> {
    vec![DamageItem {
        tag: HIT_TAG,
        amount,
        scale: NEUTRAL_SCALE,
    }]
}

/// Type 2218: a creature's melee hit reached the player (live-tutorial note, section 7). Retail
/// sends `blocked` 0 with every hit that did damage (in the same ms as its 3601) and 1, with no
/// 3601, for a hit while the player held block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeleeHitMsg {
    /// The header: the player's damage receiver.
    pub header: FacetHeader,
    /// The player blocked the hit.
    pub blocked: bool,
}

impl MeleeHitMsg {
    /// A melee hit on player `player`.
    pub fn on(player: u64, blocked: bool) -> Self {
        Self {
            header: FacetHeader::of(component::DAMAGE_RECEIVER, player),
            blocked,
        }
    }
}

impl BodyCodec for MeleeHitMsg {
    const TYPE_INDEX: u64 = MELEE_HIT_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        Ok(writer.u8(u8::from(self.blocked)).finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let message = Self {
            header: FacetHeader::read(&mut reader)?,
            blocked: reader.boolean()?,
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Type 2071: a hit dealt.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageDealtMsg {
    /// The first big-endian `u64`; Unknown.
    pub head_a: u64,
    /// The second big-endian `u64`; Unknown.
    pub head_b: u64,
    /// 16 raw bytes.
    pub raw_16: [u8; 16],
    /// A big-endian `u64`.
    pub u64_c: u64,
    /// A big-endian `u32`.
    pub u32_d: u32,
    /// A big-endian `u32`.
    pub u32_e: u32,
    /// 2 raw bytes.
    pub raw_2: [u8; 2],
    /// The items.
    pub items: Vec<DamageItem>,
}

impl DamageDealtMsg {
    /// A hit of `amount` by player `attacker` on entity `target`, `killed` when it killed it: a
    /// call to the attacker's damage receiver that names the target by its spawn-card reference
    /// and facet entity, with a torso hit and a small camera shake (mob-cards note, section 4.3).
    pub fn hit(attacker: u64, target: u64, amount: f32, killed: bool) -> Self {
        let header = FacetHeader::of(component::DAMAGE_RECEIVER, attacker);
        Self {
            head_a: header.target,
            head_b: header.entity,
            raw_16: raw_id_of_entity(target),
            u64_c: facet_entity(target),
            u32_d: HIT_VOLUME_TORSO,
            u32_e: CAMERA_SHAKE_SMALL,
            raw_2: hit_flags(HIT_FLAG_CAN_CRIT, false, killed).to_le_bytes(),
            items: one_hit(amount),
        }
    }
}

impl DamageDealtMsg {
    /// The same hit, marked `Resisted`: retail's form of a hit that a raised mob block stopped.
    #[must_use]
    pub fn resisted(mut self) -> Self {
        let flags = u16::from_le_bytes(self.raw_2) | HIT_FLAG_RESISTED;
        self.raw_2 = flags.to_le_bytes();
        self
    }

    /// The same hit as a crit.
    #[must_use]
    pub fn critical(mut self) -> Self {
        let flags = u16::from_le_bytes(self.raw_2) | HIT_FLAG_CRIT;
        self.raw_2 = flags.to_le_bytes();
        self
    }

    /// Whether the hit is marked `Resisted`.
    pub fn is_resisted(&self) -> bool {
        u16::from_le_bytes(self.raw_2) & HIT_FLAG_RESISTED != 0
    }

    /// The same hit as a head shot: marked `Headshot`, on the head volume.
    #[must_use]
    pub fn headshot(mut self) -> Self {
        let flags = u16::from_le_bytes(self.raw_2) | HIT_FLAG_HEADSHOT;
        self.raw_2 = flags.to_le_bytes();
        self.u32_d = HIT_VOLUME_HEAD;
        self
    }

    /// The same hit on the hit volume of lowercase name CRC-32 `volume_crc`.
    #[must_use]
    pub fn on_volume(mut self, volume_crc: u32) -> Self {
        self.u32_d = volume_crc;
        self
    }

    /// Whether the hit is marked `Crit`.
    pub fn is_crit(&self) -> bool {
        u16::from_le_bytes(self.raw_2) & HIT_FLAG_CRIT != 0
    }
}

impl DamageDealtMsg {
    /// A hit by player `attacker` on the level object of `GdeRef` `gde_ref` and GDE id `id` (a
    /// quest nodule): no hit volume, no damage items, the kill flag on every hit (Observed:
    /// retail newchar 2026-09-18, the 8 hits of 4 nodules: 51 bytes, `u32_d` 0, a small shake
    /// and flags `0x28` from a melee swing; no shake and flags `0x29` from a spread shot).
    pub fn on_level_object(attacker: u64, gde_ref: [u8; 16], id: u64, shot: bool) -> Self {
        Self::on_object(attacker, (gde_ref, id), shot, true)
    }

    /// A hit of `item` by player `attacker` on the spawned object of `GdeRef` `gde_ref` and
    /// facet entity `id` (an explosive barrel), `killed` when it broke it: the hit on a level
    /// object ([`Self::on_level_object`]) with its damage item (Observed: own retail capture of
    /// 2026-11-30, the 16 hits that broke 10 barrels: no hit volume, one item, flags `0x28`
    /// with item type 6 and `0x29` with item type 14, `0x68` and `0x69` on a crit; 3648140.07 s
    /// to 3648515.80 s).
    pub fn on_spawned_object(
        attacker: u64,
        (gde_ref, id): ([u8; 16], u64),
        item: DamageItem,
        killed: bool,
    ) -> Self {
        Self {
            items: vec![item],
            ..Self::on_object(attacker, (gde_ref, id), false, killed)
        }
    }

    /// A hit by player `attacker` on the object of `GdeRef` `gde_ref` and id `id`, with no hit
    /// volume and no damage item: a `shot` or a swing, `killed` when it broke the object.
    fn on_object(attacker: u64, (gde_ref, id): ([u8; 16], u64), shot: bool, killed: bool) -> Self {
        let header = FacetHeader::of(component::DAMAGE_RECEIVER, attacker);
        let base = if shot {
            HIT_FLAG_CAN_CRIT | HIT_FLAG_PELLET
        } else {
            HIT_FLAG_CAN_CRIT
        };
        Self {
            head_a: header.target,
            head_b: header.entity,
            raw_16: gde_ref,
            u64_c: id,
            u32_d: NO_HIT_VOLUME,
            u32_e: if shot {
                NO_CAMERA_SHAKE
            } else {
                CAMERA_SHAKE_SMALL
            },
            raw_2: hit_flags(base, false, killed).to_le_bytes(),
            items: Vec::new(),
        }
    }
}

/// The hit flags of a hit with the flags `base`: with the crit and the kill flags when so.
const fn hit_flags(base: u16, crit: bool, killed: bool) -> u16 {
    let crit = if crit { HIT_FLAG_CRIT } else { 0 };
    let killed = if killed { HIT_FLAG_KILLED } else { 0 };
    base | crit | killed
}

impl DamageDealtMsg {
    /// A melee hit by player `attacker` on `target` of `item` (its damage type, the amount after
    /// the armor and the share the armor let through), a `crit` or not, `killed` when it killed
    /// the target. A crit has the crit flag and the strong camera shake (Observed: newchar retail
    /// capture of 2026-09-18, flags `0x60` and shake `664b2673` on all 10 melee crits).
    pub fn melee(attacker: u64, target: u64, item: DamageItem, crit: bool, killed: bool) -> Self {
        let hit = Self::hit(attacker, target, item.amount, killed);
        Self {
            u32_e: if crit { CAMERA_SHAKE_STRONG } else { hit.u32_e },
            raw_2: hit_flags(HIT_FLAG_CAN_CRIT, crit, killed).to_le_bytes(),
            items: vec![item],
            ..hit
        }
    }

    /// One pellet of a spread shot by player `attacker` on `target`: `amount` after the armor,
    /// which let `scale` of the raw damage through, a `crit` or not, `killed` when it killed the
    /// target (ranged note: no camera shake, flags `0x21`, `0x40` on a crit, `0x08` on the kill).
    pub fn pellet(
        attacker: u64,
        target: u64,
        amount: f32,
        scale: f32,
        crit: bool,
        killed: bool,
    ) -> Self {
        Self {
            u32_e: NO_CAMERA_SHAKE,
            raw_2: hit_flags(HIT_FLAG_CAN_CRIT | HIT_FLAG_PELLET, crit, killed).to_le_bytes(),
            items: vec![DamageItem {
                tag: PELLET_TAG,
                amount,
                scale,
            }],
            ..Self::hit(attacker, target, amount, false)
        }
    }
}

impl DamageDealtMsg {
    /// A hit by player `attacker` that target `target` absorbed: no damage (retail Thorpe in his
    /// intermission, 494210 to 499506 ms).
    pub fn absorbed(attacker: u64, target: u64) -> Self {
        Self {
            u32_e: CAMERA_SHAKE_STRONG,
            raw_2: (HIT_FLAG_CAN_CRIT | HIT_FLAG_ABSORBED).to_le_bytes(),
            items: vec![DamageItem {
                tag: ABSORBED_TAG,
                amount: 0.0,
                scale: 0.0,
            }],
            ..Self::hit(attacker, target, 0.0, false)
        }
    }
}

impl BodyCodec for DamageDealtMsg {
    const TYPE_INDEX: u64 = DAMAGE_DEALT_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        writer
            .u64(self.head_a)
            .u64(self.head_b)
            .bytes(&self.raw_16)
            .u64(self.u64_c)
            .u32(self.u32_d)
            .u32(self.u32_e)
            .bytes(&self.raw_2);
        write_items(&mut writer, &self.items);
        Ok(writer.finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let message = Self {
            head_a: reader.u64()?,
            head_b: reader.u64()?,
            raw_16: reader.array()?,
            u64_c: reader.u64()?,
            u32_d: reader.u32()?,
            u32_e: reader.u32()?,
            raw_2: reader.array()?,
            items: read_items(&mut reader)?,
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Type 4298: the heal number the healer sees (HiveDynastiHealer: vitals header, the healed
/// player's facet entity, then the amount as a big-endian `f32`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OnHealedMsg {
    /// The vitals-component target.
    pub head_a: u64,
    /// The vitals-component entity.
    pub head_b: u64,
    /// The player who received the heal.
    pub healed: u64,
    /// Health restored.
    pub amount: f32,
}

impl BodyCodec for OnHealedMsg {
    const TYPE_INDEX: u64 = ON_HEALED_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        Ok(writer
            .u64(self.head_a)
            .u64(self.head_b)
            .u64(self.healed)
            .f32(self.amount)
            .finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let message = Self {
            head_a: reader.u64()?,
            head_b: reader.u64()?,
            healed: reader.u64()?,
            amount: reader.f32()?,
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Type 3601: damage the player takes.
#[derive(Debug, Clone, PartialEq)]
pub struct OnDamageMsg {
    /// The first big-endian `u64`; Unknown.
    pub head_a: u64,
    /// The second big-endian `u64`; Unknown.
    pub head_b: u64,
    /// A big-endian `u64`.
    pub u64_c: u64,
    /// 2 raw bytes.
    pub raw_2: [u8; 2],
    /// A big-endian `u32`.
    pub u32_d: u32,
    /// Three big-endian `u32` (`FUN_1415acfc0`).
    pub triple: [u32; 3],
    /// The items.
    pub items: Vec<DamageItem>,
}

/// A creature's melee hit on a player, as retail sends it in its 3601 (swing note, retail
/// tutorial 262336: `… f124cd79ce631910 0200 3cb103b6 441b5771 43d1fa3d 41a2fb39 01 05 4195a15e
/// 3f0fa8d4`).
#[derive(Debug, Clone, PartialEq)]
pub struct MeleeDamage {
    /// The entity number of the creature.
    pub attacker: u64,
    /// The player's max health.
    pub max_health: f32,
    /// Where the creature stood, x, y and z in metres.
    pub attacker_at: [f32; 3],
    /// Its parts, one per damage type (sailor 6, signifier 5, risen 6, swarmer 4; retail Thorpe in
    /// his second phase 4 and 9), each with the share its own armor let through (retail 0.6006 for
    /// sailors, 0.5612 for the others; the elemental part of most hits has another share).
    pub items: Vec<DamageItem>,
}

impl OnDamageMsg {
    /// The creature hit `damage` on player `target`: a call to its vitals component that names
    /// the creature's facet entity, the direct-hit flags, the share of the max health lost by
    /// all parts, the creature's position and one item per part.
    pub fn melee(target: u64, damage: &MeleeDamage) -> Self {
        let header = FacetHeader::of_child(component::VITALS, component::STATS_CHILD, target);
        let total: f32 = damage.items.iter().map(|item| item.amount).sum();
        Self {
            head_a: header.target,
            head_b: header.entity,
            u64_c: facet_entity(damage.attacker),
            raw_2: MELEE_HIT_FLAGS.to_le_bytes(),
            u32_d: (total / damage.max_health).to_bits(),
            triple: damage.attacker_at.map(f32::to_bits),
            items: damage.items.clone(),
        }
    }
}

impl OnDamageMsg {
    /// Player `player` fell and lost `amount` of its `max_health` (run-15 fall study, 385 retail
    /// hits): the attacker is the player itself, the fall flags, no position, one `Falling` item
    /// of scale 1.
    pub fn fall(player: u64, amount: f32, max_health: f32) -> Self {
        let header = FacetHeader::of_child(component::VITALS, component::STATS_CHILD, player);
        Self {
            head_a: header.target,
            head_b: header.entity,
            u64_c: facet_entity(player),
            raw_2: FALL_DAMAGE_FLAGS.to_le_bytes(),
            u32_d: (amount / max_health).to_bits(),
            triple: [0; 3],
            items: vec![DamageItem {
                tag: FALLING_TAG,
                amount,
                scale: NEUTRAL_SCALE,
            }],
        }
    }

    /// A tick of a damage-over-time effect of `source`, standing at `source_at`, took `item` of
    /// the `max_health` of player `target` (retail: the over-time flags, the source's facet
    /// entity and position).
    pub fn over_time(
        target: u64,
        source: u64,
        source_at: [f32; 3],
        item: DamageItem,
        max_health: f32,
    ) -> Self {
        let header = FacetHeader::of_child(component::VITALS, component::STATS_CHILD, target);
        Self {
            head_a: header.target,
            head_b: header.entity,
            u64_c: facet_entity(source),
            raw_2: OVER_TIME_FLAGS.to_le_bytes(),
            u32_d: (item.amount / max_health).to_bits(),
            triple: source_at.map(f32::to_bits),
            items: vec![item],
        }
    }
}

impl DamageDealtMsg {
    /// The fall of player `player` that took `amount`, told to the player itself (retail 0 to 4
    /// ms after the fall 3601: the player as the target, no hit volume, no camera shake, flags
    /// `0x22`, one `Falling` item).
    pub fn fall(player: u64, amount: f32) -> Self {
        Self {
            u32_d: NO_HIT_VOLUME,
            u32_e: NO_CAMERA_SHAKE,
            raw_2: FALL_DEALT_FLAGS.to_le_bytes(),
            items: vec![DamageItem {
                tag: FALLING_TAG,
                amount,
                scale: NEUTRAL_SCALE,
            }],
            ..Self::hit(player, player, amount, false)
        }
    }

    /// A tick of a damage-over-time effect that player `attacker` put on `target` took `item`,
    /// `killed` when it killed it: the status-effect flag, no hit volume, no camera shake.
    pub fn over_time(attacker: u64, target: u64, item: DamageItem, killed: bool) -> Self {
        Self {
            u32_d: NO_HIT_VOLUME,
            u32_e: NO_CAMERA_SHAKE,
            raw_2: hit_flags(HIT_FLAG_FROM_STATUS_EFFECT, false, killed).to_le_bytes(),
            items: vec![item],
            ..Self::hit(attacker, target, item.amount, killed)
        }
    }
}

impl BodyCodec for OnDamageMsg {
    const TYPE_INDEX: u64 = ON_DAMAGE_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        writer
            .u64(self.head_a)
            .u64(self.head_b)
            .u64(self.u64_c)
            .bytes(&self.raw_2)
            .u32(self.u32_d);
        for value in self.triple {
            writer.u32(value);
        }
        write_items(&mut writer, &self.items);
        Ok(writer.finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let message = Self {
            head_a: reader.u64()?,
            head_b: reader.u64()?,
            u64_c: reader.u64()?,
            raw_2: reader.array()?,
            u32_d: reader.u32()?,
            triple: [reader.u32()?, reader.u32()?, reader.u32()?],
            items: read_items(&mut reader)?,
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Type 1938: the client asks to respawn. The default is zero heads, flag 0 and no payload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestRespawnMsg {
    /// The first big-endian `u64`; Unknown.
    pub head_a: u64,
    /// The second big-endian `u64`; Unknown.
    pub head_b: u64,
    /// A byte that must be 0 or 1.
    pub flag: bool,
    /// The request payload, at most [`MAX_RESPAWN_PAYLOAD`] bytes: the chosen respawn point as
    /// ASCII `[<id>]<digit>` ([`RequestRespawnMsg::respawn_point`]).
    pub payload: Vec<u8>,
}

/// The brackets around the respawn point id in a 1938 payload.
const RESPAWN_POINT_OPEN: u8 = b'[';
const RESPAWN_POINT_CLOSE: u8 = b']';

impl RequestRespawnMsg {
    /// The respawn point the player chose: the decimal `u64` of the payload `[<id>]<digit>`
    /// (respawn note, 2026-09-18: 317 retail requests, e.g. `[14639843741699618923]0`; the digit
    /// after the brackets is 0, 1, 4 or 5, meaning Unknown). `None` for another payload, such as
    /// the empty one of a tutorial death screen.
    pub fn respawn_point(&self) -> Option<u64> {
        let rest = self.payload.strip_prefix(&[RESPAWN_POINT_OPEN])?;
        let close = rest.iter().position(|byte| *byte == RESPAWN_POINT_CLOSE)?;
        std::str::from_utf8(&rest[..close]).ok()?.parse().ok()
    }
}

impl BodyCodec for RequestRespawnMsg {
    const TYPE_INDEX: u64 = REQUEST_RESPAWN_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        if self.payload.len() > MAX_RESPAWN_PAYLOAD {
            return Err(MessageError::CountTooLarge {
                count: self.payload.len() as u64,
                limit: MAX_RESPAWN_PAYLOAD as u64,
            });
        }
        let mut writer = Writer::new();
        writer
            .u64(self.head_a)
            .u64(self.head_b)
            .boolean(self.flag)
            .wide_prefixed(self.payload.len() as u64)
            .bytes(&self.payload);
        Ok(writer.finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let head_a = reader.u64()?;
        let head_b = reader.u64()?;
        let flag = reader.boolean()?;
        let count = reader.wide_prefixed()?;
        if count > MAX_RESPAWN_PAYLOAD as u64 {
            return Err(MessageError::CountTooLarge {
                count,
                limit: MAX_RESPAWN_PAYLOAD as u64,
            });
        }
        // `count` is at most 32.
        let payload = reader.bytes(count as usize)?.to_vec();
        reader.finish()?;
        Ok(Self {
            head_a,
            head_b,
            flag,
            payload,
        })
    }
}

/// Type 4299: the death recap (client class `DeathRecapData`). Field order of `FUN_1465b38c0`,
/// `FUN_14669f120`, `FUN_145ce8b20`, `FUN_145b4f440`, `FUN_145b51330` and `FUN_14669cf60`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeathRecapMsg {
    /// The dead player's vitals.
    pub header: FacetHeader,
    /// The killer's name (`killerName`): a mob's text tag or a player's name; empty without one.
    pub killer_name: Vec<u8>,
    /// `killerCharacterId`: a player's character as hyphenated lowercase UUID text, else empty.
    pub killer_character: Vec<u8>,
    /// `isStreaming`.
    pub streaming: bool,
    /// `viewerCount`.
    pub viewers: u32,
    /// `secondsSinceLastRevive`: whole seconds since the last respawn or arrival.
    pub seconds_since_revive: f32,
    /// `bestSurvivalTimeSeconds`.
    pub best_survival_seconds: f32,
    /// `guildName`: a killing player's company, else empty.
    pub guild_name: Vec<u8>,
    /// Its crest.
    pub guild_crest: GuildCrest,
    /// `playerIconData` of a killing player.
    pub icon: PlayerIconData,
    /// `isKilledByPlayer`.
    pub by_player: bool,
    /// `isWarTarget`.
    pub war_target: bool,
    /// `lostAzothSalt`.
    pub lost_azoth_salt: u32,
    /// `killerPvPRank`.
    pub killer_pvp_rank: u32,
    /// The weapon of a killing player.
    pub weapon: ItemDescriptor,
    /// `statusEffectKilledBy`: CRC-32 of the effect whose damage killed; 0 for a hit.
    pub killing_effect: u32,
}

impl DeathRecapMsg {
    /// A recap for `player` with no killer: what retail sends for one (55 of 55 recaps).
    pub fn of(player: u64) -> Self {
        Self {
            header: FacetHeader::of_child(component::VITALS, component::STATS_CHILD, player),
            killer_name: Vec::new(),
            killer_character: Vec::new(),
            streaming: false,
            viewers: 0,
            seconds_since_revive: 0.0,
            best_survival_seconds: 0.0,
            guild_name: Vec::new(),
            guild_crest: GuildCrest::NONE,
            icon: PlayerIconData::default(),
            by_player: false,
            war_target: false,
            lost_azoth_salt: 0,
            killer_pvp_rank: 0,
            weapon: ItemDescriptor::of(0, RECAP_WEAPONS),
            killing_effect: 0,
        }
    }
}

pub(crate) fn write_string(writer: &mut Writer, string: &[u8]) -> Result<(), MessageError> {
    if string.len() as u64 > MAX_STRING {
        return Err(MessageError::CountTooLarge {
            count: string.len() as u64,
            limit: MAX_STRING,
        });
    }
    writer.prefixed(string.len() as u64)?.bytes(string);
    Ok(())
}

pub(crate) fn read_string(reader: &mut Reader<'_>) -> Result<Vec<u8>, MessageError> {
    let len = reader.prefixed()?;
    if len > MAX_STRING {
        return Err(MessageError::CountTooLarge {
            count: len,
            limit: MAX_STRING,
        });
    }
    // `len` is at most `MAX_STRING`.
    Ok(reader.bytes(len as usize)?.to_vec())
}

pub(crate) fn write_list(
    writer: &mut Writer,
    values: &[u32],
    limit: usize,
) -> Result<(), MessageError> {
    if values.len() >= limit {
        return Err(MessageError::CountTooLarge {
            count: values.len() as u64,
            limit: limit as u64 - 1,
        });
    }
    writer.wide_prefixed(values.len() as u64);
    for value in values {
        writer.u32(*value);
    }
    Ok(())
}

pub(crate) fn read_list(reader: &mut Reader<'_>, limit: usize) -> Result<Vec<u32>, MessageError> {
    let count = reader.wide_prefixed()?;
    if count >= limit as u64 {
        return Err(MessageError::CountTooLarge {
            count,
            limit: limit as u64 - 1,
        });
    }
    (0..count).map(|_| reader.u32()).collect()
}

impl BodyCodec for DeathRecapMsg {
    const TYPE_INDEX: u64 = DEATH_RECAP_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        write_string(&mut writer, &self.killer_name)?;
        write_string(&mut writer, &self.killer_character)?;
        writer
            .boolean(self.streaming)
            .u32(self.viewers)
            .f32(self.seconds_since_revive)
            .f32(self.best_survival_seconds);
        write_string(&mut writer, &self.guild_name)?;
        self.guild_crest.write(&mut writer);
        self.icon.write(&mut writer);
        writer
            .boolean(self.by_player)
            .boolean(self.war_target)
            .u32(self.lost_azoth_salt)
            .u32(self.killer_pvp_rank);
        self.weapon.write(&mut writer)?;
        writer.u32(self.killing_effect);
        Ok(writer.finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let message = Self {
            header: FacetHeader::read(&mut reader)?,
            killer_name: read_string(&mut reader)?,
            killer_character: read_string(&mut reader)?,
            streaming: reader.boolean()?,
            viewers: reader.u32()?,
            seconds_since_revive: reader.f32()?,
            best_survival_seconds: reader.f32()?,
            guild_name: read_string(&mut reader)?,
            guild_crest: GuildCrest::read(&mut reader)?,
            icon: PlayerIconData::read(&mut reader)?,
            by_player: reader.boolean()?,
            war_target: reader.boolean()?,
            lost_azoth_salt: reader.u32()?,
            killer_pvp_rank: reader.u32()?,
            weapon: ItemDescriptor::read(&mut reader)?,
            killing_effect: reader.u32()?,
        };
        reader.finish()?;
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use proptest::prelude::*;

    use super::*;
    use crate::test_support::hex_bytes;

    #[test]
    fn a_heal_number_is_the_healer_capture() {
        // HiveDynastiHealer: vitals header, the healed player, amount 314.88867.
        const BODY: &str = "ced4d31dedf93e30e34e14f344a974cc8f06874522d0bd3f439d71c0";
        let body: Vec<u8> = (0..BODY.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&BODY[index..index + 2], 16).expect("hex"))
            .collect();
        let message = OnHealedMsg::decode(&body).expect("decode");
        assert!((message.amount - 314.888_67).abs() < 0.001);
        assert_eq!(
            OnHealedMsg::decode(&message.encode().expect("encode")).expect("back"),
            message
        );
    }

    #[test]
    fn an_absorbed_hit_is_the_retail_body() {
        // Retail Thorpe intermission (494210 of the tutorial capture): torso, camera shake
        // `664b2673`, flags `2004`, one item `06 00000000 00000000`.
        const RETAIL_TAIL: [u8; 20] = [
            0x27, 0x5f, 0xbc, 0x85, 0x66, 0x4b, 0x26, 0x73, 0x20, 0x04, 0x01, 0x06, 0, 0, 0, 0, 0,
            0, 0, 0,
        ];
        let body = DamageDealtMsg::absorbed(7, (1 << 34) + 3)
            .encode()
            .expect("encode");
        assert!(body.ends_with(&RETAIL_TAIL), "{body:02x?}");
    }

    const TARGET: u64 = (1 << 34) + 5;
    const ATTACKER: u64 = 9;
    const AMOUNT: f32 = 42.0;

    #[test]
    fn a_blocked_melee_hit_has_the_retail_bytes() {
        // Retail 2218 of a blocked hit (live-tutorial note, section 7): the player's damage
        // receiver, then 1.
        const RETAIL: [u8; 17] = [
            0x8c, 0x6d, 0xee, 0xd1, 0x7d, 0xda, 0x2a, 0x1b, 0xbf, 0xa9, 0x6f, 0x3e, 0xa2, 0xe3,
            0x6a, 0x5a, 0x01,
        ];
        let player = crate::entity_ids::number_of_facet(0xbfa9_6f3e_a2e3_6a5a);
        let blocked = MeleeHitMsg::on(player, true);
        assert_eq!(blocked.encode().expect("encode"), RETAIL);
        assert_eq!(MeleeHitMsg::decode(&RETAIL), Ok(blocked));
        let landed = MeleeHitMsg::on(player, false).encode().expect("encode");
        assert_eq!(landed[..16], RETAIL[..16]);
        assert_eq!(landed[16], 0);
    }

    fn items() -> impl Strategy<Value = Vec<DamageItem>> {
        prop::collection::vec(
            (any::<u8>(), -1.0e6_f32..1.0e6, 0.0_f32..2.0)
                .prop_map(|(tag, amount, scale)| DamageItem { tag, amount, scale }),
            0..4,
        )
    }

    fn round<T: BodyCodec + PartialEq + std::fmt::Debug>(message: &T) -> T {
        T::decode(&message.encode().expect("encode")).expect("decode")
    }

    proptest! {
        #[test]
        fn damage_dealt_round_trips(
            heads in any::<(u64, u64, u64, u32, u32)>(),
            raw_16 in any::<[u8; 16]>(),
            raw_2 in any::<[u8; 2]>(),
            items in items(),
        ) {
            let message = DamageDealtMsg {
                head_a: heads.0, head_b: heads.1, raw_16, u64_c: heads.2,
                u32_d: heads.3, u32_e: heads.4, raw_2, items,
            };
            prop_assert_eq!(round(&message), message);
        }

        #[test]
        fn on_damage_round_trips(
            heads in any::<(u64, u64, u64, u32)>(),
            triple in any::<[u32; 3]>(),
            raw_2 in any::<[u8; 2]>(),
            items in items(),
        ) {
            let message = OnDamageMsg {
                head_a: heads.0, head_b: heads.1, u64_c: heads.2, raw_2, u32_d: heads.3,
                triple, items,
            };
            prop_assert_eq!(round(&message), message);
        }

        #[test]
        fn request_respawn_round_trips(
            heads in any::<(u64, u64, bool)>(),
            payload in prop::collection::vec(any::<u8>(), 0..=32),
        ) {
            let message = RequestRespawnMsg { head_a: heads.0, head_b: heads.1, flag: heads.2, payload };
            prop_assert_eq!(round(&message), message);
        }

        #[test]
        fn death_recap_round_trips(
            header in any::<(u64, u64)>(),
            strings in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..40), 3),
            words in any::<[u32; 7]>(),
            shorts in any::<[u16; 4]>(),
            times in (0.0_f32..1.0e6, 0.0_f32..1.0e6),
            colors in any::<([u8; 4], [u8; 4])>(),
            flags in any::<[bool; 7]>(),
            icon in any::<[u8; 7]>(),
            lists in (
                prop::collection::vec(any::<u32>(), 0..6),
                prop::collection::vec(any::<u32>(), 0..6),
                prop::collection::vec(any::<u32>(), 0..4),
            ),
        ) {
            let message = DeathRecapMsg {
                header: FacetHeader { target: header.0, entity: header.1 },
                killer_name: strings[0].clone(),
                killer_character: strings[1].clone(),
                streaming: flags[0],
                viewers: words[0],
                seconds_since_revive: times.0,
                best_survival_seconds: times.1,
                guild_name: strings[2].clone(),
                guild_crest: GuildCrest {
                    background: shorts[0],
                    background_color: colors.0.map(f32::from),
                    foreground: shorts[1],
                    foreground_color: colors.1.map(f32::from),
                },
                icon: PlayerIconData {
                    gender: icon[0],
                    race: icon[1],
                    skin_tone: icon[2],
                    hair: icon[3],
                    hair_color: icon[4],
                    facial_hair: icon[5],
                    facial_hair_color: icon[6],
                    background_color: shorts[2],
                },
                by_player: flags[1],
                war_target: flags[2],
                lost_azoth_salt: words[1],
                killer_pvp_rank: words[2],
                weapon: ItemDescriptor {
                    gear_score: shorts[3],
                    flag_a: flags[3],
                    value_a: words[4],
                    value_b: words[5],
                    flag_b: flags[4],
                    flag_c: flags[5],
                    perks: lists.0,
                    list_b: lists.1,
                    flag_d: flags[6],
                    list_c: lists.2,
                    ..ItemDescriptor::of(words[3], words[4])
                },
                killing_effect: words[6],
            };
            prop_assert_eq!(round(&message), message);
        }
    }

    #[test]
    fn a_2071_with_one_item_is_60_bytes() {
        let body = DamageDealtMsg::hit(ATTACKER, TARGET, AMOUNT, false)
            .encode()
            .expect("encode");
        assert_eq!(body.len(), 60);
        assert_eq!(body[50], 1, "the item count");
        assert_eq!(body[51], HIT_TAG);
    }

    #[test]
    fn a_2071_calls_the_attackers_damage_receiver_with_the_retail_fields() {
        // The Soul Survivor player and first sailor (mob-cards note, section 4.3).
        const SOUL_PLAYER: u64 = 0x650f_7a09_cf50_b550;
        const SOUL_SAILOR: u64 = 0xa0d5_6dec_a068_8d10;
        const RETAIL_TARGET: u64 = 0x31d3_f99c_aa47_7511;
        let hit = DamageDealtMsg::hit(
            crate::entity_ids::number_of_facet(SOUL_PLAYER),
            crate::entity_ids::number_of_facet(SOUL_SAILOR),
            AMOUNT,
            false,
        );
        assert_eq!((hit.head_a, hit.head_b), (RETAIL_TARGET, SOUL_PLAYER));
        assert_eq!(hit.u64_c, SOUL_SAILOR);
        assert_eq!(
            (hit.u32_d, hit.u32_e, hit.raw_2),
            (0x275f_bc85, 0x7545_ea13, [0x20, 0x00])
        );
        let killing = DamageDealtMsg::hit(ATTACKER, TARGET, AMOUNT, true);
        assert_eq!(killing.raw_2, [0x28, 0x00]);
    }

    #[test]
    fn a_melee_hit_dealt_has_the_retail_type_scale_and_crit() {
        // Newchar retail capture of 2026-09-18: a light sword hit (81092 ms) and a crit (87193).
        const RETAIL_LIGHT_TAIL: [u8; 20] = [
            0x08, 0x5f, 0x18, 0x5a, 0x75, 0x45, 0xea, 0x13, 0x20, 0x00, 0x01, 0x04, 0x42, 0x3e,
            0xb6, 0x57, 0x3f, 0x33, 0x7e, 0x70,
        ];
        const RETAIL_CRIT_TAIL: [u8; 20] = [
            0x27, 0x5f, 0xbc, 0x85, 0x66, 0x4b, 0x26, 0x73, 0x60, 0x00, 0x01, 0x04, 0x42, 0x81,
            0x02, 0xe0, 0x3f, 0x33, 0x7e, 0x70,
        ];
        const SLASH: u8 = 4;
        let item_of = |tail: &[u8; 20]| DamageItem {
            tag: tail[11],
            amount: f32::from_be_bytes([tail[12], tail[13], tail[14], tail[15]]),
            scale: f32::from_be_bytes([tail[16], tail[17], tail[18], tail[19]]),
        };
        let tail = |hit: DamageDealtMsg| {
            let body = hit.encode().expect("encode");
            body[body.len() - 20..].to_vec()
        };
        let light =
            DamageDealtMsg::melee(ATTACKER, TARGET, item_of(&RETAIL_LIGHT_TAIL), false, false);
        assert_eq!(light.items[0].tag, SLASH);
        // The hit volume (the first 4 bytes) is the body part the client hit; ours is the torso.
        assert_eq!(tail(light)[4..], RETAIL_LIGHT_TAIL[4..]);
        let crit = DamageDealtMsg::melee(ATTACKER, TARGET, item_of(&RETAIL_CRIT_TAIL), true, false);
        assert_eq!(tail(crit), RETAIL_CRIT_TAIL);
        let crit_kill =
            DamageDealtMsg::melee(ATTACKER, TARGET, item_of(&RETAIL_CRIT_TAIL), true, true);
        assert_eq!(crit_kill.raw_2, [0x68, 0x00]);
    }

    #[test]
    fn a_pellet_has_the_retail_flags() {
        let pellet = DamageDealtMsg::pellet(ATTACKER, TARGET, AMOUNT, 0.8, false, false);
        assert_eq!((pellet.raw_2, pellet.u32_e), ([0x21, 0x00], 0));
        assert_eq!(pellet.items[0].tag, 5);
        let crit_kill = DamageDealtMsg::pellet(ATTACKER, TARGET, AMOUNT, 0.8, true, true);
        assert_eq!(crit_kill.raw_2, [0x69, 0x00]);
    }

    #[test]
    fn a_melee_hit_has_the_retail_fields() {
        // Retail 262336: the signifier hit the player for 18.70.
        const SIGNIFIER_FACET: u64 = 0xf124_cd79_ce63_1910;
        const RETAIL_TAIL: [u8; 34] = [
            0xf1, 0x24, 0xcd, 0x79, 0xce, 0x63, 0x19, 0x10, 0x02, 0x00, 0x3c, 0xb1, 0x03, 0xb6,
            0x44, 0x1b, 0x57, 0x71, 0x43, 0xd1, 0xfa, 0x3d, 0x41, 0xa2, 0xfb, 0x39, 0x01, 0x05,
            0x41, 0x95, 0xa1, 0x5e, 0x3f, 0x0f,
        ];
        let damage = MeleeDamage {
            attacker: crate::entity_ids::number_of_facet(SIGNIFIER_FACET),
            // The retail player's max health, 865.587.
            max_health: f32::from_bits(0x4458_6593),
            attacker_at: [0x441b_5771, 0x43d1_fa3d, 0x41a2_fb39].map(f32::from_bits),
            items: vec![DamageItem {
                tag: 5,
                amount: f32::from_bits(0x4195_a15e),
                scale: f32::from_bits(0x3f0f_a8d4),
            }],
        };
        let body = OnDamageMsg::melee(TARGET, &damage)
            .encode()
            .expect("encode");
        assert_eq!(body.len(), 42 + 1 + 9);
        assert_eq!(body[16..16 + RETAIL_TAIL.len()], RETAIL_TAIL);
    }

    #[test]
    fn a_second_phase_hit_carries_its_fire_part() {
        // Retail 513963: Thorpe's flurry, 21.13 slash and 7.043 fire.
        const RETAIL_TAIL: [u8; 37] = [
            0x02, 0x00, 0x3d, 0x05, 0x50, 0xdc, 0x43, 0xf0, 0x1c, 0x25, 0x43, 0x6a, 0x2e, 0x5c,
            0x41, 0xba, 0x14, 0x01, 0x02, 0x04, 0x41, 0xa9, 0x09, 0xaf, 0x3f, 0x0f, 0xa8, 0xd4,
            0x09, 0x40, 0xe1, 0x62, 0x3f, 0x3f, 0x0f, 0xa8, 0xd4,
        ];
        let damage = MeleeDamage {
            attacker: crate::entity_ids::number_of_facet(0x096a_42da_e6b1_8c60_u64),
            max_health: f32::from_bits(0x4458_6593),
            attacker_at: [0x43f0_1c25, 0x436a_2e5c, 0x41ba_1401].map(f32::from_bits),
            items: [(4, 0x41a9_09af), (9, 0x40e1_623f)]
                .map(|(tag, amount)| DamageItem {
                    tag,
                    amount: f32::from_bits(amount),
                    scale: f32::from_bits(0x3f0f_a8d4),
                })
                .to_vec(),
        };
        let body = OnDamageMsg::melee(TARGET, &damage)
            .encode()
            .expect("encode");
        assert_eq!(body[24..], RETAIL_TAIL);
    }

    #[test]
    fn a_minimal_death_recap_round_trips() {
        let recap = DeathRecapMsg::of(TARGET);
        assert_eq!(round(&recap), recap);
        assert_eq!(recap.header.entity, facet_entity(TARGET));
    }

    /// Retail (a shared retail capture): a death by an effect of no killer, 100 seconds after the
    /// respawn.
    #[test]
    fn a_recap_without_a_killer_is_the_retail_body() {
        const HEADER: usize = 16;
        const RETAIL: &str = "0000000000000042c8000047224f000000003f8000003f8000003f8000003f80\
                              000000003f8000003f8000003f8000003f800000000000000000000000000000\
                              000000000000000000000000000000000100ffffffff00000033000000000000\
                              c60e511d";
        let recap = DeathRecapMsg {
            seconds_since_revive: 100.0,
            best_survival_seconds: 41_551.0,
            killing_effect: 0xc60e_511d,
            ..DeathRecapMsg::of(TARGET)
        };
        let body = recap.encode().expect("encode");
        let sent: String = body[HEADER..]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(sent, RETAIL);
    }

    /// Retail (a shared retail capture, with made-up names): a player with a company killed with a
    /// musket, and one without a company with the ground of a fire staff. The print of the first one
    /// ends after 200 bytes, so its last 3 (of an effect that a shot has not) are Inferred.
    #[test]
    fn the_recap_of_a_player_s_kill_is_the_retail_body() {
        const NAME: &str = "Test Player";
        const CHARACTER: &str = "00000000-1111-2222-3333-444444444444";
        const COMPANY: &str = "Test Company";
        const HIT: &str = "0b5465737420506c617965722430303030303030302d313131312d323232322d333333\
                           332d343434343434343434343434000000000042b0000047224f000c54657374204\
                           36f6d70616e7900f73f34b4b53ef8f8fa3d9090913f80000000de3f6eeef03f6fef\
                           f13f6dedef3f80000000080427020402001b010000000000000000c839f1f53f03\
                           200000000100ffffffff00000033000005a5659202879145c92f32162a8e550864\
                           49c54d5a00000000000000";
        const GROUND: &str = "0b5465737420506c617965722430303030303030302d313131312d323232322d33333\
                              3332d343434343434343434343434000000000042a2000047224f000000003f8000\
                              003f8000003f8000003f80000000003f8000003f8000003f8000003f8000000008\
                              05331209120000010000000000000000009edd4d8b031b0000000100ffffffff0000\
                              0033000000000000d923dd06";
        let read = |tail: &str| {
            let mut header = Writer::new();
            DeathRecapMsg::of(TARGET).header.write(&mut header);
            let mut body = header.finish();
            body.extend(hex_bytes(tail));
            let recap = DeathRecapMsg::decode(&body).expect("decode");
            assert_eq!(recap.encode().expect("encode"), body, "retail bytes");
            assert_eq!(recap.killer_name, NAME.as_bytes());
            assert_eq!(recap.killer_character, CHARACTER.as_bytes());
            assert!(recap.by_player);
            recap
        };
        let hit = read(HIT);
        assert_eq!(hit.guild_name, COMPANY.as_bytes());
        assert_ne!(hit.guild_crest, GuildCrest::NONE);
        assert_eq!((hit.killer_pvp_rank, hit.killing_effect), (200, 0));
        assert_eq!(hit.weapon.item_crc, lowercase_crc32("2hMusketPVPReplicaT5"));
        assert_eq!((hit.weapon.gear_score, hit.weapon.perks.len()), (800, 5));
        let ground = read(GROUND);
        assert!(ground.guild_name.is_empty());
        assert_eq!(ground.guild_crest, GuildCrest::NONE);
        assert_eq!(ground.killer_pvp_rank, 0);
        let staff = lowercase_crc32("2hFireStaff_MarauderRank6_3");
        assert_eq!(
            (ground.weapon.item_crc, ground.weapon.gear_score),
            (staff, 795)
        );
        assert_eq!(
            ground.killing_effect,
            lowercase_crc32("Status_FireStaff_MeteorShower_Damage")
        );
    }

    #[test]
    fn a_retail_respawn_request_names_its_respawn_point() {
        // Retail FFA_LightningStrikeDeath and FFA_KillNamedThenDie 1938 bodies.
        const RETAIL: [(&str, u64); 2] = [
            (
                "c03ebf1b4cef52cfe131d651bfc7f13200175b31343633393834333734313639393631383932335d30",
                14_639_843_741_699_618_923,
            ),
            (
                "c03ebf1b4cef52cfe131d651bfc7f13200165b353335383230353335373739373330323831395d30",
                5_358_205_357_797_302_819,
            ),
        ];
        for (hex, point) in RETAIL {
            let body: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                .collect();
            let message = RequestRespawnMsg::decode(&body).expect("decode");
            assert_eq!(message.respawn_point(), Some(point));
            assert_eq!(message.encode().expect("encode"), body, "retail bytes");
        }
        assert_eq!(RequestRespawnMsg::default().respawn_point(), None);
    }

    #[test]
    fn a_respawn_payload_over_32_bytes_is_refused() {
        let message = RequestRespawnMsg {
            head_a: 1,
            head_b: 2,
            flag: false,
            payload: vec![0; 33],
        };
        assert!(message.encode().is_err());
        let mut body = RequestRespawnMsg {
            payload: Vec::new(),
            ..message
        }
        .encode()
        .expect("encode");
        body.truncate(17);
        body.push(33);
        body.extend([0; 33]);
        assert!(RequestRespawnMsg::decode(&body).is_err());
    }

    #[test]
    fn a_count_over_the_reader_limit_is_refused() {
        let mut recap = DeathRecapMsg::of(TARGET);
        recap.weapon.perks = vec![0; 6];
        assert!(recap.encode().is_err());
        let mut recap = DeathRecapMsg::of(TARGET);
        recap.weapon.list_c = vec![0; 4];
        assert!(recap.encode().is_err());
    }

    #[test]
    fn a_flag_byte_other_than_0_or_1_is_refused() {
        let mut body = RequestRespawnMsg {
            head_a: 1,
            head_b: 2,
            flag: true,
            payload: Vec::new(),
        }
        .encode()
        .expect("encode");
        body[16] = 2;
        assert!(RequestRespawnMsg::decode(&body).is_err());
    }

    /// A fall of a quarter of the max health.
    const FALL_SHARE: f32 = 0.25;
    const FALL_MAX_HEALTH: f32 = 1000.0;

    #[test]
    fn a_fall_is_the_retail_3601_and_2071() {
        let amount = FALL_SHARE * FALL_MAX_HEALTH;
        let fall = OnDamageMsg::fall(TARGET, amount, FALL_MAX_HEALTH);
        assert_eq!(
            fall.u64_c,
            facet_entity(TARGET),
            "the player is its own attacker"
        );
        assert_eq!(fall.raw_2, [0x12, 0x00]);
        assert_eq!(f32::from_bits(fall.u32_d), FALL_SHARE);
        assert_eq!(fall.triple, [0; 3]);
        assert_eq!(
            fall.items,
            vec![DamageItem {
                tag: FALLING_TAG,
                amount,
                scale: NEUTRAL_SCALE,
            }]
        );
        let body = fall.encode().expect("encode");
        assert_eq!(OnDamageMsg::decode(&body), Ok(fall));
        let dealt = DamageDealtMsg::fall(TARGET, amount);
        assert_eq!(
            dealt.u64_c,
            facet_entity(TARGET),
            "the player is the target"
        );
        assert_eq!(
            (dealt.u32_d, dealt.u32_e, dealt.raw_2),
            (0, 0, [0x22, 0x00])
        );
        let body = dealt.encode().expect("encode");
        assert_eq!(DamageDealtMsg::decode(&body), Ok(dealt));
    }

    #[test]
    fn an_over_time_tick_names_its_source_with_the_over_time_flags() {
        let item = DamageItem {
            tag: HIT_TAG,
            amount: AMOUNT,
            scale: NEUTRAL_SCALE,
        };
        let tick = OnDamageMsg::over_time(TARGET, ATTACKER, [1.0, 2.0, 3.0], item, FALL_MAX_HEALTH);
        assert_eq!(tick.raw_2, [0x08, 0x00]);
        assert_eq!(tick.u64_c, facet_entity(ATTACKER));
        assert_eq!(f32::from_bits(tick.u32_d), AMOUNT / FALL_MAX_HEALTH);
        assert_eq!(tick.triple.map(f32::from_bits), [1.0, 2.0, 3.0]);
        let dealt = DamageDealtMsg::over_time(ATTACKER, TARGET, item, true);
        assert_eq!(dealt.raw_2, [0x08, 0x02], "status effect and kill flags");
        assert_eq!(dealt.items, vec![item]);
    }
}
