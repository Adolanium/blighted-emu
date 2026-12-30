// SPDX-License-Identifier: AGPL-3.0-or-later
//! The world's side of a player's script ([`super::script_facts`] has the player's own): what the
//! script asks of the wars, the game modes, the gathers and the performances around the player,
//! read before its input records run, and the run of one record with all it changes on the
//! player ([`run_record`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use bevy_ecs::entity::Entity;
use nw_bus::{CarriedLevelPass, CarriedScript, ConnectionRef};
use nw_formats::mannequin::AmmoLoad;
use nw_formats::mannequin_motion::Traversal;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::paperdoll::{SlotBits, slot};
use nw_messages::{AlcPosture, BUILDER_IDLE, InputRecord, Shields};
use nw_sim_core::among::AmongCharacters;
use nw_sim_core::character::{ScriptedStep, yaw_axes};
use nw_sim_core::movement::{Ground, Position};
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::buses::{Interaction, PlayerBuses, PlayerGameModes, Warfare};
use nw_sim_core::slayer_script::components::{
    ComponentTables, GatheringWork, InteractionPlace, PlayerHit, SpellPlace,
};
use nw_sim_core::slayer_script::homing::{HomingAim, HomingRun};
use nw_sim_core::slayer_script::layers::Layer;
use nw_sim_core::slayer_script::motion::{BodyStep, ClipStep, ScriptMotion};
use nw_sim_core::slayer_script::runner::{PlayerRunner, RunnerFacts, RunnerStep, RunnerTemplate};
use nw_sim_core::slayer_script::steps::{StepAction, StepEvent};
use nw_sim_core::slayer_script::{CollisionIgnores, HandMaps, HeldStatusEffect};
use nw_sim_core::tracking::Tracked;
use nw_sim_core::traversal::TraversalFacts;
use nw_sim_core::{CharacterInput, Posture};

use crate::player_content::PlayerContent;
use crate::player_scripts::PlayerScripts;
use nw_content::combat::CombatData;
use nw_content::player_slayer::PlayerSlayer;

use super::abilities::{AbilityRecord, MoveMarkers, OWN_EFFECT_POTENCY, abilities_on};
use super::accuracy::{AccuracyFacts, accuracy_after};
use super::attack::Vitals;
use super::camps::CampBuild;
use super::crafting::crafting_tag;
use super::gathering::{ScriptGather, script_gather};
use super::gear::{Gear, HandMove, ItemReason};
use super::ice_pylons::PYLON_INSTANCE_TYPE;
use super::music::ScriptPerformance;
use super::script_events::{ScriptBatch, ScriptHitsMade, event_layers};
use super::script_facts::{
    BodyClock, LastStep, Surroundings, UseFacts, control_byte, ground_normal, held_status_effects,
    mapped_abilities, output_velocity, road_under, script_abilities, script_body, script_gear,
    script_state,
};
use super::script_travel::Making;
use super::slayer::swims;
use super::spell_place::ToldSpellPlace;
use super::status_effects::OwnRecord;
use super::{MAX_INPUT_FRAME_S, Player, SimWorld, duel, unix_ns};

/// The script's marker bits the server reads (the names are the CRC-32 of the bits' hashes,
/// Observed): the ability's aim view (`AimDownSightsAbility`), the strafe (`ForceStrafeNav`), the
/// walk (`ForceWalk`) and the tool's impact (`GatherMomentOfImpact`).
const AIMS_BIT: u32 = 0x7;
const STRAFES_BIT: u32 = 0xa0;
const WALKS_BIT: u32 = 0xa1;
const GATHER_IMPACT_BIT: u32 = 0xa3;
/// The script's tag bits the server reads (the names are the CRC-32 of the bits' hashes,
/// Observed): the posture the body has and the one it is asked for, the moves back, the mount.
const STAND_BIT: u32 = 0xe;
const CROUCH_BIT: u32 = 0x10;
const CROUCH_DESIRED_BIT: u32 = 0x11;
const PRONE_BIT: u32 = 0x12;
const PRONE_DESIRED_BIT: u32 = 0x13;
const BACK_NAV_BITS: [u32; 3] = [0x17, 0x1c, 0x1d];
const MOUNT_BIT: u32 = 0x57;
const BLOCKING_BIT: u32 = 0x4c;
const REACTION_BIT: u32 = 0x21;
/// `Reaction_UB`: an additive reaction plays.
const UPPER_REACTION_BIT: u32 = 0x22;
const RELOAD_BIT: u32 = 0x70;
/// The tags among the first [`WIRE_TAGS`] that the tests of a hit's reaction, of a spread shot
/// and of the weapon accuracy name, with their bits.
const TESTED_TAGS: [(&str, u32); 8] = [
    ("AttackAction", 0),
    ("AimDownSights", 3),
    ("ChargedAim", 4),
    ("Aim", 5),
    ("HipAim", 6),
    ("HeavyAim", 7),
    ("SmokeAim", 8),
    ("PenetratingAim", 9),
];
/// The marker that keeps a block down.
const BLOCK_DISABLED_BIT: u32 = 0x35;
/// The markers that passives ask for: `BlockEarly` and `IsKnockedDown`.
const BLOCK_EARLY_BIT: u32 = 0x36;
const KNOCKED_DOWN_BIT: u32 = 0xb7;
/// The body fragments that dodge: each starts the count of the reactions again.
const DODGE_FRAGMENTS: [&str; 6] = [
    "Dodge_Roll",
    "Dodge_Roll_Fast",
    "Dodge_Roll_Slow",
    "Dodge_PostureTransition",
    "Dodge_Stunlock",
    "Swim_Dash",
];
/// How many tags, from the first on, the own state carries as its slayer script flags. Observed
/// (client C text): `FUN_142a2bc70` copies the field into the state's `+0x430`, and
/// `FUN_142a2cbc0` copies that word into the script's tags 0 to 12. Retail's flags of a loaded
/// musket shot (449 loads) are two of them: `0x400` is `GenericTagA` (Power Shot), `0x1000` is
/// `GenericTagC` (Powder Burn).
const WIRE_TAGS: u32 = 13;
/// The power level of the hit that a mob's pull is to the player's script. Inferred from the list
/// data and a retail capture: retail started the grab pull (newchar 2026-09-12, the tutorial
/// mob's first grab at 456719 ms) as `13=04 14=3163 15=8a37 16=00 17=3163`, sequence 3530 on
/// the wire, `r_R3_F`; the player's reaction table (`playerreactiontableharness.actionlist`) plays
/// `r_R3_F` for a hit of power level 3 from the front, and the server-started `Reaction` takes a
/// hit of power level 1 to 3 that no block met (`playeractions_reaction.actionlist`).
const PULL_POWER_LEVEL: i32 = 3;
/// The side of the pull's hit, degrees clockwise of the facing: straight ahead (the reaction
/// table's `damaged_front`, the `F` of `r_R3_F`).
const PULL_ANGLE_DEG: f32 = 0.0;
/// The fragments that jump the body, on foot and on each kind of mount.
const JUMP_FRAGMENTS: [&str; 12] = [
    "Jump",
    "Jump_Standing",
    "Jump_Diagonal",
    "Jump_Strafe",
    "JumpV2",
    "Sprint_Jump",
    "MountJump",
    "MountJump_Cat",
    "MountJump_Wolf",
    "MountJump_Bear",
    "MountJump_Turkey",
    "MountJump_Grunt",
];
/// The least speed on an axis that a climb's search goes along, m/s (`0x147fdfc80`).
const CLIMB_WAY_MIN_MPS: f32 = 1e-4;
/// Microseconds in a millisecond of the record clock.
const US_PER_MS: u64 = 1_000;

/// What the script asks of the world around a player.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct WorldFacts {
    /// The game modes it takes part in.
    pub(super) game_modes: PlayerGameModes,
    /// What it interacts with.
    pub(super) interaction: Interaction,
    /// The weight of its bag as a share of its encumbrance limit.
    pub(super) encumbrance: f32,
    /// It wears the tool of the object it gathers, or the object needs none.
    pub(super) gathering_item_valid: bool,
    /// The work of the object it gathers.
    pub(super) gathering: GatheringWork,
    /// The tag of the animation its gather plays.
    pub(super) gathering_tag: Option<u32>,
    /// Where it goes for its gather.
    pub(super) gather_place: Option<InteractionPlace>,
    /// It has a crafting station open.
    pub(super) at_station: bool,
    /// The tag of the animation of the crafting station it has open.
    pub(super) crafting_tag: Option<&'static str>,
    /// The performance it plays in.
    pub(super) performance: ScriptPerformance,
    /// It is in the tutorial.
    pub(super) in_tutorial: bool,
}

/// The tags of a player's script after a record, as far as the server reads them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ScriptTags {
    /// The first [`WIRE_TAGS`] tags, one bit each: the slayer script flags of the own state.
    pub(super) wire: u64,
    /// It moves back.
    pub(super) back: bool,
    /// Its body stands.
    pub(super) stand: bool,
    /// Its body crouches.
    pub(super) crouch: bool,
    /// Its body is asked to crouch.
    pub(super) crouch_desired: bool,
    /// Its body lies prone.
    pub(super) prone: bool,
    /// Its body is asked to lie prone.
    pub(super) prone_desired: bool,
    /// It rides.
    pub(super) mount: bool,
    /// It blocks.
    pub(super) blocking: bool,
    /// It plays a full-body reaction to a hit.
    pub(super) reacting: bool,
    /// It plays an additive reaction to a hit.
    pub(super) upper_reacting: bool,
    /// It reloads.
    pub(super) reloading: bool,
}

impl ScriptTags {
    /// The tags that `tag` says are set.
    fn read(mut tag: impl FnMut(u32) -> Result<bool, MachineError>) -> Result<Self, MachineError> {
        let mut wire = 0;
        for bit in 0..WIRE_TAGS {
            wire |= u64::from(tag(bit)?) << bit;
        }
        let mut back = false;
        for bit in BACK_NAV_BITS {
            back |= tag(bit)?;
        }
        Ok(Self {
            wire,
            back,
            stand: tag(STAND_BIT)?,
            crouch: tag(CROUCH_BIT)?,
            crouch_desired: tag(CROUCH_DESIRED_BIT)?,
            prone: tag(PRONE_BIT)?,
            prone_desired: tag(PRONE_DESIRED_BIT)?,
            mount: tag(MOUNT_BIT)?,
            blocking: tag(BLOCKING_BIT)?,
            reacting: tag(REACTION_BIT)?,
            upper_reacting: tag(UPPER_REACTION_BIT)?,
            reloading: tag(RELOAD_BIT)?,
        })
    }

    /// Whether the tag `name` (any case) of the tests of a hit's reaction, of a spread shot and
    /// of the weapon accuracy is set.
    pub(super) fn holds(self, name: &str) -> bool {
        let named = |tag: &str| tag.eq_ignore_ascii_case(name);
        [
            ("Stand", self.stand),
            ("Crouch", self.crouch),
            ("Prone", self.prone),
            ("Reaction", self.reacting),
            ("Reload", self.reloading),
        ]
        .into_iter()
        .any(|(tag, set)| set && named(tag))
            || TESTED_TAGS
                .iter()
                .any(|(tag, bit)| named(tag) && self.wire >> bit & 1 != 0)
    }

