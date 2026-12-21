// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's Slayer script as the server runs it: [`RunnerTemplate`] holds the script template
//! that the client's code built once, [`PlayerRunner`] is one player's own copy, and
//! [`PlayerRunner::step`] runs one input record on it. The record and the server's values of the
//! player go in ([`RunnerFacts`]); what the layers play and what the script asked of the server
//! come out ([`RunnerStep`]).

use std::sync::Arc;

use nw_content::gameplay_config::KeyStack;
use nw_content::player_script::PlayerScript;
use nw_messages::InputRecord;
use nw_messages::client_input::ClientInputMsg;

use super::MachineError;
use super::abilities;
use super::buses::PlayerBuses;
use super::components::{
    ComponentTables, PlayerCooldowns, PlayerHit, PlayerState, set_cooldowns, set_hit, set_state,
    set_tables,
};
use super::layers::{Layer, layers, update};
use super::machine::Machine;
use super::motion::{self, ScriptMotion, take_motion};
use super::player::{
    CollisionIgnores, HandMaps, HeldStatusEffect, PlayerBody, PlayerGear, PlayerHost,
    PlayerObjects, StatusEffectEnd, collision_ignores, hand_maps, make_player, marker, set_body,
    set_builder, set_gear, set_input, tag,
};
use super::steps::{StepEvent, take_steps};
use super::template::build_template;
use crate::character::CapsuleShape;

/// The number of an input's newest record.
const NEWEST_RECORD: usize = 0;

/// The script template of every player, with what all players share.
#[derive(Clone)]
pub struct RunnerTemplate {
    machine: Machine<'static, PlayerHost>,
    inputs: Vec<String>,
    stack_config: KeyStack,
    tables: Arc<ComponentTables>,
}

impl RunnerTemplate {
    /// Builds the template of `script` with the client's own code. `inputs` are the client's
    /// input actions by number, `stack_config` the remote config the server gives the client,
    /// `tables` the rows its components look up.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the client's code fails.
    pub fn new(
        script: &'static PlayerScript,
        inputs: Vec<String>,
        stack_config: KeyStack,
        tables: Arc<ComponentTables>,
    ) -> Result<Self, MachineError> {
        let host = PlayerHost::new(0, &inputs, stack_config.clone());
        let mut machine = Machine::new(script, host)?;
        build_template(&mut machine)?;
        Ok(Self {
            machine,
            inputs,
            stack_config,
            tables,
        })
    }

    /// The runner of the player whose main entity is `entity`, with `body` and `gear`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the client's code fails.
    pub fn player(
        &self,
        entity: u64,
        body: &PlayerBody,
        gear: &PlayerGear,
    ) -> Result<PlayerRunner, MachineError> {
        let mut machine = self.machine.clone();
        machine.host = PlayerHost::new(entity, &self.inputs, self.stack_config.clone());
        set_tables(&mut machine.host, Arc::clone(&self.tables));
        let objects = make_player(&mut machine, body, gear)?;
        motion::make(&mut machine.host, &objects)?;
        abilities::make(&mut machine, &objects)?;
        Ok(PlayerRunner { machine, objects })
    }
}

/// The server's values of a player for one input record.
#[derive(Debug, Clone)]
pub struct RunnerFacts<'a> {
    /// The control byte of its status effects ([`super::CONTROL_FREE`]: none holds it back).
    pub control: u8,
    /// Its body before the record.
    pub body: PlayerBody,
    /// Its gear.
    pub gear: &'a PlayerGear,
    /// Its vitals, gauges and windows.
    pub state: PlayerState,
    /// Its cooldowns.
    pub cooldowns: PlayerCooldowns,
    /// Its abilities, modes and options.
    pub buses: PlayerBuses,
    /// The status effects it holds.
    pub status_effects: Vec<HeldStatusEffect>,
    /// The hit it took since the last record.
    pub hit: Option<&'a PlayerHit>,
    /// Its camp builder state (`playerBuilderState`).
    pub builder: u8,
}

/// What one input record left.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerStep {
    /// What each layer plays.
    pub layers: Vec<Layer>,
    /// How the script moves and turns the body.
    pub motion: ScriptMotion,
    /// What the script asked of the server, in order.
    pub events: Vec<StepEvent>,
    /// The CRC-32 of the id of each status effect the script put on, in order.
    pub status_effects: Vec<u32>,
    /// The status effect ends the script asked for, in order.
    pub status_effect_ends: Vec<StatusEffectEnd>,
    /// The slot maps, with the hand changes of the script.
    pub hands: HandMaps,
    /// What the body does not collide with.
    pub ignores: CollisionIgnores,
    /// The shape of the body.
    pub shape: CapsuleShape,
}

/// One player's script.
#[derive(Clone)]
pub struct PlayerRunner {
    machine: Machine<'static, PlayerHost>,
    objects: PlayerObjects,
}

