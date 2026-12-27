// SPDX-License-Identifier: AGPL-3.0-or-later
//! what the named triggers of a placed slice do on the server. the tree of a mob sends one to a
//! thing by its tag (`TriggerRemoteEntity`): the fire naga to her vents, Yonas to his encounter.
//!
//! Observed (retail, 27 kinds of slice): each such signal goes to the clients as a 3135, and what
//! hangs on the trigger comes after it: `YonasLocationStart` brings the trap at once and the shield
//! 3.0 s later (8 of 8), `Interrupt` ends `ai_mammoth_force_plant` 0.5 s later.

use serde::{Deserialize, Serialize};

use crate::dungeon_gates::StopPlace;
use crate::player_abilities::{PulsePath, PulseShape, PulseTargets, PulseVolume};
use crate::town_props::ASSET_ID_LEN;

/// the signals of a slice, and what it does by itself
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SliceSignals {
    /// its named triggers, in slice order
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<SliceSignal>,
    /// what it does from its card on
    #[serde(default, skip_serializing_if = "SignalDeeds::is_empty")]
    pub loads: SignalDeeds,
    /// as a player starts to gather it
    #[serde(default, skip_serializing_if = "SignalDeeds::is_empty")]
    pub gathering: SignalDeeds,
    /// as a player has gathered it
    #[serde(default, skip_serializing_if = "SignalDeeds::is_empty")]
    pub gathered: SignalDeeds,
    /// as a hit breaks it, or as the creature dies
    #[serde(default, skip_serializing_if = "SignalDeeds::is_empty")]
    pub broken: SignalDeeds,
    /// the interact that one of its triggers opens, for a creature that a player gathers while it
    /// stands
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opens: Option<SignalInteract>,
    /// the volumes that do something as a body steps in or out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<SignalWatch>,
    /// the volumes that give status effects
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<SignalArea>,
}

impl SliceSignals {
    /// whether the slice has no named trigger and does nothing by itself
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// the triggers named `name`, in any case
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a SliceSignal> {
        self.named
            .iter()
            .filter(move |signal| signal.name.eq_ignore_ascii_case(name))
    }

    /// whether one of its triggers makes something come out or a timeline play
    pub fn makes_things(&self) -> bool {
        self.named
            .iter()
            .any(|signal| !(signal.deeds.spawns.is_empty() && signal.deeds.timelines.is_empty()))
    }

    /// every list of deeds it has
    pub fn all_deeds(&self) -> impl Iterator<Item = &SignalDeeds> {
        let named = self.named.iter().map(|signal| &signal.deeds);
        let watched = self.watches.iter().map(|watch| &watch.deeds);
        [&self.loads, &self.gathering, &self.gathered, &self.broken]
            .into_iter()
            .chain(named)
            .chain(watched)
    }
}

/// an interact of a slice that is off until a named trigger turns it on (`Interact`).
///
/// Observed: that of `isabella_lair_phase2` is for all players (`m_interactOnlyOnQuest` 0). one that
/// the death of its creature turns on (`abominable_liang_msq`) is a corpse for the gather code. retail (5 of 5 fights: 941, 975, 982, 995, 1029): a player pulls the
/// azoth out of her 13.0 to 13.8 s after she falls, for 5.10 s
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalInteract {
    /// its entity
    pub entity: u64,
    /// its component
    pub component: u64,
}

/// what the slice of an encounter brings for its stages
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StageSignals {
    /// what comes as the encounter comes, and as a body steps in one of its volumes
    #[serde(default, skip_serializing_if = "SliceSignals::is_empty")]
    pub own: SliceSignals,
    /// what the events of its stages do
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<StageEvent>,
}

impl StageSignals {
    /// whether it brings nothing
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// what the event of kind `event` does that a stage sends to `entity`
    pub fn event(&self, entity: u64, event: u32) -> Option<&SignalDeeds> {
        let mut events = self.events.iter();
        let sent = events.find(|sent| (sent.entity, sent.event) == (entity, event))?;
        Some(&sent.deeds)
    }

