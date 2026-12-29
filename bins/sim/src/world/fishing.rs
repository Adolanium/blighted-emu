// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fishing (run 15 fishing study; retail `open-world/Fishing`, `gather_node_20260912` and the
//! feed-the-fire side quest): the server's fishing state machine, replicated as the own fishing
//! state ([`FishingComponentState`]), driven by the client's keys and its acknowledgements.
//!
//! The fishing key takes the pole of paperdoll slot 37 out (`StartedEquippingFishing`, then
//! `FishingEquipped` [`EQUIP_MS`] later) and puts it away (`FishingEnded` and `FishingUnequipped`
//! [`UNEQUIP_MS`] later). With the pole out, the bait key opens the bait window
//! (`ApplyingBait`); its 2309 applies a bait (answered by 557) and the pole is out again. The
//! attack key charges a cast while it is held (`CastStart`; the cast bar fills in 2 s, then falls
//! back) and casts at its release (`CastEnd`): the bobber flies and lands (2444, then
//! `CastHitWater` and `FishingStarted`, or `Failed_CastHitLand` on land). A fish nibbles after
//! the water's (or the hotspot's) nibble time, bites after the bite time, and the bite window
//! stays open 1 s; the attack key in it sets the hook (3172 with the catch, `HookHit`), a press
//! during the nibble misses (`Failed_HookMissedTooEarly`), no press misses too
//! (`Failed_HookMissedTooLate`), and a press while waiting ends the cast. After the hook the line
//! rests (`ReelingRecover`); holding the attack key reels (`ReelingActive`). Reeling brings the
//! fish in at the pole's speed and strains the line, resting lets the fish swim out and the line
//! recover; the fish fights or tires in 2 s blocks after its behavior's pattern. A line at the top
//! tension breaks (`Failed_LineBreak`); a fish brought all the way in is caught
//! (`Succeeded_FishCaught`): the item, the fishing experience and the catch event's rewards.
//! After a catch or a failure the cast ends (`FishingEnded`, `FishingEquipped`).
//!
//! The bait goes on the hook at the cast's end (Observed: the bag lost one at `CastEnd`, twice)
//! and comes back after the cast unless its `FishingData` loss chance takes it.
//!
//! The worn fishing perks ([`nw_content::fishing::FishingPerk`]: of the pole and of the armour,
//! by the world's day phase and the cast's water) make the cast farther, add to the catch roll's
//! modifiers (and to the modifiers 3172 sends), and lower the line's tension gain (Inferred: no
//! retail capture holds a cast with such a perk; the forms are the perk texts' and the client's
//! tension reader's, see that module).
//!
//! The fishing luck of the player's held status effects and attribute thresholds (`ROLFishing`,
//! [`SimWorld::loot_bonuses`]) is added to the catch roll's `FishRarity` bonus (Inferred, see
//! [`roll_bonuses`]).

use std::collections::HashMap;
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_common::logging::PLAY_TARGET;
use nw_content::fishing::{
    Behavior, DayPhase, FISHING_DATA, FISHING_TRADESKILL, FishStateMultipliers, FishingStats, Pole,
    Range, RollModifiers, WaitRanges, WaterType,
};
use nw_content::loot::RollBonus;
use nw_content::rewards::Reward;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::client_input::InputRecord;
use nw_messages::fishing::{
    FISHING_COMPONENT, FISHING_FACET, FishCatch, FishingClientMsg, FishingComponentState,
    FishingServerMsg, FishingState, RollModifier, StateTransition,
};
use nw_messages::items::FIRST_VERSION;
use nw_messages::{BundleMember, FacetHeader, MemberState, ServerMessage};
use nw_sim_core::character::yaw_axes;
use nw_sim_core::{Ground, Position};

use super::attack::counter_is_newer;
use super::gear::ItemReason;
use super::quest_objects::grant;
use super::tradeskill::{gain_progression, progression_gain};
use super::wallet::CoinReason;
use super::{Body, Player, SimWorld, send_now, unix_ns};
use crate::objectives::{Event, FishCaught, FishingStep};

/// The paperdoll slot of the fishing pole (`PaperdollSlotTypes` `FISHING_SLOT`, `FUN_145cac380`).
pub(super) const FISHING_SLOT: u32 = 37;
/// How long the pole takes to come out (retail 534 ms from `StartedEquippingFishing` to
/// `FishingEquipped`, `open-world/Fishing`; 532 to 549 ms in three sessions).
const EQUIP_MS: u64 = 534;
/// How long the pole takes to go away (retail 684 ms from the key to `FishingEnded` and
/// `FishingUnequipped`; 668 to 684 ms in three sessions).
const UNEQUIP_MS: u64 = 684;
/// The cast bar: 50 per second of the held key, full at 100, then back down (`FUN_1430f5a70`).
const CAST_BAR_PER_S: f64 = 50.0;
const CAST_BAR_FULL: f64 = 100.0;
/// The bobber leaves the rod's tip, this far ahead of the player (the client measures the reel
/// distance from the player plus 2 m along its facing, `FUN_1430f0f40`).
const ROD_TIP_M: f32 = 2.0;
/// The bobber's flight: retail landed it `65 ms * distance - 480 ms` after `CastEnd` within
/// 60 ms in 8 casts of two sessions (Inferred fit; the client's flight is physics).
const FLIGHT_MS_PER_M: f64 = 65.0;
const FLIGHT_OFFSET_MS: f64 = 480.0;
/// The reel path back to the player: steps of 0.5 m, at most 500, and a cast distance above 100 m
/// is held at 98 m (`CalculateActualReelInDistance`, `FUN_1430e2880`).
const REEL_STEP_M: f32 = 0.5;
const REEL_MAX_STEPS: u32 = 500;
const REEL_INVALID_ABOVE_M: f32 = 100.0;
const REEL_CLAMP_M: f32 = 98.0;
/// How long `HookHit` lasts before the line rests (retail 568 to 617 ms; 585 ms in
/// `open-world/Fishing`).
const HOOK_HIT_MS: u64 = 585;
/// When a catch ends on its own (retail 6147 ms and 6164 ms after `Succeeded_FishCaught`; a press
/// ends it earlier, 612 to 1916 ms after it in the feed-the-fire quest).
const CAUGHT_END_MS: u64 = 6_147;
/// When a missed hook ends (retail 1386 ms after `Failed_HookMissedTooLate`; a line break and an
/// escape end alike, Inferred: neither was captured).
const MISS_END_MS: u64 = 1_386;
/// When a cast on land ends (retail 567 and 801 ms after `Failed_CastHitLand`; their mean).
const CAST_ON_LAND_END_MS: u64 = 684;
/// The top of the line tension (the client clamps it at 100, `FUN_1430f5420`): the line breaks.
const MAX_TENSION: f64 = 100.0;
/// The scale of the roll modifiers on the wire and on the loot rolls (Inferred: retail sent
/// 19500 for a T5 pole's 1.25 plus a bait's 0.7, and the hotspot tables roll to 400000).
const ROLL_SCALE: f64 = 10_000.0;
/// The loot table of a catch without a hotspot or a bait table (`javelindata_loottables_fishing`
/// `FishingLoot`; the remote config key `javelin.fishing.fishing-loot-table` that may name
/// another is not in the captured remote configs).
const FISHING_LOOT_TABLE: &str = "FishingLoot";
/// The roll bonus conditions of the fishing loot tables and their `FishingLootRollModifierType`.
const FISH_SIZE: (&str, u8) = ("FishSize", 0);
const FISH_RARITY: (&str, u8) = ("FishRarity", 1);
const SUMMER_FISH_RARITY: (&str, u8) = ("SummerFishRarity", 2);
const LOOT_TABLE_DIVERTED: (&str, u8) = ("LootTableDiverted", 3);
/// Milliseconds per second.
const MS_PER_S: f64 = 1_000.0;
/// One firing of a game event.
const ONCE: u32 = 1;
/// One bait goes on the hook.
const ONE_BAIT: u32 = 1;
/// The roll of a quest fish's chance, in percent.
const PERCENT: u32 = 100;
/// How far from a player the planner looks for a fishing place ([`SimWorld::fishing_place`]).
pub(super) const FISHING_PLACE_SEARCH_M: f32 = 300.0;
/// The spacing of the places it tries: rings this far apart, points this far apart on a ring.
const FISHING_PLACE_STEP_M: f32 = 6.0;
/// The views it tries at each place: an eighth of a circle apart.
const FISHING_PLACE_YAWS: u16 = 8;
/// The hold of the planned cast: the test bot holds the key 1.5 s (`client-bot`
/// `fishing::CAST_HOLD`).
const FISHING_PLACE_HOLD_MS: u64 = 1_500;
/// How much shorter or longer a cast may fly than planned and still land in water: a bot's hold
/// varies by a tick or two.
const FISHING_PLACE_MARGIN_M: f32 = 2.0;

/// The keys of one input record that fishing reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FishingKeys {
    /// The fishing key was pressed.
    pub(super) toggle: bool,
    /// The bait window key was pressed.
    pub(super) bait_window: bool,
    /// The input was recorded while the client still showed the bait window.
    from_bait_window: bool,
    /// The attack key was pressed.
    pub(super) press: bool,
    /// The attack key is held.
    pub(super) held: bool,
    /// The attack key was let go.
    pub(super) release: bool,
}

impl FishingKeys {
    /// The keys of `record`.
    pub(super) fn of(record: &InputRecord) -> Self {
        Self {
            toggle: record.fishing_toggle_pressed(),
            bait_window: record.bait_window_pressed(),
            from_bait_window: record.row_14.map(u32::from)
                == Some(FishingState::ApplyingBait.value()),
            press: record.attack_pressed(),
            held: record.attack_held(),
            release: record.attack_released(),
        }
    }
}

/// Where a cast landed and what the wait there is.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Cast {
    /// The bobber, m (z the water surface, or the ground for a cast on land).
    pub(super) bobber: [f32; 3],
    /// The water there; `None` for land.
    pub(super) water: Option<WaterType>,
    /// The hotspot the bobber is in: its id.
    pub(super) hotspot: Option<String>,
    /// The CRC-32 of the hotspot's id for 2444; 0 for none.
    pub(super) hotspot_crc: u32,
    /// The reel distance, m.
    pub(super) reel_m: f32,
    /// The wait for the nibble, and for the bite after it.
    pub(super) nibble_ms: u64,
    pub(super) bite_ms: u64,
    /// The flight time.
    pub(super) flight_ms: u64,
}

/// A hooked fish and its fight.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Fight {
    /// The item caught.
    pub(super) item: String,
    /// Its `FishingXp`.
    pub(super) fishing_xp: u32,
    /// Its `RewardGameEventId`.
    pub(super) reward_event: Option<String>,
    /// Its behavior.
    pub(super) behavior: Behavior,
    /// Its swim-away speed, m/s, and its line tension multiplier.
    pub(super) swim_away_mps: f64,
    pub(super) tension_multiplier: f64,
    /// The pole's reel time, tension gain and recovery.
    pub(super) reel_time_s: f64,
    pub(super) tension_gain: f64,
    pub(super) tension_recover: f64,
    /// The full reel distance and what is left, m.
    pub(super) reel_m: f64,
    pub(super) left_m: f64,
    /// The line tension, 0 to [`MAX_TENSION`].
    pub(super) tension: f64,
    /// When the hook was set.
    pub(super) hooked_ms: u64,
    /// The fish's length and weight.
    pub(super) length: f32,
    pub(super) weight: f32,
    /// It bit at a hotspot.
    pub(super) at_hotspot: bool,
}

impl Fight {
    /// The multipliers of the fish's state at `now_ms`: fighting or tired by its behavior's
    /// block (`Fish Behavior Time Block Duration Seconds`).
    fn multipliers(&self, now_ms: u64) -> FishStateMultipliers {
        let block_ms = (FISHING_DATA.behavior_block_s * MS_PER_S) as u64;
        let block = now_ms.saturating_sub(self.hooked_ms) / block_ms.max(1);
        if self.behavior.fighting(block) {
            FISHING_DATA.fighting
        } else {
            FISHING_DATA.tired
        }
    }

    /// `dt_s` seconds of reeling (`active`) or resting up to `now_ms` (`FUN_1430f5420`,
    /// `FUN_1430e8230`): reeling brings the fish in at the reel distance over the pole's reel
    /// time and strains the line, resting lets the fish swim out and the line recover.
    fn step(&mut self, active: bool, dt_s: f64, now_ms: u64) {
        let multipliers = self.multipliers(now_ms);
        if active {
            let speed = self.reel_m / self.reel_time_s.max(f64::EPSILON) * multipliers.reel;
            self.left_m = (self.left_m - speed * dt_s).max(0.0);
            self.tension = (self.tension
                + self.tension_gain * self.tension_multiplier * multipliers.tension * dt_s)
                .min(MAX_TENSION);
        } else {
            self.left_m =
                (self.left_m + self.swim_away_mps * multipliers.swim * dt_s).min(self.reel_m);
            self.tension = (self.tension - self.tension_recover * dt_s).max(0.0);
        }
    }
}