    /// How the body holds itself, for the players who see it.
    pub(super) const fn posture(self) -> AlcPosture {
        if self.mount {
            AlcPosture::Riding
        } else if self.prone {
            AlcPosture::Prone
        } else if self.crouch {
            AlcPosture::Crouch
        } else {
            AlcPosture::Stand
        }
    }

    /// The posture the script asks the body for.
    pub(super) const fn desired_posture(self) -> Posture {
        if self.prone_desired {
            Posture::Prone
        } else if self.crouch_desired {
            Posture::Crouch
        } else {
            Posture::Stand
        }
    }
}

/// The least time between two runners of one player, ms: making one takes the time of several
/// ticks (measured: 80 to 105 ms), so a script that stops at once must not make one each record.
const RUNNER_GAP_MS: u64 = 1_000;

/// The way through the level of a body whose script ignores the terrain, as in a climb. It is
/// open for the records of the climb only: a body the server puts elsewhere (a teleport, a refused
/// move) meets the level again at once, also when the script still plays the climb.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum LevelPass {
    /// The script does not ignore the terrain.
    #[default]
    Shut,
    /// The climb left the body here.
    Open(Position),
    /// The server put the body elsewhere in this climb.
    Lost,
}

impl LevelPass {
    /// Whether a body at `from` goes through the level in the record that starts now; `ignores` is
    /// whether the script ignores the terrain in it.
    fn opens(&mut self, ignores: bool, from: Position) -> bool {
        *self = match *self {
            _ if !ignores => Self::Shut,
            Self::Shut => Self::Open(from),
            Self::Open(at) if at == from => Self::Open(at),
            Self::Open(_) | Self::Lost => Self::Lost,
        };
        matches!(self, Self::Open(_))
    }

    /// It for the next sim, with the body at `at`.
    fn carried(self, at: Position) -> CarriedLevelPass {
        match self {
            Self::Shut => CarriedLevelPass::Shut,
            Self::Open(left) if left == at => CarriedLevelPass::Open,
            Self::Open(_) | Self::Lost => CarriedLevelPass::Lost,
        }
    }

    /// The way that the sim before gave with the body at `at`.
    const fn from_carried(carried: CarriedLevelPass, at: Position) -> Self {
        match carried {
            CarriedLevelPass::Shut => Self::Shut,
            CarriedLevelPass::Open => Self::Open(at),
            CarriedLevelPass::Lost => Self::Lost,
        }
    }
}

/// A player's script and what the server keeps for it from record to record.
#[derive(Default)]
pub(super) struct PlayerScript {
    /// The runner, made at the first input record.
    runner: Option<PlayerRunner>,
    /// The first runner, while another thread makes it ([`super::script_travel`]).
    making: Option<Making>,
    /// When the sim last made its runner, server ms.
    made_ms: Option<u64>,
    /// The body's last step.
    pub(super) last: LastStep,
    /// The hit it took since the last record.
    pub(super) hit: Option<PlayerHit>,
    /// The round trip of its network.
    pub(super) round_trip: RoundTrip,
    /// The immunities that are on, by the step that gave each: whether a hit shows the text.
    immune: BTreeMap<Option<u32>, bool>,
    /// Its grit is on.
    pub(super) grit: bool,
    /// Its block began a moment ago (the marker `BlockEarly`).
    pub(super) blocks_early: bool,
    /// It lies on the ground after a hit (the marker `IsKnockedDown`).
    pub(super) knocked_down: bool,
    /// An item of its guards it: its block is up.
    pub(super) guards: bool,
    /// What it plays keeps its block down.
    pub(super) block_disabled: bool,
    /// It takes no reaction to hits.
    pub(super) no_reaction: bool,
    /// The melee hits it made lately.
    pub(super) hits_made: ScriptHitsMade,
    /// The quick slot its last quick slot key named (a paperdoll slot).
    pub(super) quick_slot: Option<u32>,
    /// The homing that runs.
    homing: Option<HomingRun>,
    /// The log has the line of its attack with a target on no body.
    pub(super) off_body_told: bool,
    /// The way through the level in a climb.
    level_pass: LevelPass,
    /// The place of its spell, as its client is told it.
    pub(super) spell_place: ToldSpellPlace,
    /// The name CRCs of what the things it placed told it since the last record.
    pub(super) messages: Vec<u32>,
    /// The slot key of the slice its script spawned last ([`super::script_slices`]).
    pub(super) slice: Option<u64>,
    /// How many hits the client was told of ([`HitReactionState::count`]).
    pub(super) hits_told: u8,
    /// The script conditions that the player's passives name
    /// ([`nw_content::passive_abilities::PassiveAbilities::script_conditions_of`]).
    asked_conditions: BTreeSet<u32>,
    /// Those of them that hold since the last record.
    pub(super) conditions: BTreeSet<u32>,
    /// The errors its code stopped with, each written to the log in full once.
    faults: BTreeSet<String>,
    /// The gather its input asked for now and the server refused
    /// (`SimWorld::refuse_gather`): the records of that input read it, as the
    /// client's script does until the refusal comes; the input's end drops it.
    pub(super) asked_gather: Option<ScriptGather>,
}

/// How far under the gateway's least measure the client's round trip may lie. The client's number
/// holds the whole network trip, the gateway's also the time the client takes to answer a ping.
/// Observed (207,321 pings of 60 retail ledgers): 18 ms at most for 99 of 100.
const UNDER_MEASURED: Duration = Duration::from_millis(20);
/// How far over the gateway's most the client's round trip may lie. The client counts from its
/// input to the state that answers it (`FUN_144866290`), so it also holds the waits for the tick
/// and for the state. Observed (60 retail ledgers): 9,994 of 10,000 numbers lie within this of
/// the least one near them.
const OVER_MEASURED: Duration = Duration::from_millis(100);
/// The most a client may say before the first measure. Observed (60 retail ledgers): 99 of 100
/// numbers are at most this.
const USUAL_ROUND_TRIP: Duration = Duration::from_millis(121);
/// How many measures count, one each second: the client's number follows a change slowly, by a
/// 16th of the difference with each state (`FUN_144866290`).
const MEASURES: usize = 5;

/// The round trip that slows the player's swings: the one its client says, held near what its
/// gateway measured. A false one is a cheat: 2 s hold the grit of a swing on for 2 s more, and 0
/// make a swing shorter.
#[derive(Debug, Default)]
pub(super) struct RoundTrip {
    /// As its last input says it.
    pub(super) said: Duration,
    /// What the gateway measured last, the newest at the end, [`MEASURES`] at most.
    measured: VecDeque<Duration>,
}

impl RoundTrip {
    fn measure(&mut self, round_trip: Duration) {
        if self.measured.len() == MEASURES {
            self.measured.pop_front();
        }
        self.measured.push_back(round_trip);
    }

    /// The client's own number, or the edge of the range that is nearest to it. The range goes
    /// from [`UNDER_MEASURED`] under the least measure to [`OVER_MEASURED`] over the most.
    pub(super) fn held(&self) -> Duration {
        let (least, most) = (self.measured.iter().min(), self.measured.iter().max());
        let (Some(least), Some(most)) = (least, most) else {
            return self.said.min(USUAL_ROUND_TRIP);
        };
        self.said.clamp(
            least.saturating_sub(UNDER_MEASURED),
            most.saturating_add(OVER_MEASURED),
        )
    }
}

impl PlayerScript {
    /// A mob pulls the player: a hit of power level [`PULL_POWER_LEVEL`] from the front.
    pub(super) fn pulled(&mut self) {
        self.hit = Some(PlayerHit {
            power_level: PULL_POWER_LEVEL,
            angle_deg: PULL_ANGLE_DEG,
            ..PlayerHit::default()
        });
    }

    /// Its code stopped with an error: the runner is dropped with all it held on,
    /// and a new one starts from the rest.
    fn stopped(&mut self) {
        self.runner = None;
        self.immune.clear();
        self.grit = false;
        self.blocks_early = false;
        self.knocked_down = false;
        self.guards = false;
        self.block_disabled = false;
        self.no_reaction = false;
        self.homing = None;
        self.level_pass = LevelPass::Shut;
        self.spell_place.reset();
        self.conditions.clear();
    }

    /// The script of player `number`, whose body is at `at`, for the next sim; `None` when it has
    /// no runner, or one that cannot travel: the next sim then starts a new one.
    pub(super) fn carried(
        &self,
        scripts: &PlayerScripts,
        number: u64,
        at: Position,
    ) -> Option<CarriedScript> {
        let runner = self.runner.as_ref()?;
        let packed = scripts
            .template()
            .map_err(ToString::to_string)
            .and_then(|template| template.pack(runner).map_err(|error| error.to_string()));
        let runner = match packed {
            Ok(runner) => runner,
            Err(error) => {
                tracing::error!(player = number, error, "player script not carried");
                return None;
            }
        };
        Some(CarriedScript {
            runner,
            last_mps: [self.last.output_mps, self.last.went_mps, self.last.own_mps],
            immune: self
                .immune
                .iter()
                .map(|(step, text)| (*step, *text))
                .collect(),
            grit: self.grit,
            no_reaction: self.no_reaction,
            guards: self.guards,
            quick_slot: self.quick_slot,
            hits_told: self.hits_told,
            level_pass: self.level_pass.carried(at),
        })
    }

    /// The script of player `number`, whose body goes on at `at`, goes on as `carried` left it at
    /// the sim before. No spell place travels: the script hears that it has none.
    pub(super) fn go_on_from(
        &mut self,
        carried: &CarriedScript,
        scripts: &PlayerScripts,
        number: u64,
        at: Position,
    ) {
        let unpacked = scripts
            .template()
            .map_err(ToString::to_string)
            .and_then(|template| {
                template
                    .unpack(number, &carried.runner)
                    .map_err(|error| error.to_string())
            });
        match unpacked {
            Ok(runner) => self.runner = Some(runner),
            Err(error) => {
                tracing::error!(player = number, error, "carried player script not read");
                return;
            }
        }
        self.spell_place.found(SpellPlace::None);
        let [output_mps, went_mps, own_mps] = carried.last_mps;
        self.last = LastStep {
            output_mps,
            went_mps,
            own_mps,
            facing: None,
        };
        self.immune = carried.immune.iter().copied().collect();
        self.grit = carried.grit;
        self.no_reaction = carried.no_reaction;
        self.guards = carried.guards;
        self.quick_slot = carried.quick_slot;
        self.hits_told = carried.hits_told;
        self.level_pass = LevelPass::from_carried(carried.level_pass, at);
    }

    /// Another thread makes the first runner.
    pub(super) fn wait_for(&mut self, making: Making) {
        self.making = Some(making);
    }

    /// Whether the player has a runner.
    pub(super) const fn has_runner(&self) -> bool {
        self.runner.is_some()
    }

