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
use super::animations::clip_step;
use super::buses::PlayerBuses;
use super::components::{
    ComponentTables, PlayerCooldowns, PlayerHit, PlayerState, set_cooldowns, set_hit, set_state,
    set_tables,
};
use super::layers::{Layer, layers, update};
use super::machine::Machine;
use super::motion::{self, ClipStep, ScriptMotion, take_motion};
use super::player::{
    CollisionIgnores, HandMaps, HeldStatusEffect, PlayerBody, PlayerGear, PlayerHost,
    PlayerObjects, StatusEffectEnd, collision_ignores, hand_maps, make_player, marker, set_body,
    set_builder, set_gear, set_input, tag,
};
use super::steps::{StepEvent, take_steps};
use super::template::{build_template, make_sequence_times};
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
        let template = build_template(&mut machine)?;
        let animations = super::animations::make(&mut machine.host)?;
        make_sequence_times(&mut machine, template, animations)?;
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
    /// What the clip of [`ScriptMotion::clip`]'s layer did with the body.
    pub clip_step: ClipStep,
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
        let motion = take_motion(machine, objects, frame_s)?;
        let clip_step = match motion.clip {
            Some(clip) => clip_step(machine, objects.instance, clip.layer)?,
            None => ClipStep::default(),
        };
        Ok(RunnerStep {
            layers: layers(machine, objects.instance, objects.ctx)?,
            motion,
            clip_step,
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
    use nw_messages::alc::{DATA_BITS_ACTIVE, with_floor_bit};
    use nw_messages::client_input::InputPosition;
    use nw_messages::client_keys::{ClientControls, ClientKey, InputDevice};

    use super::super::CONTROL_FREE;
    use super::super::components::{Gauge, PlayerVitals};
    use super::super::hands::local_data_tests::has;
    use super::super::layers::local_data_tests::BODY;
    use super::super::player::local_data_tests::{MAIN_HAND_1, MAIN_HAND_2, gear};
    use super::super::steps::StepAction;
    use super::*;
    use crate::character::{FALL_GRAVITY_MPS2, SPRINT_SPEED_MPS};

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

    /// The body of a player over flat ground at height 0 after `step`, as the server moves it:
    /// the clip's root with its own lift, the keys, and gravity off the floor.
    fn moved(body: &PlayerBody, fall_mps: f32, step: &RunnerStep) -> (PlayerBody, f32) {
        let motion = &step.motion;
        let along = motion.body_step(
            step.clip_step,
            [body.velocity[0], body.velocity[1]],
            FRAME_S,
        );
        let lift_m = motion
            .clip
            .map_or(0.0, |clip| step.clip_step.local_m[2] * clip.scale[2]);
        let fall_mps = if motion.gravity > 0.0 && body.place[2] > 0.0 {
            fall_mps + motion.gravity * FALL_GRAVITY_MPS2 * FRAME_S
        } else {
            0.0
        };
        let height = (body.place[2] + lift_m + (motion.added_mps[2] - fall_mps) * FRAME_S).max(0.0);
        let went = [
            along.move_m[0] / FRAME_S,
            along.move_m[1] / FRAME_S,
            (height - body.place[2]) / FRAME_S,
        ];
        let body = PlayerBody {
            place: [
                body.place[0] + along.move_m[0],
                body.place[1] + along.move_m[1],
                height,
            ],
            data_bits: with_floor_bit(DATA_BITS_ACTIVE, height == 0.0),
            ground_distance_m: height,
            velocity: went,
            output_velocity: [went[0], went[1], 0.0],
            moved_velocity: went,
            yaw: along.yaw,
            ..*body
        };
        (body, fall_mps)
    }

    /// What one record left: the script's step, and the body after the server moved it.
    struct Record {
        step: RunnerStep,
        body: PlayerBody,
    }

    /// A living player with full gauges and `gear` that holds each of `keys` for its records,
    /// record after record: what each record left.
    fn play(gear: &PlayerGear, keys: &[(u16, &[ClientKey])]) -> Vec<Record> {
        const HEALTH: f32 = 100.0;
        const FULL: Gauge = Gauge {
            now: 100.0,
            most: 100.0,
        };
        let mut runner = template().player(PLAYER_ENTITY, &BODY, gear).unwrap();
        let mut body = PlayerBody {
            data_bits: with_floor_bit(DATA_BITS_ACTIVE, true),
            ..BODY
        };
        let mut fall_mps = 0.0;
        let mut gear = gear.clone();
        let mut before = ClientControls::new(InputDevice::Keys);
        let records = keys
            .iter()
            .flat_map(|(records, held)| std::iter::repeat_n(*held, usize::from(*records)));
        (1..)
            .zip(records)
            .map(|(counter, held)| {
                let controls = ClientControls::new(InputDevice::Keys).with_keys(held);
                let camera = InputPosition::from_metres(0.0, 0.0, 0.0).unwrap();
                let record =
                    InputRecord::frame(counter, FRAME_S, [0.0; 2], camera, &controls, &before);
                before = controls;
                let facts = RunnerFacts {
                    control: CONTROL_FREE,
                    body,
                    gear: &gear,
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
                (body, fall_mps) = moved(&body, fall_mps, &step);
                gear.active = step.hands.active;
                gear.sheathed = step.hands.sheathed;
                Record { step, body }
            })
            .collect()
    }

    /// The states and sequences of the layer, each once in the order they came.
    fn sequences(records: &[Record], layer: usize) -> Vec<(Option<u32>, Option<u32>)> {
        let mut played = records
            .iter()
            .map(|record| {
                let layer = record.step.layers[layer];
                (layer.state, layer.sequence)
            })
            .collect::<Vec<_>>();
        played.dedup();
        played
    }

    /// The base layer's sequences, each once in the order they came.
    fn base(records: &[Record]) -> Vec<u32> {
        sequences(records, 0)
            .into_iter()
            .filter_map(|(_, sequence)| sequence)
            .collect()
    }

    /// What the records asked the server for that `pick` takes, in order.
    fn asked<T>(records: &[Record], pick: impl Fn(&StepAction) -> Option<T>) -> Vec<T> {
        records
            .iter()
            .flat_map(|record| &record.step.events)
            .filter_map(|event| pick(&event.action))
            .collect()
    }

    /// The damage rows of the hits, each once in the order they came.
    fn hit_rows(records: &[Record]) -> Vec<u32> {
        let mut rows = asked(records, |action| match action {
            StepAction::Hit { damage, .. } => Some(damage.row),
            _ => None,
        });
        rows.dedup();
        rows
    }

    /// A living player with no gear that presses no key plays the idle of a sheathed player,
    /// record after record (Observed on the wire: `31/1081`, one more than each number).
    #[test]
    fn a_player_with_no_key_stands_record_after_record() {
        const RECORDS: u16 = 30;
        const IDLE_STATE: u32 = 30;
        const IDLE: u32 = 1080;
        for (number, record) in (1..).zip(play(&PlayerGear::default(), &[(RECORDS, &[])])) {
            let body = record.step.layers[0];
            assert_eq!(body.state, Some(IDLE_STATE), "record {number}");
            assert_eq!(body.sequence, Some(IDLE), "record {number}");
        }
    }

    const IDLE: u32 = 1080;
    const SPRINT_START: u32 = 2793;
    /// The records before a key goes down.
    const REST: (u16, &[ClientKey]) = (5, &[]);

    /// A held move key runs the player up to the retail sprint speed, and the stop after it
    /// brakes to a stand.
    #[test]
    fn a_held_move_key_runs_at_the_retail_speed() {
        const SPRINT_STOP: u32 = 1404;
        const RUN: usize = 40;
        const LEVEL_MPS: f32 = 0.001;
        let records = play(
            &PlayerGear::default(),
            &[REST, (RUN as u16, &[ClientKey::Forward]), (40, &[])],
        );
        assert_eq!(base(&records), [IDLE, SPRINT_START, SPRINT_STOP, IDLE]);
        let speed = |record: usize| records[record].body.velocity[1];
        let last_run = usize::from(REST.0) + RUN - 1;
        assert!((speed(last_run) - SPRINT_SPEED_MPS).abs() < LEVEL_MPS);
        assert!(speed(records.len() - 1).abs() < LEVEL_MPS);
    }

    /// A running jump rises as the retail server's own places did (the newchar capture, record
    /// 24186, from its first record off the floor to its top), then falls into the landing and
    /// the next run.
    #[test]
    fn a_running_jump_rises_as_in_retail() {
        const JUMP: u32 = 1207;
        const LAND: u32 = 788;
        const RETAIL_RISE_M: [f32; 3] = [0.172, 0.313, 0.455];
        const RETAIL_TOP_M: f32 = 0.982;
        const LEVEL_M: f32 = 0.02;
        const FORWARD_JUMP: &[ClientKey] = &[ClientKey::Forward, ClientKey::Jump];
        let records = play(
            &PlayerGear::default(),
            &[
                REST,
                (24, &[ClientKey::Forward]),
                (6, FORWARD_JUMP),
                (40, &[ClientKey::Forward]),
            ],
        );
        assert_eq!(
            base(&records),
            [IDLE, SPRINT_START, JUMP, LAND, SPRINT_START]
        );
        let heights: Vec<f32> = records.iter().map(|record| record.body.place[2]).collect();
        let rise = heights.iter().copied().filter(|height| *height > 0.0);
        for (ours, retail) in rise.zip(RETAIL_RISE_M) {
            assert!(
                (ours - retail).abs() < LEVEL_M,
                "{ours} m, retail {retail} m"
            );
        }
        let top = heights.iter().copied().fold(0.0, f32::max);
        assert!((top - RETAIL_TOP_M).abs() < LEVEL_M, "top {top} m");
    }

    /// A standing jump leaves the floor, comes back to it and ends in the idle.
    #[test]
    fn a_standing_jump_lands_in_the_idle() {
        const JUMP_STANDING: u32 = 685;
        let records = play(
            &PlayerGear::default(),
            &[REST, (2, &[ClientKey::Jump]), (60, &[])],
        );
        assert_eq!(base(&records), [IDLE, JUMP_STANDING, IDLE]);
        assert!(records.iter().any(|record| record.body.place[2] > 1.0));
        assert_eq!(records.last().unwrap().body.place[2], 0.0);
    }

    /// A dodge with no move key rolls back, pays its stamina once, and is immune for its start
    /// only.
    #[test]
    fn a_dodge_rolls_back_and_is_immune_until_it_ends() {
        const ROLL_BACK: u32 = 4876;
        const ROLL_M: f32 = 3.0;
        let records = play(
            &PlayerGear::default(),
            &[REST, (2, &[ClientKey::Dodge]), (30, &[])],
        );
        assert_eq!(base(&records), [IDLE, ROLL_BACK, IDLE]);
        let immune = asked(&records, |action| match action {
            StepAction::Immune(on, _) => Some(*on),
            _ => None,
        });
        assert_eq!(immune, [true, false]);
        let paid = asked(&records, |action| match action {
            StepAction::PayStamina { seconds, .. } => Some(*seconds),
            _ => None,
        });
        assert_eq!(paid, [None]);
        assert!(records.last().unwrap().body.place[1] < -ROLL_M);
    }

    const SWORD_IDLE: u32 = 4064;
    const CHARGE: u32 = 1220;
    const LIGHT: u32 = 462;
    const HEAVY: u32 = 2921;
    const LIGHT_ROW: u32 = 199_888_448;
    const HEAVY_ROW: u32 = 1_297_397_792;

    /// A short press of the attack key is one light attack, and a held key the charged heavy
    /// attack: the light attack never comes before it.
    #[test]
    fn a_short_press_is_light_and_a_held_key_is_heavy() {
        let sword = gear(MAIN_HAND_1);
        let light = play(&sword, &[REST, (3, &[ClientKey::Attack]), (60, &[])]);
        assert_eq!(base(&light), [SWORD_IDLE, CHARGE, LIGHT, SWORD_IDLE]);
        assert_eq!(hit_rows(&light), [LIGHT_ROW]);
        let heavy = play(&sword, &[REST, (30, &[ClientKey::Attack]), (60, &[])]);
        assert_eq!(base(&heavy), [SWORD_IDLE, CHARGE, HEAVY, SWORD_IDLE]);
        assert_eq!(hit_rows(&heavy), [HEAVY_ROW]);
    }

    /// A light attack with the key held again before its end goes into the second charge of the
    /// chain and its heavy attack.
    #[test]
    fn a_light_attack_chains_into_a_held_heavy_attack() {
        const SECOND_CHARGE: u32 = 5050;
        let records = play(
            &gear(MAIN_HAND_1),
            &[
                REST,
                (3, &[ClientKey::Attack]),
                (12, &[]),
                (30, &[ClientKey::Attack]),
                (50, &[]),
            ],
        );
        assert_eq!(
            base(&records),
            [SWORD_IDLE, CHARGE, LIGHT, SECOND_CHARGE, HEAVY, SWORD_IDLE]
        );
        assert_eq!(hit_rows(&records), [LIGHT_ROW, HEAVY_ROW]);
    }

    /// A held block raises the guard, holds it and lowers it with the key.
    #[test]
    fn a_held_block_guards_until_the_key_goes_up() {
        const UPPER: usize = 1;
        const BLOCK_STATE: Option<u32> = Some(36);
        const NO_UPPER: (Option<u32>, Option<u32>) = (Some(44), None);
        const RAISE: u32 = 4098;
        const HOLD: u32 = 1048;
        const LOWER: u32 = 3978;
        let records = play(
            &gear(MAIN_HAND_1),
            &[REST, (30, &[ClientKey::Block]), (4, &[])],
        );
        assert_eq!(
            sequences(&records, UPPER),
            [
                NO_UPPER,
                (BLOCK_STATE, Some(RAISE)),
                (BLOCK_STATE, Some(HOLD)),
                NO_UPPER,
                (NO_UPPER.0, Some(LOWER)),
            ]
        );
        let mut guards = asked(&records, |action| match action {
            StepAction::Guard(alias) => Some(alias.is_some()),
            _ => None,
        });
        guards.dedup();
        assert_eq!(guards, [true, false]);
    }

    /// The weapon keys change the hands: the other weapon comes out, and the sheathe key puts
    /// the drawn one away.
    #[test]
    fn the_weapon_keys_change_the_hands() {
        let sword = gear(MAIN_HAND_1);
        let after = |key: &[ClientKey]| {
            let records = play(&sword, &[REST, (2, key), (40, &[])]);
            records.last().unwrap().step.hands
        };
        let swapped = after(&[ClientKey::Weapon2]);
        assert!(!has(swapped.sheathed, MAIN_HAND_2));
        assert!(has(swapped.sheathed, MAIN_HAND_1));
        assert!(has(swapped.active, MAIN_HAND_2));
        let sheathed = after(&[ClientKey::Sheathe]);
        assert!(has(sheathed.sheathed, MAIN_HAND_1));
        assert!(has(sheathed.sheathed, MAIN_HAND_2));
    }
}
