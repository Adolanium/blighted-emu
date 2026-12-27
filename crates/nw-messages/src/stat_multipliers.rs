// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MB::StatMultiplierTableComponentReplicatedState` (type 1525, player component 43): the stat
//! multipliers of a player (player state study 2026-11-11).
//!
//! The client registers four slots ([`crate::member_layouts`], Observed): slots 0 and 3 have no
//! child; slot 1 is the own player's table, three replicated maps (child 0 `multiplierTable`,
//! child 1 `staminaCostReductionMultipliers`, child 2 `xpIncreaseMultipliers`); slot 2 is the
//! table as another client gets it, child 0 `remoteMultiplierTable`. A multiplier map is keyed by
//! the stat key (one byte) and holds the multiplier in ten-thousandths (big-endian) and a flag;
//! the other two maps are keyed by a big-endian `u32` and hold one (meanings Unknown).

use crate::keyed_list::{KeyedList, MapChange};
use crate::payload::{BundleMember, MemberState};
use crate::slots::{children_mask, read_children, read_slot_byte, write_known_children};
use crate::wire::{MessageError, Reader, Writer};

/// Type index of `MB::StatMultiplierTableComponentReplicatedState` (component 43).
pub const STAT_MULTIPLIER_TABLE_TYPE_INDEX: u64 = 1525;
/// The player component that holds the table.
pub const STAT_MULTIPLIER_TABLE_COMPONENT: u64 = 43;
/// The multiplier of a stat that nothing changes: 1.0 in ten-thousandths.
pub const PLAIN_STAT_MULTIPLIER: u32 = 10_000;
/// The key of the most health.
pub const MAX_HEALTH_STAT: u8 = 1;
/// The key of the speed of a walk (`MoveSpeedMod`, client enum `FUN_143ff1970`).
pub const MOVE_SPEED_STAT: u8 = 0x34;
/// The key of the speed of a sprint (`SprintSpeedMod`, client enum `FUN_143ff1970`).
pub const SPRINT_SPEED_STAT: u8 = 0x35;

/// The multiplier `factor` in ten-thousandths, at least 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a cast of a rounded value stays in the range of its type"
)]
pub fn stat_multiplier(factor: f64) -> u32 {
    (factor * f64::from(PLAIN_STAT_MULTIPLIER)).round() as u32
}

/// `value` times `multiplier` ten-thousandths, rounded up
/// (retail `maxHealth`: 26,083 at 17,999 is 46,947, 9,778 at 12,500 is 12,223).
pub fn multiplied(value: u32, multiplier: u32) -> u32 {
    let whole =
        (u64::from(value) * u64::from(multiplier)).div_ceil(u64::from(PLAIN_STAT_MULTIPLIER));
    u32::try_from(whole).unwrap_or(u32::MAX)
}

const FIELD: &str = "stat multiplier table";
const SLOTS: u8 = 4;
const SLOT_1: u8 = 0b0010;
const SLOT_2: u8 = 0b0100;
const OWN_CHILDREN: u8 = 3;
const REMOTE_CHILDREN: u8 = 1;
const MULTIPLIER_TABLE: u8 = 0;
const STAMINA_COST_REDUCTIONS: u8 = 1;

/// The value of one stat of a multiplier map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatMultiplier {
    /// The multiplier in ten-thousandths (10,000 is 1.0).
    pub value: u32,
    /// The entry's flag (retail: set on the "Max" stats; name Unknown).
    pub flag: bool,
}

impl StatMultiplier {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            value: reader.u32()?,
            flag: reader.boolean()?,
        })
    }

    fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        writer.u32(self.value).boolean(self.flag);
        Ok(())
    }
}

/// A multiplier map: the stat key and its multiplier.
pub type MultiplierMap = KeyedList<u8, StatMultiplier>;
/// A map of a `u32` key and a `u32` value (meanings Unknown).
pub type WordMap = KeyedList<u32, u32>;

/// The maps that are sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatMultiplierTableState {
    /// Slot 1 child 0: `multiplierTable`, the own player's multipliers.
    pub multipliers: Option<MultiplierMap>,
    /// Slot 1 child 1: `staminaCostReductionMultipliers`.
    pub stamina_cost_reductions: Option<WordMap>,
    /// Slot 1 child 2: `xpIncreaseMultipliers`.
    pub xp_increases: Option<WordMap>,
    /// Slot 2 child 0: `remoteMultiplierTable`, the multipliers another client gets.
    pub remote_multipliers: Option<MultiplierMap>,
}

