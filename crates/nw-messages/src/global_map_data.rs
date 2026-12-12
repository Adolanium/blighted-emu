// SPDX-License-Identifier: AGPL-3.0-or-later
//! The world map points of the whole world, `Javelin::GlobalMapDataManagerComponentReplicatedState`
//! (3780) on the slot-2 world entity, component 1: slot 0 child 0 `globalMapData`, a keyed list
//! of [`MapPoint`] (player state study 2026-11-11).
//!
//! **Observed** (1,171 retail ledgers): the full form with a version and the points, each a key
//! `u64` and a value of x and y (`f32`), a type (`u16`), a number (`u32`) and a flag (`u8`), all
//! big-endian: retail N0 1792695698348 starts `01 01 00 01 ca6404 75 566e9728a86a026c 462950ef
//! 45baeff1 1f41 00000002 00` (version 35978, 117 points, the first at 10836.2, 5982.0 of type
//! 8001, number 2, flag 0). 44,522 of 48,328 retail changes were whole lists again, so this
//! server sends only the full form. The list is the same for every player of a server.

use crate::items::FullList;
use crate::payload::{BundleMember, MemberState};
use crate::slots::write_known;
use crate::wire::{MessageError, Writer};

/// `Javelin::GlobalMapDataManagerComponentReplicatedState`.
pub const GLOBAL_MAP_DATA_TYPE_INDEX: u64 = 3780;
/// Its component on the world entity (Observed: component 1 in 1,171 retail ledgers).
pub const GLOBAL_MAP_DATA_COMPONENT: u64 = 1;
/// The children of its slot 0.
const CHILDREN: u8 = 1;
/// The child bit of `globalMapData`.
const MAP_DATA_CHILD: u16 = 1;

/// One world map point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapPoint {
    /// The key of the point (Observed: one stable key for the life of a point).
    pub key: u64,
    /// The world x, metres.
    pub x: f32,
    /// The world y, metres.
    pub y: f32,
    /// The point's type: the map type its slice names (Observed: `8001` in the minor monolith
    /// breach slice; 8001 to 8009 at breaches, 8029 to 8074 at world events).
    pub kind: u16,
    /// Its number (Observed: a breach's difficulty, the `DT<n>` of its reward event; 0 for the
    /// world event types).
    pub number: u32,
    /// Its flag (Observed: 0 or 1, only this field changed in place; Inferred: 1 while players
    /// fight at the point).
    pub flag: bool,
}

/// The map points of the world.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalMapDataState {
    /// `globalMapData`, in its full form.
    pub points: FullList<MapPoint>,
}

impl GlobalMapDataState {
    /// The state's body bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the list cannot be written.
    pub fn body(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        let mut result = Ok(());
        write_known(&mut writer, MAP_DATA_CHILD, CHILDREN, |writer, _| {
            result = self.points.write(writer, |writer, point| {
                writer
                    .u64(point.key)
                    .f32(point.x)
                    .f32(point.y)
                    .u16(point.kind)
                    .u32(point.number)
                    .boolean(point.flag);
                Ok(())
            });
        });
        result.map(|()| writer.finish())
    }

    /// The member of the state on the world entity.
    ///
    /// # Errors
    ///
    /// As [`Self::body`].
    pub fn member(&self) -> Result<BundleMember, MessageError> {
        Ok(BundleMember {
            component: GLOBAL_MAP_DATA_COMPONENT,
            state: MemberState::Recorded {
                class: GLOBAL_MAP_DATA_TYPE_INDEX,
                body: self.body()?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first retail point's bytes (retail N0 1792695698348).
    const RETAIL_POINT: &str = "566e9728a86a026c462950ef45baeff11f410000000200";
    /// The retail version of that list.
    const RETAIL_VERSION: u64 = 35_978;

    fn retail_point() -> MapPoint {
        MapPoint {
            key: 0x566e_9728_a86a_026c,
            x: f32::from_be_bytes([0x46, 0x29, 0x50, 0xef]),
            y: f32::from_be_bytes([0x45, 0xba, 0xef, 0xf1]),
            kind: 8001,
            number: 2,
            flag: false,
        }
    }

    #[test]
    fn a_list_of_one_point_is_the_retail_form() {
        let state = GlobalMapDataState {
            points: FullList {
                version: Some(RETAIL_VERSION),
                elements: vec![retail_point()],
            },
        };
        assert_eq!(
            hex::encode(state.body().expect("body")),
            format!("01010001ca640401{RETAIL_POINT}")
        );
    }

    #[test]
    fn an_empty_list_is_the_empty_form_and_rides_component_1() {
        let state = GlobalMapDataState {
            points: FullList {
                version: Some(3),
                elements: Vec::new(),
            },
        };
        let member = state.member().expect("member");
        assert_eq!(member.component, GLOBAL_MAP_DATA_COMPONENT);
        assert_eq!(
            member.state,
            MemberState::Recorded {
                class: GLOBAL_MAP_DATA_TYPE_INDEX,
                body: vec![0x01, 0x01, 0x00, 0x01, 0x03, 0x00]
            }
        );
    }

    #[test]
    fn an_engaged_point_sets_its_flag_byte() {
        let state = GlobalMapDataState {
            points: FullList {
                version: Some(1),
                elements: vec![MapPoint {
                    flag: true,
                    ..retail_point()
                }],
            },
        };
        let body = state.body().expect("body");
        assert_eq!(body.last(), Some(&1));
    }
}