/// What the cast does now.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
    /// No pole in the hands.
    Unequipped,
    /// The pole comes out at `at_ms`.
    Equipping { at_ms: u64 },
    /// The pole is in the hands.
    Equipped,
    /// The bait window is open.
    ApplyingBait,
    /// The cast charges since `since_ms`.
    Charging { since_ms: u64 },
    /// The bobber flies until `at_ms`.
    Flying { at_ms: u64, cast: Cast },
    /// Waiting for the nibble at `at_ms`.
    Waiting { at_ms: u64, cast: Cast },
    /// A fish nibbles; it bites at `at_ms`.
    Nibbling { at_ms: u64, cast: Cast },
    /// A fish bites until `until_ms`.
    Biting { until_ms: u64, cast: Cast },
    /// The hook is set; the line rests at `at_ms`.
    Hooked { at_ms: u64, fight: Box<Fight> },
    /// The fish is on the line; `active` while the player reels; `last_ms` the last step.
    Reeling {
        fight: Box<Fight>,
        active: bool,
        last_ms: u64,
    },
    /// The cast ends at `at_ms`: the pole stays out (or goes away when `unequip`); a press ends
    /// it earlier when `press_ends`.
    Ending {
        at_ms: u64,
        unequip: bool,
        press_ends: bool,
    },
}

/// What the world must do for a step of the machine.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum FishingAction {
    /// Put the drawn weapon away: the pole comes out.
    PutWeaponAway,
    /// The pole is in the gather hand (`true`, at `FishingEquipped`) or back in its slot
    /// (`false`, at `FishingUnequipped`): [`super::gear::Gear::hold_tool`].
    PoleInHand(bool),
    /// Work out the cast of a key held `hold_ms` and call [`PlayerFishing::cast`].
    Cast { hold_ms: u64 },
    /// The bobber landed: send 2444.
    Landed { bobber: [f32; 3], hotspot: u32 },
    /// Roll the catch of the bite of `cast` and call [`PlayerFishing::hook`].
    Hook { cast: Box<Cast> },
    /// The fish is caught.
    Caught(Box<Fight>),
    /// The cast is over: its bait `item` comes back unless the loss chance takes it.
    BaitBack { item: String, loss_chance: f64 },
    /// Fishing took a step that the player's fishing tasks count.
    QuestStep(FishingStep),
}

/// The replicated step list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Steps {
    /// The next step's sequence.
    next: u16,
    /// The states of the steps of the client's newest acknowledgement, the ones it went through
    /// taken off; empty after a handoff, until it has a step of this sim: the giver's steps are
    /// not here.
    acknowledged: Vec<FishingState>,
    /// The steps the client has not acknowledged.
    unacknowledged: Vec<StateTransition>,
    /// The version of the newest list sent.
    version: u64,
    /// Whether a step was added since the last bundle.
    changed: bool,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            next: 0,
            acknowledged: vec![FishingState::FishingUnequipped],
            unacknowledged: Vec::new(),
            version: FIRST_VERSION,
            changed: false,
        }
    }
}

/// One player's fishing.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlayerFishing {
    phase: Phase,
    /// The newest state entered: what the action lists' `IfFishingIsInState` reads.
    state: FishingState,
    steps: Steps,
    /// The counter of the newest input record read.
    last_counter: Option<u16>,
    /// The attack key is held.
    held: bool,
    /// The bait applied: its item id.
    bait: Option<String>,
    /// The bait on the hook of the running cast: its item id.
    hooked_bait: Option<String>,
    /// The bites without each quest fish (by lowercase item id) since it last bit.
    quest_misses: HashMap<String, u32>,
}

impl Default for PlayerFishing {
    fn default() -> Self {
        Self {
            phase: Phase::Unequipped,
            state: FishingState::FishingUnequipped,
            steps: Steps::default(),
            last_counter: None,
            held: false,
            bait: None,
            hooked_bait: None,
            quest_misses: HashMap::new(),
        }
    }
}

impl PlayerFishing {
    /// The fishing of a player whose client expects step `next_sequence` next and has the step
    /// list of version `list_version` (a handoff's; 0 and 0 for a join): the steps go on above.
    pub(super) fn continuing(next_sequence: u16, list_version: u64, bait: Option<String>) -> Self {
        Self {
            steps: Steps {
                next: next_sequence,
                acknowledged: if next_sequence == 0 {
                    vec![FishingState::FishingUnequipped]
                } else {
                    Vec::new()
                },
                version: list_version.max(FIRST_VERSION),
                ..Steps::default()
            },
            bait,
            ..Self::default()
        }
    }

    /// The version of the newest step list sent.
    pub(super) const fn list_version(&self) -> u64 {
        self.steps.version
    }

    /// The sequence of the next step.
    pub(super) const fn next_sequence(&self) -> u16 {
        self.steps.next
    }

    /// Whether the pole is out or coming out: the attack key fishes.
    pub(super) const fn pole_out(&self) -> bool {
        !matches!(self.phase, Phase::Unequipped)
    }

    /// The bait applied, when one is.
    pub(super) fn bait(&self) -> Option<&str> {
        self.bait.as_deref()
    }

    /// The bait on the hook of the running cast, when one is.
    pub(super) fn hooked_bait(&self) -> Option<&str> {
        self.hooked_bait.as_deref()
    }

    fn enter(&mut self, state: FishingState) {
        self.state = state;
        self.steps.unacknowledged.push(StateTransition {
            sequence: self.steps.next,
            state,
        });
        self.steps.next = self.steps.next.wrapping_add(1);
        self.steps.changed = true;
    }

    /// The client has every step before `next_sequence`: they leave the list.
    pub(super) fn acknowledge(&mut self, next_sequence: u16) {
        let steps = &mut self.steps;
        let waits = |step: &StateTransition| next_sequence.wrapping_sub(step.sequence) as i16 <= 0;
        let (unacknowledged, had): (Vec<_>, Vec<_>) =
            steps.unacknowledged.drain(..).partition(waits);
        steps.unacknowledged = unacknowledged;
        if !had.is_empty() {
            steps.acknowledged = had.iter().map(|step| step.state).collect();
        }
    }

    /// The fishing state the next input record counts for, which claims `claim`: the claim when it
    /// is a state the server gave the client and the client may be in, else the newest state. The
    /// client acknowledges the steps of a list at once and goes through them one record at a time
    /// (retail, two fishing sessions: 7 of 2,897 records claim the first of two steps right after
    /// the acknowledgement of both).
    pub(super) fn record_state(&mut self, claim: Option<u8>) -> FishingState {
        let Steps {
            acknowledged,
            unacknowledged,
            ..
        } = &mut self.steps;
        let counts = claim
            .and_then(|claim| FishingState::of(claim.into()))
            .filter(|state| {
                acknowledged.is_empty()
                    || acknowledged.contains(state)
                    || unacknowledged.iter().any(|step| step.state == *state)
            });
        if acknowledged.len() > 1 {
            acknowledged.remove(0);
        }
        counts.unwrap_or(self.state)
    }

    /// The own fishing state for the next bundle: the whole list with the first card, the list
    /// after a step, else none.
    pub(super) fn take_own_member(&mut self, first: bool) -> Option<BundleMember> {
        if !first && !self.steps.changed {
            return None;
        }
        if self.steps.changed {
            self.steps.version += 1;
        }
        self.steps.changed = false;
        Some(BundleMember {
            component: FISHING_COMPONENT,
            state: MemberState::Fishing(FishingComponentState::listing(
                self.steps.version,
                self.steps.unacknowledged.clone(),
            )),
        })
    }

    /// Reads the keys of input record counter `counter` at `now_ms` when it is newer than the
    /// records read before; `pole` is whether a pole is worn. Gives what the world must do.
    pub(super) fn keys(
        &mut self,
        counter: u16,
        keys: FishingKeys,
        pole: bool,
        now_ms: u64,
    ) -> Vec<FishingAction> {
        if self
            .last_counter
            .is_some_and(|last| !counter_is_newer(counter, last))
        {
            return Vec::new();
        }
        self.last_counter = Some(counter);
        let mut actions = Vec::new();
        if keys.toggle {
            self.toggle(pole, now_ms, &mut actions);
        } else if keys.bait_window {
            self.bait_window(keys.from_bait_window);
        } else if keys.press {
            self.press(now_ms, &mut actions);
        } else if keys.release
            && let Phase::Charging { since_ms } = self.phase
        {
            actions.push(FishingAction::Cast {
                hold_ms: now_ms.saturating_sub(since_ms),
            });
        }
        self.held = keys.press || (keys.held && !keys.release);
        actions
    }

    fn toggle(&mut self, pole: bool, now_ms: u64, actions: &mut Vec<FishingAction>) {
        match self.phase {
            Phase::Unequipped if pole => {
                self.enter(FishingState::StartedEquippingFishing);
                self.phase = Phase::Equipping {
                    at_ms: now_ms.saturating_add(EQUIP_MS),
                };
                actions.push(FishingAction::PutWeaponAway);
            }
            Phase::Unequipped | Phase::Ending { unequip: true, .. } => {}
            // The pole goes away; a running cast ends and its bait comes back.
            _ => {
                self.back_out(actions, 0.0);
                self.phase = Phase::Ending {
                    at_ms: now_ms.saturating_add(UNEQUIP_MS),
                    unequip: true,
                    press_ends: false,
                };
            }
        }
    }

    fn bait_window(&mut self, from_bait_window: bool) {
        match self.phase {
            // Observed in 25810808 fishing.luac: OnApplyBaitPressed sends
            // RequestApplyBait and closes the window via RequestCloseBaitBox.
            // The toggle can arrive after 2309 has already closed the window.
            // Row 14 only vetoes a stale press. It cannot set the server phase.
            Phase::Equipped if !from_bait_window && !self.bait_close_in_flight() => {
                self.enter(FishingState::ApplyingBait);
                self.phase = Phase::ApplyingBait;
            }
            Phase::ApplyingBait => self.apply_bait(None),
            _ => {}
        }
    }

    /// Until the client acknowledges the close, another toggle can belong to
    /// the old window even when that input has no fishing state.
    fn bait_close_in_flight(&self) -> bool {
        let Some((last, earlier)) = self.steps.unacknowledged.split_last() else {
            return false;
        };
        let previous = earlier
            .last()
            .map(|step| step.state)
            .or_else(|| self.steps.acknowledged.last().copied());
        last.state == FishingState::FishingEquipped && previous == Some(FishingState::ApplyingBait)
    }

    /// The bait window closes on bait `item` (2309); `None` for a bait the player does not carry,
    /// which leaves the applied bait as it was.
    pub(super) fn apply_bait(&mut self, item: Option<String>) {
        if item.is_some() {
            self.bait = item;
        }
        if self.phase == Phase::ApplyingBait {
            self.enter(FishingState::FishingEquipped);
            self.phase = Phase::Equipped;
        }
    }

    fn press(&mut self, now_ms: u64, actions: &mut Vec<FishingAction>) {
        match &self.phase {
            Phase::Equipped => {
                self.enter(FishingState::CastStart);
                self.phase = Phase::Charging { since_ms: now_ms };
            }
            // A press while waiting ends the cast without a failure (retail gather_node:
            // `FishingEnded` and `FishingEquipped` 67 ms after the press, after 18.7 s).
            Phase::Waiting { .. } => {
                self.back_out(actions, 0.0);
                self.end();
            }
            Phase::Nibbling { .. } => {
                self.fail(
                    FishingState::FailedHookMissedTooEarly,
                    FISHING_DATA.bait_loss_hook_miss,
                    MISS_END_MS,
                    now_ms,
                    actions,
                );
            }
            Phase::Biting { cast, .. } => actions.push(FishingAction::Hook {
                cast: Box::new(cast.clone()),
            }),
            Phase::Ending {
                press_ends: true, ..
            } => self.end(),
            _ => {}
        }
    }

    /// The bait of the cast comes back unless `loss_chance` takes it.
    fn back_out(&mut self, actions: &mut Vec<FishingAction>, loss_chance: f64) {
        if let Some(item) = self.hooked_bait.take() {
            actions.push(FishingAction::BaitBack { item, loss_chance });
        }
    }

    fn fail(
        &mut self,
        state: FishingState,
        loss_chance: f64,
        end_after_ms: u64,
        now_ms: u64,
        actions: &mut Vec<FishingAction>,
    ) {
        self.enter(state);
        self.back_out(actions, loss_chance);
        self.phase = Phase::Ending {
            at_ms: now_ms.saturating_add(end_after_ms),
            unequip: false,
            press_ends: false,
        };
    }