    /// Asks the script which conditions of the player's passives hold while it holds the status
    /// effects `held` ([`Self::conditions`]).
    ///
    /// # Errors
    ///
    /// Returns the [`MachineError`] that stopped the client's code: none holds then.
    pub(super) fn ask_conditions(
        &mut self,
        held: Vec<HeldStatusEffect>,
    ) -> Result<(), MachineError> {
        self.conditions.clear();
        if let Some(runner) = self
            .runner
            .as_mut()
            .filter(|_| !self.asked_conditions.is_empty())
        {
            self.conditions = runner.conditions(&self.asked_conditions, held)?;
        }
        Ok(())
    }

    /// Whether a homing moves the player.
    pub(super) const fn homes(&self) -> bool {
        self.homing.is_some()
    }

    /// Whether the player has a runner at `now_ms` or may get one ([`RUNNER_GAP_MS`]).
    fn may_run(&self, now_ms: u64) -> bool {
        self.runner.is_some()
            || self
                .made_ms
                .is_none_or(|made| now_ms.saturating_sub(made) >= RUNNER_GAP_MS)
    }

    /// Each script error of the player so far.
    #[cfg(all(test, feature = "local-data"))]
    pub(super) fn faults(&self) -> impl Iterator<Item = &str> {
        self.faults.iter().map(String::as_str)
    }

    /// The way its homing turns the body, rad; `None` with no homing that has a target.
    pub(super) fn homing_yaw(&self) -> Option<f32> {
        self.homing.as_ref()?.yaw()
    }

    /// The immunities that are on as the shields of the player.
    fn shields(&self) -> Shields {
        self.immune
            .values()
            .fold(Shields::NONE, |sum, shown| sum.and(Shields::one(*shown)))
    }

    /// Takes the immunities, the grit, the guard and the reaction switch out of `events` and gives
    /// back the others, in order.
    fn note_states(&mut self, events: Vec<StepEvent>) -> Vec<StepEvent> {
        let mut others = Vec::new();
        for event in events {
            match event.action {
                StepAction::Immune(true, text) => {
                    self.immune.insert(event.step, text.is_some());
                }
                StepAction::Immune(false, _) => {
                    self.immune.remove(&event.step);
                }
                StepAction::Grit(on, _) => self.grit = on,
                StepAction::NoReaction(on) => self.no_reaction = on,
                StepAction::Guard(alias) => self.guards = alias.is_some(),
                _ => others.push(event),
            }
        }
        others
    }
}

/// What the server reads for one input record next to the player itself.
#[derive(Clone, Copy)]
pub(super) struct RecordFacts<'a> {
    /// The record.
    pub(super) record: &'a InputRecord,
    /// Its own state number ([`super::members::own_state_counter`]).
    pub(super) counter: u16,
    /// Its frame time, s.
    pub(super) frame_s: f32,
    /// Its time on the client's clock, ms: as sim time and as server time (ms since 2000-01-01).
    pub(super) clock_ms: (u64, u64),
    /// The sim time, ms, and the server time, ms since 2000-01-01.
    pub(super) at_ms: (u64, u64),
    /// The player's vitals.
    pub(super) vitals: &'a Vitals,
    /// The world around it.
    pub(super) world: &'a WorldFacts,
    /// The height of the sea, m.
    pub(super) sea_level_m: f32,
}

/// The input records a client makes in a second, and with its input throttled.
const RECORDS_PER_S: u64 = 30;
const THROTTLED_RECORDS_PER_S: u64 = 20;

impl RecordFacts<'_> {
    /// The record as an effect of the script counts from it.
    const fn own_record(&self) -> OwnRecord {
        OwnRecord {
            counter: self.counter,
            per_second: if self.frame_s < MAX_INPUT_FRAME_S {
                RECORDS_PER_S
            } else {
                THROTTLED_RECORDS_PER_S
            },
        }
    }
}

/// What the run of one record left for the body and the world.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RecordRun {
    /// What each layer plays.
    pub(super) layers: Vec<Layer>,
    /// Its tags.
    pub(super) tags: ScriptTags,
    /// How the script moves and turns the body.
    pub(super) motion: ScriptMotion,
    /// What the clip it plays does with the body.
    pub(super) clip_step: ClipStep,
    /// How long the record is for the body, s.
    pub(super) body_s: f32,
    /// What it asks of the world: its hits, shots, casts and uses, in order.
    pub(super) events: Vec<StepEvent>,
    /// What the record did to the hands.
    pub(super) hand_move: HandMove,
    /// What the body does not collide with.
    pub(super) ignores: CollisionIgnores,
}

/// The main-hand option and whether it is drawn that the script's maps `now` leave, where the
/// server gave it `before`; `None` when it changed neither map.
fn hand_change(before: HandMaps, now: HandMaps) -> Option<(u32, bool)> {
    if now == before {
        return None;
    }
    let has = |bits: &SlotBits, slot_id: u32| {
        bits.0
            .get((slot_id / u8::BITS) as usize)
            .is_some_and(|byte| byte >> (slot_id % u8::BITS) & 1 == 1)
    };
    let picked = (slot::MAIN_HAND_OPTION_1..=slot::MAIN_HAND_OPTION_3)
        .find(|slot_id| has(&now.active, *slot_id))?;
    Some((
        picked - slot::MAIN_HAND_OPTION_1,
        !has(&now.sheathed, picked),
    ))
}

/// The pool of the weapon tree of item `item`.
pub(super) fn tree_of(content: &PlayerContent, item: &str) -> Option<u32> {
    let mastery = content.kill_rewards.weapon_mastery(item)?;
    Some(content.progression.mastery(mastery)?.crc)
}

/// The emote `record` asks for, when the emote is on and is free or the account of `player` has
/// an entitlement for it.
fn emote_allowed(content: &PlayerContent, player: &Player, record: &InputRecord) -> Option<u32> {
    record.emote_id().filter(|id| {
        content
            .emotes
            .fragment_for(*id, |needed| {
                player
                    .entitlements
                    .iter()
                    .any(|held| held.eq_ignore_ascii_case(needed))
            })
            .is_some()
    })
}

/// Applies what the script asks of the stamina, the hits counted, the mount's stamina and dash, the
/// loaded ammo, the worn stacks, the place of a spell, the rune charge, the combo points and the
/// stealth of `player` at `now_ms` and server time `server_ms`, and gives back the other events, in
/// order. A cost over time is its table cost a second (`FUN_1446146f0`).
fn spend_costs(
    player: &mut Player,
    events: Vec<StepEvent>,
    (data, tables): (&CombatData, &ComponentTables),
    (now_ms, server_ms): (u64, u64),
) -> Vec<StepEvent> {
    /// The whole cost, paid at once.
    const AT_ONCE: f32 = 1.0;
    let mut others = Vec::new();
    for event in events {
        match event.action {
            StepAction::PayStamina {
                cost,
                multiplier,
                seconds,
            } => {
                if let Some(cost) = tables.stamina_costs.get(&cost) {
                    let share = multiplier * seconds.unwrap_or(AT_ONCE);
                    player.stamina.pay(cost * share);
                }
            }
            StepAction::HitsForgotten(ability) => player.plays.forget_hits(ability),
            StepAction::StaminaRegen(runs) => player.stamina.script_regen(runs),
            StepAction::BlockRegenRate(on) => player.stamina.script_block_rate(on),
            StepAction::StaminaDelay(delay_s) => {
                let delay = Duration::try_from_secs_f32(delay_s).unwrap_or_default();
                player.stamina.script_delay(delay);
            }
            StepAction::ConsumeAmmo(count) => {
                if let Some(gear) = player.gear.as_mut() {
                    gear.take_loaded(count, now_ms);
                }
            }
            // The server counts no carried ammo, so nothing holds a load back.
            StepAction::LoadAmmo(count) => {
                if let Some(gear) = player.gear.as_mut() {
                    gear.load_held(count.map_or(AmmoLoad::Full, AmmoLoad::Count), now_ms);
                }
            }
            StepAction::TakeItem { slot, count } => {
                if let Some(gear) = player.gear.as_mut() {
                    for _ in 0..count {
                        if gear.use_one(slot, ItemReason::Use).is_none() {
                            break;
                        }
                    }
                }
            }
            StepAction::MountStamina { change, delay_s } => {
                player.mount.script_pay(change, delay_s);
            }
            StepAction::MountDash(on) => {
                player.mount.script_dash(on);
                player.tracked.set_mount_dash(on);
            }
            StepAction::AimSpell(_) => player.script.spell_place.aim(),
            StepAction::AimEnds => {
                let loadout_open = player.looking_through_loadout;
                player.script.spell_place.aim_ends(loadout_open);
            }
            // The place is as far as the spell goes ([`super::abilities`]), so the ray of a known
            // spell always has one.
            StepAction::PlaceSpell(spell) => {
                let known = data.script_spell(spell).is_some();
                player.script.spell_place.found(if known {
                    SpellPlace::Passed
                } else {
                    SpellPlace::Failed
                });
            }
            StepAction::Cast { .. } => {
                player.script.spell_place.cast();
                others.push(event);
            }
            StepAction::AddCharge(points) => player.abilities.charge.add(points),
            StepAction::ChargeOverTime {
                share_per_s,
                regained_share,
            } => {
                let charge = &mut player.abilities.charge;
                charge.start_drain(share_per_s, regained_share, now_ms);
            }
            StepAction::AddComboPoints { points, restarts } => {
                player.combo.add(points, restarts, server_ms);
            }
            StepAction::Stealth(on) => SimWorld::set_stealth(player, on),
            _ => others.push(event),
        }
    }
    others
}

/// The way a climb's search looks (`FUN_1441651a0`): along the velocity the script's own step
/// had in the record before, without the parts that were added to it, or along the body when it
/// had none.
fn climb_way([x, y, _]: [f32; 3], yaw: f32) -> [f32; 2] {
    let speed = x.hypot(y);
    if x.abs() <= CLIMB_WAY_MIN_MPS && y.abs() <= CLIMB_WAY_MIN_MPS {
        yaw_axes(yaw).0
    } else {
        [x / speed, y / speed]
    }
}

/// The ledge of the climb that `record` starts. The client names it only there
/// (`FUN_14416eb00`), so a ledge it did not take is no climb.
fn named_climb(
    record: &InputRecord,
    ground: &(impl Ground + ?Sized),
    feet: Position,
    way: [f32; 2],
) -> TraversalFacts {
    let climb = record
        .after_position
        .map_or(Traversal::Invalid, |(kind, _)| Traversal::from_kind(kind));
    TraversalFacts::only(climb, ground, feet, way)
}

