// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MB::AbilityComponentReplicatedState` (type 185, player component 46): the abilities a
//! character has mapped (progression note, section 6).
//!
//! Slot 0 holds five children (constructor `FUN_1466eba40`): `persistentAbilityData`,
//! `hitDataNumHits`, `hitDataAbilityIds`, `actionDataCount` and `actionDataAbilityIds`.
//!
//! Child 0 (writer `FUN_146856460`, reader `FUN_14669f600`): a count, then for each ability
//! table its id (`u32`, the CRC-32 of the lowercase `AbilityData` table id) and a count (at most
//! 3, `FUN_14669fb50`) of mapped slots, each an ability id (`u32`, CRC-32 of the lowercase
//! ability id; 0 for an empty slot) and a slot key (`u32`); then a map (`FUN_143025640`) of
//! weapon pool id to the pool's `VersionNumber` (`ProgressionPoolData`).
//!
//! Children 1 and 2 are parallel lists: the hits counted for an ability (`u8`) and its id
//! (`u32`), which `FUN_14683a660` copies into the client's own hit counts. Children 3 and 4 are
//! such lists too, of a count (`u8`) and an ability id (`u32`). Retail sends each whole (1,223
//! ledgers, ability-use-wire note).

use crate::facet::FacetHeader;
use crate::list_delta::{ReplicatedList, full_child, write_child};
use crate::slots::{SLOT_0, children_mask, read_slot_0, write_children};
use crate::wire::{BodyCodec, MessageError, Reader, Writer};

/// Type index of `MB::AbilityComponentReplicatedState`.
pub const ABILITY_TYPE_INDEX: u64 = 185;
/// Type index of `AbilityComponentClientFacet_MasteryTreeRespecResponse`.
pub const MASTERY_TREE_RESPEC_RESPONSE_TYPE_INDEX: u64 = 2858;
/// The player component of the abilities.
pub const ABILITY_COMPONENT: u64 = 46;

/// Children of slot 0.
const CHILDREN: u8 = 5;
const PERSISTENT_CHILD: u8 = 0;
const HIT_COUNTS_CHILD: u8 = 1;
const HIT_ABILITIES_CHILD: u8 = 2;
const ACTION_COUNTS_CHILD: u8 = 3;
/// Most mapped slots of one table (`FUN_14669fb50` refuses 4 or more).
pub const MAX_MAPPED_SLOTS: usize = 3;
/// The slot key of each mapped slot, which is also the input number of its ability key 1, 2
/// and 3 (an input record's slot value x 64 + bit; ability-use-wire note: 402, 115 and 139).
pub const ABILITY_KEYS: [u32; MAX_MAPPED_SLOTS] = [402, 115, 139];
/// The input number of each ability key's hold (`ability1_hold`, `ability2_hold`,
/// `ability3_hold` in the client's input actions). Observed in the live replays of 2026-12-04
/// and 2026-12-06: the record of a press holds only [`ABILITY_KEYS`], each record after it while
/// the key stays down holds this input, and the record of the let-go holds `abilityN_release`.
pub const ABILITY_HOLD_KEYS: [u32; MAX_MAPPED_SLOTS] = [39, 332, 207];
const FIELD: &str = "abilities";

/// One mapped slot of an ability table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappedSlot {
    /// The ability id; 0 when the slot is empty.
    pub ability: u32,
    /// The slot key: the input number of the ability key ([`ABILITY_KEYS`]).
    pub key: u32,
}

/// The mapped slots of one ability table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedTable {
    /// The table id.
    pub table: u32,
    /// Its slots, at most [`MAX_MAPPED_SLOTS`].
    pub slots: Vec<MappedSlot>,
}

/// `persistentAbilityData`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersistentAbilities {
    /// The mapped slots of each ability table.
    pub tables: Vec<MappedTable>,
    /// Each weapon pool id and its `VersionNumber`.
    pub pool_versions: Vec<(u32, u32)>,
}