impl PlayerRunner {
    /// Runs input record `record`, `frame_s` seconds long, with the server's `facts` of the
    /// player.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the record cannot be read or the client's code fails.
    pub fn step(
        &mut self,
        record: &InputRecord,
        frame_s: f32,
        facts: RunnerFacts<'_>,
    ) -> Result<RunnerStep, MachineError> {
        let Self { machine, objects } = self;
        set_body(&mut machine.host, objects, &facts.body)?;
        motion::reset(&mut machine.host, objects, facts.body.yaw)?;
        set_gear(machine, objects, facts.gear)?;
        set_builder(&mut machine.host, objects, facts.builder)?;
        set_state(&mut machine.host, &objects.components, facts.state)?;
        set_hit(&mut machine.host, &objects.components, facts.hit)?;
        set_cooldowns(&mut machine.host, facts.cooldowns);
        machine.host.set_buses(facts.buses)?;
        machine.host.set_status_effects(facts.status_effects);
        let input = ClientInputMsg::history(vec![record.clone()]);
        set_input(machine, objects, &input, NEWEST_RECORD, facts.control)?;
        update(machine, objects.instance, frame_s)?;
        Ok(RunnerStep {
            layers: layers(machine, objects.instance, objects.ctx)?,
            motion: take_motion(machine, objects, frame_s)?,
            events: take_steps(&mut machine.host),
            status_effects: machine.host.take_status_effects(),
            status_effect_ends: machine.host.take_status_effect_ends(),
            hands: hand_maps(machine, objects)?,
            ignores: collision_ignores(machine, objects)?,
            shape: machine.host.shape(),
        })
    }

    /// Whether the script's tag `bit` is set.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the client's code fails.
    pub fn tag(&mut self, bit: u32) -> Result<bool, MachineError> {
        tag(&mut self.machine, &self.objects, bit)
    }

    /// Whether the script's sequence marker `bit` is set.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the client's code fails.
    pub fn marker(&mut self, bit: u32) -> Result<bool, MachineError> {
        marker(&mut self.machine, &self.objects, bit)
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use std::sync::OnceLock;

    use nw_content::layout::repo_layout;
    use nw_content::player_abilities::PlayerAbilities;
    use nw_messages::client_keys::{ClientControls, ClientKey, InputDevice};

    use super::super::CONTROL_FREE;
    use super::super::components::{Gauge, PlayerVitals};
    use super::super::layers::local_data_tests::BODY;
    use super::*;

    const PLAYER_ENTITY: u64 = 0x5489_ec38_c63e_125b;
    const FRAME_S: f32 = 1.0 / 30.0;

    static TEMPLATE: OnceLock<RunnerTemplate> = OnceLock::new();

    fn template() -> &'static RunnerTemplate {
        TEMPLATE.get_or_init(|| {
            let script = Box::leak(Box::new(PlayerScript::load(&repo_layout()).unwrap()));
            let inputs = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
            RunnerTemplate::new(script, inputs, KeyStack::default(), Arc::default()).unwrap()
        })
    }

    /// The body of a player who stands on flat ground after `motion` ran a record.
    fn moved(body: &PlayerBody, motion: &ScriptMotion) -> PlayerBody {
        let velocity: [f32; 3] = std::array::from_fn(|axis| {
            motion.asked_mps.map_or(0.0, |asked| asked[axis]) + motion.added_mps[axis]
        });
        PlayerBody {
            place: std::array::from_fn(|axis| body.place[axis] + velocity[axis] * FRAME_S),
            velocity,
            output_velocity: velocity,
            moved_velocity: velocity,
            yaw: motion.yaw_rad,
            ..*body
        }
    }

    /// A living player with full gauges and `gear` that holds each of `keys` for its records,
    /// record after record: what each record left.
    fn play(gear: &PlayerGear, keys: &[(u16, &[ClientKey])]) -> Vec<RunnerStep> {
        const HEALTH: f32 = 100.0;
        const FULL: Gauge = Gauge {
            now: 100.0,
            most: 100.0,
        };
        let mut runner = template().player(PLAYER_ENTITY, &BODY, gear).unwrap();
        let mut body = BODY;
        let mut before = ClientControls::new(InputDevice::Keys);
        let records = keys
            .iter()
            .flat_map(|(records, held)| std::iter::repeat_n(*held, usize::from(*records)));
        (1..)
            .zip(records)
            .map(|(counter, held)| {
                let controls = ClientControls::new(InputDevice::Keys).with_keys(held);
                let record = InputRecord::of_controls(counter, &controls, &before);
                before = controls;
                let facts = RunnerFacts {
                    control: CONTROL_FREE,
                    body,
                    gear,
                    state: PlayerState {
                        vitals: PlayerVitals {
                            health: HEALTH,
                            max_health: HEALTH,
                            ..PlayerVitals::default()
                        },
                        stamina: FULL,
                        mana: FULL.now,
                        ..PlayerState::default()
                    },
                    cooldowns: PlayerCooldowns::default(),
                    buses: PlayerBuses::default(),
                    status_effects: Vec::new(),
                    hit: None,
                    builder: nw_messages::BUILDER_IDLE,
                };
                let step = runner
                    .step(&record, FRAME_S, facts)
                    .unwrap_or_else(|error| panic!("record {counter} ({held:?}): {error}"));
                body = moved(&body, &step.motion);
                step
            })
            .collect()
    }

    /// A living player with no gear that presses no key plays the idle of a sheathed player,
    /// record after record (Observed on the wire: `31/1081`, one more than each number).
    #[test]
    fn a_player_with_no_key_stands_record_after_record() {
        const RECORDS: u16 = 30;
        const IDLE_STATE: u32 = 30;
        const IDLE: u32 = 1080;
        for (number, step) in (1..).zip(play(&PlayerGear::default(), &[(RECORDS, &[])])) {
            let body = step.layers[0];
            assert_eq!(body.state, Some(IDLE_STATE), "record {number}");
            assert_eq!(body.sequence, Some(IDLE), "record {number}");
        }
    }
}