impl StatMultiplierTableState {
    /// The own player's new multipliers `changes` (stat key, ten-thousandths), at `version`.
    pub fn own_changes(version: u64, changes: &[(u8, u32)]) -> Self {
        let changes = changes
            .iter()
            .enumerate()
            .map(|(index, &(key, value))| MapChange {
                key,
                version: Some(if index == 0 { version } else { 0 }),
                value: Some(StatMultiplier { value, flag: false }),
            })
            .collect();
        Self {
            multipliers: Some(KeyedList::Changes(changes)),
            ..Self::default()
        }
    }

    /// What others get of a creature whose most health is `multiplier` ten-thousandths of its
    /// `HealthMax`: the whole map (Observed: 500 of the 504 states of 10 retail recordings).
    pub fn remote_max_health(version: u64, multiplier: u32) -> Self {
        let health = StatMultiplier {
            value: multiplier,
            flag: true,
        };
        Self {
            remote_multipliers: Some(KeyedList::full(version, vec![(MAX_HEALTH_STAT, health)])),
            ..Self::default()
        }
    }

    /// The own player's bundle member of this state.
    pub const fn own_member(self) -> BundleMember {
        BundleMember {
            component: STAT_MULTIPLIER_TABLE_COMPONENT,
            state: MemberState::StatMultiplierTable(self),
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, sets slot 0 or 3 (no child), or a flag
    /// is not 0 or 1.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let slots = read_slot_byte(reader, FIELD, SLOTS)?;
        let known = SLOT_1 | SLOT_2;
        if slots & !known != 0 {
            return Err(MessageError::UnknownBits {
                field: FIELD,
                bits: slots & !known,
            });
        }
        let mut state = Self::default();
        if slots & SLOT_1 != 0 {
            read_children(reader, FIELD, OWN_CHILDREN, |reader, child| {
                match child {
                    MULTIPLIER_TABLE => {
                        state.multipliers = Some(KeyedList::read(reader, StatMultiplier::read)?);
                    }
                    STAMINA_COST_REDUCTIONS => {
                        state.stamina_cost_reductions =
                            Some(KeyedList::read(reader, |reader| reader.u32())?);
                    }
                    _ => state.xp_increases = Some(KeyedList::read(reader, |reader| reader.u32())?),
                }
                Ok(())
            })?;
        }
        if slots & SLOT_2 != 0 {
            read_children(reader, FIELD, REMOTE_CHILDREN, |reader, _| {
                state.remote_multipliers = Some(KeyedList::read(reader, StatMultiplier::read)?);
                Ok(())
            })?;
        }
        Ok(state)
    }

    /// Writes the state for the bundle path; without a map, the slot byte 0 alone.
    ///
    /// # Errors
    ///
    /// Never: the keys and values write as they are.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let own = children_mask(&[
            self.multipliers.is_some(),
            self.stamina_cost_reductions.is_some(),
            self.xp_increases.is_some(),
        ]);
        let remote = children_mask(&[self.remote_multipliers.is_some()]);
        let own_slot = if own == 0 { 0 } else { SLOT_1 };
        let remote_slot = if remote == 0 { 0 } else { SLOT_2 };
        writer.u8(own_slot | remote_slot);
        let mut result = Ok(());
        if own != 0 {
            write_known_children(writer, own, OWN_CHILDREN, |writer, child| {
                let written = match child {
                    MULTIPLIER_TABLE => write_multipliers(writer, self.multipliers.as_ref()),
                    STAMINA_COST_REDUCTIONS => {
                        write_words(writer, self.stamina_cost_reductions.as_ref())
                    }
                    _ => write_words(writer, self.xp_increases.as_ref()),
                };
                if result.is_ok() {
                    result = written;
                }
            });
        }
        if remote != 0 {
            write_known_children(writer, remote, REMOTE_CHILDREN, |writer, _| {
                let written = write_multipliers(writer, self.remote_multipliers.as_ref());
                if result.is_ok() {
                    result = written;
                }
            });
        }
        result
    }
}

fn write_multipliers(writer: &mut Writer, map: Option<&MultiplierMap>) -> Result<(), MessageError> {
    map.map_or(Ok(()), |map| {
        map.write(writer, |writer, entry| entry.write(writer))
    })
}