    /// every list of deeds it has
    pub fn all_deeds(&self) -> impl Iterator<Item = &SignalDeeds> {
        let events = self.events.iter().map(|sent| &sent.deeds);
        self.own.all_deeds().chain(events)
    }
}

/// an event that a stage sends to an entity of the slice (`EntityEventAction`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageEvent {
    /// the entity
    pub entity: u64,
    /// its kind (`m_type`)
    pub event: u32,
    /// what it does
    pub deeds: SignalDeeds,
}

/// a named trigger of a slice (`TriggerEntityComponent`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceSignal {
    /// its name
    pub name: String,
    /// its entity, as the 3135 names it
    pub child: u64,
    /// its component
    pub component: u64,
    /// what it does on the server
    #[serde(default, skip_serializing_if = "SignalDeeds::is_empty")]
    pub deeds: SignalDeeds,
}

/// what a signal does; the times are ms after it
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SignalDeeds {
    /// the delayed events that start to run
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<SignalTimer>,
    /// the timelines that play
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timelines: Vec<SignalTimeline>,
    /// the timelines that stop
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<SignalStop>,
    /// the slices that come out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawns: Vec<SignalSpawn>,
    /// the damage volumes that hit
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulses: Vec<PulseVolume>,
    /// the watches, areas and interacts that go on and off, and the damage volumes that go off
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<SignalTurn>,
    /// the things that go, as their spawner goes off
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<SignalTake>,
    /// when the slice goes
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_ms: Option<u64>,
}

impl SignalDeeds {
    /// whether it does nothing
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// how long its slice has to stand for these: until it goes, else until the last thing
    /// came out
    pub fn held_ms(&self) -> u64 {
        self.gone_ms.unwrap_or_else(|| self.brings_until_ms())
    }

    /// until when things come out
    pub fn brings_until_ms(&self) -> u64 {
        let ends_ms = self.spawns.iter().map(|spawn| spawn.at_ms + 1);
        ends_ms.max().unwrap_or_default()
    }
}

/// a delayed event that starts to run
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignalTimer {
    /// its component
    pub component: u64,
    /// when it starts
    #[serde(default)]
    pub at_ms: u64,
    /// how long it runs, seconds
    pub runs_s: f32,
}

/// a timeline that plays
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignalTimeline {
    /// its component
    pub component: u64,
    /// when it starts
    #[serde(default)]
    pub at_ms: u64,
    /// how long it is, seconds
    pub length_s: f32,
    /// it goes round until something stops it
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loops: bool,
}

/// a timeline that goes round and stops
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignalStop {
    /// its component
    pub component: u64,
    /// when
    #[serde(default)]
    pub at_ms: u64,
    /// where it stands then
    pub place: StopPlace,
}

/// things that go
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalTake {
    /// their slice
    pub slice: String,
    /// when
    #[serde(default)]
    pub at_ms: u64,
}

/// slices that come out
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalSpawn {
    /// when
    #[serde(default)]
    pub at_ms: u64,
    /// what comes out
    #[serde(flatten)]
    pub first: SignalChoice,
    /// what can come out in its place, each by its share
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<SignalChoice>,
    /// it stays as the slice goes that brings it, as the mine of the restless priest
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays: bool,
    /// how many come out, each at a place of its own
    pub count: u32,
    /// where they can come out
    pub places: Vec<SignalPlace>,
    /// the timeline that brings them again
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lap: Option<SignalLap>,
    /// the shortest and longest time until another comes for one that went, for an area spawner that
    /// keeps its number (`m_maintainPopulation`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again_ms: Option<[u64; 2]>,
    /// what its spawner makes of a creature that comes out; `None`: what the slice and the bringer
    /// make of it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<SpawnRow>,
}

/// the rows and the level that a spawner gives its creature (`AIVariantProviderComponent`).
///
/// Observed (retail): 526 of 526 cards of 6 such rows had them, as the hound (66) that comes as a
/// coyote (63) dies (839) and the ogres (46) of Thorpe (45) (893, 943, 950)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnRow {
    /// crc32 of the lower-case vitals id
    pub vitals_id: u32,
    /// crc32 of the lower-case vitals category id, 0 for none: kill tasks count by it
    pub category_id: u32,
    /// 0 for the level of the vitals row
    pub level: u32,
}

