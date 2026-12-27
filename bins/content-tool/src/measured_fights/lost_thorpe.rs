// SPDX-License-Identifier: AGPL-3.0-or-later
//! the relic of the raid boss `Lost_Thorpe` and his manager: neither picks a move
//!
//! Observed (retail recordings 851, 1010 and 1025): the relic plays `Idle` and, on its way to him,
//! `Move`. The manager stands in `Teleport` and plays `Player_RelicRecall_BumpWarning` with each of
//! the 43 recalls, never else. The script of the sim orders them.

use super::{MeasuredFight, scripted};

pub(super) const RELIC: MeasuredFight =
    scripted("sharedassets/ai/behaviortrees/lost_thorpe/lost_thorpe_relic_base.behaviortree");
pub(super) const MANAGER: MeasuredFight =
    scripted("sharedassets/ai/behaviortrees/lost_thorpe/lost_thorpe_manager.behaviortree");