/// Runs one input record of `player` on its script, made of `template` at its first one, over
/// the level and the characters of `ground`: the server's facts go in, and what the script did
/// to the player's own state (mana, cooldowns, status effects, immunity, move markers, hands)
/// is applied. The body's step and the world's part come back.
///
/// # Errors
///
/// Returns the [`MachineError`] that stopped the client's code; the player is as before.
pub(super) fn run_record(
    (template, tables): (&RunnerTemplate, &ComponentTables),
    (data, content): (&CombatData, &PlayerContent),
    player: &mut Player,
    ground: &AmongCharacters<'_, dyn Ground + '_>,
    facts: RecordFacts<'_>,
) -> Result<RecordRun, MachineError> {
    let (now_ms, server_ms) = facts.at_ms;
    let (_, record_server_ms) = facts.clock_ms;
    let own_record = facts.own_record();
    let rules = &content.status_effects;
    let abilities_on = abilities_on(
        (data, content),
        (
            &player.masteries,
            player.gear.as_ref(),
            &player.attributes,
            &player.status_effects,
        ),
    );
    let stats = content
        .attribute_bonuses
        .stats_of(abilities_on.iter().copied());
    let asked_conditions = content
        .passive_abilities
        .script_conditions_of(abilities_on.iter().map(|(ability, _)| *ability));
    let held = player
        .gear
        .as_ref()
        .and_then(Gear::main_weapon)
        .and_then(|(item, _)| tree_of(content, item));
    let trees: Vec<u32> = player
        .gear
        .iter()
        .flat_map(|gear| {
            (slot::MAIN_HAND_OPTION_1..=slot::MAIN_HAND_OPTION_3)
                .filter_map(|slot_id| tree_of(content, gear.worn_item(slot_id)?))
        })
        .collect();
    let mapped = mapped_abilities(&player.masteries, held, &trees);
    let mut free: BTreeMap<u32, u32> = BTreeMap::new();
    for (id, count) in content
        .attribute_bonuses
        .free_cooldowns_of(abilities_on.iter().map(|(ability, _)| *ability))
    {
        *free.entry(lowercase_crc32(id)).or_default() += count;
    }
    let cooldown_cuts = content
        .attribute_bonuses
        .cooldown_cuts_of(abilities_on.iter().copied())
        .map(|(id, share)| (lowercase_crc32(id), share))
        .collect();
    player.abilities.set_cooldown_cuts(cooldown_cuts);
    let free_uses = free
        .into_iter()
        .filter(|(ability, given)| player.abilities.free_use_left(*ability, *given))
        .map(|(ability, _)| ability)
        .collect();
    let mut cooldowns = player
        .abilities
        .script_cooldowns(record_server_ms, (mapped.clone(), free_uses));
    cooldowns.consumables = player
        .cooldowns
        .iter()
        .map(|cooldown| (cooldown.consumable, cooldown.end_us))
        .collect();
    let limit_reached = |limit: &str| {
        let rules = content.loot_limits.as_ref();
        rules.is_some_and(|rules| player.loot.limit_reached(rules, limit, unix_ns(server_ms)))
    };
    let uses = UseFacts {
        rules: &content.item_rules,
        in_combat: player.combat.in_combat(),
        mounted: player.tracked.is_mounted(),
        limit_reached: &limit_reached,
    };
    let gear = player
        .gear
        .as_ref()
        .map(|gear| {
            script_gear(
                data.player_items(),
                gear,
                player.tracked.equip_load(),
                &uses,
            )
        })
        .unwrap_or_default();
    let feet = player.tracked.position();
    let body = script_body(
        &player.tracked,
        (ground.ground, facts.sea_level_m),
        BodyClock {
            number: facts.counter,
            time_us: record_server_ms.saturating_mul(US_PER_MS),
        },
        player.script.last,
    );
    let fishing = player.fishing.record_state(facts.record.row_14);
    let state = script_state(
        player,
        facts.vitals,
        Surroundings {
            encumbrance: facts.world.encumbrance,
            gathering_item_valid: facts.world.gathering_item_valid,
            gathering_tag: facts.world.gathering_tag,
            gather_place: facts.world.gather_place,
            at_station: facts.world.at_station,
            crafting_tag: facts.world.crafting_tag,
            obstacles: named_climb(
                facts.record,
                ground.ground,
                feet,
                climb_way(body.velocity, body.yaw),
            ),
            mount: player.mount.script_mount(
                &content.mounts,
                player.tracked.mount_now(),
                player.mount.walks_slowly(),
                now_ms,
            ),
            performance: facts.world.performance,
            attributes: player.attribute_values(content),
            fishing,
            emote_allowed: emote_allowed(content, player, facts.record),
            in_tutorial: facts.world.in_tutorial,
            road: road_under(ground.ground, feet),
            multipliers: player.status_effects.speed_multipliers(rules).stats(),
        },
        now_ms,
    );
    let buses = PlayerBuses {
        abilities: script_abilities(
            &player.masteries,
            held,
            &abilities_on,
            player.plays.hits_in_a_row(),
            player.abilities.instances.holds(PYLON_INSTANCE_TYPE),
        ),
        auto_traverse: player.slayer.auto_traverse(),
        unstuck: player.travel.unstuck_due() || kneels_for_travel(player),
        game_modes: facts.world.game_modes.clone(),
        interaction: facts.world.interaction,
        touches_character: ground.touches(feet),
        placing_housing: player.travel.fast_travel_channels(),
        mount_barred: facts
            .world
            .game_modes
            .modes
            .iter()
            .any(|mode| tables.modes_without_mounts.contains(&mode.to_lowercase())),
        in_housing_plot: player.travel.inside().is_some(),
        female: player.look.is_some_and(|look| look.is_female()),
        ownership_messages: std::mem::take(&mut player.script.messages),
    };
    let hit = player.script.hit.take();
    if let Some(key) = facts.record.quick_slot_key() {
        player.script.quick_slot = Some(slot::QUICK_SLOTS[key]);
    }
    let before = HandMaps {
        active: gear.active,
        sheathed: gear.sheathed,
    };
    let made = player.script.making.take().and_then(Making::made);
    let runner = match &mut player.script.runner {
        Some(runner) => runner,
        none => {
            player.script.made_ms = Some(now_ms);
            none.insert(match made {
                Some(runner) => runner,
                None => template.player(player.number, &body, &gear)?,
            })
        }
    };
    let step = runner.step(
        facts.record,
        facts.frame_s,
        RunnerFacts {
            control: control_byte(player.status_effects.control(rules)),
            body,
            gear: &gear,
            state,
            spell_place: player.script.spell_place.take_answer(facts.counter),
            gathering: facts.world.gathering,
            cooldowns,
            buses,
            status_effects: held_status_effects(&player.status_effects, rules, Some(facts.counter)),
            hit: hit.as_ref(),
            builder: player
                .travel
                .camp_build
                .as_ref()
                .map_or(BUILDER_IDLE, CampBuild::builder_state),
            round_trip: player.script.round_trip.held(),
        },
    )?;
    let markers = MoveMarkers {
        aiming: runner.marker(AIMS_BIT)?,
        strafing: runner.marker(STRAFES_BIT)?,
        force_walking: runner.marker(WALKS_BIT)?,
    };
    let gather_impact = runner.marker(GATHER_IMPACT_BIT)?;
    let block_disabled = runner.marker(BLOCK_DISABLED_BIT)?;
    let blocks_early = runner.marker(BLOCK_EARLY_BIT)?;
    let knocked_down = runner.marker(KNOCKED_DOWN_BIT)?;
    let tags = ScriptTags::read(|bit| runner.tag(bit))?;
    let RunnerStep {
        layers,
        motion,
        events,
        status_effects,
        status_effect_ends,
        hands,
        ignores,
        clip_step,
        body_s,
        shape: _,
    } = step;
    player.gather_impacts.note(gather_impact, now_ms);
    player.abilities.set_markers(markers);
    let events = player.script.note_states(events);
    player.action_shields = player.script.shields();
    let number = player.number;
    let events = player.abilities.apply_script(
        events,
        (&mapped, tables),
        &AbilityRecord {
            player: number,
            stats,
            counter: facts.counter,
            now_ms,
            clock_ms: facts.clock_ms,
        },
    );
    let events = spend_costs(player, events, (data, tables), facts.at_ms);
    player
        .status_effects
        .end_by_record(rules, own_record.counter, record_server_ms);
    for id in status_effects {
        player.status_effects.add_own(
            rules,
            id,
            (OWN_EFFECT_POTENCY, number),
            (own_record, record_server_ms),
        );
    }
    for end in status_effect_ends {
        player
            .status_effects
            .take_off(rules, end.id, number, (end.one_stack, false), server_ms);
    }
    let hand_move = hand_change(before, hands)
        .zip(player.gear.as_mut())
        .map_or(HandMove::Kept, |(change, gear)| {
            gear.take_hands(change, now_ms, unix_ns(server_ms))
        });
    player.script.block_disabled = block_disabled;
    player.script.blocks_early = blocks_early;
    player.script.knocked_down = knocked_down;
    player.script.asked_conditions = asked_conditions;
    player
        .script
        .ask_conditions(held_status_effects(&player.status_effects, rules, None))?;
    Ok(RecordRun {
        layers,
        tags,
        motion,
        clip_step,
        body_s,
        events,
        hand_move,
        ignores,
    })
}

/// What one input record did with the body, and what it leaves for the world.
pub(super) struct BodyRun {
    /// Where the body is.
    pub(super) tracked: Tracked,
    /// What it did to the hands.
    pub(super) hand_move: HandMove,
    /// A dodge started.
    pub(super) dodged: bool,
    /// What it asks of the world; `None` for nothing.
    pub(super) batch: Option<ScriptBatch>,
}

/// Drops the runner that stopped with `error` for `player` in `record`, and notes the error: its
/// first time in full, with the client function and the field it stopped at, the record and what
/// the layers played.
fn note_fault(player: &mut Player, record: &InputRecord, counter: u16, error: &str) {
    player.script.stopped();
    player.stamina.drop_script_stops();
    player.abilities.mana.drop_script_stops();
    let known = !player.script.faults.insert(error.to_owned());
    if known {
        tracing::debug!(
            player = player.number,
            counter,
            error,
            "player script stopped"
        );
        return;
    }
    tracing::error!(
        player = player.number,
        counter,
        error,
        record = ?record,
        layers = ?player.slayer.layers(),
        "player script stopped"
    );
}

/// A fast travel on foot plays the unstuck's kneel. The game's own action for it (`FastTravel`,
/// wire `05`) did not show on the client in five live tries (2026-11-07 to 2026-12-08), the
/// unstuck's kneel did: the owner chose it on 2026-11-08. A rider gets the game's own fact,
/// which takes it off its mount first.
fn kneels_for_travel(player: &Player) -> bool {
    player.travel.channel_holds_player() && !player.mount.rides()
}

/// Picks the weapon accuracy of `player` by the layers its script played in the record of
/// `now_ms`, with the cooldowns `cooldowns` that ran as the record started.
fn note_accuracy(data: &CombatData, player: &mut Player, cooldowns: &[(u32, u64)], now_ms: u64) {
    let names = data.player_slayer();
    let name = |layer: &Layer| names.fragment_name(layer.sequence?);
    let layers = player.slayer.newest_first();
    let body = layers.iter().find(|(layer, _)| layer.layer == 0);
    let uppers: Vec<(&str, bool)> = layers
        .iter()
        .filter(|(layer, _)| layer.layer != 0)
        .filter_map(|(layer, started)| Some((name(layer)?, *started)))
        .collect();
    let weapon_tags = player
        .gear
        .as_ref()
        .and_then(|gear| gear.worn_item(gear.drawn()?))
        .and_then(|item| data.weapon_tags_of_item(item))
        .unwrap_or_default();
    let facts = AccuracyFacts {
        tags: player.slayer.script_tags(),
        weapon_tags: &weapon_tags,
        body: body.and_then(|(layer, _)| name(layer)),
        uppers: &uppers,
        cooldowns,
        now_ms,
    };
    let after = accuracy_after(
        player.slayer.weapon_accuracy().stance,
        data.player_abilities(),
        &facts,
    );
    player.slayer.set_weapon_accuracy(after);
}