impl PersistentAbilities {
    /// The abilities mapped to ability key `key` (0, 1 or 2: the slot key [`ABILITY_KEYS`]`[key]`)
    /// over every table, in table order; empty slots left out.
    pub fn mapped_to(&self, key: usize) -> impl Iterator<Item = u32> + '_ {
        let slot_key = ABILITY_KEYS.get(key).copied();
        self.tables
            .iter()
            .flat_map(|table| &table.slots)
            .filter(move |slot| Some(slot.key) == slot_key && slot.ability != 0)
            .map(|slot| slot.ability)
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut tables = Vec::new();
        for _ in 0..reader.wide_prefixed()? {
            let table = reader.u32()?;
            let count = reader.wide_prefixed()?;
            if count > MAX_MAPPED_SLOTS as u64 {
                return Err(MessageError::CountTooLarge {
                    count,
                    limit: MAX_MAPPED_SLOTS as u64,
                });
            }
            let mut slots = Vec::new();
            for _ in 0..count {
                slots.push(MappedSlot {
                    ability: reader.u32()?,
                    key: reader.u32()?,
                });
            }
            tables.push(MappedTable { table, slots });
        }
        let mut pool_versions = Vec::new();
        for _ in 0..reader.wide_prefixed()? {
            pool_versions.push((reader.u32()?, reader.u32()?));
        }
        Ok(Self {
            tables,
            pool_versions,
        })
    }

    fn write(&self, writer: &mut Writer) {
        // `usize` counts fit 64 bits.
        writer.wide_prefixed(self.tables.len() as u64);
        for table in &self.tables {
            writer
                .u32(table.table)
                .wide_prefixed(table.slots.len() as u64);
            for slot in &table.slots {
                writer.u32(slot.ability).u32(slot.key);
            }
        }
        writer.wide_prefixed(self.pool_versions.len() as u64);
        for (pool, version) in &self.pool_versions {
            writer.u32(*pool).u32(*version);
        }
    }
}

/// The ability state; a child that is `None` is not sent, and a state without children sends no
/// slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AbilityState {
    /// Child 0.
    pub persistent: Option<PersistentAbilities>,
    /// Child 1: the hits counted for each ability of [`Self::hit_abilities`].
    pub hit_counts: Option<ReplicatedList<u8>>,
    /// Child 2: the abilities that count hits.
    pub hit_abilities: Option<ReplicatedList<u32>>,
    /// Child 3: the count of each ability of [`Self::action_abilities`].
    pub action_counts: Option<ReplicatedList<u8>>,
    /// Child 4: the abilities of the player's actions.
    pub action_abilities: Option<ReplicatedList<u32>>,
}

impl AbilityState {
    /// The whole hit counts `hits` (ability id, count) at `version`.
    #[must_use]
    pub fn with_hits(self, version: u64, hits: &[(u32, u8)]) -> Self {
        Self {
            hit_counts: full_child(version, hits, |(_, count)| *count),
            hit_abilities: full_child(version, hits, |(ability, _)| *ability),
            ..self
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or maps too many slots.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(reader, FIELD, CHILDREN, |reader, child| {
            match child {
                PERSISTENT_CHILD => state.persistent = Some(PersistentAbilities::read(reader)?),
                HIT_COUNTS_CHILD => state.hit_counts = Some(read_counts(reader)?),
                HIT_ABILITIES_CHILD => state.hit_abilities = Some(read_ids(reader)?),
                ACTION_COUNTS_CHILD => state.action_counts = Some(read_counts(reader)?),
                _ => state.action_abilities = Some(read_ids(reader)?),
            }
            Ok(())
        })?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] from the list writer.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let children = children_mask(&[
            self.persistent.is_some(),
            self.hit_counts.is_some(),
            self.hit_abilities.is_some(),
            self.action_counts.is_some(),
            self.action_abilities.is_some(),
        ]);
        if children == 0 {
            writer.u8(0);
            return Ok(());
        }
        writer.u8(SLOT_0);
        write_children(writer, children, CHILDREN, |writer, child| match child {
            PERSISTENT_CHILD => {
                if let Some(persistent) = &self.persistent {
                    persistent.write(writer);
                }
                Ok(())
            }
            HIT_COUNTS_CHILD => write_counts(writer, self.hit_counts.as_ref()),
            HIT_ABILITIES_CHILD => write_ids(writer, self.hit_abilities.as_ref()),
            ACTION_COUNTS_CHILD => write_counts(writer, self.action_counts.as_ref()),
            _ => write_ids(writer, self.action_abilities.as_ref()),
        })
    }
}