fn write_words(writer: &mut Writer, map: Option<&WordMap>) -> Result<(), MessageError> {
    map.map_or(Ok(()), |map| {
        map.write(writer, |writer, value| {
            writer.u32(*value);
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::FullList;
    use crate::keyed_list::MapChange;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
            .collect()
    }

    fn decoded(hex: &str) -> StatMultiplierTableState {
        let body = bytes(hex);
        let mut reader = Reader::new(&body);
        let state = StatMultiplierTableState::read(&mut reader).expect("reads");
        assert_eq!(reader.remaining(), 0, "{hex}: the whole body reads");
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), body, "{hex}: writes back the same bytes");
        state
    }

    #[test]
    fn the_retail_remote_map_reads_and_writes_back() {
        // Observed: a remote card of a player with max health 1.0799.
        let state = decoded("0401000108010100002a2f01");
        assert_eq!(
            state.remote_multipliers,
            Some(KeyedList::Full(FullList {
                version: Some(8),
                elements: vec![(
                    1,
                    StatMultiplier {
                        value: 10_799,
                        flag: true,
                    }
                )],
            }))
        );
        assert_eq!(state.multipliers, None);
    }

    #[test]
    fn the_most_health_of_a_creature_is_written_as_retail_writes_it() {
        let mut writer = Writer::new();
        StatMultiplierTableState::remote_max_health(8, 10_799)
            .write(&mut writer)
            .expect("writes");
        assert_eq!(writer.finish(), bytes("0401000108010100002a2f01"));
    }

    /// The `HealthMax`, the multiplier and the `maxHealth` of retail cards; the last one is
    /// 70,253.58 before it is rounded.
    #[test]
    fn the_most_health_with_a_multiplier_is_rounded_up() {
        for (plain, multiplier, most) in [
            (26_083, 17_999, 46_947),
            (9_778, 12_500, 12_223),
            (13_370, 12_500, 16_713),
            (69_558, 10_100, 70_254),
            (9_778, PLAIN_STAT_MULTIPLIER, 9_778),
        ] {
            assert_eq!(multiplied(plain, multiplier), most);
        }
        assert_eq!(stat_multiplier(1.0 + 0.25), 12_500);
        assert_eq!(stat_multiplier(-0.5), 0);
    }

    #[test]
    fn a_change_of_the_own_table_and_its_word_maps_read_and_write_back() {
        // One delta entry (mask bit set) for stat 9 at version 9, then two full word maps.
        let state = decoded("02070101090109000027100100010300000103010000000700000002");
        assert_eq!(
            state.multipliers,
            Some(KeyedList::Changes(vec![MapChange {
                key: 9,
                version: Some(9),
                value: Some(StatMultiplier {
                    value: 10_000,
                    flag: true,
                }),
            }]))
        );
        assert_eq!(state.xp_increases, Some(KeyedList::full(3, vec![(7, 2)])));
    }

    /// Retail bodies: `Playthrough_Part_14` ledger offset 7556578 (a road boost starts) and
    /// 7588071 (it ends), `NH-MSQ-1` offset 2927833 (both speeds change).
    #[test]
    fn a_change_of_speed_is_written_as_retail_writes_it() {
        const BOOST_VERSION: u64 = 0x3875;
        const END_VERSION: u64 = 0x38ab;
        const BOTH_VERSION: u64 = 0x1f60;
        let written = |version, changes: &[(u8, u32)]| {
            let mut writer = Writer::new();
            StatMultiplierTableState::own_changes(version, changes)
                .write(&mut writer)
                .expect("writes");
            writer.finish()
        };
        assert_eq!(
            written(BOOST_VERSION, &[(SPRINT_SPEED_STAT, 11_500)]),
            bytes("020101013501b5e100002cec00")
        );
        assert_eq!(
            written(END_VERSION, &[(SPRINT_SPEED_STAT, PLAIN_STAT_MULTIPLIER)]),
            bytes("020101013501abe20000271000")
        );
        assert_eq!(
            written(
                BOTH_VERSION,
                &[(MOVE_SPEED_STAT, 11_000), (SPRINT_SPEED_STAT, 9_500)]
            ),
            bytes("020102033401a07d00002af8003501000000251c00")
        );
    }

    #[test]
    fn slots_without_children_are_refused() {
        for hex in ["01", "08"] {
            assert!(
                StatMultiplierTableState::read(&mut Reader::new(&bytes(hex))).is_err(),
                "{hex}"
            );
        }
    }
}
