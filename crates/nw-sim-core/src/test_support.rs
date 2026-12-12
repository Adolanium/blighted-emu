// SPDX-License-Identifier: AGPL-3.0-or-later
//! Grounds for tests (feature `test-util`).

pub use crate::movement::NoGround;
use crate::movement::{Ground, Position};

/// A level with flat ground at one height everywhere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatGround(pub f32);

impl Ground for FlatGround {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        Some(self.0)
    }
}

/// A level with flat ground at one height everywhere that is road everywhere
/// ([`Ground::road_share`] 1: the road boost's `IfOnRoad` holds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatRoad(pub f32);

impl Ground for FlatRoad {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        Some(self.0)
    }

    fn road_share(&self, _: f32, _: f32) -> f32 {
        1.0
    }
}

/// A box on flat ground at 0 m: its west face stands at [`BlockAhead::FACE_X`], its top
/// `height` m high runs `length` m east (on for good with `None`), and its west face is a wall.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockAhead {
    /// The top's height, m.
    pub height: f32,
    /// The top's length east, m; `None` for a top with no end.
    pub length: Option<f32>,
}

impl BlockAhead {
    /// Where its west face stands, m east.
    pub const FACE_X: f32 = 1.0;

    /// A box `height` m high whose top has no end.
    #[must_use]
    pub const fn endless(height: f32) -> Self {
        Self {
            height,
            length: None,
        }
    }

    /// Whether `x` lies on its top.
    fn on(&self, x: f32) -> bool {
        x >= Self::FACE_X && self.length.is_none_or(|length| x < Self::FACE_X + length)
    }
}

impl Ground for BlockAhead {
    fn height_at(&self, x: f32, _: f32) -> Option<f32> {
        Some(if self.on(x) { self.height } else { 0.0 })
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        (from.z < self.height && from.x < Self::FACE_X && self.on(to.x)).then_some([-1.0, 0.0])
    }
}
