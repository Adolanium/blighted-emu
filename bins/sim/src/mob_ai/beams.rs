// SPDX-License-Identifier: AGPL-3.0-or-later
//! The beams that a tree switches on and off (`SetBeamAttackActive`), and where the bone of one
//! is while the mob plays an action. The world keeps the live beams ([`BeamOrder`]).

use std::sync::Arc;

use nw_ai::data::{Beam, BeamSource, ProcWindow};
use nw_ai::value::NameId;
use nw_content::player_attacks::ShapePath;
use nw_formats::rigid::rotate;

use super::{MindState, MobAi, TreeMind, param_of};

/// The way a bone looks in its own space.
const AHEAD: [f32; 3] = [0.0, 1.0, 0.0];

/// A tree switches the beam `beam` of its mob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeamOrder {
    /// `BeamName`.
    pub beam: NameId,
    /// How it aims; `None`: it goes off (`Active` is false).
    pub aim: Option<BeamAim>,
}

/// How a beam that goes on aims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeamAim {
    /// `AimMode`: 1 the target, 2 straight ahead, 3 a walk along a line, 5 along its bone, 6 a walk
    /// after the target, 7 a circle.
    pub mode: u32,
    /// The mob or player it aims at.
    pub target: Option<u64>,
    /// `LockTarget`: it stays on that one; else it follows the mob's target.
    pub locked: bool,
}

/// The paths of the bones of a mob's beams in the action it plays.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct BeamBones {
    from_ms: u64,
    /// The name of the beam and the path of its bone.
    paths: Vec<(NameId, Arc<ShapePath>)>,
}

impl BeamBones {
    /// The paths among the clips `windows` of an action that starts at `from_ms`.
    pub(super) fn of(ai: &MobAi, windows: &[ProcWindow], from_ms: u64) -> Self {
        let paths = windows
            .iter()
            .filter(|window| Some(window.kind) == ai.names.beam_bone_clip)
            .filter_map(|window| {
                let beam = param_of(window, ai.names.beam_name)?;
                Some((beam, window.shapes.first()?.clone()?))
            })
            .collect();
        Self { from_ms, paths }
    }

    /// Where the bone of `beam` is at `now_ms`; `None`: the action does not move it.
    fn source(&self, beam: NameId, now_ms: u64) -> Option<BeamSource> {
        let (_, path) = self.paths.iter().find(|(name, _)| *name == beam)?;
        // An action lasts a few seconds of milliseconds: exact in an f32.
        #[allow(clippy::cast_precision_loss, reason = "a few seconds")]
        let pose = path.pose_at(now_ms.saturating_sub(self.from_ms) as f32)?;
        Some(BeamSource {
            at: pose.translation,
            ahead: rotate(pose.rotation, AHEAD),
        })
    }
}

impl MindState {
    /// The bones of its beams rest again.
    pub(super) fn rest_beam_bones(&mut self) {
        self.beam_bones.paths.clear();
    }
}

impl TreeMind {
    /// Where `beam` of its mob starts at `now_ms`, in the mob's root space at model scale 1.
    pub fn beam_source(&self, beam: &Beam, now_ms: u64) -> BeamSource {
        self.state
            .beam_bones
            .source(beam.name, now_ms)
            .unwrap_or(beam.source)
    }
}
