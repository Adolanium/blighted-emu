// SPDX-License-Identifier: AGPL-3.0-or-later
//! Grounds for tests (feature `test-util`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use nw_world::WorldFile;

use crate::LevelGround;
use crate::character::{Character, CharacterInput, SPRINT_SPEED_MPS, ScriptedStep, yaw_axes};
pub use crate::movement::NoGround;
use crate::movement::{Ground, Position};

/// The ground of `level` of the installed content as its players walk it
/// ([`crate::player_level_ground`] on [`nw_content::layout::repo_layout`]) and its sea height,
/// m: read once per test program and shared by its tests. Each test read the level files
/// (`newworld_vitaeeterna`: 510 MB of world file, 144 MB of collision) for itself: 23 s and
/// 1.1 GB each in a test build, and side by side they took all the memory of the host
/// (2026-12-15: a run held 16 GB and 25 GB of swap for 5 h).
///
/// # Panics
///
/// Panics when the level does not read from the installed content.
#[must_use]
pub fn installed_player_ground(level: &str) -> (LevelGround<Arc<WorldFile>>, f32) {
    type Grounds = HashMap<String, (LevelGround<Arc<WorldFile>>, f32)>;
    static GROUNDS: OnceLock<Mutex<Grounds>> = OnceLock::new();
    let mut grounds = GROUNDS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    grounds
        .entry(level.to_owned())
        .or_insert_with(|| {
            crate::player_level_ground(&nw_content::layout::repo_layout(), level)
                .unwrap_or_else(|error| panic!("level {level}: {error}"))
        })
        .clone()
}

/// A level with flat ground at one height everywhere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatGround(pub f32);

impl Ground for FlatGround {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        Some(self.0)
    }
}

/// The step a script asks for in a sprint by the keys of `input`, for a body that goes at
/// `velocity_mps`: along the keys' way, faster by the sprint's `Accel` up to its `Speed`
/// (`playeractions_sprint.actionlist` `ServerValidatedCanSprint`), and none with no key.
#[must_use]
pub fn sprint_step(input: CharacterInput, velocity_mps: [f32; 2]) -> ScriptedStep {
    const SPRINT_ACCEL_MPS2: f32 = 20.0;
    let CharacterInput { intent, yaw, dt_s } = input;
    let (forward, right) = yaw_axes(yaw);
    let (ahead, aside) = (f32::from(intent.forward), f32::from(intent.right));
    let way = [0, 1].map(|axis| forward[axis] * ahead + right[axis] * aside);
    let length = way[0].hypot(way[1]);
    let speed_mps =
        (velocity_mps[0].hypot(velocity_mps[1]) + SPRINT_ACCEL_MPS2 * dt_s).min(SPRINT_SPEED_MPS);
    ScriptedStep {
        move_m: if length > 0.0 {
            way.map(|part| part / length * speed_mps * dt_s)
        } else {
            [0.0; 2]
        },
        yaw,
        lift_m: 0.0,
        gravity: 1.0,
    }
}

/// Moves `character` one record of a sprint ([`sprint_step`]) over `ground` with the sea at
/// `sea_level_m`.
pub fn sprint(
    character: &mut Character,
    input: CharacterInput,
    ground: &(impl Ground + ?Sized),
    sea_level_m: f32,
) {
    let step = sprint_step(input, character.velocity());
    character.step_scripted(input, step, ground, sea_level_m);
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
