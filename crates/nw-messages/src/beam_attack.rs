// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MB::BeamAttackComponentReplicatedState` (type 2947): the beams of a creature or a thing that
//! shoots them. Slot 0 with three children: `beamData` (one element per beam of the slice, in
//! its order), `dynamicBeamData` and `aiTargetGDERef` (the ids of the thing it aims at).
//! Observed: 15,005 retail states read to their end by this table (`FUN_146576290`).
//!
//! Retail sends one change when a beam goes on and one when it goes off, and no place between
//! them: the client draws the beam from its bone and moves its end by itself (`FUN_14682ff80`,
//! `FUN_1467f7390`).

use crate::entity_ids::{RAW_ID_LEN, facet_of_raw_id};
use crate::list_delta::{ListChange, write_changes};
use crate::slots::{SLOT_0, children_mask, write_children};
use crate::wire::{MessageError, Writer};

/// Type index of `MB::BeamAttackComponentReplicatedState`.
pub const BEAM_ATTACK_TYPE_INDEX: u64 = 2947;
/// Its children: `beamData`, `dynamicBeamData` and `aiTargetGDERef`.
const BEAM_ATTACK_CHILDREN: u8 = 3;
const BEAM_DATA_CHILD: u8 = 0;

/// A place, metres.
type Place = [f32; 3];

/// One element of `beamData`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BeamElement {
    /// The beam is on.
    pub active: bool,
    /// `AimMode`: 1 the target, 2 straight ahead, 5 along a joint, 6 a walk after the target.
    pub aim_mode: u32,
    /// When it went on or off, server time in ns.
    pub clock_ns: u64,
    /// Where its end starts to walk from (aim mode 6 only).
    pub walks_from: Place,
    /// Where it starts.
    pub start: Place,
}

impl BeamElement {
    fn write(&self, writer: &mut Writer) {
        /// The start and the way of a line (aim mode 3), and the end of a linked beam (8).
        const NO_PLACE: Place = [0.0; 3];
        /// Its linked beams (aim mode 8).
        const NO_LINKS: u8 = 0;
        writer
            .boolean(self.active)
            .u32(self.aim_mode)
            .u64(self.clock_ns);
        for place in [self.walks_from, NO_PLACE, NO_PLACE, self.start, NO_PLACE] {
            for metres in place {
                writer.f32(metres);
            }
        }
        writer.u8(NO_LINKS);
    }
}

/// The body of the change that sets the beams `changes` (their places in the list and what they
/// are) at list version `version`, aimed at the entity of raw id `target`.
///
/// # Errors
///
/// Returns [`MessageError`] when the change cannot be written.
pub fn beam_change(
    version: u64,
    changes: &[(u32, BeamElement)],
    target: Option<[u8; RAW_ID_LEN]>,
) -> Result<Vec<u8>, MessageError> {
    let mut writer = Writer::new();
    writer.u8(SLOT_0);
    let children = children_mask(&[!changes.is_empty(), false, target.is_some()]);
    write_children(
        &mut writer,
        children,
        BEAM_ATTACK_CHILDREN,
        |writer, child| {
            if child == BEAM_DATA_CHILD {
                let entries: Vec<_> = changes
                    .iter()
                    .enumerate()
                    .map(|(entry, &(index, value))| ListChange {
                        index,
                        // the first entry carries the version of the list
                        version: if entry == 0 { version } else { 0 },
                        value,
                    })
                    .collect();
                write_changes(writer, &entries, |writer, beam| {
                    beam.write(writer);
                    Ok::<_, MessageError>(())
                })?;
            } else if let Some(raw) = target {
                writer.bytes(&raw).u64(facet_of_raw_id(&raw));
            }
            Ok::<_, MessageError>(())
        },
    )?;
    Ok(writer.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EYE_BEAM: u32 = 0;
    const FOLLOWS: u32 = 6;
    const ON_VERSION: u64 = 969;
    const OFF_VERSION: u64 = 1030;

    fn retail(hex_groups: &[&str]) -> Vec<u8> {
        hex::decode(hex_groups.concat()).expect("hex")
    }

    /// The `EyeBeam` of a retail cyclops (recording 467, interest 117, component 27): on at
    /// 148.430 s at the recorded player, off at 150.465 s.
    #[test]
    fn a_beam_goes_on_and_off_in_the_retail_bytes() {
        const NOTHING: &str = "000000000000000000000000";
        let on = BeamElement {
            active: true,
            aim_mode: FOLLOWS,
            clock_ns: 0x0003_0090_6ea7_ce4a,
            walks_from: [0x45ab_a687, 0x45f5_77f4, 0x42ea_d176].map(f32::from_bits),
            start: [0x45ab_6153, 0x45f5_c480, 0x42f1_e7cb].map(f32::from_bits),
        };
        let (from, start) = ("45aba68745f577f442ead176", "45ab615345f5c48042f1e7cb");
        let target = hex::decode("68ff6c686931ca7dc55d1cb42600886b")
            .expect("hex")
            .try_into()
            .expect("a raw id");
        assert_eq!(
            beam_change(ON_VERSION, &[(EYE_BEAM, on)], Some(target)).expect("on"),
            retail(&[
                "0105010100",
                "01890f",
                "0100000006000300906ea7ce4a",
                from,
                NOTHING,
                NOTHING,
                start,
                NOTHING,
                "00",
                "68ff6c686931ca7dc55d1cb42600886b7dca3169686cff68",
            ])
        );
        let off = BeamElement {
            active: false,
            aim_mode: 0,
            clock_ns: 0x0003_0090_6ec6_d8e8,
            ..on
        };
        assert_eq!(
            beam_change(OFF_VERSION, &[(EYE_BEAM, off)], None).expect("off"),
            retail(&[
                "0101010100",
                "018610",
                "0000000000000300906ec6d8e8",
                from,
                NOTHING,
                NOTHING,
                start,
                NOTHING,
                "00",
            ])
        );
    }
}
