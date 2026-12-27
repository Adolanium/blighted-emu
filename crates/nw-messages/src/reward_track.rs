// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PvP reward track of the player: `MB::RewardTrackComponentReplicatedState` (class 4913, own
//! component 34). The calls that take a reward and roll the track again are in [`crate::store`].

use crate::items::ItemRecord;
use crate::list_delta::{ReplicatedList, write_child};
use crate::slots::{children_mask, read_children, read_slot_byte, write_children};
use crate::wire::{MessageError, Reader, Writer};

/// Type index of `MB::RewardTrackComponentReplicatedState`.
pub const REWARD_TRACK_TYPE_INDEX: u64 = 4913;
/// The player component that holds it.
pub const REWARD_TRACK_COMPONENT: u64 = 34;

/// The slots of the class; every retail body uses the last one.
const SLOTS: u8 = 3;
const SLOT_2: u8 = 1 << 2;
const CHILDREN: u8 = 2;
/// Child 0 `m_rolledRewards`; child 1 is `m_selectedRewards`.
const ROLLED_CHILD: u8 = 0;
const FIELD: &str = "reward track";

/// One reward the track offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolledReward {
    /// The CRC-32 of the lowercase `RewardId` (`RewardTrackItemData`): the item of a 4932.
    pub reward: u32,
    /// A number of unknown meaning (0 in every retail body).
    pub value: u32,
    /// The item that a reward with `RollOnPresent` gives.
    pub item: ItemRecord,
    /// The stage it belongs to, from 1 (Observed: three rewards of each stage; the players took
    /// one of a stage).
    pub stage: u8,
}

impl RolledReward {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            reward: reader.u32()?,
            value: reader.u32()?,
            item: ItemRecord::read(reader)?,
            stage: reader.u8()?,
        })
    }

    fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        writer.u32(self.reward).u32(self.value);
        self.item.write(writer)?;
        writer.u8(self.stage);
        Ok(())
    }
}

/// The reward track; a child that is `None` is not sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewardTrackState {
    /// `m_rolledRewards`: the place in the list is the slot of a 4932.
    pub rolled: Option<ReplicatedList<RolledReward>>,
    /// `m_selectedRewards`: the places of the rewards the player took.
    pub selected: Option<ReplicatedList<u8>>,
}

impl RewardTrackState {
    /// Reads the state.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or sets another slot or child.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        let slots = read_slot_byte(reader, FIELD, SLOTS)?;
        if slots & !SLOT_2 != 0 {
            return Err(MessageError::Unsized {
                field: FIELD,
                byte: slots,
            });
        }
        if slots == 0 {
            return Ok(state);
        }
        read_children(reader, FIELD, CHILDREN, |reader, child| {
            if child == ROLLED_CHILD {
                let rolled = ReplicatedList::read(reader, FIELD, RolledReward::read)?;
                state.rolled = Some(rolled);
            } else {
                state.selected = Some(ReplicatedList::read(reader, FIELD, |reader| reader.u8())?);
            }
            Ok(())
        })?;
        Ok(state)
    }

    /// Writes the state; a state without children writes an empty slot byte.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError::CountTooLarge`] when a field of an item does not fit its range.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let children = children_mask(&[self.rolled.is_some(), self.selected.is_some()]);
        if children == 0 {
            writer.u8(0);
            return Ok(());
        }
        writer.u8(SLOT_2);
        write_children(writer, children, CHILDREN, |writer, child| {
            if child == ROLLED_CHILD {
                return self.rolled.as_ref().map_or(Ok(()), |list| {
                    list.write(writer, |writer, reward| reward.write(writer))
                });
            }
            write_child(writer, self.selected.as_ref(), |writer, place| {
                writer.u8(*place);
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::hex_bytes;

    /// Retail bodies: the first state and the next stage of CAP-0058 (1794066124047 and
    /// 1794066565815 ms) and its two purchases (1794066588067 and 1794066589376 ms); a first
    /// state (`raid_group_influence_race` 1781972652296 ms), a purchase and a new roll of
    /// `pvp_track_unlocked` (1781926409199 and 1781926433909 ms); a character with no track.
    const FIRST: &str = "040100010303c41bc77600000000000044f0b0b00000000000000000000000000000000000000000000000000000000000000000000000000000000145a910fb00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001d8c0ed4a00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001";
    const NEXT_STAGE: &str = "040103070301b888bd11d1330000000000013a1688b000000000000000000000000000000000000000000000000000000000000000000000000000000002040100b5dee6dd0000000000032462482f2baf00000000000000000000000089cd575829444a9f87daa0e85dbc1da301000000000000000002050100412bcd690000000000013a1688b000000000000000000000000000000000000000000000000000000000000000000000000000000002";
    const TAKEN: &str = "04020001b58f0101";
    const TAKEN_TOO: &str = "0402010101018f9005";
    const ROLLED_AGAIN: &str = "040300018618000001861800";
    const BODIES: [&str; 8] = [
        FIRST,
        NEXT_STAGE,
        TAKEN,
        TAKEN_TOO,
        ROLLED_AGAIN,
        "04010001d22506036bfb0d4a00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001672c48a100000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001913f129e00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001",
        "04020001a30c0107",
        "040100010300",
    ];

    fn read(body: &str) -> RewardTrackState {
        let bytes = hex_bytes(body);
        let mut reader = Reader::new(&bytes);
        let state = RewardTrackState::read(&mut reader).expect("reads");
        reader.finish().expect("reads all");
        state
    }

    #[test]
    fn the_retail_bodies_read_and_write_back() {
        for body in BODIES {
            let mut writer = Writer::new();
            read(body).write(&mut writer).expect("writes");
            assert_eq!(writer.finish(), hex_bytes(body), "{body}");
        }
    }

    #[test]
    fn the_bodies_of_a_character_make_its_track() {
        let (mut rolled, mut selected) = (Vec::new(), Vec::new());
        for body in [FIRST, NEXT_STAGE, TAKEN, TAKEN_TOO] {
            let state = read(body);
            if let Some(list) = state.rolled {
                list.apply_to(&mut rolled);
            }
            if let Some(list) = state.selected {
                list.apply_to(&mut selected);
            }
        }
        let stages: Vec<u8> = rolled.iter().map(|reward| reward.stage).collect();
        assert_eq!(stages, [1, 1, 1, 2, 2, 2]);
        // The 4932 of 1794066587899 and 1794066589200 ms name these slots and rewards.
        assert_eq!(selected, [1, 5]);
        assert_eq!(
            (rolled[1].reward, rolled[5].reward),
            (0x45a9_10fb, 0x412b_cd69)
        );
        assert_eq!(
            (rolled[4].item.quantity, rolled[4].item.item_index),
            (3, 32_495)
        );
    }

    #[test]
    fn a_body_with_another_slot_is_refused() {
        assert!(RewardTrackState::read(&mut Reader::new(&[1, 1, 0, 0, 0])).is_err());
    }
}