/// how far a record of `frame_s` seconds took a layer on from `before` to `now`, s: the time of its
/// sequence runs at the layer's own speed. a sequence that starts anew takes the whole record
fn layer_went_s(before: Option<Layer>, now: Option<Layer>, frame_s: f32) -> f32 {
    before
        .zip(now)
        .filter(|(before, now)| before.run == now.run && now.time_s >= before.time_s)
        .map_or(frame_s, |(before, now)| now.time_s - before.time_s)
}

/// The layers that start a fragment from `before` to `now`, each with the CRC-32 of the lowercase
/// name; `None` when each layer goes on with its run.
fn fragments_started(
    slayer: &PlayerSlayer,
    before: &[Layer],
    now: &[Layer],
) -> Option<Vec<(u8, u32)>> {
    let run_of = |layers: &[Layer], number: u8| {
        let layer = layers.iter().find(|layer| layer.layer == number)?;
        Some((layer.sequence?, layer.run))
    };
    let changed: Vec<&Layer> = now
        .iter()
        .filter(|layer| run_of(before, layer.layer) != run_of(now, layer.layer))
        .collect();
    (!changed.is_empty()).then(|| {
        changed
            .into_iter()
            .filter_map(|layer| {
                let fragment = slayer.fragment_name(layer.sequence?)?;
                Some((layer.layer, lowercase_crc32(fragment)))
            })
            .collect()
    })
}

/// Runs one input record of `player` on its script and moves its body by it. A script that stops
/// leaves the body and its layers as they are for the record; a new runner takes its place at the
/// next one ([`RUNNER_GAP_MS`]).
pub(super) fn run_body(
    (scripts, data, content): (&PlayerScripts, &CombatData, &PlayerContent),
    (entity, player): (Entity, &mut Player),
    ground: &AmongCharacters<'_, dyn Ground + '_>,
    facts: RecordFacts<'_>,
    mut input: CharacterInput,
) -> BodyRun {
    let cooldowns = player.abilities.running_cooldowns();
    let ran = if player.script.may_run(facts.at_ms.0) {
        scripts
            .template()
            .map_err(ToString::to_string)
            .and_then(|template| {
                run_record(
                    (template, scripts.tables()),
                    (data, content),
                    player,
                    ground,
                    facts,
                )
                .map_err(|error| error.to_string())
            })
            .inspect_err(|error| note_fault(player, facts.record, facts.counter, error))
            .ok()
    } else {
        None
    };
    let frame_s = facts.frame_s;
    let from = player.tracked.position();
    let run = match ran {
        Some(run) => run,
        None => {
            player.tracked.set_script_swims(false);
            input.intent = input.intent.without_moves();
            let still = ScriptedStep {
                move_m: [0.0; 2],
                yaw: player.tracked.body_yaw().unwrap_or(input.yaw),
                lift_m: 0.0,
                gravity: 1.0,
            };
            return BodyRun {
                tracked: player
                    .tracked
                    .record_scripted(input, still, ground, facts.sea_level_m),
                hand_move: HandMove::Kept,
                dodged: false,
                batch: None,
            };
        }
    };
    let body_layer = |layers: &[Layer]| layers.iter().find(|layer| layer.layer == 0).copied();
    let body = body_layer(&run.layers);
    let body_before = body_layer(player.slayer.layers());
    let started =
        body.is_some_and(|now| body_before.is_none_or(|before| now.starts_after(&before)));
    // the attacks that home play on the body's layer
    let homing_s = layer_went_s(body_before, body, frame_s);
    let layers = event_layers(player.slayer.layers(), &run.layers, frame_s);
    let plays_started =
        fragments_started(data.player_slayer(), player.slayer.layers(), &run.layers);
    player
        .slayer
        .took(&run.layers, run.tags, (facts.counter, frame_s));
    note_accuracy(data, player, &cooldowns, facts.at_ms.0);
    let slayer = data.player_slayer();
    let fragment = body
        .and_then(|layer| slayer.fragment_name(layer.sequence?))
        .unwrap_or_default();
    let dodged = started
        && DODGE_FRAGMENTS
            .iter()
            .any(|dodge| fragment.eq_ignore_ascii_case(dodge));
    let intent = &mut input.intent;
    *intent = intent.toward_posture(player.tracked.posture(), run.tags.desired_posture());
    intent.jump = JUMP_FRAGMENTS
        .iter()
        .any(|jump| fragment.eq_ignore_ascii_case(jump));
    let BodyStep {
        rotation,
        step: asked,
        own_mps,
        fall_mps,
    } = run.motion.body_step(run.clip_step, run.body_s);
    input.dt_s = run.body_s;
    player.tracked.set_fall(fall_mps);
    player
        .tracked
        .set_script_swims(body.as_ref().is_some_and(swims));
    let own_at = [from.x, from.y, from.z];
    let homing_aim = facts.record.homing_target().map(|target| HomingAim {
        at: [target.at.x, target.at.y, target.at.z()],
        only_turns: target.along_keys,
    });
    let mut events = Vec::new();
    for event in run.events {
        match event.action {
            StepAction::Homing(step) => {
                player.script.homing = Some(HomingRun::new(*step, own_at, asked.yaw, homing_aim));
            }
            StepAction::HomingEnds => player.script.homing = None,
            StepAction::HaltArc(degrees) => player.tracked.set_halt_arc(degrees),
            _ => events.push(event),
        }
    }
    let step = match player.script.homing.as_mut() {
        Some(homing) => homing.drive(asked, own_at, homing_aim, homing_s),
        None => asked,
    };
    // A script that ignores the other characters walks through them.
    let alone = AmongCharacters {
        characters: &[],
        ..*ground
    };
    let ground = if run.ignores.actor_to_actor > 0 {
        &alone
    } else {
        ground
    };
    // one that ignores the terrain, as in a climb, goes through the level
    let through_level = player
        .script
        .level_pass
        .opens(run.ignores.terrain > 0, from);
    let (normal, gravity, tracked) = if through_level {
        let tracked = player.tracked.record_through_level(step, input.dt_s);
        player.script.level_pass = LevelPass::Open(tracked.position);
        (None, 0.0, tracked)
    } else {
        let normal = player
            .tracked
            .follows_floor(ground.ground)
            .then(|| ground_normal(ground.ground, from, player.tracked.is_mounted()));
        let tracked = player
            .tracked
            .record_scripted(input, step, ground, facts.sea_level_m);
        (normal, step.gravity, tracked)
    };
    let per_s = if run.body_s > 0.0 {
        1.0 / run.body_s
    } else {
        0.0
    };
    let asked_mps = step.move_m.map(|part| part * per_s);
    let went_mps = [
        (tracked.position.x - from.x) * per_s,
        (tracked.position.y - from.y) * per_s,
        (tracked.position.z - from.z) * per_s,
    ];
    player.script.last = LastStep {
        output_mps: output_velocity(asked_mps, (normal, gravity), went_mps[2]),
        went_mps,
        own_mps,
        facing: Some((asked.yaw, rotation)),
    };
    let playing = run
        .layers
        .iter()
        .filter_map(|layer| slayer.fragment_name(layer.sequence?))
        .map(lowercase_crc32)
        .collect();
    let batch = (!events.is_empty() || plays_started.is_some()).then_some(ScriptBatch {
        entity,
        at: tracked.position,
        yaw: step.yaw,
        frame_s,
        layers,
        playing,
        started: plays_started,
        events,
    });
    BodyRun {
        tracked,
        hand_move: run.hand_move,
        dodged,
        batch,
    }
}

impl SimWorld {
    /// The gateway measured the round trip of `connection`.
    pub fn round_trip(&mut self, connection: &ConnectionRef, ms: u64) {
        if let Some(entity) = self.by_connection.get(connection)
            && let Some(mut player) = self.world.get_mut::<Player>(*entity)
        {
            player.script.round_trip.measure(Duration::from_millis(ms));
        }
    }