    /// The cast ends: the pole stays out.
    fn end(&mut self) {
        self.enter(FishingState::FishingEnded);
        self.enter(FishingState::FishingEquipped);
        self.phase = Phase::Equipped;
    }

    /// The cast of the key let go lands as `cast` (`None`: refused, the pole stays out), with
    /// bait `bait` on the hook.
    pub(super) fn cast(&mut self, cast: Option<Cast>, bait: Option<String>, now_ms: u64) {
        if !matches!(self.phase, Phase::Charging { .. }) {
            return;
        }
        let Some(cast) = cast else {
            self.end();
            return;
        };
        self.enter(FishingState::CastEnd);
        self.hooked_bait = bait;
        self.phase = Phase::Flying {
            at_ms: now_ms.saturating_add(cast.flight_ms),
            cast,
        };
    }

    /// The hook is set on `fight` at `now_ms` (`None`: nothing on the hook, the fish got away).
    pub(super) fn hook(&mut self, fight: Option<Fight>, now_ms: u64) -> Vec<FishingAction> {
        let mut actions = Vec::new();
        if !matches!(self.phase, Phase::Biting { .. }) {
            return actions;
        }
        match fight {
            Some(fight) => {
                self.enter(FishingState::HookHit);
                actions.push(FishingAction::QuestStep(FishingStep::Hook));
                self.phase = Phase::Hooked {
                    at_ms: now_ms.saturating_add(HOOK_HIT_MS),
                    fight: Box::new(fight),
                };
            }
            None => self.fail(
                FishingState::FailedFishSwamAway,
                FISHING_DATA.bait_loss_reeling_distance,
                MISS_END_MS,
                now_ms,
                &mut actions,
            ),
        }
        actions
    }

    /// The pole is gone from its slot: it is put away at once.
    pub(super) fn pole_gone(&mut self) -> Vec<FishingAction> {
        let mut actions = Vec::new();
        if self.pole_out() {
            self.back_out(&mut actions, 0.0);
            self.enter(FishingState::FishingEnded);
            self.enter(FishingState::FishingUnequipped);
            self.phase = Phase::Unequipped;
            actions.push(FishingAction::PoleInHand(false));
        }
        actions
    }

    /// Moves the machine on to `now_ms`.
    pub(super) fn tick(&mut self, now_ms: u64) -> Vec<FishingAction> {
        let mut actions = Vec::new();
        match std::mem::replace(&mut self.phase, Phase::Unequipped) {
            Phase::Equipping { at_ms } if now_ms >= at_ms => {
                self.enter(FishingState::FishingEquipped);
                self.phase = Phase::Equipped;
                actions.push(FishingAction::PoleInHand(true));
                actions.push(FishingAction::QuestStep(FishingStep::Equip));
            }
            Phase::Flying { at_ms, cast } if now_ms >= at_ms => {
                actions.push(FishingAction::Landed {
                    bobber: cast.bobber,
                    hotspot: cast.hotspot_crc,
                });
                if cast.water.is_some() {
                    self.enter(FishingState::CastHitWater);
                    self.enter(FishingState::FishingStarted);
                    actions.push(FishingAction::QuestStep(FishingStep::Cast));
                    self.phase = Phase::Waiting {
                        at_ms: now_ms.saturating_add(cast.nibble_ms),
                        cast,
                    };
                } else {
                    self.fail(
                        FishingState::FailedCastHitLand,
                        FISHING_DATA.bait_loss_cast_hit_land,
                        CAST_ON_LAND_END_MS,
                        now_ms,
                        &mut actions,
                    );
                }
            }
            Phase::Waiting { at_ms, cast } if now_ms >= at_ms => {
                self.enter(FishingState::FishNibbleWindowOpen);
                self.phase = Phase::Nibbling {
                    at_ms: now_ms.saturating_add(cast.bite_ms),
                    cast,
                };
            }
            Phase::Nibbling { at_ms, cast } if now_ms >= at_ms => {
                self.enter(FishingState::FishBiteWindowOpen);
                self.phase = Phase::Biting {
                    until_ms: now_ms.saturating_add((FISHING_DATA.bite_window_s * MS_PER_S) as u64),
                    cast,
                };
            }
            Phase::Biting { until_ms, .. } if now_ms > until_ms => self.fail(
                FishingState::FailedHookMissedTooLate,
                FISHING_DATA.bait_loss_hook_miss,
                MISS_END_MS,
                now_ms,
                &mut actions,
            ),
            Phase::Hooked { at_ms, fight } if now_ms >= at_ms => {
                self.enter(FishingState::ReelingRecover);
                self.phase = Phase::Reeling {
                    fight,
                    active: false,
                    last_ms: now_ms,
                };
            }
            Phase::Reeling {
                fight,
                active,
                last_ms,
            } => self.reel(fight, active, last_ms, now_ms, &mut actions),
            Phase::Ending { at_ms, unequip, .. } if now_ms >= at_ms => {
                if unequip {
                    self.enter(FishingState::FishingEnded);
                    self.enter(FishingState::FishingUnequipped);
                    self.phase = Phase::Unequipped;
                    actions.push(FishingAction::PoleInHand(false));
                } else {
                    self.end();
                }
            }
            phase => self.phase = phase,
        }
        actions
    }

    /// One step of the fight from `last_ms` to `now_ms`: the line breaks at the top tension, the
    /// fish is caught when nothing is left to reel, and the line rests or reels as the key says.
    fn reel(
        &mut self,
        mut fight: Box<Fight>,
        active: bool,
        last_ms: u64,
        now_ms: u64,
        actions: &mut Vec<FishingAction>,
    ) {
        fight.step(
            active,
            now_ms.saturating_sub(last_ms) as f64 / MS_PER_S,
            now_ms,
        );
        if fight.tension >= MAX_TENSION {
            self.fail(
                FishingState::FailedLineBreak,
                FISHING_DATA.bait_loss_reeling_tension,
                MISS_END_MS,
                now_ms,
                actions,
            );
        } else if fight.left_m <= 0.0 {
            self.enter(FishingState::SucceededFishCaught);
            self.back_out(actions, FISHING_DATA.bait_loss_fish_caught);
            actions.push(FishingAction::Caught(fight));
            self.phase = Phase::Ending {
                at_ms: now_ms.saturating_add(CAUGHT_END_MS),
                unequip: false,
                press_ends: true,
            };
        } else {
            if active != self.held {
                if self.held {
                    self.enter(FishingState::ReelingActive);
                    actions.push(FishingAction::QuestStep(FishingStep::Reel));
                } else {
                    self.enter(FishingState::ReelingRecover);
                }
            }
            self.phase = Phase::Reeling {
                fight,
                active: self.held,
                last_ms: now_ms,
            };
        }
    }
}

/// The cast bar's fill after holding the key `hold_ms`, 0 to 1.
fn cast_fill(hold_ms: u64) -> f64 {
    let bar = CAST_BAR_PER_S * hold_ms as f64 / MS_PER_S;
    let bar = if bar > CAST_BAR_FULL {
        2.0 * CAST_BAR_FULL - bar
    } else {
        bar
    };
    bar.clamp(0.0, CAST_BAR_FULL) / CAST_BAR_FULL
}

/// The cast distance of a pole whose range is `range` with `bonus` m more at full fill, after
/// holding the key `hold_ms`.
fn cast_distance(range: Range, bonus: f64, hold_ms: u64) -> f64 {
    Range {
        low: range.low,
        high: range.high + bonus,
    }
    .at(cast_fill(hold_ms))
}

/// The bobber's flight time over `distance_m`.
fn flight_ms(distance_m: f32) -> u64 {
    (FLIGHT_MS_PER_M * f64::from(distance_m) - FLIGHT_OFFSET_MS).max(0.0) as u64
}

/// What a water probe ([`water_at`]) looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// A body at the probe's height: the water above it counts (`FUN_1430e8590` with its third
    /// argument 1, from `FUN_1430e3b00`).
    Body,
    /// The bobber on the surface: the water down to the terrain counts (`FUN_1430e8590` with
    /// its third argument 0, from the cast `FUN_1430f0f40` and the reel `FUN_1430e2880`).
    Bobber,
}

/// The water type at `x`, `y` for a probe at height `z` (the bobber: the surface), from
/// `ground`'s water flags, its surface and the terrain under it (`FUN_1430e8590`): the depth is
/// the surface over the terrain, and for a body no more than the surface over the body.
fn water_at(
    ground: &dyn Ground,
    [x, y, z]: [f32; 3],
    sea_level_m: f32,
    probe: Probe,
) -> Option<WaterType> {
    let flags = ground.water_flags(x, y)?;
    let surface = ground.water_surface(x, y, sea_level_m)?;
    let floor = ground.height_at(x, y)?;
    if z < floor || z > surface {
        return None;
    }
    let depth = surface - floor;
    WaterType::of(
        flags,
        match probe {
            Probe::Body => depth.min(surface - z),
            Probe::Bobber => depth,
        },
    )
}

/// The reel distance of a bobber at `bobber` cast from the rod's tip `tip`: the distance
/// between them, held at the first dry place on the way back (`CalculateActualReelInDistance`).
fn reel_distance(ground: &dyn Ground, tip: [f32; 2], bobber: [f32; 2], sea_level_m: f32) -> f32 {
    let (dx, dy) = (tip[0] - bobber[0], tip[1] - bobber[1]);
    let total = dx.hypot(dy);
    if total <= f32::EPSILON {
        return 0.0;
    }
    let (ux, uy) = (dx / total, dy / total);
    let total = if total > REEL_INVALID_ABOVE_M {
        REEL_CLAMP_M
    } else {
        total
    };
    (1..=REEL_MAX_STEPS)
        .map(|step| step as f32 * REEL_STEP_M)
        .take_while(|walked| *walked < total)
        .find(|walked| {
            ground
                .water_surface(
                    bobber[0] + ux * walked,
                    bobber[1] + uy * walked,
                    sea_level_m,
                )
                .is_none()
        })
        .unwrap_or(total)
}

