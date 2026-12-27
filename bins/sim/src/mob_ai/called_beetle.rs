// SPDX-License-Identifier: AGPL-3.0-or-later
//! The beetle that a withered swarmancer calls with its `Swarmancer_CommandMinion`: it stands up,
//! charges once and is gone. The attack's `SpawnSlice` clip names its slice, and the one place of
//! the swarmancer's own area spawner says where it comes, as for each creature of a clip.
//!
//! Observed (retail, 11 cards in 8 ledgers): each stood 1.0 m to the right and 0.75 m in front of
//! its swarmancer, times the swarmancer's scale, and looked the same way (268, 390 and 426 to
//! 0.02 m). Four calls in three ledgers: the card came 32 to 50 ms after the attack started. It
//! plays `Spawn` and takes no hits for 0.60 to 0.63 s, then charges, and is gone 2.6 s into the
//! charge (the fourth recording ends before).

use super::{MS_PER_S, MobAi, TreeMind};

/// The `CAGE-Named` marker at the end of its charge.
const SELF_KILL: &str = "Self_Kill";
const SPAWN_ACTION: &str = "Spawn";
/// The clip in which a mob takes no hits.
const INVULNERABILITY_CLIP: &str = "Invulnerability";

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