    /// What the script of player `entity` asks of the world now; `None` for no such player.
    pub(super) fn script_world(&self, entity: Entity) -> Option<WorldFacts> {
        let player = self.world.get::<Player>(entity)?;
        let number = player.number;
        let mode = self
            .arena_matches
            .game_mode_of(number)
            .or_else(|| self.duels.dueling(number).then_some(duel::DUEL_GAME_MODE));
        let gather = script_gather(&self.open_gathers, &self.content.gatherables, number)
            .or(player.script.asked_gather);
        let gear = player.gear.as_ref();
        let interaction = if gear.and_then(super::gear::Gear::open_storage_id).is_some() {
            Interaction::Storage
        } else if gather.is_some()
            || player.open_interaction.is_some()
            || player.station_interaction.is_some()
        {
            Interaction::Entity
        } else {
            Interaction::None
        };
        Some(WorldFacts {
            game_modes: PlayerGameModes {
                modes: mode.into_iter().map(str::to_owned).collect(),
                warfare: self.war_kind_of(entity).map(|invasion| {
                    if invasion {
                        Warfare::Invasion
                    } else {
                        Warfare::War
                    }
                }),
                flags: player.participant_flags,
            },
            interaction,
            // A share of some tenths.
            #[allow(clippy::cast_possible_truncation)]
            encumbrance: self.encumbrance_share(entity) as f32,
            // off with no gather (`FUN_142c627e0`): the script opens the inventory only then
            gathering_item_valid: gather.is_some_and(|gather| {
                let wears = |slot| gear.is_some_and(|gear| gear.worn_item(slot).is_some());
                gather.tool_slot.is_none_or(wears)
            }),
            gathering: gather.map(|gather| gather.work).unwrap_or_default(),
            gathering_tag: gather.and_then(|gather| gather.tag),
            gather_place: gather.and_then(|gather| gather.place),
            at_station: player.station.is_some(),
            crafting_tag: player.station.as_deref().and_then(crafting_tag),
            performance: self
                .performances
                .script_performance(number, &self.content.music),
            in_tutorial: self.tutorials.contains_key(&number),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_messages::gear::Hands;

    use super::super::gear::tests::gear_with_staff;
    use super::super::tests::{connection, join, runner_world};
    use super::*;

    /// A player in the open world with nothing open is in no mode and interacts with nothing;
    /// one whose interaction is open interacts with an entity.
    #[test]
    fn a_player_at_rest_asks_nothing_of_the_world() {
        const TARGET: u64 = 77;
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let rest = world.script_world(entity).expect("the player");
        assert_eq!(
            rest,
            WorldFacts {
                game_modes: PlayerGameModes::default(),
                interaction: Interaction::None,
                encumbrance: rest.encumbrance,
                gathering_item_valid: false,
                gathering: GatheringWork::default(),
                gathering_tag: None,
                gather_place: None,
                at_station: false,
                crafting_tag: None,
                performance: ScriptPerformance::default(),
                in_tutorial: false,
            }
        );
        world
            .world
            .get_mut::<Player>(entity)
            .expect("the player")
            .open_interaction = Some((TARGET, Vec::new()));
        let open = world.script_world(entity).expect("the player");
        assert_eq!(open.interaction, Interaction::Entity);
    }

    /// The round trip of a player whose client says `said_ms` after the gateway measured
    /// `measured_ms`.
    fn held_ms(said_ms: u64, measured_ms: &[u64]) -> u128 {
        let mut round_trip = RoundTrip {
            said: Duration::from_millis(said_ms),
            ..RoundTrip::default()
        };
        for ms in measured_ms {
            round_trip.measure(Duration::from_millis(*ms));
        }
        round_trip.held().as_millis()
    }

    /// A false round trip of 2 s, the most the client's own code counts, does not hold a swing's
    /// grit on: it goes to the edge over the gateway's measure.
    #[test]
    fn a_false_long_round_trip_is_held_to_the_measure() {
        assert_eq!(held_ms(2_000, &[40]), 140);
        assert_eq!(held_ms(2_000, &[]), 121, "no measure yet");
    }

    /// A false round trip of 0 does not shorten a swing by more than the edge under the measure.
    #[test]
    fn a_false_short_round_trip_is_held_to_the_measure() {
        assert_eq!(held_ms(0, &[40]), 20);
    }

    /// Retail's own numbers (`Playthrough_Part_02`, 39 and 53 ms) stay as they are, and after a
    /// change of the network the old measures count until the client's number has followed.
    #[test]
    fn an_honest_round_trip_stays() {
        for said in [39, 53] {
            assert_eq!(held_ms(said, &[20]), u128::from(said));
            assert_eq!(held_ms(said, &[20, 300, 300, 300, 300]), u128::from(said));
        }
        assert_eq!(held_ms(39, &[20, 300, 300, 300, 300, 300]), 280);
    }

    /// The gateway's measure reaches the player of its connection.
    #[test]
    fn a_measure_holds_the_player_of_its_connection() {
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        world.round_trip(&connection(1), 40);
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        player.script.round_trip.said = Duration::from_secs(2);
        assert_eq!(player.script.round_trip.held().as_millis(), 140);
    }

    /// A script that stopped lets go of all it held on, and the player's next runner waits
    /// until the gap after the last one is over.
    #[test]
    fn a_stopped_script_starts_again_after_the_gap() {
        const MADE_MS: u64 = 5_000;
        let mut script = PlayerScript {
            grit: true,
            guards: true,
            block_disabled: true,
            no_reaction: true,
            ..PlayerScript::default()
        };
        assert!(
            script.may_run(MADE_MS),
            "the first runner waits for nothing"
        );
        script.made_ms = Some(MADE_MS);
        script.stopped();
        assert!(!script.grit && !script.guards && !script.block_disabled && !script.no_reaction);
        assert!(!script.may_run(MADE_MS + RUNNER_GAP_MS - 1));
        assert!(script.may_run(MADE_MS + RUNNER_GAP_MS));
    }

    /// The script's maps give the option it selects and whether it is out; maps it left as they
    /// were change nothing.
    #[test]
    fn the_changed_hand_maps_name_the_option_and_the_draw() {
        const SECOND: u32 = slot::MAIN_HAND_OPTION_2;
        let maps = |active: u32, drawn: Option<u32>| {
            let hands = Hands {
                active: Some(active),
                drawn,
                ..Hands::default()
            };
            HandMaps {
                active: hands.active(),
                sheathed: hands.sheathed(),
            }
        };
        let sheathed = maps(slot::MAIN_HAND_OPTION_1, None);
        assert_eq!(hand_change(sheathed, sheathed), None);
        assert_eq!(
            hand_change(sheathed, maps(SECOND, Some(SECOND))),
            Some((1, true))
        );
        assert_eq!(
            hand_change(maps(SECOND, Some(SECOND)), maps(SECOND, None)),
            Some((1, false))
        );
    }

    /// A loaded Power Shot's tag is the flag retail sent for it, and a tag past the wire's word
    /// is none of the flags.
    #[test]
    fn the_first_tags_are_the_flags_of_the_own_state() {
        const GENERIC_TAG_A: u32 = 0xa;
        const POWER_SHOT_FLAGS: u64 = 0x400;
        let tags =
            ScriptTags::read(|bit| Ok(bit == GENERIC_TAG_A || bit == WIRE_TAGS)).expect("the tags");
        assert_eq!(tags.wire, POWER_SHOT_FLAGS);
        assert!(!tags.back);
    }

    /// A full-body and an additive reaction have a tag each.
    #[test]
    fn the_tags_tell_the_two_reactions_apart() {
        let of = |only: u32| ScriptTags::read(|bit| Ok(bit == only)).expect("the tags");
        let (full, upper) = (of(REACTION_BIT), of(UPPER_REACTION_BIT));
        assert_eq!((full.reacting, full.upper_reacting), (true, false));
        assert_eq!((upper.reacting, upper.upper_reacting), (false, true));
    }

    /// The posture is the one the body has, on a mount the rider's; the asked one is its own.
    #[test]
    fn the_tags_give_the_posture_and_the_asked_one() {
        let of = |bits: &[u32]| ScriptTags::read(|bit| Ok(bits.contains(&bit))).expect("the tags");
        let cases = [
            (vec![], AlcPosture::Stand, Posture::Stand),
            (vec![CROUCH_BIT], AlcPosture::Crouch, Posture::Stand),
            (vec![CROUCH_DESIRED_BIT], AlcPosture::Stand, Posture::Crouch),
            (
                vec![PRONE_BIT, PRONE_DESIRED_BIT],
                AlcPosture::Prone,
                Posture::Prone,
            ),
            (
                vec![MOUNT_BIT, CROUCH_BIT],
                AlcPosture::Riding,
                Posture::Stand,
            ),
        ];
        for (bits, posture, desired) in cases {
            let tags = of(&bits);
            assert_eq!(tags.posture(), posture, "{bits:?}");
            assert_eq!(tags.desired_posture(), desired, "{bits:?}");
        }
        for bit in BACK_NAV_BITS {
            assert!(of(&[bit]).back);
        }
    }

    /// A pull reaches the script as retail's grab: power level 3 from the front, no block.
    #[test]
    fn a_pull_is_a_front_hit_of_power_level_three_to_the_script() {
        const LEVEL: i32 = 3;
        let mut script = PlayerScript::default();
        script.pulled();
        let hit = script.hit.expect("the hit");
        assert_eq!(hit.power_level, LEVEL);
        assert!(hit.angle_deg.abs() < f32::EPSILON);
        assert!(!hit.blocked && !hit.no_reaction);
    }

    /// A cost at once is its table cost times the multiplier, a cost over time its share of the
    /// frame; a cost with no row costs nothing, and the other events stay in order.
    #[test]
    fn the_script_s_costs_leave_the_stamina() {
        const COST: u32 = 7;
        const NO_ROW: u32 = 8;
        const STAMINA: f32 = 20.0;
        const HALF: f32 = 0.5;
        const FRAME_S: f32 = 0.25;
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let data = Arc::clone(&world.combat.data);
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        let tables = ComponentTables {
            stamina_costs: BTreeMap::from([(COST, STAMINA)]),
            ..ComponentTables::default()
        };
        let pay = |cost, multiplier, seconds| StepEvent {
            step: None,
            action: StepAction::PayStamina {
                cost,
                multiplier,
                seconds,
            },
        };
        let used = StepEvent {
            step: None,
            action: StepAction::UseItem,
        };
        let full = player.stamina.current();
        let events = vec![
            pay(COST, HALF, None),
            used.clone(),
            pay(COST, 1.0, Some(FRAME_S)),
            pay(NO_ROW, 1.0, None),
        ];
        assert_eq!(
            spend_costs(&mut player, events, (&data, &tables), (0, 0)),
            [used]
        );
        let left = full - STAMINA * (HALF + FRAME_S);
        assert!((player.stamina.current() - left).abs() < f32::EPSILON);
    }

    /// The script's stealth goes to the client once each way (retail own, `WEAPON-CODEX`: one
    /// change on, one off), and the beast form empties the charge at its rate
    /// (`FUN_141b26120`, `FUN_1467daa30`).
    #[test]
    fn the_script_changes_the_stealth_and_the_charge() {
        const POINTS: f32 = 80.0;
        const HALF: f32 = 0.5;
        const SHARE_PER_S: f32 = 0.1;
        const EMPTY_MS: u64 = 8_000;
        let event = |action| StepEvent { step: None, action };
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let data = Arc::clone(&world.combat.data);
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        player.extra_members.clear();
        let costs = (&*data, &ComponentTables::default());
        let asked = vec![
            event(StepAction::Stealth(true)),
            event(StepAction::Stealth(true)),
            event(StepAction::Stealth(false)),
            event(StepAction::AddCharge(POINTS)),
            event(StepAction::ChargeOverTime {
                share_per_s: SHARE_PER_S,
                regained_share: 0.0,
            }),
        ];
        assert!(spend_costs(&mut player, asked, costs, (0, 0)).is_empty());
        assert_eq!(
            player.extra_members,
            [true, false].map(nw_messages::stealth_member)
        );
        let mut at = |now_ms| {
            player.abilities.charge.step(now_ms);
            player.abilities.charge.points()
        };
        assert!((at(EMPTY_MS / 2) - POINTS * HALF).abs() < f32::EPSILON);
        assert!(at(EMPTY_MS).abs() < f32::EPSILON);
    }

    /// The daggers' points stop at their most and clear a time after the last one
    /// (`MaxNumComboPoints`, `ComboPointsClearDuration`); the most goes out as the weapon comes
    /// out, and 0 as it goes away (retail own, `WEAPON-CODEX`).
    #[test]
    fn combo_points_stay_for_their_time() {
        use nw_content::player_items::ComboRule;

        const RULE: ComboRule = ComboRule {
            most: 3,
            clear_ms: 8_000,
        };
        const HITS: u64 = 5;
        const HIT_MS: u64 = 100;
        let mut combo = super::super::abilities::ComboPoints::default();
        let drawn = combo.step(Some(RULE), 0).expect("the most");
        assert_eq!((drawn.points, drawn.most), (None, Some(RULE.most)));
        assert_eq!(combo.step(Some(RULE), 0), None);
        for hit in 1..=HITS {
            combo.add(1.0, true, hit * HIT_MS);
        }
        assert_eq!(combo.whole(), RULE.most);
        let clears_ms = HITS * HIT_MS + RULE.clear_ms;
        assert!(combo.step(Some(RULE), clears_ms - 1).is_some());
        assert_eq!(combo.whole(), RULE.most);
        let cleared = combo.step(Some(RULE), clears_ms).expect("the clear");
        assert_eq!((cleared.points, cleared.most), (Some(0.0), None));
        let away = combo.step(None, clears_ms).expect("the weapon goes away");
        assert_eq!(away.most, Some(0));
    }

    /// The ray of a spell no table has fails, and the end of the aim takes its answer back; an
    /// item the script takes leaves its slot, no more than are there.
    #[test]
    fn the_script_s_ray_is_answered_and_its_item_is_taken() {
        const NO_SPELL: u32 = 9;
        const MORE_THAN_THERE: u32 = 1_000_000;
        let event = |action| StepEvent { step: None, action };
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let data = Arc::clone(&world.combat.data);
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        player.gear = Some(gear_with_staff());
        let worn = |player: &Player| {
            let gear = player.gear.as_ref().expect("the gear");
            gear.worn_item(slot::MAIN_HAND_OPTION_1).is_some()
        };
        assert!(worn(&player));
        let asked = vec![
            event(StepAction::PlaceSpell(NO_SPELL)),
            event(StepAction::TakeItem {
                slot: slot::MAIN_HAND_OPTION_1,
                count: MORE_THAN_THERE,
            }),
        ];
        let costs = (&*data, &ComponentTables::default());
        assert!(spend_costs(&mut player, asked, costs, (0, 0)).is_empty());
        assert_eq!(
            player.script.spell_place.take_answer(0),
            Some(SpellPlace::Failed)
        );
        let asked = vec![event(StepAction::PlaceSpell(NO_SPELL))];
        assert!(spend_costs(&mut player, asked, costs, (0, 0)).is_empty());
        assert!(!worn(&player));
        let ended = vec![event(StepAction::AimEnds)];
        assert!(spend_costs(&mut player, ended, costs, (0, 0)).is_empty());
        assert_eq!(player.script.spell_place.take_answer(0), None);
    }

    /// Grit and the reaction switch each keep their last state.
    #[test]
    fn the_script_turns_grit_and_the_reactions_on_and_off() {
        const ROW: u32 = 5;
        let event = |action| StepEvent { step: None, action };
        let mut script = PlayerScript::default();
        assert!(
            script
                .note_states(vec![
                    event(StepAction::Grit(true, ROW)),
                    event(StepAction::NoReaction(true)),
                ])
                .is_empty()
        );
        assert!(script.grit && script.no_reaction);
        script.note_states(vec![event(StepAction::Grit(false, ROW))]);
        assert!(!script.grit && script.no_reaction);
    }

    /// Two steps that make the player immune count as two shields, and only the one with a text
    /// shows it; each ends alone.
    #[test]
    fn each_immunity_ends_with_its_own_step() {
        const DODGE: Option<u32> = Some(1);
        const DOOR: Option<u32> = Some(2);
        let event = |step, action| StepEvent { step, action };
        let mut script = PlayerScript::default();
        let kept = script.note_states(vec![
            event(DODGE, StepAction::Immune(true, Some("Immune".to_owned()))),
            event(DOOR, StepAction::Immune(true, None)),
            event(DOOR, StepAction::UseItem),
        ]);
        assert_eq!(kept, [event(DOOR, StepAction::UseItem)]);
        assert_eq!(
            script.shields(),
            Shields {
                sources: 2,
                shown: 1
            }
        );
        script.note_states(vec![event(DODGE, StepAction::Immune(false, None))]);
        assert_eq!(
            script.shields(),
            Shields {
                sources: 1,
                shown: 0
            }
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use std::sync::Arc;

    use nw_messages::client_input::{AFTER_POSITION_LEN, InputPosition};
    use nw_messages::client_keys::{ClientControls, ClientKey, InputDevice};
    use nw_sim_core::Intent;
    use nw_sim_core::character::PLAYER_RADIUS_M;
    use nw_sim_core::slayer_script::components::ComponentTables;
    use nw_sim_core::{LevelGround, test_support::FlatGround};

    use super::super::tests::{NOW, connection, join, runner_world};
    use super::*;
    use crate::combat::test_support::test_scripts;

    const FRAME_S: f32 = 1.0 / 30.0;
    const SEA_M: f32 = -100.0;
    /// Where the west face of the wall of [`climbed`] stands, m east.
    const FACE_X: f32 = 1.0;
    /// A place 0.5 m before that wall.
    const BEFORE_WALL: Position = Position {
        x: FACE_X - 0.5,
        y: 0.0,
        z: 0.0,
    };
    /// The record a climb starts in, and how many records later something meets it.
    const CLIMB_AT: u16 = 5;
    const MEETS_AT: u16 = 10;

    /// A player of the world that presses no key runs its records on the installed script: its
    /// body layer goes on in one run of its idle, and it asks nothing of the hands.
    #[test]
    fn a_player_of_the_world_stands_in_one_run_of_its_idle() {
        const RECORDS: u16 = 5;
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let around = world.script_world(entity).expect("the player");
        let vitals = *world.world.get::<Vitals>(entity).expect("its vitals");
        let (data, content) = (Arc::clone(&world.combat.data), Arc::clone(&world.content));
        let ground = Arc::clone(&world.ground);
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        let among = AmongCharacters {
            ground: &*ground as &dyn Ground,
            characters: &[],
            player_height_m: player.tracked.capsule_shape().height_m(),
        };
        let rest = ClientControls::new(InputDevice::Keys);
        let runs: Vec<RecordRun> = (1..=RECORDS)
            .map(|counter| {
                run_record(
                    (
                        test_scripts().template().expect("the template"),
                        &ComponentTables::default(),
                    ),
                    (&data, &content),
                    &mut player,
                    &among,
                    RecordFacts {
                        record: &InputRecord::of_controls(counter, &rest, &rest),
                        counter,
                        frame_s: FRAME_S,
                        clock_ms: (NOW, NOW),
                        at_ms: (NOW, NOW),
                        vitals: &vitals,
                        world: &around,
                        sea_level_m: SEA_M,
                    },
                )
                .unwrap_or_else(|error| panic!("record {counter}: {error}"))
            })
            .collect();
        let first = runs[0].layers[0];
        assert!(first.sequence.is_some(), "{first:?}");
        for run in &runs {
            assert_eq!(run.layers[0].sequence, first.sequence);
            assert_eq!(run.layers[0].run, first.run);
            assert_eq!(run.hand_move, HandMove::Kept);
        }
    }

    /// What ends or meets a climb in the tests after this.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum InClimb {
        Nothing,
        ForwardKey,
        Hit,
        Death,
        Teleport,
        NextSim,
        /// The server moves the body, then the next sim takes the player.
        TeleportToNextSim,
        /// The next sim takes the player, then moves the body.
        NextSimThenTeleport,
    }

    /// The script of `player` goes on at the next sim, the body where it is.
    fn hand_over(player: &mut Player, scripts: &PlayerScripts) {
        let at = player.tracked.position();
        let carried = player.script.carried(scripts, 1, at).expect("the script");
        player.script = PlayerScript::default();
        player.script.go_on_from(&carried, scripts, 1, at);
    }

    /// Where a player that mantles a wall 1.5 m high from the ground is after each record, and
    /// whether the climb took it through the level there; `meets` comes [`MEETS_AT`] records after
    /// the climb starts.
    fn climbed(meets: InClimb) -> Vec<(Position, bool)> {
        use nw_world::collision::{Body, Geometry, LevelCollision};
        use nw_world::collision_index::CollisionIndex;
        const WALL_M: f32 = 1.5;
        const HALF_WALL_M: f32 = 20.0;
        const RECORDS: u16 = 90;
        const MANTLE: u8 = 2;
        const MANTLE_LOW: u8 = 7;
        /// The record flag that says the client may mantle (`FUN_14415c800`).
        const MAY_MANTLE: u64 = 1 << 6;
        const EAST_RAD: f32 = -std::f32::consts::FRAC_PI_2;
        let wall = LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [HALF_WALL_M, HALF_WALL_M, WALL_M / 2.0],
            }],
            bodies: vec![Body {
                geometry: 0,
                place: [
                    [1.0, 0.0, 0.0, FACE_X + HALF_WALL_M],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, WALL_M / 2.0],
                ],
            }],
            ..LevelCollision::default()
        };
        let ground = LevelGround::new(FlatGround(0.0), Arc::new(CollisionIndex::new(wall)));
        let mut world = runner_world();
        join(&mut world, 1, 0.0);
        let entity = world.by_connection[&connection(1)];
        let around = world.script_world(entity).expect("the player");
        let mut vitals = *world.world.get::<Vitals>(entity).expect("its vitals");
        let (data, content) = (Arc::clone(&world.combat.data), Arc::clone(&world.content));
        let mut player = world.world.get_mut::<Player>(entity).expect("the player");
        player.tracked.stand_at(BEFORE_WALL);
        player.tracked.face(EAST_RAD);
        let among = AmongCharacters {
            ground: &ground as &dyn Ground,
            characters: &[],
            player_height_m: player.tracked.capsule_shape().height_m(),
        };
        let scripts = test_scripts();
        let rest = ClientControls::new(InputDevice::Keys);
        let forward = rest.clone().with_keys(&[ClientKey::Forward]);
        let jump = forward.clone().with_keys(&[ClientKey::Jump]);
        let camera = InputPosition::from_metres(0.0, 0.0, 0.0).expect("the camera");
        (1..=RECORDS)
            .map(|counter| {
                if counter == CLIMB_AT + MEETS_AT {
                    match meets {
                        InClimb::Nothing | InClimb::ForwardKey => {}
                        InClimb::Hit => player.script.pulled(),
                        InClimb::Death => vitals.dead_since_ms = Some(NOW),
                        InClimb::Teleport => player.tracked.stand_at(BEFORE_WALL),
                        InClimb::NextSim => hand_over(&mut player, &scripts),
                        InClimb::TeleportToNextSim => {
                            player.tracked.stand_at(BEFORE_WALL);
                            hand_over(&mut player, &scripts);
                        }
                        InClimb::NextSimThenTeleport => {
                            hand_over(&mut player, &scripts);
                            player.tracked.stand_at(BEFORE_WALL);
                        }
                    }
                }
                let climbs = counter == CLIMB_AT;
                let (controls, before) = if climbs {
                    (&jump, &rest)
                } else if meets == InClimb::ForwardKey && counter > CLIMB_AT {
                    (&forward, &forward)
                } else {
                    (&rest, &rest)
                };
                let view = [EAST_RAD, 0.0];
                let mut record =
                    InputRecord::frame(counter, FRAME_S, view, camera, controls, before);
                if climbs {
                    let mut climb = [0; AFTER_POSITION_LEN];
                    climb[0] = MANTLE_LOW;
                    record.after_position = Some((MANTLE, climb));
                    record.bit_0 = record.bit_0.map(|flags| flags | MAY_MANTLE);
                }
                let input = CharacterInput {
                    intent: Intent::default(),
                    yaw: EAST_RAD,
                    dt_s: FRAME_S,
                };
                let facts = RecordFacts {
                    record: &record,
                    counter,
                    frame_s: FRAME_S,
                    clock_ms: (NOW, NOW),
                    at_ms: (NOW, NOW),
                    vitals: &vitals,
                    world: &around,
                    sea_level_m: SEA_M,
                };
                let ran = run_body(
                    (&scripts, &data, &content),
                    (entity, &mut player),
                    &among,
                    facts,
                    input,
                );
                let through = matches!(player.script.level_pass, LevelPass::Open(_));
                (ran.tracked.position, through)
            })
            .collect()
    }