fn read_counts(reader: &mut Reader<'_>) -> Result<ReplicatedList<u8>, MessageError> {
    ReplicatedList::read(reader, FIELD, |reader| reader.u8())
}

fn read_ids(reader: &mut Reader<'_>) -> Result<ReplicatedList<u32>, MessageError> {
    ReplicatedList::read(reader, FIELD, |reader| reader.u32())
}

fn write_counts(
    writer: &mut Writer,
    counts: Option<&ReplicatedList<u8>>,
) -> Result<(), MessageError> {
    write_child(writer, counts, |writer, count| {
        writer.u8(*count);
    })
}

fn write_ids(writer: &mut Writer, ids: Option<&ReplicatedList<u32>>) -> Result<(), MessageError> {
    write_child(writer, ids, |writer, id| {
        writer.u32(*id);
    })
}

/// 2858: the answer to a weapon tree respec (186), on the call's header (Observed,
/// WEAPON-CODEX: 17 answers 30 to 50 ms after their call, each `01` and the call's table as a
/// `u32`, with the tree's points, the pool and the azoth in the next bundle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasteryTreeRespecResponseMsg {
    /// The header of the call.
    pub header: FacetHeader,
    /// Whether the respec was done (every retail answer says 1; a refusal's byte is Inferred).
    pub done: bool,
    /// The table of the call.
    pub table: u32,
}

impl BodyCodec for MasteryTreeRespecResponseMsg {
    const TYPE_INDEX: u64 = MASTERY_TREE_RESPEC_RESPONSE_TYPE_INDEX;

    fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        Ok(writer.boolean(self.done).u32(self.table).finish())
    }

    fn decode(body: &[u8]) -> Result<Self, MessageError> {
        let mut reader = Reader::new(body);
        let header = FacetHeader::read(&mut reader)?;
        let done = reader.boolean()?;
        let table = reader.u32()?;
        reader.finish()?;
        Ok(Self {
            header,
            done,
            table,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::SLOT_0;
    use nw_formats::objectstream::lowercase_crc32;

    /// The slot keys of every retail table (newchar 2026-09-18 and NH-MSQ-2.1).
    const RETAIL_KEYS: [u32; 3] = [402, 115, 139];
    /// Retail's greatsword table after the first apply (newchar 2026-09-18): the combo in the
    /// first slot.
    const RETAIL_GREATSWORD: [u8; 29] = [
        0x18, 0x0b, 0x9a, 0x9f, 0x03, 0x2e, 0xdf, 0x28, 0xbe, 0x00, 0x00, 0x01, 0x92, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x73, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8b,
    ];
    /// Retail's map entry of the greatsword pool: version 1.
    const RETAIL_GREATSWORD_VERSION: [u8; 8] = [0x18, 0x0b, 0x9a, 0x9f, 0x00, 0x00, 0x00, 0x01];

    fn greatsword() -> PersistentAbilities {
        let table = lowercase_crc32("GreatSwordAbilityTable");
        PersistentAbilities {
            tables: vec![MappedTable {
                table,
                slots: RETAIL_KEYS
                    .iter()
                    .enumerate()
                    .map(|(index, key)| MappedSlot {
                        ability: if index == 0 {
                            lowercase_crc32("Ability_Greatsword_Combo")
                        } else {
                            0
                        },
                        key: *key,
                    })
                    .collect(),
            }],
            pool_versions: vec![(table, 1)],
        }
    }

    #[test]
    fn each_key_gives_the_abilities_mapped_to_it_over_every_table() {
        let mut mapping = greatsword();
        let hatchet_combo = lowercase_crc32("Ability_Hatchet_Combo");
        mapping.tables.push(MappedTable {
            table: lowercase_crc32("HatchetAbilityTable"),
            slots: vec![MappedSlot {
                ability: hatchet_combo,
                key: RETAIL_KEYS[0],
            }],
        });
        let first: Vec<u32> = mapping.mapped_to(0).collect();
        assert_eq!(
            first,
            [lowercase_crc32("Ability_Greatsword_Combo"), hatchet_combo]
        );
        assert_eq!(mapping.mapped_to(1).count(), 0, "empty slots are left out");
        assert_eq!(mapping.mapped_to(MAX_MAPPED_SLOTS).count(), 0);
    }

    #[test]
    fn a_mapped_table_is_the_retail_bytes() {
        let state = AbilityState {
            persistent: Some(greatsword()),
            ..AbilityState::default()
        };
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        let bytes = writer.finish();
        let mut expected = vec![SLOT_0, 0x01, 0x01];
        expected.extend_from_slice(&RETAIL_GREATSWORD);
        expected.push(0x01);
        expected.extend_from_slice(&RETAIL_GREATSWORD_VERSION);
        assert_eq!(bytes, expected);
        let mut reader = Reader::new(&bytes);
        assert_eq!(AbilityState::read(&mut reader).expect("read"), state);
        reader.finish().expect("whole");
    }

    /// Retail 2858 after the sword table's respec (WEAPON-CODEX), with a synthetic header.
    const RETAIL_RESPEC_ANSWER: [u8; 5] = [0x01, 0x00, 0x00, 0x00, 0x1b];
    const SWORD_TABLE: u32 = 27;

    #[test]
    fn a_respec_answer_is_the_retail_bytes() {
        let header = FacetHeader {
            target: 1,
            entity: 2,
        };
        let answer = MasteryTreeRespecResponseMsg {
            header,
            done: true,
            table: SWORD_TABLE,
        };
        let bytes = answer.encode().expect("encode");
        let mut writer = Writer::new();
        header.write(&mut writer);
        let mut expected = writer.finish();
        expected.extend_from_slice(&RETAIL_RESPEC_ANSWER);
        assert_eq!(bytes, expected);
        assert_eq!(
            MasteryTreeRespecResponseMsg::decode(&bytes).expect("decode"),
            answer
        );
    }

    #[test]
    fn a_hit_count_is_the_retail_bytes() {
        // An own body of the ability-use-wire ledgers: one ability with 1 hit.
        const RETAIL: [u8; 17] = [
            0x01, 0x06, 0x00, 0x01, 0xaf, 0x49, 0x01, 0x01, 0x00, 0x01, 0xaf, 0x49, 0x01, 0x68,
            0x31, 0x52, 0x5e,
        ];
        /// The crc of `Passive_WarHammer_Juggernaut_DmgAfterTakingDmg`, a row that counts hits.
        const ABILITY: u32 = 0x6831_525e;
        let mut reader = Reader::new(&RETAIL);
        let state = AbilityState::read(&mut reader).expect("read");
        reader.finish().expect("whole");
        let version = state
            .hit_counts
            .as_ref()
            .and_then(ReplicatedList::full)
            .and_then(|list| list.version)
            .expect("a version");
        assert_eq!(
            state,
            AbilityState::default().with_hits(version, &[(ABILITY, 1)])
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), RETAIL);
    }

    #[test]
    fn too_many_slots_are_refused_and_an_empty_state_has_no_slot() {
        // One table with 4 slots.
        let four = [0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0x04];
        assert!(matches!(
            AbilityState::read(&mut Reader::new(&four)),
            Err(MessageError::CountTooLarge { .. })
        ));
        let mut writer = Writer::new();
        AbilityState::default().write(&mut writer).expect("write");
        assert_eq!(writer.finish(), [0]);
    }
}