impl SignalSpawn {
    /// the slices that it can bring
    pub fn choices(&self) -> impl Iterator<Item = &SignalChoice> {
        std::iter::once(&self.first).chain(&self.others)
    }
}

/// a slice that can come out
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalChoice {
    /// the pak path
    pub slice: String,
    /// its asset
    #[serde(with = "hex::serde")]
    pub asset: [u8; ASSET_ID_LEN],
    /// its share among the choices
    #[serde(default, skip_serializing_if = "is_zero")]
    pub share: u32,
}

/// whether `share` is none
#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde gives a reference")]
const fn is_zero(share: &u32) -> bool {
    *share == 0
}

/// a place in a slice
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignalPlace {
    /// from the place of the slice, m
    pub at: [f32; 3],
    /// its turn, radians
    pub yaw_rad: f32,
}

/// a timeline that goes round, and how long one round is.
///
/// Observed (retail, `evil_knight_fire_champion_magmaball_spawner`, 1782922201141 and
/// 1792321105151): balls at 0.1, 8.1, 16.1, 24.1 and 33.8 s after `StartSpawning`; the clips stand
/// at 8, 16 and 24 s of 25.75 s
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalLap {
    /// the component of the timeline
    pub component: u64,
    /// ms
    pub every_ms: u64,
}

/// a watch, an area or an interact that goes on or off, or a damage volume of an earlier signal that goes off
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalTurn {
    /// its entity
    pub entity: u64,
    /// when
    #[serde(default)]
    pub at_ms: u64,
    /// on, else off
    pub on: bool,
}

/// a volume that does something as a body steps in or out (`DetectionVolumeEventComponent`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalWatch {
    /// its entity
    pub entity: u64,
    /// whose body
    pub hits: PulseTargets,
    /// it does it as the body steps out, else in
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_exit: bool,
    /// its shape
    pub shape: PulseShape,
    /// where it is
    #[serde(default)]
    pub path: PulsePath,
    /// what it does then
    pub deeds: SignalDeeds,
}

/// a volume that gives status effects (`PersistentAreaStatusEffect`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalArea {
    /// its entity
    pub entity: u64,
    /// the effects it gives
    pub effects: Vec<String>,
    /// the effects it takes from who steps in
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removes: Vec<String>,
    /// who leaves it loses the effects
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remove_on_exit: bool,
    /// from the step in to the first effects, ms
    #[serde(default)]
    pub initial_delay_ms: u64,
    /// from one time to the next, ms; 0: one time
    #[serde(default)]
    pub reapply_ms: u64,
    /// who takes them
    pub hits: PulseTargets,
    /// its shape
    pub shape: PulseShape,
    /// where it is
    #[serde(default)]
    pub path: PulsePath,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the walls of the frozen ghost come 0.05 to 0.4 s after their spawner, and the spawner of
    /// the burn ground has a measured end
    #[test]
    fn a_spawner_stands_until_it_goes_or_its_last_thing_came() {
        let spawn = |at_ms| SignalSpawn {
            at_ms,
            first: SignalChoice {
                slice: "a".to_owned(),
                asset: [1; ASSET_ID_LEN],
                share: 0,
            },
            others: Vec::new(),
            stays: false,
            count: 1,
            places: Vec::new(),
            lap: None,
            again_ms: None,
            row: None,
        };
        let walls = SignalDeeds {
            spawns: vec![spawn(50), spawn(400), spawn(200)],
            ..SignalDeeds::default()
        };
        assert_eq!(walls.held_ms(), 401);
        let burn = SignalDeeds {
            gone_ms: Some(8_200),
            spawns: vec![spawn(1_500)],
            ..SignalDeeds::default()
        };
        assert_eq!(burn.held_ms(), 8_200);
        assert_eq!(SignalDeeds::default().held_ms(), 0);
    }
}