    /// a climb goes through the level by its clip alone: the keys take the body no further, and the
    /// next sim goes on with it. at its end the level holds the body again
    #[test]
    fn a_climb_goes_through_the_level_by_its_clip_to_its_end() {
        let climb = climbed(InClimb::Nothing);
        let climbs = climb.iter().skip_while(|(_, through)| !through);
        let records = climbs.take_while(|(_, through)| *through).count();
        let end = usize::from(CLIMB_AT) - 1 + records;
        assert!(records > usize::from(MEETS_AT), "{climb:?}");
        assert!(climb[end..].iter().all(|(_, through)| !through));
        assert!(climb[end].0.x > FACE_X, "{:?}", climb[end]);
        assert_eq!(climbed(InClimb::ForwardKey)[..end], climb[..end]);
        assert_eq!(climbed(InClimb::NextSim), climb);
    }

    /// a move by the server shuts the level also when the next sim takes the player before or after
    /// it: the body goes as with no handoff
    #[test]
    fn a_climb_that_the_server_moved_stays_shut_at_the_next_sim() {
        let moved = climbed(InClimb::Teleport);
        for meets in [InClimb::TeleportToNextSim, InClimb::NextSimThenTeleport] {
            assert_eq!(climbed(meets), moved, "{meets:?}");
        }
    }

