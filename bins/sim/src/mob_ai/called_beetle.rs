// SPDX-License-Identifier: AGPL-3.0-or-later
//! The beetle that a withered swarmancer calls with its `Swarmancer_CommandMinion`: it stands up,
//! charges once and is gone. No client or tree data links the attack to the beetle's slice.
//!
//! Observed (four calls in three retail ledgers, two of them in the Lost Legacy trial): one beetle
//! each, its card 32 to 50 ms after the attack starts and 1.40 to 1.64 m from the swarmancer. It
//! plays `Spawn` and takes no hits for 0.60 to 0.63 s, then charges, and is gone 2.6 s into the
//! charge (the fourth recording ends before). Our choice: the side is random, the four calls show
//! no rule for it.

use nw_ai::value::NameId;
use nw_sim_core::Position;

use super::{MS_PER_S, MobAi, Summon, TreeMind};

const CALL_TASK: &str = "Swarmancer_CommandMinion_CAGE_Task";
/// `slices/characters/withered_beetle_minion.dynamicslice`.
const BEETLE: [u8; 16] = [
    0xc8, 0x52, 0xc3, 0x2c, 0x09, 0xf9, 0x55, 0x8b, 0x83, 0xab, 0xed, 0xb2, 0x41, 0xb1, 0xfc, 0xd7,
];
/// How far from the swarmancer it stands up, m: the middle of the four.
const BESIDE_M: f32 = 1.5;
/// The `CAGE-Named` marker at the end of its charge.
const SELF_KILL: &str = "Self_Kill";
const SPAWN_ACTION: &str = "Spawn";
/// The clip in which a mob takes no hits.
const INVULNERABILITY_CLIP: &str = "Invulnerability";

/// The beetle that `task` calls to the mob at `at`, on the side `turn` (0 to 1, a whole turn).
pub(super) fn called(
    ai: &MobAi,
    task: NameId,
    at: Position,
    turn: impl FnOnce() -> f32,
) -> Option<Summon> {
    (ai.name(task) == CALL_TASK).then(|| {
        let (sin, cos) = (turn() * std::f32::consts::TAU).sin_cos();
        Summon {
            asset: BEETLE,
            count: 1,
            at: Some(Position {
                x: at.x + BESIDE_M * cos,
                y: at.y + BESIDE_M * sin,
                ..at
            }),
        }
    })
}

impl TreeMind {
    /// Whether what it plays at `now_ms` ends its life (the marker [`SELF_KILL`]).
    pub fn kills_itself(&self, ai: &MobAi, now_ms: u64) -> bool {
        self.with_cage(ai, now_ms, None, |cage| {
            ai.data()
                .name_id(SELF_KILL)
                .is_some_and(|marker| (cage.has_marker)(marker))
        })
    }

    /// How long it takes no hits in its `Spawn`, ms; `None` when its kind has no such clip.
    pub fn stands_up_ms(&self, ai: &MobAi) -> Option<u64> {
        let data = ai.data();
        let grid = data.grids.get(ai.arch(self.archetype())?.grid? as usize)?;
        let (_, action) = grid
            .actions
            .iter()
            .find(|(name, _)| data.name(*name) == SPAWN_ACTION)?;
        let tags = self.brain.tags();
        let end_s = data
            .cage_actions
            .get(*action as usize)?
            .variant(&|tag| tags.contains(&tag))?
            .windows
            .iter()
            .find(|window| data.name(window.kind) == INVULNERABILITY_CLIP)?
            .end_s?;
        // Seconds of a clip.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some((end_s * MS_PER_S).round() as u64)
    }
}