/// The loot roll bonuses and the 3172 roll modifiers of `modifiers`, with the fishing luck
/// `luck` (on the tables' `MaxRoll` scale) added to the `FishRarity` bonus of the roll only.
///
/// Observed (texts of build 25810808): the Focus 350 threshold's luck (`Foc_Bonus_350_active`,
/// `ATB_Foc_Bonus_350_2_Effect` `ROLFishing` 1000) is a "chance at finding rare items while
/// fishing", and the data's own fishing luck perks (`FishLuckDay1`, `FishArmorLuck1`) are
/// `FishRarityRollModifier` values, "chance of catching better fish". Inferred (no retail catch
/// was captured with and without a luck effect; the client has no `ROLFishing` reader, the column
/// is server data): the luck is added to the rarity roll as it is, as a gather's luck is added to
/// its roll ([`nw_content::loot::LootTables::roll_with_luck`]). The other fishing tables name a bonus (`FishingLoot` `LootTableDiverted`: a luck
/// there would divert catches to its threshold 100001) or roll the chests of a `FishRarity`
/// entry, so the luck goes to the `FishRarity` roll alone. 3172 keeps the modifiers without the
/// luck (Observed: retail sent `FishRarity` 19500 for a T5 pole's 1.25 plus a bait's 0.7,
/// `gather_node_20260912`; Inferred: the player held no fishing luck).
fn roll_bonuses(
    modifiers: RollModifiers,
    luck: u32,
) -> ([RollBonus<'static>; 4], Vec<RollModifier>) {
    let scaled = |value: f64| (value * ROLL_SCALE).round().clamp(0.0, f64::from(u32::MAX)) as u32;
    let entries = [
        (FISH_SIZE, scaled(modifiers.size)),
        (FISH_RARITY, scaled(modifiers.rarity)),
        (SUMMER_FISH_RARITY, scaled(modifiers.summer_rarity)),
        (LOOT_TABLE_DIVERTED, 0),
    ];
    let lucky = |name: &str, value: u32| {
        if name == FISH_RARITY.0 {
            value.saturating_add(luck)
        } else {
            value
        }
    };
    (
        entries.map(|((name, _), value)| RollBonus {
            name,
            value: lucky(name, value),
        }),
        entries
            .iter()
            .map(|((_, kind), value)| RollModifier {
                kind: *kind,
                value: *value,
            })
            .collect(),
    )
}

/// What the hook brought in, before the fight.
struct HookedCatch {
    message: FishCatch,
    fight: Fight,
}

impl SimWorld {
    /// Reads the fishing keys of the new records of `records` (newest first) of the client of
    /// `connection` at `now_ms`.
    pub fn fishing_input(
        &mut self,
        connection: &ConnectionRef,
        records: &[InputRecord],
        now_ms: u64,
    ) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        let pole = self.worn_pole(entity).is_some();
        for record in records.iter().rev() {
            let actions = match self.world.get_mut::<Player>(entity) {
                Some(mut player) => player.fishing.keys(
                    record.u16_after_mask,
                    FishingKeys::of(record),
                    pole,
                    now_ms,
                ),
                None => return,
            };
            self.fishing_actions(entity, actions, now_ms);
        }
    }

    /// A fishing call of the client of `connection`: an acknowledgement, or a bait to apply (557
    /// answers a bait the player carries).
    pub fn fishing_call(&mut self, connection: &ConnectionRef, call: FishingClientMsg) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        let content = Arc::clone(&self.content);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let player = &mut *player;
        if call.header() != FacetHeader::of(FISHING_FACET, player.number) {
            tracing::debug!(
                player = player.number,
                ?call,
                "fishing call of another target"
            );
            return;
        }
        match call {
            FishingClientMsg::StateReceived { next_sequence, .. } => {
                player.fishing.acknowledge(next_sequence);
            }
            FishingClientMsg::ApplyBait { header, bait } => {
                let carried = content
                    .fishing
                    .bait(bait)
                    .map(|row| row.id.clone())
                    .filter(|id| {
                        player
                            .gear
                            .as_ref()
                            .is_some_and(|gear| gear.bag_count(id) > 0)
                    });
                if carried.is_none() {
                    tracing::debug!(player = player.number, bait, "bait not carried");
                }
                let answer = carried.is_some().then_some(ServerMessage::Fishing(
                    FishingServerMsg::BaitData { header, bait },
                ));
                player.fishing.apply_bait(carried);
                if let Some(answer) = answer {
                    send_now(&mut self.combat_messages, &player.connection, &[answer]);
                }
            }
        }
    }

    /// Moves every player's fishing on to `now_ms`.
    pub(super) fn tick_fishing(&mut self, now_ms: u64) {
        let entities: Vec<Entity> = self.by_connection.values().copied().collect();
        for entity in entities {
            let pole = self.worn_pole(entity).is_some();
            let actions = match self.world.get_mut::<Player>(entity) {
                Some(mut player) => {
                    let mut actions = if pole {
                        Vec::new()
                    } else {
                        player.fishing.pole_gone()
                    };
                    actions.extend(player.fishing.tick(now_ms));
                    actions
                }
                None => continue,
            };
            self.fishing_actions(entity, actions, now_ms);
        }
    }

    /// What the worn fishing perks of player `entity` add now in water `water` (`None`: not
    /// known yet, before the bobber lands), with what the effects of its attribute thresholds
    /// add ([`SimWorld::attribute_effects`]: Focus 25 a larger fish, Focus 50 a cast 3 % farther).
    fn fishing_perks(&self, entity: Entity, water: Option<WaterType>) -> FishingStats {
        let fishing = &self.content.fishing;
        let attributes = fishing.effect_stats(self.attribute_effects(entity));
        let Some(phase) = DayPhase::of(self.day_phase()) else {
            return attributes;
        };
        let Some(gear) = self
            .world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref())
        else {
            return attributes;
        };
        fishing
            .perk_stats(
                gear.worn_perks().into_iter().map(|(perk, _)| perk),
                phase,
                water,
            )
            .plus(attributes)
    }

    /// The pole worn by player `entity`.
    fn worn_pole(&self, entity: Entity) -> Option<&Pole> {
        let item = self
            .world
            .get::<Player>(entity)?
            .gear
            .as_ref()?
            .worn_item(FISHING_SLOT)?;
        self.content.fishing.pole(item)
    }

    /// Whether player `entity` wears a fishing pole.
    pub(super) fn wears_pole(&self, entity: Entity) -> bool {
        self.worn_pole(entity).is_some()
    }

    /// A place near `from` from which a cast of player `entity`'s worn pole (a hold of
    /// [`FISHING_PLACE_HOLD_MS`], its fishing rank and perks, as [`SimWorld::cast_line`] casts
    /// it) lands in water of loot tag `water` (any water for `None`), and the yaw of that cast:
    /// the nearest place on dry ground (rings [`FISHING_PLACE_STEP_M`] apart, out to
    /// [`FISHING_PLACE_SEARCH_M`]) whose cast lands in such water at its planned length and
    /// [`FISHING_PLACE_MARGIN_M`] shorter and longer, at the first of [`FISHING_PLACE_YAWS`]
    /// views. Retail `16_side_11_feedifrit` stood at the water's edge (6473.6, 9155.9, 165.6);
    /// two casts hit land before the player turned to the water.
    pub(super) fn fishing_place(
        &self,
        entity: Entity,
        from: Position,
        water: Option<&str>,
    ) -> Option<(Position, f32)> {
        let pole = self.worn_pole(entity)?;
        let (rank, _) = self.tradeskill_perks(entity, FISHING_TRADESKILL);
        let perks = self.fishing_perks(entity, None);
        let distance = perks.cast(cast_distance(
            pole.cast_distance,
            self.content.fishing.cast_bonus(rank),
            FISHING_PLACE_HOLD_MS,
        )) as f32;
        let ground = &*self.ground;
        let sea_level_m = self.settings.ocean_level_m;
        let wet = |x: f32, y: f32| {
            let Some(z) = ground.water_surface(x, y, sea_level_m) else {
                return false;
            };
            water_at(ground, [x, y, z], sea_level_m, Probe::Bobber)
                .is_some_and(|found| water.is_none_or(|tag| tag.eq_ignore_ascii_case(found.tag())))
        };
        let rings = (FISHING_PLACE_SEARCH_M / FISHING_PLACE_STEP_M) as u32;
        for ring in 0..=rings {
            let radius = ring as f32 * FISHING_PLACE_STEP_M;
            let points =
                ((std::f32::consts::TAU * radius / FISHING_PLACE_STEP_M).ceil() as u32).max(1);
            for point in 0..points {
                let angle = std::f32::consts::TAU * point as f32 / points as f32;
                let (x, y) = (from.x + radius * angle.cos(), from.y + radius * angle.sin());
                let Some(z) = ground.height_at(x, y) else {
                    continue;
                };
                if water_at(ground, [x, y, z], sea_level_m, Probe::Body).is_some() {
                    continue;
                }
                for turn in 0..FISHING_PLACE_YAWS {
                    let yaw =
                        std::f32::consts::TAU * f32::from(turn) / f32::from(FISHING_PLACE_YAWS);
                    let (forward, _) = yaw_axes(yaw);
                    let lands = [-FISHING_PLACE_MARGIN_M, 0.0, FISHING_PLACE_MARGIN_M]
                        .iter()
                        .all(|margin| {
                            let reach = ROD_TIP_M + distance + margin;
                            wet(x + forward[0] * reach, y + forward[1] * reach)
                        });
                    if lands {
                        return Some((Position { x, y, z }, yaw));
                    }
                }
            }
        }
        None
    }

    /// Carries out `actions` for player `entity` at `now_ms`.
    fn fishing_actions(&mut self, entity: Entity, actions: Vec<FishingAction>, now_ms: u64) {
        for action in actions {
            match action {
                FishingAction::PutWeaponAway => {
                    let time_ns = unix_ns(self.server_ms);
                    if let Some(mut player) = self.world.get_mut::<Player>(entity)
                        && let Some(gear) = player.gear.as_mut()
                    {
                        gear.put_away(time_ns);
                    }
                }
                FishingAction::PoleInHand(in_hand) => {
                    if let Some(mut player) = self.world.get_mut::<Player>(entity)
                        && let Some(gear) = player.gear.as_mut()
                    {
                        gear.hold_tool(in_hand.then_some(FISHING_SLOT));
                    }
                }
                FishingAction::Cast { hold_ms } => self.cast_line(entity, hold_ms, now_ms),
                FishingAction::Landed { bobber, hotspot } => {
                    self.send_fishing(entity, |header| FishingServerMsg::BobberPosition {
                        header,
                        position: bobber,
                        hotspot,
                    });
                }
                FishingAction::Hook { cast } => self.set_hook(entity, &cast, now_ms),
                FishingAction::Caught(fight) => self.caught(entity, &fight, now_ms),
                FishingAction::BaitBack { item, loss_chance } => {
                    self.bait_back(entity, &item, loss_chance);
                }
                FishingAction::QuestStep(step) => {
                    if let Some(number) =
                        self.world.get::<Player>(entity).map(|player| player.number)
                    {
                        self.quest_event(number, Event::Fishing(step), now_ms);
                    }
                }
            }
        }
    }

    /// Sends the fishing call `message` (made with player `entity`'s header) to its client.
    fn send_fishing(
        &mut self,
        entity: Entity,
        message: impl FnOnce(FacetHeader) -> FishingServerMsg,
    ) {
        if let Some(player) = self.world.get::<Player>(entity) {
            let call = message(FacetHeader::of(FISHING_FACET, player.number));
            send_now(
                &mut self.combat_messages,
                &player.connection,
                &[ServerMessage::Fishing(call)],
            );
        }
    }

    /// Player `entity` lets the key go after `hold_ms`: the cast flies from its place along its
    /// view, as far as the pole and its fishing rank cast with that fill. A cast from deep
    /// water is refused (`CastStartAction`: "can't cast from here"). The applied bait goes on
    /// the hook when it works in the water hit.
    fn cast_line(&mut self, entity: Entity, hold_ms: u64, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let sea_level_m = self.settings.ocean_level_m;
        let (rank, _) = self.tradeskill_perks(entity, FISHING_TRADESKILL);
        let place = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position());
        let yaw = self
            .world
            .get::<Player>(entity)
            .and_then(|player| player.view)
            .map_or(0.0, |view| view.yaw);
        let pole = self.worn_pole(entity).cloned();
        let perks = self.fishing_perks(entity, None);
        let ground = Arc::clone(&self.ground);
        let landing = place.zip(pole).and_then(|(place, pole)| {
            if water_at(
                &*ground,
                [place.x, place.y, place.z],
                sea_level_m,
                Probe::Body,
            )
            .is_some_and(WaterType::is_deep)
            {
                tracing::debug!(?place, "cast from deep water");
                return None;
            }
            let (forward, _) = yaw_axes(yaw);
            let distance = perks.cast(cast_distance(
                pole.cast_distance,
                content.fishing.cast_bonus(rank),
                hold_ms,
            )) as f32;
            let tip = [
                place.x + forward[0] * ROD_TIP_M,
                place.y + forward[1] * ROD_TIP_M,
            ];
            let (x, y) = (
                tip[0] + forward[0] * distance,
                tip[1] + forward[1] * distance,
            );
            let z = ground
                .water_surface(x, y, sea_level_m)
                .or_else(|| ground.height_at(x, y))
                .unwrap_or(place.z);
            let water = water_at(&*ground, [x, y, z], sea_level_m, Probe::Bobber);
            let hotspot = water.and_then(|_| content.fishing.hotspot_at(x, y, rank).cloned());
            Some((place, tip, [x, y, z], water, hotspot))
        });
        let Some((place, tip, bobber, water, hotspot)) = landing else {
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.fishing.cast(None, None, now_ms);
            }
            return;
        };
        let bait = self.bait_on_hook(entity, water);
        let waits = hotspot
            .as_ref()
            .map(|hotspot| hotspot.waits)
            .or_else(|| water.and_then(|water| content.fishing.waits(water)));
        let nibble_multiplier = bait
            .as_deref()
            .and_then(|item| content.fishing.bait_of_item(item))
            .map_or(1.0, |row| row.nibble_multiplier);
        let (nibble_ms, bite_ms) = waits.map_or((0, 0), |waits: WaitRanges| {
            let nibble_s = waits.nibble_s.at(self.dice.fraction()) * nibble_multiplier;
            let bite_s = waits.bite_s.at(self.dice.fraction());
            ((nibble_s * MS_PER_S) as u64, (bite_s * MS_PER_S) as u64)
        });
        let distance = Position {
            x: bobber[0],
            y: bobber[1],
            z: bobber[2],
        }
        .horizontal_distance(place);
        let cast = Cast {
            bobber,
            water,
            hotspot_crc: hotspot.as_ref().map_or(0, |hotspot| hotspot.crc),
            hotspot: hotspot.map(|hotspot| hotspot.id),
            reel_m: reel_distance(&*ground, tip, [bobber[0], bobber[1]], sea_level_m),
            nibble_ms,
            bite_ms,
            flight_ms: flight_ms(distance),
        };
        tracing::debug!(?cast, hold_ms, "cast");
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.fishing.cast(Some(cast), bait, now_ms);
        }
    }

    /// Puts one of player `entity`'s applied bait on the hook for water `water` at the world's
    /// day phase now ([`super::day_night`]): a bait that works there and that the player
    /// carries. Gives its item id.
    fn bait_on_hook(&mut self, entity: Entity, water: Option<WaterType>) -> Option<String> {
        let content = Arc::clone(&self.content);
        let phase = DayPhase::of(self.day_phase())?;
        let mut player = self.world.get_mut::<Player>(entity)?;
        let player = &mut *player;
        let item = player.fishing.bait()?.to_owned();
        let works = content
            .fishing
            .bait_of_item(&item)
            .zip(water)
            .is_some_and(|(bait, water)| bait.works(water, phase));
        (works
            && player
                .gear
                .as_mut()?
                .take(&item, ONE_BAIT, ItemReason::Fishing))
        .then_some(item)
    }

    /// The cast of player `entity` ends: its bait `item` comes back unless `loss_chance` takes it.
    fn bait_back(&mut self, entity: Entity, item: &str, loss_chance: f64) {
        if self.dice.chance(loss_chance) {
            return;
        }
        let content = Arc::clone(&self.content);
        if let Some(mut player) = self.world.get_mut::<Player>(entity)
            && let Some((gear, kit)) = player.gear.as_mut().zip(content.kits.item(item))
        {
            gear.add(kit, ONE_BAIT, ItemReason::Fishing);
        }
    }

    /// Player `entity` sets the hook in the bite of `cast` at `now_ms`: the catch is rolled
    /// (its 3172 goes out) and the fight starts, with the hook's game event; nothing on the hook
    /// lets the fish get away.
    fn set_hook(&mut self, entity: Entity, cast: &Cast, now_ms: u64) {
        let hooked = self.roll_catch(entity, cast, now_ms);
        let number = self.world.get::<Player>(entity).map(|player| player.number);
        let actions = match hooked {
            Some(HookedCatch { message, fight }) => {
                self.send_fishing(entity, |header| FishingServerMsg::CatchData {
                    header,
                    catch: message,
                });
                if let Some(number) = number {
                    self.fishing_event(number, FISHING_DATA.hook_event, now_ms);
                }
                self.world
                    .get_mut::<Player>(entity)
                    .map(|mut player| player.fishing.hook(Some(fight), now_ms))
            }
            None => {
                tracing::debug!(?cast, "nothing on the hook");
                self.world
                    .get_mut::<Player>(entity)
                    .map(|mut player| player.fishing.hook(None, now_ms))
            }
        };
        self.fishing_actions(entity, actions.unwrap_or_default(), now_ms);
    }

    /// Rolls what player `entity`'s hook brings in from the water of `cast`: a quest fish of the
    /// player's waiting catch tasks at its chance ([`crate::objectives::ObjectiveRun::fish_drops`]),
    /// else the bait's loot table when it names one, else the hotspot's, else
    /// [`FISHING_LOOT_TABLE`], with the roll bonuses of the pole, the bait and the hotspot,
    /// holding the water's tag, the hotspot's loot tag and the loot tags of the player's
    /// territories. The first catchable item rolled is the catch; its behavior, length and
    /// weight are picked evenly from its rows.
    fn roll_catch(&mut self, entity: Entity, cast: &Cast, now_ms: u64) -> Option<HookedCatch> {
        let content = Arc::clone(&self.content);
        let rules = &content.fishing;
        let water = cast.water?;
        let pole = self.worn_pole(entity)?.clone();
        let perks = self.fishing_perks(entity, Some(water));
        let (number, territories, bait) = {
            let player = self.world.get::<Player>(entity)?;
            (
                player.number,
                player.territories.clone(),
                player
                    .fishing
                    .hooked_bait()
                    .and_then(|item| rules.bait_of_item(item)),
            )
        };
        let hotspot = cast.hotspot.as_deref().and_then(|id| rules.hotspot(id));
        let modifiers = [
            Some(pole.modifiers),
            bait.map(|bait| bait.modifiers),
            hotspot.map(|hotspot| hotspot.modifiers),
            Some(perks.modifiers),
        ]
        .into_iter()
        .flatten()
        .fold(RollModifiers::default(), RollModifiers::plus);
        let table = bait
            .and_then(|bait| bait.loot_table.clone())
            .or_else(|| hotspot.map(|hotspot| hotspot.loot_table.clone()))
            .unwrap_or_else(|| FISHING_LOOT_TABLE.to_owned());
        let mut tags = self.territory_loot_tags(number);
        tags.push(water.tag().to_owned());
        tags.extend(hotspot.map(|hotspot| hotspot.loot_tag.clone()));
        let luck = self
            .loot_bonuses(number, &[], Some(FISHING_TRADESKILL))
            .luck;
        let (bonuses, wire_modifiers) = roll_bonuses(modifiers, luck);
        let zones = super::player_territories(&content, &territories);
        let quest_fish: Vec<(String, u32, Option<u32>)> = self
            .quests
            .get(&number)
            .into_iter()
            .flatten()
            .flat_map(|quest| quest.run.fish_drops(water.tag(), &zones))
            .filter(|(item, _, _)| rules.catchable(item).is_some())
            .collect();
        let misses = self
            .world
            .get::<Player>(entity)
            .map(|player| player.fishing.quest_misses.clone())
            .unwrap_or_default();
        let bitten = quest_fish
            .iter()
            .find(|(item, percent, guaranteed_after)| {
                let missed = misses
                    .get(&item.to_lowercase())
                    .copied()
                    .unwrap_or_default();
                guaranteed_after.is_some_and(|after| missed >= after)
                    || self.dice.below(PERCENT) < *percent
            })
            .map(|(item, _, _)| item.clone());
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            for (item, _, _) in &quest_fish {
                let key = item.to_lowercase();
                if bitten
                    .as_deref()
                    .is_some_and(|bit| bit.eq_ignore_ascii_case(item))
                {
                    player.fishing.quest_misses.remove(&key);
                } else {
                    *player.fishing.quest_misses.entry(key).or_default() += 1;
                }
            }
        }
        let (item, catchable) = match bitten {
            Some(item) => {
                let catchable = rules.catchable(&item)?;
                (item, catchable)
            }
            None => {
                let reached = self.reached_loot_limits(number);
                let context = nw_content::loot::LootContext {
                    tags: &tags,
                    ..self.loot_context(number, None, &reached)
                };
                let dice = &mut self.dice;
                let rolled =
                    content
                        .loot
                        .roll_with_bonuses(&table, context, &bonuses, &mut |below| {
                            dice.below(below)
                        });
                let items = self.limit_loot(number, rolled);
                items
                    .iter()
                    .find_map(|(item, _)| Some((item.clone(), rules.catchable(item)?)))?
            }
        };
        let behaviors: Vec<&Behavior> = catchable
            .behaviors
            .iter()
            .filter_map(|id| rules.behavior(id))
            .collect();
        let pick = usize::try_from(self.dice.below(u32::try_from(behaviors.len()).ok()?)).ok()?;
        let behavior = (*behaviors.get(pick)?).clone();
        let length = catchable.length.at(self.dice.fraction()) as f32;
        let weight = catchable.weight.at(self.dice.fraction()) as f32;
        let reel_m = f64::from(cast.reel_m);
        Some(HookedCatch {
            message: FishCatch {
                item: lowercase_crc32(&item),
                behavior: behavior.crc,
                behavior_bits: behavior.bits,
                length,
                weight,
                modifiers: wire_modifiers,
            },
            fight: Fight {
                item,
                fishing_xp: catchable.fishing_xp,
                reward_event: catchable.reward_event.clone(),
                behavior,
                swim_away_mps: catchable.swim_away_mps,
                tension_multiplier: catchable.tension_multiplier,
                reel_time_s: pole.reel_time_s,
                tension_gain: perks.tension_gain(pole.tension_gain),
                tension_recover: pole.tension_recover,
                reel_m,
                left_m: reel_m,
                tension: 0.0,
                hooked_ms: now_ms,
                length,
                weight,
                at_hotspot: hotspot.is_some(),
            },
        })
    }

    /// Player `entity` caught the fish of `fight` at `now_ms`: the item goes into the bag, its
    /// `FishingXp` times the remote config's `Fishing` multiplier into the `Fishing` tradeskill
    /// (Observed: retail raised it by exactly twice `FishingXp` at all 6 catches of the
    /// feed-the-fire quest, under multiplier 2), and the catch event and the catchable's reward
    /// event fire.
    fn caught(&mut self, entity: Entity, fight: &Fight, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let number = player.number;
        let mut rank_events = Vec::new();
        if let Some(mastery) = content.progression.tradeskill(FISHING_TRADESKILL) {
            // The held effects' share (`EXP_Fishing`: the summer medley foods) is Inferred, in
            // the form the gathers have (`Token_Gather_1`, `Playthrough_Part_02`).
            let bonus = player.status_effects.gain_scale(
                &content.status_effects,
                FISHING_TRADESKILL,
                super::status_effects::GainKind::Progression,
            );
            let gain = progression_gain(
                f64::from(fight.fishing_xp),
                ONCE,
                content.gameplay.xp.progression(FISHING_TRADESKILL) * bonus,
            );
            rank_events = gain_progression(&mut player, &content, mastery, gain);
        }
        tracing::info!(target: PLAY_TARGET, player = number, item = %fight.item, "fish caught");
        for rank_event in rank_events {
            self.fire_game_event(number, &rank_event, now_ms);
        }
        self.give_loot(
            number,
            vec![(fight.item.clone(), ONCE)],
            ItemReason::Fishing,
            now_ms,
        );
        self.quest_event(
            number,
            Event::FishCaught(FishCaught {
                item: &fight.item,
                length: fight.length,
                weight: fight.weight,
                hotspot: fight.at_hotspot,
            }),
            now_ms,
        );
        self.fishing_event(number, FISHING_DATA.catch_event, now_ms);
        if let Some(event) = &fight.reward_event {
            self.fishing_event(number, event, now_ms);
        }
    }

    /// Game event `event` of fishing happens for player `number` at `now_ms`: its quest task
    /// counts it, and it gives its reward (experience, coins, its item or the roll of its item's
    /// loot table). The hook's event also raises its categorical progression
    /// ([`Self::grant_event`]; Observed: `FishHooked` gave `Fishing` 20 = 10 under multiplier
    /// 2); the catch's progression is the catchable's `FishingXp` ([`Self::caught`]:
    /// `FishCaught`'s own `Fishing` 1 did not show on retail).
    fn fishing_event(&mut self, number: u64, event: &str, now_ms: u64) {
        let content = Arc::clone(&self.content);
        if event.eq_ignore_ascii_case(FISHING_DATA.hook_event) {
            self.grant_event(number, event, ONCE, now_ms);
        }
        let dice = &mut self.dice;
        if let Some(reward) = content
            .rewards
            .rolled(event, &mut |below| dice.below(below))
        {
            if let Some(mut player) = self
                .player_by_number(number)
                .and_then(|entity| self.world.get_mut::<Player>(entity))
            {
                grant(
                    &mut player,
                    (
                        &Reward {
                            item: None,
                            ..reward.clone()
                        },
                        CoinReason::Fishing,
                    ),
                    &content.gameplay,
                );
            }
            if let Some(item) = reward.item.clone() {
                self.give_loot(number, vec![item], ItemReason::Fishing, now_ms);
            }
        }
        self.quest_event(number, Event::GameEvent(event), now_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;
    /// A pole's fight values (T5: reel 8 s, gain 12.5/s, recovery 47/s) on a medium salmon
    /// (swim 0.15 m/s, tension x1.2) of the `SporadicEasy` behavior, 20 m out.
    fn fight(bits: u8) -> Fight {
        Fight {
            item: "FishingSalmonMediumT1".to_owned(),
            fishing_xp: 110,
            reward_event: None,
            behavior: Behavior {
                id: "SporadicEasy".to_owned(),
                crc: 0xd26d_ad61,
                bits,
            },
            swim_away_mps: 0.15,
            tension_multiplier: 1.2,
            reel_time_s: 8.0,
            tension_gain: 12.5,
            tension_recover: 47.0,
            reel_m: 20.0,
            left_m: 20.0,
            tension: 0.0,
            hooked_ms: NOW,
            length: 12.0,
            weight: 3.0,
            at_hotspot: false,
        }
    }

    fn cast(water: Option<WaterType>) -> Cast {
        Cast {
            bobber: [10.0, 20.0, 40.0],
            water,
            hotspot: None,
            hotspot_crc: 0,
            reel_m: 20.0,
            nibble_ms: 10_000,
            bite_ms: 1_200,
            flight_ms: 1_500,
        }
    }

    fn states(fishing: &PlayerFishing) -> Vec<FishingState> {
        fishing
            .steps
            .unacknowledged
            .iter()
            .map(|step| step.state)
            .collect()
    }

    /// A machine with its pole out at `NOW` and its list acknowledged.
    fn equipped() -> (PlayerFishing, u16) {
        let mut fishing = PlayerFishing::default();
        let keys = FishingKeys {
            toggle: true,
            ..FishingKeys::default()
        };
        assert_eq!(
            fishing.keys(1, keys, true, NOW),
            [FishingAction::PutWeaponAway]
        );
        assert_eq!(
            fishing.tick(NOW + EQUIP_MS),
            [
                FishingAction::PoleInHand(true),
                FishingAction::QuestStep(FishingStep::Equip)
            ]
        );
        assert_eq!(
            states(&fishing),
            [
                FishingState::StartedEquippingFishing,
                FishingState::FishingEquipped
            ]
        );
        fishing.acknowledge(fishing.steps.next);
        (fishing, 2)
    }

    #[test]
    fn applying_bait_and_closing_the_window_work_in_either_order() {
        // Observed in Fishing, 1782652288392..1782652290576 (fish_bait.toml):
        // toggleFishingBaitWindow (265) and ApplyBait (2309). Exercise both
        // arrival orders, including a late close after acknowledgement.
        use nw_messages::ClientControls;

        let idle = ClientControls::default();
        let press = idle.clone().with_recorded(&[265]);
        let mut record = InputRecord::of_controls(1, &press, &idle);
        let toggle = FishingKeys::of(&record);
        record.row_14 = Some(u8::try_from(FishingState::ApplyingBait.value()).expect("state"));
        let close = FishingKeys::of(&record);
        for apply_first in [true, false] {
            let (mut fishing, n) = equipped();
            fishing.keys(n, toggle, true, NOW);
            assert_eq!(states(&fishing), [FishingState::ApplyingBait]);
            fishing.acknowledge(fishing.next_sequence());
            let item = "BaitFreshFireflyT3";
            if apply_first {
                fishing.apply_bait(Some(item.to_owned()));
                fishing.keys(n + 1, close, true, NOW);
            } else {
                fishing.keys(n + 1, close, true, NOW);
                fishing.apply_bait(Some(item.to_owned()));
            }
            assert_eq!(fishing.bait(), Some(item));
            assert_eq!(states(&fishing), [FishingState::FishingEquipped]);
            fishing.acknowledge(fishing.next_sequence());
            fishing.keys(n + 2, close, true, NOW);
            assert!(
                states(&fishing).is_empty(),
                "late close after acknowledgement"
            );
            fishing.keys(n + 3, toggle, true, NOW);
            assert_eq!(states(&fishing), [FishingState::ApplyingBait]);
        }
    }

    #[test]
    fn repeated_cancel_waits_for_the_close_ack_and_keeps_the_bait() {
        // client Lua fishing.lua ToggleBaitWindow: each press flips the window, a close sends
        // RequestCloseBaitBox. waiting for the close ack is our own choice, not proven on retail
        let (mut fishing, n) = equipped();
        fishing.apply_bait(Some("BaitFreshFireflyT3".to_owned()));
        let toggle = FishingKeys {
            bait_window: true,
            ..FishingKeys::default()
        };
        for offset in 0..5 {
            fishing.keys(n + offset, toggle, true, NOW);
        }
        assert_eq!(
            states(&fishing),
            [FishingState::ApplyingBait, FishingState::FishingEquipped]
        );
        fishing.acknowledge(fishing.next_sequence().wrapping_sub(1));
        fishing.keys(n + 5, toggle, true, NOW);
        assert_eq!(states(&fishing), [FishingState::FishingEquipped]);
        assert_eq!(fishing.bait(), Some("BaitFreshFireflyT3"));
        fishing.acknowledge(fishing.next_sequence());
        fishing.keys(n + 6, toggle, true, NOW);
        assert_eq!(states(&fishing), [FishingState::ApplyingBait]);
    }

    #[test]
    fn the_pole_comes_out_only_when_worn_and_goes_away_with_the_key() {
        let mut fishing = PlayerFishing::default();
        let toggle = FishingKeys {
            toggle: true,
            ..FishingKeys::default()
        };
        assert!(fishing.keys(1, toggle, false, NOW).is_empty(), "no pole");
        assert!(!fishing.pole_out());
        let (mut fishing, counter) = equipped();
        assert!(fishing.pole_out());
        assert!(fishing.keys(counter, toggle, true, NOW).is_empty());
        assert!(
            states(&fishing).is_empty(),
            "the put-away waits for its time"
        );
        fishing.tick(NOW + EQUIP_MS + UNEQUIP_MS);
        assert_eq!(
            states(&fishing),
            [FishingState::FishingEnded, FishingState::FishingUnequipped]
        );
        assert!(!fishing.pole_out());
        assert!(
            fishing.keys(counter, toggle, true, NOW).is_empty() && !fishing.pole_out(),
            "a record read before does nothing"
        );
    }

    #[test]
    fn a_whole_catch_follows_the_retail_steps() {
        let (mut fishing, mut counter) = equipped();
        let mut key = |fishing: &mut PlayerFishing, keys: FishingKeys, at: u64| {
            counter += 1;
            fishing.keys(counter, keys, true, at)
        };
        let press = FishingKeys {
            press: true,
            ..FishingKeys::default()
        };
        let held = FishingKeys {
            held: true,
            ..FishingKeys::default()
        };
        let release = FishingKeys {
            release: true,
            ..FishingKeys::default()
        };
        assert!(key(&mut fishing, press, NOW).is_empty());
        assert_eq!(
            key(&mut fishing, release, NOW + 2_000),
            [FishingAction::Cast { hold_ms: 2_000 }]
        );
        fishing.cast(
            Some(cast(Some(WaterType::FreshShallow))),
            Some("BaitFreshFireflyT3".to_owned()),
            NOW + 2_000,
        );
        let landed = fishing.tick(NOW + 3_500);
        assert_eq!(
            landed,
            [
                FishingAction::Landed {
                    bobber: [10.0, 20.0, 40.0],
                    hotspot: 0
                },
                FishingAction::QuestStep(FishingStep::Cast)
            ]
        );
        fishing.tick(NOW + 13_500);
        fishing.tick(NOW + 14_700);
        assert!(matches!(
            key(&mut fishing, press, NOW + 15_000).as_slice(),
            [FishingAction::Hook { .. }]
        ));
        // A small fish's tension multiplier (0.8): 8 s of reeling stays below the top.
        let small = Fight {
            tension_multiplier: 0.8,
            ..fight(0)
        };
        assert_eq!(
            fishing.hook(Some(small), NOW + 15_000),
            [FishingAction::QuestStep(FishingStep::Hook)]
        );
        fishing.tick(NOW + 15_000 + HOOK_HIT_MS);
        key(&mut fishing, held, NOW + 15_700);
        let mut at = NOW + 15_700;
        at += 33;
        assert_eq!(
            fishing.tick(at),
            [FishingAction::QuestStep(FishingStep::Reel)],
            "the reel starts"
        );
        let mut caught = Vec::new();
        while caught.is_empty() && at < NOW + 60_000 {
            at += 33;
            caught = fishing.tick(at);
        }
        assert_eq!(
            states(&fishing),
            [
                FishingState::CastStart,
                FishingState::CastEnd,
                FishingState::CastHitWater,
                FishingState::FishingStarted,
                FishingState::FishNibbleWindowOpen,
                FishingState::FishBiteWindowOpen,
                FishingState::HookHit,
                FishingState::ReelingRecover,
                FishingState::ReelingActive,
                FishingState::SucceededFishCaught,
            ]
        );
        // A lazy fish comes in after 8 s of reeling (retail ifrit: 8032 ms).
        assert!((at - (NOW + 15_700)).abs_diff(8_000) <= 66, "{}", at - NOW);
        assert!(matches!(
            caught.as_slice(),
            [
                FishingAction::BaitBack { loss_chance, .. },
                FishingAction::Caught(_)
            ] if (*loss_chance - FISHING_DATA.bait_loss_fish_caught).abs() < f64::EPSILON
        ));
        fishing.tick(at + CAUGHT_END_MS);
        assert_eq!(
            states(&fishing)[10..],
            [FishingState::FishingEnded, FishingState::FishingEquipped]
        );
    }

    #[test]
    fn misses_and_casts_on_land_fail_and_give_the_bait_a_chance_back() {
        let (mut fishing, counter) = equipped();
        let press = FishingKeys {
            press: true,
            ..FishingKeys::default()
        };
        let release = FishingKeys {
            release: true,
            ..FishingKeys::default()
        };
        fishing.keys(counter + 1, press, true, NOW);
        fishing.keys(counter + 2, release, true, NOW + 500);
        fishing.cast(Some(cast(None)), Some("Bait".to_owned()), NOW + 500);
        let actions = fishing.tick(NOW + 2_000);
        assert!(matches!(
            actions.last(),
            Some(FishingAction::BaitBack { loss_chance, .. }) if loss_chance.abs() < f64::EPSILON
        ));
        assert_eq!(
            states(&fishing).last(),
            Some(&FishingState::FailedCastHitLand)
        );
        fishing.tick(NOW + 2_000 + CAST_ON_LAND_END_MS);
        assert_eq!(
            states(&fishing).last(),
            Some(&FishingState::FishingEquipped)
        );
        // A cast whose bite window closes misses too late.
        fishing.keys(counter + 3, press, true, NOW + 3_000);
        fishing.keys(counter + 4, release, true, NOW + 4_000);
        fishing.cast(Some(cast(Some(WaterType::SaltDeep))), None, NOW + 4_000);
        fishing.tick(NOW + 5_500);
        fishing.tick(NOW + 15_500);
        fishing.tick(NOW + 16_700);
        fishing.tick(NOW + 17_701);
        assert_eq!(
            states(&fishing).last(),
            Some(&FishingState::FailedHookMissedTooLate)
        );
    }

    #[test]
    fn reeling_strains_the_line_and_a_fighting_fish_breaks_it() {
        let mut steady = fight(0);
        steady.step(true, 1.0, NOW);
        assert!((steady.left_m - 17.5).abs() < 1e-9, "20 m over 8 s");
        assert!((steady.tension - 15.0).abs() < 1e-9, "12.5 x 1.2");
        steady.step(false, 1.0, NOW);
        assert!((steady.tension - 0.0).abs() < 1e-9);
        assert!((steady.left_m - 17.65).abs() < 1e-9);
        let mut fighting = fight(u8::MAX);
        fighting.step(true, 1.0, NOW);
        assert!((fighting.left_m - 18.125).abs() < 1e-9, "0.75 of the speed");
        assert!((fighting.tension - 37.5).abs() < 1e-9, "2.5 times the gain");
        assert!(!fight(0b10).behavior.fighting(0) && fight(0b10).behavior.fighting(1));
        let (mut fishing, counter) = equipped();
        fishing.phase = Phase::Reeling {
            fight: Box::new(fight(u8::MAX)),
            active: true,
            last_ms: NOW,
        };
        fishing.keys(
            counter + 1,
            FishingKeys {
                held: true,
                ..FishingKeys::default()
            },
            true,
            NOW,
        );
        fishing.tick(NOW + 3_000);
        assert_eq!(
            states(&fishing).last(),
            Some(&FishingState::FailedLineBreak)
        );
    }

    #[test]
    fn the_cast_bar_fills_in_two_seconds_and_falls_back() {
        let range = Range {
            low: 5.0,
            high: 20.0,
        };
        assert!((cast_distance(range, 0.0, 0) - 5.0).abs() < 1e-9);
        assert!((cast_distance(range, 0.6, 2_000) - 20.6).abs() < 1e-9);
        assert!((cast_distance(range, 0.0, 3_000) - 12.5).abs() < 1e-9);
        assert!((cast_distance(range, 0.0, 9_000) - 5.0).abs() < 1e-9);
        assert_eq!(flight_ms(30.0), 1_470);
        assert_eq!(flight_ms(1.0), 0);
    }

    #[test]
    fn acknowledged_steps_leave_the_list_and_a_change_sends_it() {
        let mut fishing = PlayerFishing::default();
        let first = fishing.take_own_member(true).expect("first card");
        assert_eq!(
            first.state,
            MemberState::Fishing(FishingComponentState::listing(FIRST_VERSION, Vec::new()))
        );
        assert!(fishing.take_own_member(false).is_none());
        fishing.enter(FishingState::StartedEquippingFishing);
        fishing.enter(FishingState::FishingEquipped);
        fishing.acknowledge(1);
        let member = fishing.take_own_member(false).expect("a change");
        assert_eq!(
            member.state,
            MemberState::Fishing(FishingComponentState::listing(
                FIRST_VERSION + 1,
                vec![StateTransition {
                    sequence: 1,
                    state: FishingState::FishingEquipped
                }]
            ))
        );
        assert_eq!(member.component, FISHING_COMPONENT);
    }

    /// The states that count when the next record claims them.
    fn counted(fishing: &PlayerFishing) -> Vec<FishingState> {
        (0..=u8::MAX)
            .filter_map(|claim| FishingState::of(claim.into()).map(|state| (claim, state)))
            .filter(|(claim, state)| fishing.clone().record_state(Some(*claim)) == *state)
            .map(|(_, state)| state)
            .collect()
    }

    /// a record's fishing state counts from the step the client may still be in to the newest one,
    /// also with two steps at once; any other claim reads as the newest state
    #[test]
    fn a_claimed_fishing_state_counts_only_while_the_client_may_be_in_it() {
        use FishingState::{
            CastStart, FishingEnded, FishingEquipped, FishingStarted, FishingUnequipped,
        };
        let mut fishing = PlayerFishing::default();
        assert_eq!(counted(&fishing), [FishingUnequipped]);
        fishing.enter(FishingStarted);
        fishing.acknowledge(1);
        assert_eq!(counted(&fishing), [FishingStarted]);
        fishing.end();
        assert_eq!(
            counted(&fishing),
            [FishingEquipped, FishingStarted, FishingEnded]
        );
        for claim in [None, Some(u8::MAX), u8::try_from(CastStart.value()).ok()] {
            assert_eq!(fishing.record_state(claim), FishingEquipped, "{claim:?}");
        }
        fishing.acknowledge(3);
        assert_eq!(counted(&fishing), [FishingEquipped, FishingEnded]);
        let ended = u8::try_from(FishingEnded.value()).ok();
        assert_eq!(fishing.record_state(ended), FishingEnded);
        assert_eq!(counted(&fishing), [FishingEquipped]);
        fishing.acknowledge(3);
        assert_eq!(counted(&fishing), [FishingEquipped]);
    }

    /// after a handoff the claim counts until the client has a step of the new sim
    #[test]
    fn a_claimed_fishing_state_goes_over_a_handoff() {
        use FishingState::{FishingEquipped, FishingUnequipped, StartedEquippingFishing};
        const NEXT: u16 = 4;
        let mut fishing = PlayerFishing::continuing(NEXT, FIRST_VERSION, None);
        assert!(counted(&fishing).contains(&FishingEquipped));
        assert_eq!(fishing.record_state(None), FishingUnequipped);
        fishing.enter(StartedEquippingFishing);
        fishing.acknowledge(NEXT + 1);
        assert_eq!(counted(&fishing), [StartedEquippingFishing]);
    }

    /// A shore along x: dry land west of [`SHORE_X`], a lake east of it.
    struct Shore {
        sea_level_m: f32,
    }

    /// Where the land of [`Shore`] meets the water.
    const SHORE_X: f32 = 10.0;
    /// The lake's water flags (a lake or river).
    const LAKE_FLAGS: u32 = 0x07;

    impl nw_sim_core::Ground for Shore {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(self.sea_level_m + SHORE_X - x)
        }

        fn water_flags(&self, x: f32, _: f32) -> Option<u32> {
            (x > SHORE_X).then_some(LAKE_FLAGS)
        }
    }

    /// Retail `16_side_11_feedifrit` (`GuranteedDropAttempts` 5, 35 %): the sixth catch was
    /// the quest fish. A quest fish at 1 % with two attempts bites at the third bite at the
    /// latest.
    #[test]
    fn a_quest_fish_bites_for_sure_after_its_guaranteed_attempts() {
        use nw_content::fishing::FishingRules;
        use nw_content::generated::{
            FishingBehaviorsData, FishingCatchablesData, FishingPolesData, MasterItemDefinitions,
            Tables,
        };
        use nw_content::table::Table;

        use super::super::gear;
        use crate::objectives::{TaskBook, TaskRow};
        use crate::player_content::{ObjectiveRow, QuestBook};
        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        const POLE: &str = "2hFishingPoleT5";
        const FISH: &str = "16_Side_11_TastyFish";
        const QUEST: &str = "16_Side_11_FeedIfrit";
        const NUMBER: u64 = 7;
        const ATTEMPTS: u32 = 2;
        fn table<T>(rows: Vec<T>) -> Table<T> {
            Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let pole_row: FishingPolesData = serde_json::from_value(serde_json::json!({
            "id": POLE, "cast_distance_range": "5-20", "fish_rarity_roll_modifier": 1.25,
            "fish_size_roll_modifier": 0, "summer_fish_rarity_roll_modifier": 0.0,
            "fish_reel_time_seconds": 8, "line_tension_gain_per_second": 12.5,
            "line_tension_recover_per_second": 47.0,
        }))
        .expect("pole row");
        let pole_item: MasterItemDefinitions = serde_json::from_value(serde_json::json!({
            "item_id": POLE, "item_class": "EquippableTool+FishingPole", "item_stats_ref": POLE,
        }))
        .expect("item row");
        let fish = FishingCatchablesData {
            id: FISH.to_owned(),
            fish_size: "Medium".to_owned(),
            fish_weight_range: "1-5".to_owned(),
            fish_length_range: "9-15".to_owned(),
            fishing_xp: 110,
            fish_distance_swam_away_per_second: 0.15,
            line_tension_gain_per_second_multiplier: 1.2,
            fish_behaviors: "Lazy".to_owned(),
            zoom_camera_on_success: false,
            fish_character_definition_path: String::new(),
            fish_scale: 0.7,
            reward_game_event_id: None,
        };
        let mut world = world_with_spawns(Vec::new());
        let content = Arc::make_mut(&mut world.content);
        content.kits = gear::tests::kits_with(&[(POLE, "EquippableTool+FishingPole")]);
        content.fishing = FishingRules::from_tables(&Tables {
            fishing_poles_data: vec![table(vec![pole_row])],
            master_item_definitions: vec![table(vec![pole_item])],
            fishing_catchables_data: vec![table(vec![fish])],
            fishing_behaviors_data: vec![table(vec![FishingBehaviorsData {
                id: "Lazy".to_owned(),
                fish_behavior_pattern: 0,
                fish_behavior_localization_key: String::new(),
            }])],
            ..Tables::default()
        });
        content.quests = QuestBook::build(
            [ObjectiveRow {
                id: QUEST.to_owned(),
                root: "root".to_owned(),
                ..ObjectiveRow::default()
            }],
            TaskBook::new(vec![
                TaskRow {
                    task_id: "root".to_owned(),
                    kind: "SimpleTaskContainer".to_owned(),
                    sub_tasks: vec!["catch".to_owned()],
                    ..TaskRow::default()
                },
                TaskRow {
                    task_id: "catch".to_owned(),
                    kind: "TaskFishingCatchFish".to_owned(),
                    item_name: Some(FISH.to_owned()),
                    item_drop_probability: Some(1),
                    guaranteed_drop_attempts: Some(i64::from(ATTEMPTS)),
                    target_qty: Some(1),
                    ..TaskRow::default()
                },
            ]),
        );
        let mut admit = admit_at(NUMBER, 0.0, true);
        admit.backstory = Some(gear::tests::BACKSTORY.to_owned());
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        let entity = world.by_connection[&connection(NUMBER)];
        let pole = world.content.kits.item(POLE).cloned().expect("pole");
        world
            .world
            .get_mut::<Player>(entity)
            .and_then(|mut player| {
                player
                    .gear
                    .as_mut()
                    .map(|gear| gear.renew(&pole, (1, FISHING_SLOT), 0, ItemReason::GmGive))
            })
            .expect("gear");
        world.accept_quest(NUMBER, QUEST, None, NOW).expect("quest");
        let water = cast(Some(WaterType::FreshShallow));
        let bit_at = (0..=ATTEMPTS).find(|_| {
            world
                .roll_catch(entity, &water, NOW)
                .is_some_and(|hooked| hooked.fight.item == FISH)
        });
        assert!(
            bit_at.is_some(),
            "the quest fish bit by bite {}",
            ATTEMPTS + 1
        );
        let misses = &world
            .world
            .get::<Player>(entity)
            .expect("player")
            .fishing
            .quest_misses;
        assert!(
            misses.is_empty(),
            "a bite starts the count over: {misses:?}"
        );
    }

    /// Live sim before 2026-11-22: the bobber's probe took the water above the surface (none),
    /// so every cast landed on land; the client's cast and reel probes take the full depth.
    #[test]
    fn the_bobber_finds_the_water_down_to_the_terrain_and_a_body_the_water_above_it() {
        let ground = Shore { sea_level_m: 0.0 };
        let deep_x = SHORE_X + 5.0;
        let surface = [deep_x, 0.0, 0.0];
        assert_eq!(
            water_at(&ground, surface, 0.0, Probe::Bobber),
            Some(WaterType::FreshDeep)
        );
        assert_eq!(water_at(&ground, surface, 0.0, Probe::Body), None);
        assert_eq!(
            water_at(&ground, [deep_x, 0.0, -1.0], 0.0, Probe::Body),
            Some(WaterType::FreshShallow),
            "1 m of water over the body"
        );
        assert_eq!(
            water_at(&ground, [SHORE_X - 1.0, 0.0, 1.0], 0.0, Probe::Bobber),
            None,
            "dry land"
        );
    }

    #[test]
    fn the_fishing_place_stands_on_dry_ground_and_casts_into_the_water() {
        use nw_content::fishing::FishingRules;
        use nw_content::generated::{FishingPolesData, MasterItemDefinitions, Tables};
        use nw_content::table::Table;

        use super::super::gear;
        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        const POLE: &str = "2hFishingPoleT5";
        const NUMBER: u64 = 7;
        /// The player stands well inland: the place is nearer the shore.
        const INLAND_X: f32 = -60.0;
        fn table<T>(rows: Vec<T>) -> Table<T> {
            Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let pole_row: FishingPolesData = serde_json::from_value(serde_json::json!({
            "id": POLE, "cast_distance_range": "5-20", "fish_rarity_roll_modifier": 1.25,
            "fish_size_roll_modifier": 0, "summer_fish_rarity_roll_modifier": 0.0,
            "fish_reel_time_seconds": 8, "line_tension_gain_per_second": 12.5,
            "line_tension_recover_per_second": 47.0,
        }))
        .expect("pole row");
        let pole_item: MasterItemDefinitions = serde_json::from_value(serde_json::json!({
            "item_id": POLE, "item_class": "EquippableTool+FishingPole", "item_stats_ref": POLE,
        }))
        .expect("item row");
        let mut world = world_with_spawns(Vec::new());
        let mut content = (*world.content).clone();
        content.kits = gear::tests::kits_with(&[(POLE, "EquippableTool+FishingPole")]);
        content.fishing = FishingRules::from_tables(&Tables {
            fishing_poles_data: vec![table(vec![pole_row])],
            master_item_definitions: vec![table(vec![pole_item])],
            ..Tables::default()
        });
        world.content = Arc::new(content);
        world.ground = Arc::new(Shore {
            sea_level_m: world.settings.ocean_level_m,
        });
        let mut admit = admit_at(NUMBER, 0.0, true);
        admit.backstory = Some(gear::tests::BACKSTORY.to_owned());
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        let entity = world.by_connection[&connection(NUMBER)];
        let from = Position {
            x: INLAND_X,
            y: 0.0,
            z: world.settings.ocean_level_m + SHORE_X - INLAND_X,
        };
        assert_eq!(
            world.fishing_place(entity, from, None),
            None,
            "no pole worn"
        );
        assert!(!world.wears_pole(entity));
        let pole = world.content.kits.item(POLE).cloned().expect("pole");
        world
            .world
            .get_mut::<Player>(entity)
            .and_then(|mut player| {
                player
                    .gear
                    .as_mut()
                    .map(|gear| gear.renew(&pole, (1, FISHING_SLOT), 0, ItemReason::GmGive))
            })
            .expect("gear");
        assert!(world.wears_pole(entity));
        let (place, yaw) = world
            .fishing_place(entity, from, None)
            .expect("a place on the shore");
        assert!(place.x <= SHORE_X, "dry ground: {place:?}");
        assert!(
            place.x > INLAND_X,
            "nearer the water than the player: {place:?}"
        );
        let (forward, _) = yaw_axes(yaw);
        assert!(forward[0] > 0.9, "it looks at the lake: yaw {yaw}");
        assert_eq!(
            world.fishing_place(entity, from, Some("Salt")),
            None,
            "the lake is fresh water"
        );
    }

    /// A musket in weapon option 1, then the fishing key (retail `Fishing`: the pole in the
    /// gather hand at `FishingEquipped`, 1782652225355, and back in its slot at
    /// `FishingUnequipped`, 1782652274088): the musket goes away, the pole is in slot 9 and in
    /// the hand while it is out with no weapon drawn, and the put-away takes the pole out of the
    /// hand.
    #[test]
    fn the_pole_is_in_the_gather_hand_while_it_is_out_and_the_musket_stays_away() {
        use nw_content::fishing::FishingRules;
        use nw_content::generated::{FishingPolesData, MasterItemDefinitions, Tables};
        use nw_content::table::Table;
        use nw_messages::paperdoll::slot;

        use super::super::gear;
        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        const POLE: &str = "2hFishingPoleT1";
        const MUSKET: &str = "2hMusketT1";
        const NUMBER: u64 = 7;
        const MUSKET_OPTION: u32 = 0;
        fn table<T>(rows: Vec<T>) -> Table<T> {
            Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let pole_row: FishingPolesData = serde_json::from_value(serde_json::json!({
            "id": POLE, "cast_distance_range": "5-20", "fish_rarity_roll_modifier": 1.0,
            "fish_size_roll_modifier": 0, "summer_fish_rarity_roll_modifier": 0.0,
            "fish_reel_time_seconds": 8, "line_tension_gain_per_second": 12.5,
            "line_tension_recover_per_second": 47.0,
        }))
        .expect("pole row");
        let pole_item: MasterItemDefinitions = serde_json::from_value(serde_json::json!({
            "item_id": POLE, "item_class": "EquippableTool+FishingPole", "item_stats_ref": POLE,
        }))
        .expect("item row");
        let mut world = world_with_spawns(Vec::new());
        let mut content = (*world.content).clone();
        content.kits = gear::tests::kits_with(&[
            (POLE, "EquippableTool+FishingPole"),
            (MUSKET, "EquippableTwoHand+Musket"),
        ]);
        content.fishing = FishingRules::from_tables(&Tables {
            fishing_poles_data: vec![table(vec![pole_row])],
            master_item_definitions: vec![table(vec![pole_item])],
            ..Tables::default()
        });
        world.content = Arc::new(content);
        let mut admit = admit_at(NUMBER, 0.0, true);
        admit.backstory = Some(gear::tests::BACKSTORY.to_owned());
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        let player_connection = connection(NUMBER);
        let entity = world.by_connection[&player_connection];
        let pole = world.content.kits.item(POLE).cloned().expect("pole");
        let musket = world.content.kits.item(MUSKET).cloned().expect("musket");
        {
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            let gear = player.gear.as_mut().expect("gear");
            gear.renew(
                &musket,
                (1, slot::MAIN_HAND_OPTION_1),
                0,
                ItemReason::GmGive,
            );
            gear.renew(&pole, (1, FISHING_SLOT), 0, ItemReason::GmGive);
            assert!(gear.draw(MUSKET_OPTION, NOW, 0));
        }
        let in_hand = |world: &SimWorld| {
            let player = world.world.get::<Player>(entity).expect("player");
            let gear = player.gear.as_ref().expect("gear");
            let shown = gear
                .visible_items()
                .iter()
                .find(|worn| worn.slot == slot::GATHERABLE_HAND)
                .and_then(|worn| worn.item)
                .map(|item| item.item_index);
            (shown, gear.hands().drawn, gear.drawn())
        };
        let pole_out = |world: &SimWorld| {
            let player = world.world.get::<Player>(entity).expect("player");
            player.fishing.pole_out()
        };
        let toggle = FishingKeys {
            toggle: true,
            ..FishingKeys::default()
        };
        let press = |world: &mut SimWorld, counter: u16, at_ms: u64| {
            let actions = world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .fishing
                .keys(counter, toggle, true, at_ms);
            world.fishing_actions(entity, actions, at_ms);
        };
        press(&mut world, 1, NOW);
        assert_eq!(in_hand(&world), (None, None, None), "the musket goes away");
        world.tick_fishing(NOW + EQUIP_MS);
        assert_eq!(
            in_hand(&world),
            (Some(pole.item_index), Some(slot::GATHERABLE_HAND), None),
            "the pole is in the gather hand"
        );
        assert!(pole_out(&world), "the attack key casts");
        press(&mut world, 2, NOW + EQUIP_MS);
        world.tick_fishing(NOW + EQUIP_MS + UNEQUIP_MS);
        assert_eq!(
            in_hand(&world),
            (None, None, None),
            "the pole is back in its slot; the musket stays away"
        );
        assert!(!pole_out(&world));
        assert!(world.wears_pole(entity));
    }

    #[test]
    fn the_worn_pole_s_day_perk_holds_by_the_world_s_day_phase() {
        use nw_content::fishing::FishingRules;
        use nw_content::generated::{AffixStatData, PerkData, Tables};
        use nw_content::table::Table;

        use super::super::gear;
        use crate::world::day_night::tests::{DAY_MS, NIGHT_MS};
        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        /// Retail `FishCastDistanceDay1` (build 25810808): +5 % cast distance by day.
        const PERK: &str = "FishCastDistanceDay1";
        const SHARE: f64 = 0.05;
        const POLE: &str = "2hFishingPoleT1";
        const NUMBER: u64 = 7;
        let perk: PerkData = serde_json::from_value(serde_json::json!({
            "perk_id": PERK, "affix": PERK, "perk_type": "Generated",
            "condition_event": "OnEquip", "channel": 0, "day_phases": "Day",
        }))
        .expect("perk row");
        let affix: AffixStatData = serde_json::from_value(
            serde_json::json!({"status_id": PERK, "max_cast_distance": SHARE}),
        )
        .expect("affix row");
        fn table<T>(rows: Vec<T>) -> Table<T> {
            Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let mut world = world_with_spawns(Vec::new());
        let mut content = (*world.content).clone();
        content.kits = gear::tests::kits_with(&[(POLE, "EquippableTool+FishingPole")]);
        content.fishing = FishingRules::from_tables(&Tables {
            perk_data: vec![table(vec![perk])],
            affix_stat_data: vec![table(vec![affix])],
            ..Tables::default()
        });
        world.content = Arc::new(content);
        let mut admit = admit_at(NUMBER, 0.0, true);
        admit.backstory = Some(gear::tests::BACKSTORY.to_owned());
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        let entity = world.by_connection[&connection(NUMBER)];
        let mut pole = world.content.kits.item(POLE).cloned().expect("pole");
        pole.perk_ids = vec![PERK.to_owned()];
        world
            .world
            .get_mut::<Player>(entity)
            .and_then(|mut player| {
                player
                    .gear
                    .as_mut()
                    .map(|gear| gear.renew(&pole, (1, FISHING_SLOT), 0, ItemReason::GmGive))
            })
            .expect("gear");
        world.ids.time_change_time = 0;
        world.server_ms = DAY_MS;
        let by_day = world.fishing_perks(entity, None);
        assert!((by_day.cast(20.0) - 21.0).abs() < 1e-9, "{by_day:?}");
        world.server_ms = NIGHT_MS;
        assert_eq!(world.fishing_perks(entity, None), FishingStats::default());
    }

    #[test]
    fn the_focus_50_threshold_makes_the_cast_farther_without_a_perk() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::character_points::FOCUS;
        use nw_content::fishing::FishingRules;
        use nw_content::generated::{AffixStatData, StatusEffectData, Tables};
        use nw_content::table::Table;

        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        /// Retail `Foc_Bonus_50_2` (build 25810808), its effect and the effect's affix.
        const ABILITY: &str = "Foc_Bonus_50_2";
        const EFFECT: &str = "ATB_Foc_Bonus_50_2_Effect";
        const AFFIX: &str = "ATB_Foc_Bonus_50_2_Affix";
        const SHARE: f64 = 0.03;
        /// A threshold every Focus value reaches, so the admitted player holds the ability.
        const ANY_FOCUS: u32 = 0;
        const NUMBER: u64 = 7;
        fn table<T>(rows: Vec<T>) -> Table<T> {
            Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let affix: AffixStatData = serde_json::from_value(
            serde_json::json!({"status_id": AFFIX, "max_cast_distance": SHARE}),
        )
        .expect("affix row");
        let effect: StatusEffectData = serde_json::from_value(
            serde_json::json!({"status_id": EFFECT, "on_hit_affixes": AFFIX}),
        )
        .expect("effect row");
        let mut world = world_with_spawns(Vec::new());
        let mut content = (*world.content).clone();
        content.fishing = FishingRules::from_tables(&Tables {
            affix_stat_data: vec![table(vec![affix])],
            status_effect_data: vec![table(vec![effect])],
            ..Tables::default()
        });
        content.attribute_bonuses =
            AttributeBonuses::build([(FOCUS, ANY_FOCUS, ABILITY.to_owned())], [])
                .with_equip_effects([(ABILITY.to_owned(), EFFECT.to_owned())]);
        world.content = Arc::new(content);
        world
            .admit(&admit_at(NUMBER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.by_connection[&connection(NUMBER)];
        assert_eq!(world.attribute_effects(entity), [EFFECT]);
        let stats = world.fishing_perks(entity, None);
        assert!((stats.cast(20.0) - 20.6).abs() < 1e-9, "{stats:?}");
    }

    /// A catch roll of a player without a fishing luck.
    const NO_LUCK: u32 = 0;

    #[test]
    fn the_roll_bonuses_scale_the_modifiers_as_retail_sent_them() {
        let (bonuses, modifiers) = roll_bonuses(
            RollModifiers {
                rarity: 1.25 + 0.7,
                size: 0.0,
                summer_rarity: 0.0,
            },
            NO_LUCK,
        );
        assert_eq!(bonuses[1].name, "FishRarity");
        assert_eq!(bonuses[1].value, 19_500, "retail gather_node");
        assert_eq!(
            modifiers
                .iter()
                .map(|modifier| modifier.kind)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
    }
    /// The fishing luck joins the `FishRarity` bonus of the roll and leaves the other bonuses and
    /// the 3172 modifiers as they are.
    #[test]
    fn the_fishing_luck_raises_only_the_rarity_roll() {
        /// `ATB_Foc_Bonus_350_2_Effect` `ROLFishing` (build 25810808).
        const LUCK: u32 = 1_000;
        let modifiers = RollModifiers {
            rarity: 1.25,
            size: 0.5,
            summer_rarity: 0.0,
        };
        let (plain, plain_wire) = roll_bonuses(modifiers, NO_LUCK);
        let (lucky, lucky_wire) = roll_bonuses(modifiers, LUCK);
        let value = |bonuses: &[RollBonus<'_>], name: &str| {
            bonuses
                .iter()
                .find(|bonus| bonus.name == name)
                .map(|bonus| bonus.value)
        };
        assert_eq!(value(&lucky, FISH_RARITY.0), Some(12_500 + LUCK));
        for name in [FISH_SIZE.0, SUMMER_FISH_RARITY.0, LOOT_TABLE_DIVERTED.0] {
            assert_eq!(value(&lucky, name), value(&plain, name), "{name}");
        }
        assert_eq!(
            lucky_wire, plain_wire,
            "3172 sends the modifiers without the luck"
        );
    }

    /// The `ROLFishing` luck of an attribute threshold effect is the luck of the player's catch
    /// roll (the path [`SimWorld::roll_catch`] reads).
    #[test]
    fn the_constitution_50_threshold_gives_fishing_luck() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::character_points::CONSTITUTION;
        use nw_content::generated::{StatusEffectData, Tables};
        use nw_content::status_effects::StatusEffectRules;
        use nw_content::table::Table;

        use crate::world::tests::{SERVER_TIME, admit_at, connection, world_with_spawns};
        /// Retail `Con_Bonus_50_2` (build 25810808) and its effect's `ROLFishing`.
        const ABILITY: &str = "Con_Bonus_50_2";
        const EFFECT: &str = "ATB_Con_Bonus_50_2_Effect";
        const LUCK: i64 = 150;
        /// A threshold every Constitution value reaches, so the admitted player holds it.
        const ANY_VALUE: u32 = 0;
        const NUMBER: u64 = 7;
        let effect: StatusEffectData =
            serde_json::from_value(serde_json::json!({"status_id": EFFECT, "rol_fishing": LUCK}))
                .expect("effect row");
        let mut world = world_with_spawns(Vec::new());
        let mut content = (*world.content).clone();
        content.status_effects = StatusEffectRules::from_tables(&Tables {
            status_effect_data: vec![Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![effect],
            }],
            ..Tables::default()
        });
        content.attribute_bonuses =
            AttributeBonuses::build([(CONSTITUTION, ANY_VALUE, ABILITY.to_owned())], [])
                .with_equip_effects([(ABILITY.to_owned(), EFFECT.to_owned())]);
        world.content = Arc::new(content);
        world
            .admit(&admit_at(NUMBER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        assert!(world.by_connection.contains_key(&connection(NUMBER)));
        let luck = world
            .loot_bonuses(NUMBER, &[], Some(FISHING_TRADESKILL))
            .luck;
        assert_eq!(i64::from(luck), LUCK);
    }
}