    /// a hit, a death and a move by the server shut the level for the body in the same record. the
    /// body that the hit or the death leaves in the wall's edge does not stay in it
    #[test]
    fn a_broken_climb_meets_the_level_at_once() {
        const LEAST_IN_WALL_M: f32 = 0.05;
        const CLOSE_M: f32 = 0.003;
        let met = usize::from(CLIMB_AT + MEETS_AT) - 1;
        for meets in [InClimb::Hit, InClimb::Death, InClimb::Teleport] {
            let climb = climbed(meets);
            assert!(climb[met - 1].1, "{meets:?}: {:?}", climb[met - 1]);
            for (at, through) in &climb[met..] {
                assert!(!through && at.x < FACE_X, "{meets:?}: {at:?}, {through}");
            }
            if meets != InClimb::Teleport {
                let deep_m = |(at, _): &(Position, bool)| at.x + PLAYER_RADIUS_M - FACE_X;
                let deep = climb[met - 1..].iter().map(deep_m).collect::<Vec<_>>();
                assert!(deep[0] > LEAST_IN_WALL_M, "{meets:?}: {deep:?}");
                assert!(deep[deep.len() - 1] < CLOSE_M, "{meets:?}: {deep:?}");
            }
        }
    }

    /// A player climbed the town wall of Monarch's Bluffs live (2026-12-08 18:32:05 UTC, record
    /// 2138): the client played `Mantle_High` (2264) from the ground. The top's standing space
    /// moves into the wall's face (Observed: `FUN_14415f540` gives `FUN_144168a60` the face's
    /// normal, negated); along the body's own way one side sample fell in a 3.5 cm crack of the
    /// top, ours found no mantle and jumped (1207), then climbed a record late from the jump.
    /// The top slopes up from the face to 125.8 m a metre ahead: the mantle ends on the ledge its
    /// last sphere touches (Observed: `FUN_14415f540`), under that height.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_town_wall_a_player_climbed_live_holds_a_mantle() {
        use nw_sim_core::movement::Position;
        use nw_sim_core::traversal::TraversalFacts;
        const FEET: Position = Position {
            x: 7_294.401,
            y: 3_757.996_6,
            z: 123.311_07,
        };
        const YAW: f32 = 3.124;
        const WALL_TOP_M: f32 = 125.8;
        let (ground, _) = nw_sim_core::test_support::installed_player_ground(
            nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
        );
        let way = [-YAW.sin(), YAW.cos()];
        let mantle = TraversalFacts::ahead(&ground, FEET, way)
            .mantle
            .expect("the wall holds a mantle");
        assert!(
            FEET.z + mantle.rise_m < WALL_TOP_M,
            "the mantle ends on the ledge: {mantle:?}"
        );
    }

    /// the client steps up a rock whose face leans back 25 degrees (client trace of 2026-12-24,
    /// 02:23:39 to 02:23:58 UTC): the places are the client's in the record before its step-up,
    /// the tops what the level has there. ours took only a face within 10 degrees of upright, slid
    /// down the rock and jumped
    #[cfg(feature = "local-data")]
    #[test]
    fn a_leaning_rock_holds_the_step_ups_of_the_client() {
        use nw_sim_core::movement::Position;
        use nw_sim_core::traversal::TraversalFacts;
        const CLOSE_M: f32 = 0.03;
        /// the record before the step-up, its place and view yaw, and the top over the feet, m
        const RECORDS: [(u16, [f32; 3], f32, f32); 6] = [
            (15_448, [7_803.839, 3_670.742, 185.335], -2.622, 0.63),
            (15_454, [7_803.944, 3_670.798, 185.337], -2.622, 0.64),
            (15_457, [7_803.848, 3_670.923, 184.977], -2.623, 0.97),
            (15_550, [7_804.464, 3_671.288, 185.052], -2.601, 0.96),
            (15_821, [7_804.47, 3_671.354, 184.925], -2.529, 1.09),
            (16_018, [7_805.564, 3_671.858, 185.438], -2.530, 0.67),
        ];
        let (ground, _) = nw_sim_core::test_support::installed_player_ground(
            nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
        );
        for (record, [x, y, z], yaw, top_m) in RECORDS {
            let facts =
                TraversalFacts::ahead(&ground, Position { x, y, z }, [-yaw.sin(), yaw.cos()]);
            let rise_m = facts.step_up.map(|ledge| ledge.rise_m);
            assert!(
                rise_m.is_some_and(|rise_m| (rise_m - top_m).abs() < CLOSE_M),
                "record {record}: {rise_m:?}, the top is {top_m} m up"
            );
        }
    }

    /// The client's body faces the wall as a climb starts. The yaws are the client's own trace
    /// after the first record of two mantles and a step-up (live 2026-12-22 18:37:11 UTC, record
    /// 4181; 2026-12-19, record 15101 at 04:18:44 UTC and record 3323 at 04:03:08 UTC).
    #[cfg(feature = "local-data")]
    #[test]
    fn a_climb_faces_the_wall_as_on_the_client() {
        use nw_formats::mannequin_motion::Traversal;
        use nw_sim_core::movement::Position;
        use nw_sim_core::steering::yaw_gap;
        use nw_sim_core::traversal::TraversalFacts;
        /// The feet and the yaw before the climb, its kind and the yaw after its first record.
        const CLIMBS: [([f32; 3], f32, Traversal, f32); 3] = [
            (
                [7_369.003, 3_747.562, 112.002],
                -3.136,
                Traversal::Mantle,
                2.914,
            ),
            (
                [9_209.538, 956.46, 65.275],
                2.977_6,
                Traversal::Mantle,
                3.091_2,
            ),
            (
                [7_183.023, 3_110.954, 40.132],
                2.329_9,
                Traversal::StepUp,
                2.724_7,
            ),
        ];
        /// The place is rounded to 1 mm and the angle travels as 16 bits.
        const TOLERANCE_RAD: f32 = 0.01;
        let (ground, _) = nw_sim_core::test_support::installed_player_ground(
            nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
        );
        for ([x, y, z], yaw, kind, faces) in CLIMBS {
            let ledge = TraversalFacts::ahead(&ground, Position { x, y, z }, yaw_axes(yaw).0)
                .of(kind)
                .unwrap_or_else(|| panic!("no {kind:?} at {x}, {y}"));
            let [into_x, into_y] = ledge.into_face;
            let wall = (-into_x).atan2(into_y);
            assert!(
                yaw_gap(wall, faces).abs() < TOLERANCE_RAD,
                "{kind:?} at {x}, {y}: {wall} for {faces}"
            );
        }
    }

    /// A climb's search goes along the script's own velocity on the ground, and along the body
    /// when there is none (`FUN_1441651a0`): a jump straight up looks ahead.
    #[test]
    fn a_climb_s_search_goes_along_the_script_s_velocity() {
        const SPEED_MPS: f32 = 5.5;
        const RISE_MPS: f32 = 3.0;
        let east = climb_way([SPEED_MPS, 0.0, RISE_MPS], 0.0);
        assert!((east[0] - 1.0).abs() < f32::EPSILON && east[1].abs() < f32::EPSILON);
        let yaw = std::f32::consts::FRAC_PI_2;
        assert_eq!(climb_way([0.0, 0.0, RISE_MPS], yaw), yaw_axes(yaw).0);
    }

    /// Live 2026-12-22 18:37:09.958 UTC, record 4126: the client fell past a ledge in its jump
    /// (state 13), named no climb and did none. In record 4127, 0.2 m on, it named a mantle and
    /// played `Mantle_Low` (2901).
    #[cfg(feature = "local-data")]
    #[test]
    fn a_ledge_the_client_did_not_take_is_no_climb() {
        use nw_messages::client_input::AFTER_POSITION_LEN;
        const MANTLE: u8 = 2;
        const FEET: Position = Position {
            x: 7_369.385,
            y: 3_748.018,
            z: 112.039,
        };
        const YAW: f32 = 2.80;
        let (ground, _) = nw_sim_core::test_support::installed_player_ground(
            nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
        );
        let way = yaw_axes(YAW).0;
        assert!(
            TraversalFacts::ahead(&ground, FEET, way).mantle.is_some(),
            "the ledge is there"
        );
        let mut record = InputRecord::default();
        assert_eq!(
            named_climb(&record, &ground, FEET, way),
            TraversalFacts::default()
        );
        record.after_position = Some((MANTLE, [0; AFTER_POSITION_LEN]));
        let named = named_climb(&record, &ground, FEET, way);
        assert!(named.mantle.is_some() && named.step_up.is_none() && named.vault.is_none());
    }

    /// Live 2026-12-09 (player record 5419 at 20:38:46 UTC, 7756 at 20:40:04 UTC): the server's
    /// body met a ledge first and slid along it, and its detection looked along the slide. The
    /// client mantled into the face along its keys; the server jumped and pulled it back down.
    /// Along the keys each ledge holds a mantle, along the slide the first holds none.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_ledges_a_player_mantled_live_while_the_server_slid_hold_a_mantle_along_the_keys() {
        use nw_sim_core::movement::Position;
        use nw_sim_core::traversal::TraversalFacts;
        /// Server feet, the record's view yaw, and the slide's way (none: the slide ran along
        /// the keys there).
        const LEDGES: [(Position, f32, Option<[f32; 2]>); 2] = [
            (
                Position {
                    x: 7_339.458_5,
                    y: 3_777.312_7,
                    z: 122.886_12,
                },
                3.099_564,
                Some([-1.0, 0.0]),
            ),
            (
                Position {
                    x: 7_295.922,
                    y: 3_746.883,
                    z: 126.524_96,
                },
                -1.567_585,
                None,
            ),
        ];
        let (ground, _) = nw_sim_core::test_support::installed_player_ground(
            nw_world::dungeon_scripts::OPEN_WORLD_LEVEL,
        );
        for (feet, yaw, slide) in LEDGES {
            let keys_way = [-yaw.sin(), yaw.cos()];
            assert!(
                TraversalFacts::ahead(&ground, feet, keys_way)
                    .mantle
                    .is_some(),
                "{feet:?} holds a mantle along the keys"
            );
            if let Some(slide) = slide {
                assert!(
                    TraversalFacts::ahead(&ground, feet, slide).mantle.is_none(),
                    "{feet:?} holds none along the slide"
                );
            }
        }
    }
}
