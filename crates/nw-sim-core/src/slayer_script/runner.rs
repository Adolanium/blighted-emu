// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's Slayer script as the server runs it: [`RunnerTemplate`] holds the script template
//! that the client's code built once, [`PlayerRunner`] is one player's own copy, and
//! [`PlayerRunner::step`] runs one input record on it. The record and the server's values of the
//! player go in ([`RunnerFacts`]); what the layers play and what the script asked of the server
//! come out ([`RunnerStep`]).

pub mod calls;
mod carry;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use nw_content::gameplay_config::KeyStack;
use nw_content::player_script::PlayerScript;
use nw_messages::InputRecord;
use nw_messages::client_input::ClientInputMsg;

use super::MachineError;
use super::abilities;
use super::animations::clip_step;
use super::buses::PlayerBuses;
use super::components::{
    ComponentTables, GatheringWork, PlayerCooldowns, PlayerHit, PlayerState, SpellPlace,
    counts_hits, forget_hits, set_cooldowns, set_gathering, set_hit, set_state, set_tables,
};
use super::facets;
use super::layers::{Layer, layers, running_speed, update};
use super::machine::Machine;
use super::motion::{self, ClipStep, ScriptMotion, take_motion};
use super::player::{
    CollisionIgnores, HandMaps, HeldStatusEffect, PlayerBody, PlayerGear, PlayerHost,
    PlayerObjects, StatusEffectEnd, collision_ignores, condition, hand_maps, make_player, marker,
    set_body, set_body_slows, set_builder, set_gear, set_input, tag,
};
use super::spells::set_spell_place;
use super::steps::{StepEvent, body_slows, keeps_hit, take_steps};
use super::template::{build_template, make_sequence_times};
use super::value::Address;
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
        machine.share();
        Ok(Self {
            machine,
            inputs,
            stack_config,
            tables,
        })
    }

    /// The script table it runs.
    #[must_use]
    pub const fn script(&self) -> &'static PlayerScript {
        self.machine.script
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
        let condition_name = machine.host.object();
        Ok(PlayerRunner {
            machine,
            objects,
            condition_name,
        })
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
    /// The answer to the raycast the script asked for since the last record
    /// ([`super::steps::StepAction::AimSpell`], [`super::steps::StepAction::PlaceSpell`]).
    pub spell_place: Option<SpellPlace>,
    /// The work of the thing it gathers.
    pub gathering: GatheringWork,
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
    /// The round trip of its network ([`nw_messages::InputHead::round_trip`]).
    pub round_trip: Duration,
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
    /// How long the record is for the body, s: shorter while its attack waits for the round trip.
    pub body_s: f32,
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
    /// The name object its conditions are asked with.
    condition_name: Address,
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
        let Self {
            machine, objects, ..
        } = self;
        let slows = body_slows(machine, objects.instance)?;
        set_body(&mut machine.host, objects, &facts.body)?;
        let rotation = facts
            .body
            .rotation
            .unwrap_or_else(|| motion::rotation_of(facts.body.yaw));
        motion::reset(&mut machine.host, objects, rotation)?;
        set_gear(machine, objects, facts.gear)?;
        set_builder(&mut machine.host, objects, facts.builder)?;
        set_state(&mut machine.host, &objects.components, facts.state)?;
        set_gathering(&mut machine.host, &objects.components, facts.gathering)?;
        if let Some(place) = facts.spell_place {
            set_spell_place(&mut machine.host, place);
        }
        set_hit(&mut machine.host, &objects.components, facts.hit)?;
        set_cooldowns(&mut machine.host, facts.cooldowns);
        machine.host.set_buses(facts.buses)?;
        machine.host.set_status_effects(facts.status_effects);
        machine.host.round_trip = facts.round_trip;
        let input = ClientInputMsg::history(vec![record.clone()]);
        set_input(machine, objects, &input, NEWEST_RECORD, facts.control)?;
        set_body_slows(machine, objects, slows)?;
        facets::place_climb(machine, objects)?;
        update(machine, objects.instance, frame_s)?;
        if counts_hits(machine, &objects.components)? && !keeps_hit(machine, objects.instance)? {
            forget_hits(&mut machine.host, &objects.components)?;
        }
        let body_s = if slows {
            frame_s * running_speed(machine, objects.instance)?
        } else {
            frame_s
        };
        let motion = take_motion(machine, objects, slows, frame_s)?;
        let clip_step = match motion.clip {
            Some(clip) => clip_step(machine, objects.instance, clip.layer)?,
            None => ClipStep::default(),
        };
        Ok(RunnerStep {
            layers: layers(machine, objects.instance, objects.ctx)?,
            motion,
            clip_step,
            body_s,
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

    /// The conditions of `names` (CRC-32 of the lowercase names) that hold for the player while it
    /// holds the status effects `held`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the client's code fails.
    pub fn conditions(
        &mut self,
        names: &BTreeSet<u32>,
        held: Vec<HeldStatusEffect>,
    ) -> Result<BTreeSet<u32>, MachineError> {
        self.machine.host.set_status_effects(held);
        let mut holding = BTreeSet::new();
        for name in names {
            if condition(
                &mut self.machine,
                &self.objects,
                (self.condition_name, *name),
            )? {
                holding.insert(*name);
            }
        }
        Ok(holding)
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use std::collections::BTreeSet;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nw_content::ContentBundle;
    use nw_content::combat::CombatSource;
    use nw_content::fishing::FISHING_POLE_CLASS;
    use nw_content::gathering::Gatherables;
    use nw_content::layout::{PLAYER_BUILDS, repo_layout};
    use nw_content::player_abilities::PlayerAbilities;
    use nw_content::player_items::{PlayerItem, PlayerItems};
    use nw_content::status_effects::{
        JUMP_PADS_CATEGORY, JumpKind, JumpModifier, StatusEffectRules,
    };
    use nw_formats::objectstream::lowercase_crc32;
    use nw_formats::player_builds::{PlayerBuilds, WeaponMastery};
    use nw_messages::abilities::MAX_MAPPED_SLOTS;
    use nw_messages::alc::{DATA_BITS_ACTIVE, with_floor_bit};
    use nw_messages::client_input::{Bit8, GATHER_KIND, InputPosition, InteractionRequest};
    use nw_messages::client_keys::{ClientControls, ClientKey, InputDevice, JUMP_PAD_FLAG_BIT};
    use nw_messages::paperdoll::{SlotBits, slot};
    use nw_messages::wire::RAW_ID_LEN;
    use nw_messages::{ClientActivity, FishingState, Hands, PerformanceStage};

    use super::super::CONTROL_FREE;
    use super::super::buses::{Interaction, PlayerAbilities as AbilitiesOfPlayer, PlayerBuses};
    use super::super::components::{
        ComponentTables, Gauge, PlayerVitals, PredictedEffect, StatMultipliers,
    };
    use super::super::hands::local_data_tests::has;
    use super::super::items::{AmmoType, ItemFacts, ItemUse};
    use super::super::layers::local_data_tests::{BODY, script};
    use super::super::motion::BodyStep;
    use super::super::player::local_data_tests::{MAIN_HAND_1, MAIN_HAND_2, OFF_HAND_1, gear};
    use super::super::player::{PAPERDOLL_SWAPS_BARRED, WornItem};
    use super::super::steps::StepAction;
    use super::super::value::{BYTE, DWORD, QWORD, Value};
    use super::calls::{self, Start};
    use super::*;
    use crate::WaterDepth;
    use crate::character::{FALL_GRAVITY_MPS2, SPRINT_SPEED_MPS};

    const PLAYER_ENTITY: u64 = 0x5489_ec38_c63e_125b;
    const RECORDS_PER_S: u64 = 30;
    const MS_PER_S: u64 = 1_000;
    const FRAME_S: f32 = 1.0 / RECORDS_PER_S as f32;
    /// The effect a roll puts on its player at its end (`FUN_1423ed7d0`).
    const DODGE_END_EFFECT: u32 = 0xc372_dd6a;

    static TEMPLATE: OnceLock<RunnerTemplate> = OnceLock::new();

    fn template() -> &'static RunnerTemplate {
        TEMPLATE.get_or_init(|| {
            let inputs = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
            let tables = ComponentTables {
                predicted_effects: [(DODGE_END_EFFECT, PredictedEffect::default())].into(),
                ..ComponentTables::default()
            };
            RunnerTemplate::new(script(), inputs, KeyStack::default(), Arc::new(tables)).unwrap()
        })
    }

    /// The body of a player over flat ground at height 0 after `step`, as the server moves it:
    /// the clip's root with its own lift, the keys, and gravity off the floor.
    fn moved(body: &PlayerBody, step: &RunnerStep) -> PlayerBody {
        let RunnerStep {
            motion,
            body_s: frame_s,
            ..
        } = step;
        let frame_s = *frame_s;
        let BodyStep {
            rotation,
            step: along,
            own_mps,
            fall_mps,
        } = motion.body_step(step.clip_step, frame_s);
        let fall_mps = if along.gravity > 0.0 && body.place[2] > 0.0 {
            fall_mps + along.gravity * FALL_GRAVITY_MPS2 * frame_s
        } else {
            0.0
        };
        let height = (body.place[2] + along.lift_m - fall_mps * frame_s).max(0.0);
        let went = [
            along.move_m[0] / frame_s,
            along.move_m[1] / frame_s,
            (height - body.place[2]) / frame_s,
        ];
        PlayerBody {
            place: [
                body.place[0] + along.move_m[0],
                body.place[1] + along.move_m[1],
                height,
            ],
            data_bits: with_floor_bit(DATA_BITS_ACTIVE, height == 0.0),
            ground_distance_m: height,
            velocity: own_mps,
            fall_mps,
            output_velocity: [went[0], went[1], 0.0],
            moved_velocity: went,
            yaw: along.yaw,
            rotation: Some(rotation),
            ..*body
        }
    }

    /// What one record left: the script's step, and the body after the server moved it.
    struct Record {
        step: RunnerStep,
        body: PlayerBody,
    }

    /// What a player has besides its body while it plays its keys.
    #[derive(Debug, Clone)]
    struct Scene {
        gear: PlayerGear,
        abilities: AbilitiesOfPlayer,
        state: PlayerState,
        /// The hits it takes, each with the record it takes it in.
        hits: Vec<(u16, PlayerHit)>,
        /// What the client's own code starts on the base layer, and before which record.
        start: Option<(u16, Start)>,
        /// Its records say that it holds a jump pad's effect.
        says_jump_pad: bool,
        /// The effects it holds from its first record.
        holds: Vec<HeldStatusEffect>,
        /// The effects the server puts on it when the script asks.
        effects: Option<&'static StatusEffectRules>,
        /// What a spell it casts tells it in the next record.
        spell_says: Option<u32>,
        /// The work of the thing it gathers from its first record.
        gathering: Option<GatheringWork>,
        /// The kind of the interaction it has from its first record.
        interacts: Option<u8>,
        /// The record in which it presses an input besides its keys, and the input's number.
        presses: Option<(u16, u32)>,
        /// The place its camera is locked on.
        locked_on: Option<InputPosition>,
        /// The fishing states the server gives it, each from its record on, with the gear it then
        /// has.
        fishing: Vec<(u16, FishingState, PlayerGear)>,
        /// The round trip of its network.
        round_trip: Duration,
        /// How long each record is, seconds.
        frame_s: f32,
        /// The record before which it changes the sim.
        next_sim_at: Option<u16>,
    }

    /// The effects a player of a scene holds, with the record in which each is over.
    struct HeldEffects(Vec<(HeldStatusEffect, Option<u64>)>);

    impl HeldEffects {
        /// Those the player holds in the record `counter`.
        fn at(&mut self, counter: u16) -> Vec<HeldStatusEffect> {
            let counter = u64::from(counter);
            self.0
                .retain(|(_, ends)| ends.is_none_or(|ends| counter <= ends));
            for (effect, ends) in &mut self.0 {
                effect.over = *ends == Some(counter);
            }
            self.0.iter().map(|(effect, _)| effect.clone()).collect()
        }

        /// What the script asked for in the record `counter`.
        fn change(&mut self, rules: &StatusEffectRules, counter: u16, step: &RunnerStep) {
            for rule in step.status_effects.iter().filter_map(|id| rules.get(*id)) {
                if rule.instant {
                    continue;
                }
                let ends = rule
                    .duration_ms
                    .map(|ms| u64::from(counter) + (ms * RECORDS_PER_S + MS_PER_S / 2) / MS_PER_S);
                match self.0.iter_mut().find(|(held, _)| held.id == rule.crc) {
                    Some((held, until)) => {
                        held.stacks = (held.stacks + 1).min(rule.stack_max.max(1));
                        *until = ends;
                    }
                    None => {
                        let categories = rule.categories.iter();
                        let effect = HeldStatusEffect {
                            id: rule.crc,
                            categories: categories.map(|name| lowercase_crc32(name)).collect(),
                            stacks: 1,
                            jump: rule.jump,
                            over: false,
                        };
                        self.0.push((effect, ends));
                    }
                }
            }
            for end in &step.status_effect_ends {
                self.0.retain_mut(|(held, _)| {
                    if held.id != end.id {
                        return true;
                    }
                    held.stacks -= 1;
                    end.one_stack && held.stacks > 0
                });
            }
        }
    }

    impl Default for Scene {
        /// A living player with full gauges.
        fn default() -> Self {
            const FULL: Gauge = Gauge {
                now: 100.0,
                most: 100.0,
            };
            Self {
                gear: PlayerGear::default(),
                abilities: AbilitiesOfPlayer::default(),
                state: PlayerState {
                    vitals: PlayerVitals {
                        health: FULL.now,
                        max_health: FULL.most,
                        ..PlayerVitals::default()
                    },
                    stamina: FULL,
                    mana: FULL,
                    ..PlayerState::default()
                },
                hits: Vec::new(),
                start: None,
                gathering: None,
                interacts: None,
                presses: None,
                locked_on: None,
                says_jump_pad: false,
                holds: Vec::new(),
                effects: None,
                spell_says: None,
                fishing: Vec::new(),
                round_trip: Duration::ZERO,
                frame_s: FRAME_S,
                next_sim_at: None,
            }
        }
    }

    /// Each byte of the id of the thing a player of a scene gathers.
    const GATHERED: u8 = 0x5b;

    /// A living player with full gauges and `gear` that holds each of `keys` for its records,
    /// record after record: what each record left.
    fn play(gear: &PlayerGear, keys: &[(u16, &[ClientKey])]) -> Vec<Record> {
        let scene = Scene {
            gear: gear.clone(),
            ..Scene::default()
        };
        play_scene(template(), &scene, keys).unwrap_or_else(|error| panic!("{error}"))
    }

    /// [`play`] of the player of `scene`.
    fn play_scene(
        template: &'static RunnerTemplate,
        scene: &Scene,
        keys: &[(u16, &[ClientKey])],
    ) -> Result<Vec<Record>, String> {
        let mut gear = scene.gear.clone();
        let mut runner = template.player(PLAYER_ENTITY, &BODY, &gear).unwrap();
        let mut body = PlayerBody {
            data_bits: with_floor_bit(DATA_BITS_ACTIVE, true),
            ..BODY
        };
        let mut before = ClientControls::new(InputDevice::Keys);
        let mut asks_for_ray = false;
        let holds = scene.holds.iter().cloned();
        let mut effects = HeldEffects(holds.map(|effect| (effect, None)).collect());
        let mut messages = Vec::new();
        let records = keys
            .iter()
            .flat_map(|(records, held)| std::iter::repeat_n(*held, usize::from(*records)));
        (1..)
            .zip(records)
            .map(|(counter, held)| {
                let mut controls = ClientControls::new(InputDevice::Keys).with_keys(held);
                if scene.gathering.is_some() {
                    controls = controls.with_activity(if counter == 1 {
                        ClientActivity::Interaction
                    } else {
                        ClientActivity::Gathering
                    });
                }
                let camera = InputPosition::from_metres(0.0, 0.0, 0.0).unwrap();
                let mut record = InputRecord::frame(
                    counter,
                    scene.frame_s,
                    [0.0; 2],
                    camera,
                    &controls,
                    &before,
                );
                if let Some(kind) = scene.interacts {
                    let request = InteractionRequest {
                        target: [GATHERED; RAW_ID_LEN],
                        target_entity: u64::from(GATHERED),
                        interaction: u64::from(GATHERED),
                        kind,
                        gatherable: None,
                    };
                    record.bit_8 = Some(Bit8::of_interaction(request, &[]).unwrap());
                }
                if let Some((_, input)) = scene.presses.filter(|(from, _)| *from == counter) {
                    record.slots.set_input(input);
                }
                if scene.says_jump_pad {
                    record.bit_0 = record.bit_0.map(|flags| flags | 1 << JUMP_PAD_FLAG_BIT);
                }
                if let Some(target) = scene.locked_on {
                    record.bit_0 = record.bit_0.map(|flags| flags | CAMERA_LOCKED);
                    record.row_3_position = Some(target);
                }
                before = controls;
                let mut state = scene.state;
                let given = scene.fishing.iter().rfind(|(from, ..)| *from <= counter);
                if let Some((from, fishing, now_has)) = given {
                    state.fishing = *fishing;
                    if *from == counter {
                        gear = now_has.clone();
                    }
                }
                let facts = RunnerFacts {
                    control: CONTROL_FREE,
                    body: PlayerBody {
                        state_number: counter,
                        ..body
                    },
                    gear: &gear,
                    state,
                    spell_place: asks_for_ray.then_some(SpellPlace::Passed),
                    gathering: scene.gathering.unwrap_or_default(),
                    cooldowns: PlayerCooldowns::default(),
                    buses: PlayerBuses {
                        abilities: scene.abilities.clone(),
                        ownership_messages: std::mem::take(&mut messages),
                        interaction: if scene.interacts.is_some() {
                            Interaction::Entity
                        } else {
                            Interaction::None
                        },
                        ..PlayerBuses::default()
                    },
                    status_effects: effects.at(counter),
                    hit: scene
                        .hits
                        .iter()
                        .find(|(record, _)| *record == counter)
                        .map(|(_, hit)| hit),
                    builder: nw_messages::BUILDER_IDLE,
                    round_trip: scene.round_trip,
                };
                if let Some((from, start)) = scene.start
                    && counter == from
                {
                    start
                        .on(&mut runner, 0.0)
                        .map_err(|error| format!("record {counter} (start): {error}"))?;
                }
                if scene.next_sim_at == Some(counter) {
                    runner = template
                        .pack(&runner)
                        .and_then(|packed| template.unpack(PLAYER_ENTITY, &packed))
                        .map_err(|error| format!("record {counter} (next sim): {error}"))?;
                }
                let step = runner
                    .step(&record, scene.frame_s, facts)
                    .map_err(|error| format!("record {counter} ({held:?}): {error}"))?;
                body = moved(&body, &step);
                gear.active = step.hands.active;
                gear.sheathed = step.hands.sheathed;
                if let Some(rules) = scene.effects {
                    effects.change(rules, counter, &step);
                }
                let casts = |event: &StepEvent| matches!(event.action, StepAction::Cast { .. });
                if step.events.iter().any(casts) {
                    messages.extend(scene.spell_says);
                }
                asks_for_ray = step.events.iter().any(|event| {
                    let action = &event.action;
                    matches!(action, StepAction::AimSpell(_) | StepAction::PlaceSpell(_))
                });
                Ok(Record { step, body })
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

    /// The base layer's sequence at each of its starts, as the server sends them.
    fn starts(records: &[Record]) -> Vec<u32> {
        let layers: Vec<Layer> = records.iter().map(|record| record.step.layers[0]).collect();
        let first = layers.first().and_then(|layer| layer.sequence);
        let again = layers
            .windows(2)
            .filter(|pair| pair[1].starts_after(&pair[0]));
        first
            .into_iter()
            .chain(again.filter_map(|pair| pair[1].sequence))
            .collect()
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

    /// The records from the start of a flinch (state 31 of layer 3) to its end, by the two started
    /// counters the server sends, as retail's: 16 records of `r_R0_F` in 7,558 of its 7,895 runs. The
    /// 198 runs of 11 records come from clients with records of 50 ms. The next hit starts it anew. A
    /// hit with no reaction (flag 8) picks no clip and ends in the next record: 226 retail runs of
    /// 228 with no clip and a known hit have that flag, and no run of 16 to 19 records has it.
    #[test]
    fn a_flinch_ends_in_the_record_of_retail() {
        const FLINCH_LAYER: usize = 3;
        const FLINCH: u32 = 31;
        const HIT_IN: u16 = 5;
        const NEXT_HIT_IN: u16 = 13;
        const RECORDS: u16 = 40;
        const SLOW_FRAME_S: f32 = 0.05;
        const GRIT: Gauge = Gauge {
            now: 5_000.0,
            most: 10_000.0,
        };
        let hit = |angle_deg: f32| PlayerHit {
            angle_deg,
            way: [0.0, 1.0, 0.0],
            ..PlayerHit::default()
        };
        let taking = |hits: Vec<(u16, PlayerHit)>| Scene {
            hits,
            ..Scene::default()
        };
        // each start of a flinch: its sequence and its records to the next start or the end
        let flinches = |scene: Scene| {
            let records = play_scene(template(), &scene, &[(RECORDS, &[])]).unwrap();
            let mut layers: Vec<_> = records
                .iter()
                .map(|record| record.step.layers[FLINCH_LAYER])
                .collect();
            layers.dedup_by_key(|layer| (layer.state, layer.started));
            layers
                .windows(2)
                .filter(|pair| pair[0].state == Some(FLINCH))
                .map(|pair| (pair[0].sequence, pair[1].started - pair[0].started))
                .collect::<Vec<_>>()
        };
        for (angle_deg, sequence) in [(0.0, 3316), (180.0, 1563), (90.0, 1552), (-90.0, 3412)] {
            for (frame_s, records) in [(FRAME_S, 16), (SLOW_FRAME_S, 11)] {
                let scene = Scene {
                    frame_s,
                    ..taking(vec![(HIT_IN, hit(angle_deg))])
                };
                assert_eq!(
                    flinches(scene),
                    [(Some(sequence), records)],
                    "{angle_deg} degrees, records of {frame_s} s"
                );
            }
        }
        let twice = vec![(HIT_IN, hit(0.0)), (NEXT_HIT_IN, hit(180.0))];
        assert_eq!(
            flinches(taking(twice)),
            [(Some(3316), NEXT_HIT_IN - HIT_IN), (Some(1563), 16)]
        );
        let no_reaction = PlayerHit {
            no_reaction: true,
            ..hit(0.0)
        };
        let quiet = taking(vec![(HIT_IN, no_reaction.clone())]);
        assert_eq!(flinches(quiet), [(None, 1)]);
        // retail: a `NoReaction` row cuts a flinch that plays (62 of 76), a hit that grit holds
        // does not (2 of 70). the cut one starts anew for one record with its old sequence still
        // named (62 of 62)
        let cut = taking(vec![(HIT_IN, hit(0.0)), (NEXT_HIT_IN, no_reaction.clone())]);
        assert_eq!(
            flinches(cut),
            [(Some(3316), NEXT_HIT_IN - HIT_IN), (Some(3316), 1)]
        );
        let held = PlayerHit {
            no_push: true,
            ..no_reaction
        };
        let mut gritty = taking(vec![(HIT_IN, hit(0.0)), (NEXT_HIT_IN, held)]);
        gritty.state.grit = GRIT;
        gritty.state.grit_active = true;
        assert_eq!(flinches(gritty), [(Some(3316), 16)]);
    }

    /// Live 2026-12-23 22:10:26: a rider changed the sim, its runner started anew there, and the
    /// client moved 3.3 m back.
    #[test]
    fn a_runner_goes_on_unchanged_on_the_next_sim() {
        const RUNS: u16 = 40;
        const CHANGES: [u16; 3] = [2, 12, 31];
        let keys: [(u16, &[ClientKey]); 3] = [REST, (RUNS, &[ClientKey::Forward]), REST];
        let scene = |next_sim_at| Scene {
            gear: gear(MAIN_HAND_1),
            next_sim_at,
            ..Scene::default()
        };
        let steps = |next_sim_at| -> Vec<RunnerStep> {
            play_scene(template(), &scene(next_sim_at), &keys)
                .unwrap_or_else(|error| panic!("{error}"))
                .into_iter()
                .map(|record| record.step)
                .collect()
        };
        let stayed = steps(None);
        for change in CHANGES {
            assert_eq!(
                steps(Some(change)),
                stayed,
                "changed before record {change}"
            );
        }
    }

    /// The 17 names of build 25810808 `AbilityData` `SlayerScriptCondition` and
    /// `PostHitSlayerScriptCondition`: the client's own code answers each. `BaseStacks`
    /// (`FUN_14182cdb0`) holds with the ability it asks for on, `WeaponHeldTenSeconds`
    /// (`FUN_141827f50`) not at a player's first record.
    #[test]
    fn the_script_answers_every_condition_of_the_perks() {
        const BASE_STACKS_ABILITY: &str = "AbilityTable_SetBonus_Enrage_Perk1_DmgBonus";
        const BASE_STACKS: &str = "SetBonus_Enrage1_BaseStacks";
        const HELD_LONG: &str = "WeaponHeldTenSeconds";
        const NAMES: [&str; 17] = [
            "ActiveWeapon_Blunderbuss",
            "ActiveWeapon_Not_Blunderbuss",
            "Dagger_FullComboFalse",
            "Dagger_FullComboTrue",
            "Dagger_NotHaveFinalAmbushUpgrade",
            "Hatchet_Berserk_ExtendDuration",
            "Healing_Cast",
            "MagicWeaponUnsheathed",
            "NonMagicWeaponUnsheathed",
            BASE_STACKS,
            "SetBonus_Enrage1_StacksTracker_FullStacks",
            "SetBonus_Enrage1_StacksTracker_NotFullStacks",
            "SetBonus_Enrage1_StacksTracker_NotFullStacks_SlowWeapon",
            "SetBonus_Enrage2_IncreasedStacks",
            "SetBonus_Enrage3_IncreasedStacks_Duration",
            "SetBonus_ProtectorsBlessing_FullStacks",
            HELD_LONG,
        ];
        let mut runner = template()
            .player(PLAYER_ENTITY, &BODY, &gear(MAIN_HAND_1))
            .unwrap();
        let names: BTreeSet<u32> = NAMES.map(lowercase_crc32).into();
        let mut holding = |on: Vec<u32>| {
            let abilities = AbilitiesOfPlayer {
                on,
                ..AbilitiesOfPlayer::default()
            };
            let buses = PlayerBuses {
                abilities,
                ..PlayerBuses::default()
            };
            runner.machine.host.set_buses(buses).unwrap();
            runner
                .conditions(&names, Vec::new())
                .unwrap_or_else(|error| panic!("{error}"))
        };
        let plain = holding(Vec::new());
        let stacked = holding(vec![lowercase_crc32(BASE_STACKS_ABILITY)]);
        assert!(!plain.contains(&lowercase_crc32(BASE_STACKS)));
        assert!(stacked.contains(&lowercase_crc32(BASE_STACKS)));
        assert!(!plain.contains(&lowercase_crc32(HELD_LONG)));
    }

    const IDLE: u32 = 1080;
    const SPRINT_START: u32 = 2793;
    /// The records before a key goes down.
    const REST: (u16, &[ClientKey]) = (5, &[]);

    /// The client's own limits of the swim run in the script, feet under the water in metres: in
    /// from 1.40 (`FUN_1421ad840`, `0x147fdfb34`), or from 1.20 (`0x14807fca0`) in a fall over a bed
    /// at least 1.40 down; out over 1.30 (`FUN_1421ad980`, `0x147f410f0`). Within 0.05
    /// (`0x147f410a4`) of a limit over the bed the client's record flag (`FUN_1448a9260`) decides.
    #[test]
    fn the_script_swims_by_the_client_s_own_limits() {
        const SWIM: u32 = 5;
        const SURFACE_M: f32 = 20.0;
        /// The bed is out of the ledge band.
        const DEEP_M: f32 = 6.0;
        const FALL_MPS: f32 = 4.0;
        const FRAME_US: u64 = 33_333;
        /// The records at each depth: more than a start of a state takes.
        const HELD: u16 = 20;
        // whether each record at each depth of `depths` swims, all in one play. a bed at
        // `bed_depth`, or at the feet
        let swims = |depths: &[f32], bed_depth: Option<f32>| -> Vec<Vec<bool>> {
            let gear = PlayerGear::default();
            let mut runner = template().player(PLAYER_ENTITY, &BODY, &gear).unwrap();
            let controls = ClientControls::new(InputDevice::Keys);
            let camera = InputPosition::from_metres(0.0, 0.0, 0.0).unwrap();
            let mut counter = 0;
            depths
                .iter()
                .map(|depth| {
                    let over_bed_m = bed_depth.map_or(0.0, |bed| bed - depth);
                    let one_record = |_| {
                        counter += 1;
                        let record = InputRecord::frame(
                            counter, FRAME_S, [0.0; 2], camera, &controls, &controls,
                        );
                        let facts = RunnerFacts {
                            control: CONTROL_FREE,
                            body: PlayerBody {
                                state_number: counter,
                                // the swim ends only after a while
                                time_anchor_us: BODY.time_anchor_us + u64::from(counter) * FRAME_US,
                                place: [0.0, 0.0, SURFACE_M - depth],
                                data_bits: with_floor_bit(DATA_BITS_ACTIVE, bed_depth.is_none()),
                                water_depth: WaterDepth::of(*depth).wire(),
                                ground_distance_m: over_bed_m,
                                water_height_m: Some(SURFACE_M),
                                fall_mps: if bed_depth.is_some() { FALL_MPS } else { 0.0 },
                                ..BODY
                            },
                            gear: &gear,
                            state: Scene::default().state,
                            spell_place: None,
                            gathering: GatheringWork::default(),
                            cooldowns: PlayerCooldowns::default(),
                            buses: PlayerBuses::default(),
                            status_effects: Vec::new(),
                            hit: None,
                            builder: nw_messages::BUILDER_IDLE,
                            round_trip: Duration::ZERO,
                        };
                        let step = runner.step(&record, FRAME_S, facts).unwrap();
                        step.layers[0].state == Some(SWIM)
                    };
                    (0..HELD).map(one_record).collect()
                })
                .collect()
        };
        let ends: Vec<_> = swims(&[1.20, 1.30, 1.46, 1.41, 1.36, 1.24], None)
            .iter()
            .map(|records| records.last().copied())
            .collect();
        assert_eq!(
            ends,
            [false, false, true, true, true, false].map(Some),
            "a wader on the bed, in and out"
        );
        // less than 1.30 m down the swim ends again, as in retail's own states of such a fall
        let starts = |depths: &[f32], bed_depth| -> Vec<bool> {
            let records = swims(depths, Some(bed_depth));
            records
                .iter()
                .map(|records| records.contains(&true))
                .collect()
        };
        assert_eq!(
            starts(&[-1.0, 1.15, 1.21], DEEP_M),
            [false, false, true],
            "a fall into deep water"
        );
        assert_eq!(
            starts(&[-1.0, 1.21], 1.25),
            [false, false],
            "a fall into 1.25 m of water"
        );
    }

    /// A downed player gives up by the key `give_up`, from 3 s after its fall on. Only a give up
    /// clears the time of a fall, so after a fall that ended in another way the next give up may
    /// come at once (`FUN_1423ec4b0`; retail: 9 of 10 give ups under 3 s came after such a fall,
    /// and 16 of the 166 later ones). In water of the depth `Shallow` it dies at once.
    #[test]
    fn a_downed_player_gives_up_by_its_key_and_dies_in_water() {
        const GIVE_UP: &str = "give_up";
        const US_PER_S: u64 = 1_000_000;
        /// The records of a life part: 2 s, under the wait and more than a start of a state takes.
        const SHORT: u16 = 60;
        /// 5 s, over the wait.
        const LONG: u16 = 150;
        /// Upright, down, and down with the key in the last record.
        const UP: (bool, bool) = (false, false);
        const DOWN: (bool, bool) = (true, false);
        const PRESSED: (bool, bool) = (true, true);
        let inputs = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
        let key = inputs.iter().position(|input| input == GIVE_UP).unwrap();
        let key = u32::try_from(key).unwrap();
        // the ends the script asks for in each part of a life in water of the depth `water`
        let ends = |water: WaterDepth, parts: &[(u16, (bool, bool))]| -> Vec<Vec<StepAction>> {
            let gear = PlayerGear::default();
            let mut runner = template().player(PLAYER_ENTITY, &BODY, &gear).unwrap();
            let controls = ClientControls::new(InputDevice::Keys);
            let camera = InputPosition::from_metres(0.0, 0.0, 0.0).unwrap();
            let mut counter = 0;
            let mut asked = Vec::new();
            for (records, (deaths_door, pressed)) in parts {
                let mut in_part = Vec::new();
                for left in (0..*records).rev() {
                    counter += 1;
                    let mut record = InputRecord::frame(
                        counter, FRAME_S, [0.0; 2], camera, &controls, &controls,
                    );
                    if *pressed && left == 0 {
                        record.slots.set_input(key);
                    }
                    let mut state = Scene::default().state;
                    if *deaths_door {
                        state.vitals.health = 0.0;
                        state.vitals.deaths_door = true;
                    }
                    let facts = RunnerFacts {
                        body: PlayerBody {
                            state_number: counter,
                            time_anchor_us: BODY.time_anchor_us
                                + u64::from(counter) * US_PER_S / RECORDS_PER_S,
                            data_bits: with_floor_bit(DATA_BITS_ACTIVE, true),
                            water_depth: water.wire(),
                            ..BODY
                        },
                        state,
                        ..calls::facts(&gear, false)
                    };
                    let step = runner.step(&record, FRAME_S, facts).unwrap();
                    let actions = step.events.into_iter().map(|event| event.action);
                    in_part.extend(
                        actions.filter(|end| matches!(end, StepAction::GiveUp | StepAction::Die)),
                    );
                }
                asked.push(in_part);
                // each part in the next sim: the time of the fall goes along
                let packed = template().pack(&runner).unwrap();
                runner = template().unpack(PLAYER_ENTITY, &packed).unwrap();
            }
            asked
        };
        let gives_up = vec![StepAction::GiveUp];
        assert_eq!(
            ends(
                WaterDepth::None,
                &[
                    (SHORT, UP),
                    (SHORT, PRESSED),
                    (LONG, PRESSED),
                    (SHORT, UP),
                    (SHORT, PRESSED)
                ]
            ),
            [vec![], vec![], gives_up.clone(), vec![], vec![]],
            "too soon, on time, and too soon again after the next fall"
        );
        assert_eq!(
            ends(
                WaterDepth::None,
                &[(SHORT, UP), (LONG, DOWN), (SHORT, UP), (SHORT, PRESSED)]
            ),
            [vec![], vec![], vec![], gives_up],
            "at once, with the time of the fall it got up from"
        );
        for (water, dies) in [
            (WaterDepth::VeryShallow, false),
            (WaterDepth::Shallow, true),
        ] {
            let asked = ends(water, &[(SHORT, UP), (SHORT, DOWN)]);
            assert!(asked[0].is_empty(), "{water:?}: upright");
            assert_eq!(asked[1].contains(&StepAction::Die), dies, "{water:?}");
        }
    }

    /// The record flag of a camera that is locked on a target (the ctx's entry `0x1150`,
    /// `FUN_144896610`), whose place row 3 of the record then has.
    const CAMERA_LOCKED: u64 = 1 << 8;

    /// A player with a locked camera plays on, also once the target is behind it for longer than
    /// the lock keeps one (`FUN_1424889f0`: past 90 degrees for 1 s).
    #[test]
    fn a_player_with_a_locked_camera_plays_on() {
        const TARGETS_M: [[f32; 2]; 2] = [[0.0, 5.0], [0.0, -5.0]];
        const RECORDS: u16 = 60;
        for [x, y] in TARGETS_M {
            let scene = Scene {
                locked_on: InputPosition::from_metres(x, y, 0.0),
                ..Scene::default()
            };
            assert!(scene.locked_on.is_some());
            let keys: [(u16, &[ClientKey]); 2] = [
                (RECORDS, &[ClientKey::Forward]),
                (RECORDS, &[ClientKey::Attack]),
            ];
            play_scene(template(), &scene, &keys).unwrap();
        }
    }

    /// Each gatherable of the game plays the sequence of `Gather` that has the tag of its action,
    /// with the tool of its type in the gather hand, and one with no such sequence plays the bare
    /// one (`FUN_1423f19f0`).
    #[test]
    fn each_gather_plays_the_animation_of_its_action() {
        const RECORDS: u16 = 90;
        const GATHER_HAND: u32 = 9;
        const TOOL: &str = "EquippableTool";
        const BY_HAND: &str = "None";
        const BARE: u32 = 3832;
        /// The animations that ask for the tool's class in the hand (`FUN_1423f19f0`).
        const WITH_A_TOOL: [(&str, u32); 6] = [
            ("Mining", 2161),
            ("Mining_Gleamite", 2886),
            ("Chopping", 3825),
            ("Chopping_Vertical", 3824),
            ("Cutting", 3812),
            ("Dressing", 3811),
        ];
        /// What such an action plays with no tool, where it is not [`BARE`].
        const NO_TOOL: [(&str, u32); 1] = [("Chopping_Vertical", 3829)];
        const WITH_ANY: [(&str, u32); 8] = [
            ("AzothStaff_Low", 3636),
            ("AzothStaff_High", 1732),
            ("AzothStaffCreate", 3285),
            ("Handcrafting", 3810),
            ("Welling", 3103),
            ("Etching", 1021),
            ("Kicking", 3807),
            ("MSQTheRitual", 3107),
        ];
        let bundle = ContentBundle::load(&repo_layout()).unwrap();
        let items = PlayerItems::of(&CombatSource::from_tables(&bundle.tables));
        let gatherables = Gatherables::from_tables(&bundle.tables);
        let works: BTreeSet<(&str, u32, u8)> = gatherables
            .iter()
            .map(|row| {
                let kind = row.gathering_type.as_deref().unwrap_or_default();
                let restriction = gatherables.restriction(row);
                (row.action_tag(), lowercase_crc32(kind), restriction)
            })
            .collect();
        let mut wrong = Vec::new();
        for (action_tag, kind, restriction) in works {
            let tool = items.iter().map(|(_, item)| item).find(|item| {
                kind != lowercase_crc32(BY_HAND)
                    && item.gathers.contains(&kind)
                    && item.classes.iter().any(|class| class == TOOL)
            });
            let in_hand = SlotBits::of(tool.map(|_| GATHER_HAND));
            let gear = PlayerGear {
                active: in_hand,
                attached: in_hand,
                worn: tool
                    .map(|tool| worn_tool(GATHER_HAND, tool))
                    .into_iter()
                    .collect(),
                ..PlayerGear::default()
            };
            let scene = Scene {
                gear,
                gathering: Some(GatheringWork {
                    action_tag,
                    kind,
                    restriction,
                }),
                interacts: Some(GATHER_KIND),
                state: PlayerState {
                    gathering_item_valid: true,
                    ..Scene::default().state
                },
                ..Scene::default()
            };
            let played: Result<Vec<u32>, String> =
                play_scene(template(), &scene, &[(RECORDS, &[])]).map(|records| {
                    starts(&records)
                        .iter()
                        .map(|sequence| sequence + 1)
                        .collect()
                });
            let sequence_of = |actions: &[(&str, u32)]| {
                actions
                    .iter()
                    .find(|(tag, _)| *tag == action_tag)
                    .map(|(_, sequence)| *sequence)
            };
            let by_tool = sequence_of(&WITH_A_TOOL);
            let retail = match tool {
                Some(_) => by_tool,
                None if by_tool.is_some() => sequence_of(&NO_TOOL),
                None => None,
            }
            .or_else(|| sequence_of(&WITH_ANY))
            .unwrap_or(BARE);
            if played != Ok(vec![retail]) {
                wrong.push((action_tag, kind, restriction, retail, played));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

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

    /// A sprint is as much faster as the player's `SprintSpeedMod`: the road boost's 1.15 gives the
    /// 6.32 m/s of the retail capture `walk_running_crouch_prone` on a road (5.50 before it).
    #[test]
    fn a_sprint_goes_by_the_sprint_speed_stat() {
        const ROAD_BOOST: f32 = 1.15;
        const RETAIL_ROAD_MPS: f32 = 6.32;
        const LEVEL_MPS: f32 = 0.01;
        const RUN: &[(u16, &[ClientKey])] = &[REST, (40, &[ClientKey::Forward])];
        let scene = Scene {
            state: PlayerState {
                multipliers: StatMultipliers {
                    sprint_speed: ROAD_BOOST,
                    ..StatMultipliers::default()
                },
                ..Scene::default().state
            },
            ..Scene::default()
        };
        let records = play_scene(template(), &scene, RUN).unwrap();
        let speed = records.last().unwrap().body.velocity[1];
        assert!((speed - RETAIL_ROAD_MPS).abs() < LEVEL_MPS, "{speed} m/s");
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

    /// A running jump of a player that holds a jump pad's effect flies as the retail server's own
    /// places did, from the first record of its jump to well past its top: the height over the
    /// record before, for each kind of pad. High: ledger `20261204-151614-142`, own states from
    /// 12434. Super and Long: ledger `nightaven`, own states from 23706 and 7498.
    #[test]
    fn a_running_jump_on_a_pad_flies_as_in_retail() {
        const JUMP: u32 = 1207;
        const RETAIL_RECORDS: usize = 33;
        const HIGH_M: [f32; RETAIL_RECORDS] = [
            0.00, 0.00, 0.00, 0.00, 2.18, 4.18, 5.96, 7.54, 8.93, 10.10, 11.06, 11.82, 12.35,
            12.66, 12.71, 12.67, 12.62, 12.57, 12.50, 12.42, 12.35, 12.25, 12.14, 12.02, 11.88,
            11.75, 11.58, 11.43, 11.26, 11.06, 10.86, 10.66, 10.44,
        ];
        const SUPER_M: [f32; RETAIL_RECORDS] = [
            0.00, 0.00, 0.00, 0.00, 0.91, 1.73, 2.47, 3.11, 3.68, 4.16, 4.55, 4.87, 5.09, 5.20,
            5.20, 5.19, 5.14, 5.09, 5.02, 4.95, 4.85, 4.75, 4.65, 4.53, 4.40, 4.26, 4.10, 3.94,
            3.78, 3.59, 3.39, 3.17, 2.97,
        ];
        const LONG_M: [f32; RETAIL_RECORDS] = [
            0.00, 0.00, 0.00, 0.00, 0.44, 0.82, 1.19, 1.51, 1.78, 2.01, 2.22, 2.37, 2.47, 2.53,
            2.52, 2.48, 2.45, 2.40, 2.33, 2.27, 2.17, 2.08, 1.95, 1.83, 1.70, 1.56, 1.39, 1.24,
            1.07, 0.89, 0.70, 0.49, 0.27,
        ];
        /// How far the retail launches of one pad lie from each other in one record.
        const LEVEL_M: f32 = 0.05;
        const FORWARD_JUMP: &[ClientKey] = &[ClientKey::Forward, ClientKey::Jump];
        for (kind, scalar, retail) in [
            (JumpKind::High, 0.85, HIGH_M),
            (JumpKind::Super, 0.7, SUPER_M),
            (JumpKind::Long, 0.85, LONG_M),
        ] {
            let category = lowercase_crc32(JUMP_PADS_CATEGORY);
            let scene = Scene {
                says_jump_pad: true,
                holds: vec![HeldStatusEffect {
                    id: category,
                    categories: vec![category],
                    stacks: 1,
                    jump: Some(JumpModifier { kind, scalar }),
                    over: false,
                }],
                ..Scene::default()
            };
            let keys = [
                REST,
                (24, &[ClientKey::Forward]),
                (6, FORWARD_JUMP),
                (40, &[ClientKey::Forward]),
            ];
            let records = play_scene(template(), &scene, &keys).unwrap();
            let start = records
                .iter()
                .position(|record| record.step.layers[0].sequence == Some(JUMP))
                .unwrap();
            let flight = records[start..].iter().map(|record| record.body.place[2]);
            for (number, (ours, retail)) in (1..).zip(flight.zip(retail)) {
                assert!(
                    (ours - retail).abs() < LEVEL_M,
                    "{kind:?}, record {number}: {ours} m, retail {retail} m"
                );
            }
        }
    }

    /// A run goes on at full speed after a roll: the roll gives the player a predicted effect at
    /// its end, and the sprint's start clip is left out while it is held (`FUN_1423ed7d0`,
    /// `FUN_142402bb0`). The own client traces have it in 203 of 203 rolls straight on.
    #[test]
    fn a_run_after_a_roll_has_no_start() {
        const ROLL: u32 = 4840;
        const SPRINT: u32 = 3049;
        const DODGE: &[ClientKey] = &[ClientKey::Forward, ClientKey::Dodge];
        const RUN: &[ClientKey] = &[ClientKey::Forward];
        let records = play(
            &PlayerGear::default(),
            &[REST, (24, RUN), (2, DODGE), (24, RUN)],
        );
        assert_eq!(base(&records), [IDLE, SPRINT_START, ROLL, SPRINT]);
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

    /// `tool` in paperdoll slot `slot`.
    fn worn_tool(slot: u32, tool: &PlayerItem) -> WornItem {
        WornItem {
            slot,
            classes: tool.classes.clone(),
            facts: ItemFacts {
                weapon: tool.weapon,
                equippable: true,
                tags: tool.tags.clone(),
                gathers: tool.gathers.clone(),
                ..ItemFacts::default()
            },
            loaded_ammo: 0,
        }
    }

    /// A sword put away, as a player has it with a tool in the hands.
    fn sword_put_away() -> PlayerGear {
        let mut sword = gear(MAIN_HAND_1);
        sword.sheathed = SlotBits::of(MAIN_HAND_1..=OFF_HAND_1);
        sword
    }

    /// The sword put away and `pole` in its slot, and in the gather hand with `in_hand`.
    fn with_pole(pole: &PlayerItem, in_hand: bool) -> PlayerGear {
        const FISHING_SLOT: u32 = 37;
        let mut gear = sword_put_away();
        gear.worn.push(worn_tool(FISHING_SLOT, pole));
        if in_hand {
            let hands = Hands {
                drawn: Some(slot::GATHERABLE_HAND),
                active: Some(MAIN_HAND_1),
                attached: true,
                ..Hands::default()
            };
            gear.worn.push(worn_tool(slot::GATHERABLE_HAND, pole));
            gear.sheathed = hands.sheathed();
            gear.attached = hands.attached();
        }
        gear
    }

    /// The game's first fishing pole.
    fn fishing_pole() -> &'static PlayerItem {
        let is_pole =
            |item: &PlayerItem| item.classes.iter().any(|class| class == FISHING_POLE_CLASS);
        let mut items = arsenal().items.iter().map(|(_, item)| item);
        items.find(|item| item.weapon && is_pole(item)).unwrap()
    }

    /// The attack key held to a charged heavy attack, let go, then pressed short.
    const ATTACK_KEY: [(u16, &[ClientKey]); 4] = [
        (30, &[ClientKey::Attack]),
        (40, &[]),
        (3, &[ClientKey::Attack]),
        (40, &[]),
    ];

    /// The attacks of the sword that the player of `scene` plays while it holds `keys`, and its
    /// hits.
    fn swings(scene: &Scene, keys: &[(u16, &[ClientKey])]) -> (Vec<u32>, Vec<u32>) {
        let records = play_scene(template(), scene, keys).unwrap();
        let mut played = base(&records);
        played.retain(|sequence| [CHARGE, LIGHT, HEAVY].contains(sequence));
        (played, hit_rows(&records))
    }

    /// the attack key swings a sword that is put away, so the two tests after this one say
    /// something
    #[test]
    fn the_attack_key_swings_with_nothing_in_the_way() {
        let scene = Scene {
            gear: sword_put_away(),
            ..Scene::default()
        };
        let (played, _) = swings(&scene, &[&[REST][..], &ATTACK_KEY].concat());
        assert_eq!(played, [CHARGE, HEAVY, CHARGE, LIGHT]);
    }

    /// the attack key fishes with the pole out: the script swings no weapon in any fishing state
    /// the pole is out in
    #[test]
    fn the_attack_key_swings_no_weapon_with_the_pole_out() {
        use FishingState::{FishingEnded, FishingEquipped, StartedEquippingFishing};
        const TAKES_OUT: u16 = REST.0 + 2;
        const EQUIP_RECORDS: u16 = 16;
        const OUT: u16 = TAKES_OUT + EQUIP_RECORDS;
        const FISHES: u16 = OUT + REST.0;
        let pole = fishing_pole();
        let mut swung = Vec::new();
        for value in FishingEquipped.value()..=FishingEnded.value() {
            let fishes = FishingState::of(value).unwrap();
            let scene = Scene {
                gear: with_pole(pole, false),
                fishing: vec![
                    (TAKES_OUT, StartedEquippingFishing, with_pole(pole, false)),
                    (OUT, FishingEquipped, with_pole(pole, true)),
                    (FISHES, fishes, with_pole(pole, true)),
                ],
                ..Scene::default()
            };
            let toggle: [(u16, &[ClientKey]); 3] =
                [REST, (1, &[ClientKey::Fishing]), (FISHES - TAKES_OUT, &[])];
            let (played, hits) = swings(&scene, &[&toggle[..], &ATTACK_KEY].concat());
            if !played.is_empty() || !hits.is_empty() {
                swung.push((fishes, played, hits));
            }
        }
        assert!(swung.is_empty(), "{swung:?}");
    }

    /// a client that claims an old fishing state gains nothing: with the pole in the hand the script
    /// does the same in each state, whatever the keys
    #[test]
    fn a_false_fishing_state_changes_nothing_with_the_pole_in_the_hand() {
        use ClientKey::{Ability1, Attack, Block, Dodge, Forward, Jump, Weapon2};
        const CLAIMS_AT: u16 = 4;
        const KEYS: [(u16, &[ClientKey]); 13] = [
            (CLAIMS_AT + 2, &[]),
            (12, &[Attack]),
            (4, &[]),
            (6, &[Block]),
            (4, &[Block, Attack]),
            (3, &[Ability1]),
            (8, &[Forward]),
            (2, &[Forward, Dodge]),
            (14, &[Forward]),
            (3, &[Jump]),
            (3, &[Weapon2]),
            (4, &[Attack]),
            (8, &[]),
        ];
        let pole = fishing_pole();
        let steps = |claimed: FishingState| -> Vec<RunnerStep> {
            let scene = Scene {
                gear: with_pole(pole, true),
                fishing: vec![
                    (1, FishingState::FishingEquipped, with_pole(pole, true)),
                    (CLAIMS_AT, claimed, with_pole(pole, true)),
                ],
                ..Scene::default()
            };
            let records = play_scene(template(), &scene, &KEYS).unwrap();
            records.into_iter().map(|record| record.step).collect()
        };
        let honest = steps(FishingState::FishingEquipped);
        let states = FishingState::FishingUnequipped.value()..=FishingState::FishingEnded.value();
        let claims: Vec<FishingState> = states.filter_map(FishingState::of).collect();
        let changed = errors_of(&claims, |claimed| {
            let first = steps(*claimed)
                .iter()
                .zip(&honest)
                .position(|(now, then)| now != then);
            first
                .map(|at| format!("{claimed:?} from record {}", at + 1))
                .into_iter()
                .collect()
        });
        assert!(changed.is_empty(), "{changed:?}");
    }

    /// the attack key plays notes in a performance: the script swings no weapon in any stage
    #[test]
    fn the_attack_key_swings_no_weapon_in_a_performance() {
        const STAGES: std::ops::RangeInclusive<u8> =
            PerformanceStage::WaitingToJoin as u8..=PerformanceStage::PostShow as u8;
        for performance_stage in STAGES {
            let scene = Scene {
                gear: sword_put_away(),
                state: PlayerState {
                    performance_stage,
                    ..Scene::default().state
                },
                ..Scene::default()
            };
            let (played, hits) = swings(&scene, &[&[REST][..], &ATTACK_KEY].concat());
            assert!(
                played.is_empty() && hits.is_empty(),
                "{performance_stage}: {played:?}"
            );
        }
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

    /// The second swing of the sword and shield, until the third, as long as the retail server's
    /// own (ledger of `Playthrough_Part_02`: records 11582 to 11595 at a round trip of 39 ms, and
    /// 10162 to 10176 at 53 ms).
    #[test]
    fn a_swing_lasts_as_long_as_retail_at_its_round_trip() {
        const SECOND_SWING: u32 = 3225;
        const CLICKS: usize = 10;
        let mut held = gear(MAIN_HAND_1);
        let sword = &held.worn[0];
        let names = |names: [&str; 2]| names.map(str::to_owned).to_vec();
        held.worn.push(WornItem {
            slot: OFF_HAND_1,
            classes: names(["EquippableOffHand", "Shield"]),
            facts: ItemFacts {
                tags: names(["Offhand", "Shield_OH"]),
                ..sword.facts.clone()
            },
            loaded_ammo: 0,
        });
        held.attached = SlotBits::of([MAIN_HAND_1, OFF_HAND_1]);
        held.sheathed = SlotBits::of(MAIN_HAND_1 + 1..OFF_HAND_1);
        let click: [(u16, &[ClientKey]); 2] = [(3, &[ClientKey::Attack]), (4, &[])];
        let keys: Vec<_> = [REST].into_iter().chain([click; CLICKS].concat()).collect();
        for (round_trip_ms, records) in [(39, 13), (53, 14)] {
            let scene = Scene {
                gear: held.clone(),
                round_trip: Duration::from_millis(round_trip_ms),
                ..Scene::default()
            };
            let played: Vec<_> = play_scene(template(), &scene, &keys)
                .unwrap()
                .iter()
                .filter_map(|record| record.step.layers[0].sequence)
                .collect();
            let swing = played
                .chunk_by(|a, b| a == b)
                .find(|run| run[0] == SECOND_SWING);
            assert_eq!(
                swing.map(<[u32]>::len),
                Some(records),
                "{round_trip_ms} ms: {played:?}"
            );
        }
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

    /// The errors `run` gives for `cases`, a few cases at a time.
    fn errors_of<T: Sync>(cases: &[T], run: impl Fn(&T) -> Vec<String> + Sync) -> Vec<String> {
        const MOST_THREADS: usize = 24;
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism()
            .unwrap()
            .get()
            .min(MOST_THREADS);
        std::thread::scope(|scope| {
            let runs: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let mut wrong = Vec::new();
                        while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                            wrong.extend(run(case));
                        }
                        wrong
                    })
                })
                .collect();
            runs.into_iter()
                .flat_map(|run| run.join().unwrap())
                .collect()
        })
    }

    /// The live record that stopped a player who came into a fight (2026-12-22, base layer in
    /// state 25): the script bars loadout swaps while the fight goes on.
    #[test]
    fn a_fight_bars_loadout_swaps() {
        const STATE: u32 = 25;
        const LIVE_FRAME_S: f32 = 0.034;
        const FIGHTS: [bool; 5] = [false, false, true, true, false];
        let gear = gear(MAIN_HAND_1);
        let mut runner = template().player(PLAYER_ENTITY, &BODY, &gear).unwrap();
        Start::State(STATE).on(&mut runner, 0.0).unwrap();
        let mut record = InputRecord {
            mask: 2273,
            u16_after_mask: 36,
            bit_0: Some(33_555_696),
            bit_5: Some(LIVE_FRAME_S),
            bit_6: Some([0.0, 0.3]),
            bit_7: Some(InputPosition {
                x: 3270.5466,
                y: 5733.8965,
                z_raw: 26705,
            }),
            row_14: Some(1),
            ..InputRecord::default()
        };
        record.slots.count = 19;
        record.slots.values = vec![
            8_796_093_038_592,
            0,
            0,
            0,
            0,
            0,
            4_294_967_296,
            288_793_326_239_350_784,
            144_115_189_149_597_696,
            0,
        ];
        let barred = FIGHTS.map(|in_combat| {
            let facts = RunnerFacts {
                control: CONTROL_FREE,
                body: BODY,
                gear: &gear,
                state: PlayerState {
                    in_combat,
                    ..Scene::default().state
                },
                spell_place: None,
                gathering: GatheringWork::default(),
                cooldowns: PlayerCooldowns::default(),
                buses: PlayerBuses::default(),
                status_effects: Vec::new(),
                hit: None,
                builder: nw_messages::BUILDER_IDLE,
                round_trip: Duration::ZERO,
            };
            runner.step(&record, LIVE_FRAME_S, facts).unwrap();
            let barred = runner.objects.paperdoll.at(PAPERDOLL_SWAPS_BARRED);
            runner.machine.read(barred, BYTE).unwrap() == Value::Bits(1)
        });
        assert_eq!(barred, FIGHTS);
    }

    /// Every state and every sequence of the script runs from its start to its end, and the
    /// player goes on after it, on the base layer of a player with a sword.
    #[test]
    fn every_state_and_every_sequence_runs() {
        use ClientKey::{Attack, Forward};
        const START_AT: u16 = 4;
        const KEYS: [(u16, &[ClientKey]); 4] = [
            (70, &[]),
            (15, &[Forward]),
            (3, &[Forward, Attack]),
            (20, &[]),
        ];
        let template = template();
        let mut player = template
            .player(PLAYER_ENTITY, &BODY, &PlayerGear::default())
            .unwrap();
        let starts = Start::all(&mut player).unwrap();
        let wrong = errors_of(&starts, |start| {
            let scene = Scene {
                gear: gear(MAIN_HAND_1),
                start: Some((START_AT, *start)),
                ..Scene::default()
            };
            play_scene(template, &scene, &KEYS)
                .err()
                .map(|error| format!("{start:?}: {error}"))
                .into_iter()
                .collect()
        });
        assert!(
            wrong.is_empty(),
            "{} of {} wrong:\n{}",
            wrong.len(),
            starts.len(),
            wrong.join("\n")
        );
    }

    /// The server has an answer to every call the table says the script can make.
    #[test]
    fn the_server_answers_every_call_of_the_script() {
        let calls = &script().host_calls;
        assert!(!calls.is_empty());
        calls::check(template(), calls).unwrap();
    }

    /// The inputs the script asks for by name in the object of its template
    /// (`FUN_14238ae70`, in its first step): the place of each name, whose number stands before it.
    const INPUT_NAMES: [std::ops::RangeInclusive<i64>; 2] =
        [0x2_4e38..=0x2_4e38, 0x2_4e58..=0x2_6458];
    const INPUT_NAME_BYTES: usize = 0x20;
    const FIRST_INPUT_NUMBER: i64 = 0x2_4e34;
    const NUMBER_BEFORE_NAME: i64 = 0x8;

    /// The numbers of the inputs the script asks for.
    fn script_inputs(runner: &mut PlayerRunner) -> Vec<(u32, u32)> {
        const TEMPLATE: i64 = 0x8;
        const CRC: i64 = 0x8;
        let instance = runner.objects.instance;
        let template = runner.machine.read(instance.at(TEMPLATE), QWORD).unwrap();
        let template = template.address().unwrap();
        let mut at = |place: i64| {
            let value = runner.machine.read(template.at(place), DWORD).unwrap();
            u32::try_from(value.bits().unwrap()).unwrap()
        };
        let [first, rest] = INPUT_NAMES;
        let first = first.map(|name| (name, FIRST_INPUT_NUMBER));
        let rest = rest
            .step_by(INPUT_NAME_BYTES)
            .map(|name| (name, name - NUMBER_BEFORE_NAME));
        first
            .chain(rest)
            .map(|(name, number)| (at(name + CRC), at(number)))
            .collect()
    }

    /// Every input the script asks for is one of the client's, and each plays with no error. The
    /// inventory's key opens the inventory in its own record: layer 1 of the client went from
    /// state 38 to 34 in the record that held it (the owner's client trace of 2026-12-22, record
    /// 3558).
    #[test]
    fn every_input_of_the_script_is_the_client_s() {
        const PRESSED: u16 = 5;
        const AFTER: u16 = 20;
        const SCREEN_LAYER: usize = 1;
        const INVENTORY_STATE: u32 = 34;
        const INVENTORY: &str = "toggleInventoryWindow";
        let names = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
        let gear = PlayerGear::default();
        let mut runner = template().player(PLAYER_ENTITY, &BODY, &gear).unwrap();
        runner
            .step(&calls::record(false), FRAME_S, calls::facts(&gear, false))
            .unwrap();
        let mut wrong = Vec::new();
        for (name, number) in script_inputs(&mut runner) {
            let Some(input) = names.get(number as usize) else {
                wrong.push(format!("no input has the name {name:#010x}"));
                continue;
            };
            let scene = Scene {
                presses: Some((PRESSED, number)),
                ..Scene::default()
            };
            let records = match play_scene(template(), &scene, &[(PRESSED + AFTER, &[])]) {
                Ok(records) => records,
                Err(error) => {
                    wrong.push(format!("{input}: {error}"));
                    continue;
                }
            };
            let layers = 0..records[0].step.layers.len();
            let changed: Vec<String> = layers
                .map(|layer| (layer, sequences(&records, layer)))
                .filter(|(_, played)| played.len() > 1)
                .map(|(layer, played)| format!("layer {layer} {played:?}"))
                .collect();
            println!("{number} {input}: {}", changed.join("; "));
            let pressed = &records[usize::from(PRESSED) - 1].step;
            if input == INVENTORY && pressed.layers[SCREEN_LAYER].state != Some(INVENTORY_STATE) {
                wrong.push(format!("{input}: {:?}", pressed.layers[SCREEN_LAYER]));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The script plays with every kind of interaction, the values of `InteractionUIActions`
    /// (registered by `FUN_1435eaa20`).
    #[test]
    fn every_interaction_kind_plays() {
        const KINDS: std::ops::RangeInclusive<u8> = 1..=87;
        const RECORDS: u16 = 60;
        let mut wrong = Vec::new();
        for kind in KINDS {
            let scene = Scene {
                interacts: Some(kind),
                ..Scene::default()
            };
            match play_scene(template(), &scene, &[(RECORDS, &[])]) {
                Err(error) => wrong.push(format!("{kind}: {error}")),
                Ok(records) => println!("{kind}: {:?}", sequences(&records, 0)),
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Whether an ability sent `step` to the world: a hit, a shot, a spell, an effect or a move.
    fn reaches_the_world(step: &RunnerStep) -> bool {
        !step.status_effects.is_empty()
            || step.events.iter().any(|event| {
                matches!(
                    event.action,
                    StepAction::Hit { .. }
                        | StepAction::Shoot(_)
                        | StepAction::Cast { .. }
                        | StepAction::Spawn(_)
                        | StepAction::Homing(_)
                )
            })
    }

    /// The weapons of the mastery trees with what the server knows of them, read once for every
    /// test.
    struct Arsenal {
        items: PlayerItems,
        builds: PlayerBuilds,
        effects: StatusEffectRules,
        template: RunnerTemplate,
    }

    fn arsenal() -> &'static Arsenal {
        static ARSENAL: OnceLock<Arsenal> = OnceLock::new();
        ARSENAL.get_or_init(|| {
            let bundle = ContentBundle::load(&repo_layout()).unwrap();
            let builds = std::fs::read(repo_layout().file(PLAYER_BUILDS)).unwrap();
            let inputs = PlayerAbilities::load(&repo_layout()).unwrap().inputs;
            let tables = Arc::new(ComponentTables::from_tables(&bundle.tables));
            Arsenal {
                items: PlayerItems::of(&CombatSource::from_tables(&bundle.tables)),
                builds: serde_json::from_slice(&builds).unwrap(),
                effects: StatusEffectRules::from_tables(&bundle.tables),
                template: RunnerTemplate::new(script(), inputs, KeyStack::default(), tables)
                    .unwrap(),
            }
        })
    }

    impl Arsenal {
        /// The gear of a player with `weapon` in its hand, and a shield when it takes one.
        fn gear(&self, weapon: &WeaponMastery) -> PlayerGear {
            let mut held = gear(MAIN_HAND_1);
            let sword = held.worn[0].facts.clone();
            let worn = |slot, id: &str| {
                let item = self.items.get(id).unwrap();
                let ammo = item.ammo_type.as_deref();
                WornItem {
                    slot,
                    classes: item.classes.clone(),
                    facts: ItemFacts {
                        tags: item.tags.clone(),
                        off_hand_tags: item.off_hand_tags.clone(),
                        ammo: ammo.map_or(AmmoType::None, |name| {
                            AmmoType::of(name).unwrap_or_else(|| panic!("{name}"))
                        }),
                        usable: ItemUse {
                            now: true,
                            ..sword.usable
                        },
                        ..sword.clone()
                    },
                    loaded_ammo: 1,
                }
            };
            held.worn[0] = worn(MAIN_HAND_1, &weapon.items[0]);
            if weapon.takes_shield {
                held.worn.push(worn(OFF_HAND_1, &self.builds.shields[0]));
                held.attached = SlotBits::of([MAIN_HAND_1, OFF_HAND_1]);
                held.sheathed = SlotBits::of(MAIN_HAND_1 + 1..OFF_HAND_1);
            }
            held
        }

        /// How far the body goes in each of `records` records from the first of `sequence`, m,
        /// when a player who learned the whole tree and has `ability` on the first ability key
        /// holds `keys` after a rest, else as in `scene`.
        fn cast_moves(
            &'static self,
            (ability, keys): NamedKeys,
            scene: Scene,
            sequence: u32,
            records: usize,
        ) -> Vec<f32> {
            let holds =
                |weapon: &&WeaponMastery| weapon.nodes.iter().any(|node| node.id == ability);
            let weapon = self.builds.weapons.iter().find(holds).unwrap();
            let nodes = weapon.nodes.iter();
            let learned = nodes.map(|node| lowercase_crc32(&node.id)).collect();
            let scene = Scene {
                gear: self.gear(weapon),
                effects: Some(&self.effects),
                abilities: on_the_first_key(lowercase_crc32(ability), learned),
                ..scene
            };
            let keys = [&[REST], keys].concat();
            let played = play_scene(&self.template, &scene, &keys).unwrap();
            let first = played
                .iter()
                .position(|record| record.step.layers[0].sequence == Some(sequence))
                .unwrap_or_else(|| panic!("{:?}", base(&played)));
            played[first - 1..]
                .windows(2)
                .take(records)
                .map(|pair| {
                    let ([from_x, from_y, _], [to_x, to_y, _]) =
                        (pair[0].body.place, pair[1].body.place);
                    (to_x - from_x).hypot(to_y - from_y)
                })
                .collect()
        }
    }

    /// A name, and the keys held one after another with their count of records.
    type NamedKeys<'a> = (&'a str, &'a [(u16, &'a [ClientKey])]);

    /// The time of a cast with no key held.
    const CAST: (u16, &[ClientKey]) = (60, &[]);

    /// The abilities of a player who `learned` these and has `ability` on its first ability key.
    fn on_the_first_key(ability: u32, learned: Vec<u32>) -> AbilitiesOfPlayer {
        let mut mapped = [None; MAX_MAPPED_SLOTS];
        mapped[0] = Some(ability);
        AbilitiesOfPlayer {
            held: learned.clone(),
            learned,
            mapped,
            ..AbilitiesOfPlayer::default()
        }
    }

    /// The room for the two decimals of the corrections taken out of a client's step, m.
    const TRACE_CLOSE_M: f32 = 0.006;

    /// Asserts that a body `went` as the client's did, m a record.
    fn assert_went_as_the_client(went: &[f32], client_m: &[f32]) {
        let close = |(went, client): (&f32, &f32)| (went - client).abs() < TRACE_CLOSE_M;
        assert_eq!(went.len(), client_m.len());
        assert!(
            went.iter().zip(client_m).all(close),
            "{went:?} against the client's {client_m:?}"
        );
    }

    /// The rapier's lunge goes as the client's own body did in the owner's client trace of
    /// 2026-12-23, records 5403 and 5412 to 5414: a clip faster than 1 begins with one record of
    /// clip time, also in the loop and in the stop after it.
    #[test]
    fn a_lunge_s_clips_start_as_the_client_s() {
        const LUNGE: NamedKeys = (
            "Ability_Rapier_Aerial_Lunge_Intro",
            &[(10, &[ClientKey::Ability1]), CAST],
        );
        const LOOP: u32 = 25;
        const STOP: u32 = 946;
        let arsenal = arsenal();
        let went =
            |sequence, records| arsenal.cast_moves(LUNGE, Scene::default(), sequence, records);
        assert_went_as_the_client(&went(LOOP, 1), &[0.299]);
        assert_went_as_the_client(&went(STOP, 3), &[0.309, 0.250, 0.197]);
    }

    /// The blunderbuss's net shot jumps back as the client's own body did in the owner's client
    /// trace of 2026-12-23, records 7416 to 7422: the second clip of the sequence starts at its
    /// own beginning, and the time of the first clip does not move it.
    #[test]
    fn a_net_shot_s_second_clip_starts_as_the_client_s() {
        const NET_SHOT: NamedKeys = (
            "Ability_Blunderbuss_NetShot",
            &[(6, &[ClientKey::Ability1]), CAST],
        );
        const SHOT: u32 = 4465;
        assert_went_as_the_client(
            &arsenal().cast_moves(NET_SHOT, Scene::default(), SHOT, 7),
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.077, 0.012],
        );
    }

    /// Whirling Blade slows for the round trip only once the camera no longer turns the player,
    /// 0.2 s in: it goes as the client's own body did in the owner's second client trace of
    /// 2026-12-23, records 12141 to 12147 of the use at 12133, at a round trip of 44 ms.
    #[test]
    fn a_whirling_blade_waits_for_the_camera_as_the_client_s() {
        const WHIRLING_BLADE: NamedKeys = (
            "Ability_Sword_WhirlingBlade",
            &[(6, &[ClientKey::Ability1]), CAST],
        );
        const SPIN: u32 = 4957;
        const ROUND_TRIP: Duration = Duration::from_millis(44);
        const STANDS: usize = 8;
        let client_m = [0.065, 0.230, 0.348, 0.414, 0.439, 0.430, 0.386];
        let records = STANDS + client_m.len();
        let scene = Scene {
            round_trip: ROUND_TRIP,
            ..Scene::default()
        };
        let went = arsenal().cast_moves(WHIRLING_BLADE, scene, SPIN, records);
        assert_went_as_the_client(&went[STANDS..], &client_m);
    }

    /// the great axe's whirlwind moves by the keys while its clip is scaled to nothing: it goes as
    /// the client's own body did in the owner's client trace of 2026-12-24, records 9516 to 9525
    /// with the way forward held, at a round trip of 67 ms
    #[test]
    fn a_whirlwind_goes_by_the_keys_as_the_client_s() {
        const FORWARD: &[ClientKey] = &[ClientKey::Forward];
        const WHIRLWIND: NamedKeys = (
            "Ability_Greataxe_Whirlwind",
            &[
                (3, &[ClientKey::Ability1, ClientKey::Forward]),
                (60, FORWARD),
            ],
        );
        const SPIN: u32 = 4899;
        const ROUND_TRIP: Duration = Duration::from_millis(67);
        let client_m = [
            0.034, 0.065, 0.093, 0.124, 0.154, 0.184, 0.215, 0.234, 0.235, 0.234,
        ];
        let scene = Scene {
            round_trip: ROUND_TRIP,
            ..Scene::default()
        };
        let went = arsenal().cast_moves(WHIRLWIND, scene, SPIN, client_m.len());
        assert_went_as_the_client(&went, &client_m);
    }

    /// the fire staff's heavy aim moves by the keys: it goes as the client's own velocity did in
    /// the owner's client trace of 2026-12-24, records 6882 to 6890, from a stand
    #[test]
    fn a_heavy_aim_goes_by_the_keys_as_the_client_s() {
        const FLAME_AIM: NamedKeys = (
            "Ability_Firestaff_FlameThrower",
            &[
                (6, &[ClientKey::Ability1]),
                (40, &[]),
                (30, &[ClientKey::Forward]),
            ],
        );
        const AIM_STRAFE: u32 = 2278;
        /// the fire staff's passive the player held in these records
        const HASTE: &str = "Status_Passive_Firestaff_Pyro_Haste";
        let client_m = [
            0.0143, 0.0286, 0.0429, 0.0572, 0.0715, 0.0858, 0.0979, 0.0978, 0.0978,
        ];
        let arsenal = arsenal();
        let haste = arsenal.effects.by_id(HASTE).unwrap().move_speed_mod as f32;
        let mut scene = Scene::default();
        scene.state.multipliers.move_speed += haste;
        let went = arsenal.cast_moves(FLAME_AIM, scene, AIM_STRAFE, client_m.len());
        assert_went_as_the_client(&went, &client_m);
    }

    /// Every weapon of the mastery trees plays its attacks, its aim or block, its moves and
    /// each of its active abilities with no error, and every ability starts.
    #[test]
    fn every_weapon_plays_every_move_and_ability() {
        use ClientKey::{Ability1, Attack, Back, Block, Crouch, Dodge, Forward, Jump, Left};
        use ClientKey::{Prone, Right, Sheathe, SwapWeapon, Walk};
        const LONG: u16 = 90;
        const TAP: u16 = 3;
        // the pylon tells its owner that it stands, and the ability starts then
        const PYLON: &str = "IceMagic_IcePylon";
        const PYLON_STANDS: &str = "Pylon_Spawn";
        let arsenal = arsenal();
        let moves: [NamedKeys; 14] = [
            ("light chain", &[REST, (100, &[Attack]), (LONG, &[])]),
            (
                "light twice",
                &[
                    REST,
                    (TAP, &[Attack]),
                    (12, &[]),
                    (TAP, &[Attack]),
                    (LONG, &[]),
                ],
            ),
            ("block", &[REST, (30, &[Block]), (30, &[])]),
            (
                "block attack",
                &[
                    REST,
                    (25, &[Block]),
                    (TAP, &[Block, Attack]),
                    (60, &[Block]),
                    (30, &[]),
                ],
            ),
            (
                "block hold attack",
                &[REST, (25, &[Block]), (40, &[Block, Attack]), (60, &[])],
            ),
            (
                "run attack",
                &[
                    REST,
                    (30, &[Forward]),
                    (TAP, &[Forward, Attack]),
                    (60, &[Forward]),
                ],
            ),
            (
                "jump attack",
                &[
                    REST,
                    (TAP, &[Jump]),
                    (12, &[]),
                    (TAP, &[Attack]),
                    (LONG, &[]),
                ],
            ),
            (
                "dodge attack",
                &[
                    REST,
                    (2, &[Forward, Dodge]),
                    (8, &[Forward]),
                    (TAP, &[Forward, Attack]),
                    (60, &[]),
                ],
            ),
            (
                "dodge twice",
                &[
                    REST,
                    (2, &[Left, Dodge]),
                    (10, &[]),
                    (2, &[Right, Dodge]),
                    (40, &[]),
                ],
            ),
            (
                "crouch",
                &[
                    REST,
                    (2, &[Crouch]),
                    (30, &[Forward]),
                    (TAP, &[Attack]),
                    (60, &[]),
                ],
            ),
            (
                "prone",
                &[
                    REST,
                    (2, &[Prone]),
                    (40, &[Forward]),
                    (2, &[Prone]),
                    (60, &[]),
                ],
            ),
            (
                "walk",
                &[
                    REST,
                    (30, &[Walk, Forward]),
                    (30, &[Back]),
                    (30, &[Left, Block]),
                ],
            ),
            (
                "sheathe",
                &[
                    REST,
                    (2, &[Sheathe]),
                    (30, &[Forward]),
                    (TAP, &[Attack]),
                    (60, &[]),
                ],
            ),
            (
                "swap",
                &[
                    REST,
                    (2, &[SwapWeapon]),
                    (30, &[]),
                    (TAP, &[Attack]),
                    (60, &[]),
                ],
            ),
        ];
        let casts: [NamedKeys; 3] = [
            (
                "tap",
                &[
                    REST,
                    (TAP, &[Ability1]),
                    (20, &[]),
                    (TAP, &[Attack]),
                    (150, &[]),
                ],
            ),
            (
                "hold",
                &[
                    REST,
                    (75, &[Ability1]),
                    (30, &[Ability1, Attack]),
                    (20, &[Ability1]),
                    (120, &[]),
                ],
            ),
            (
                "after a light attack",
                &[
                    REST,
                    (TAP, &[Attack]),
                    (10, &[]),
                    (30, &[Ability1]),
                    (LONG, &[]),
                ],
            ),
        ];
        let wrong = errors_of(&arsenal.builds.weapons, |weapon| {
            let mut wrong = Vec::new();
            let scene = Scene {
                gear: arsenal.gear(weapon),
                effects: Some(&arsenal.effects),
                ..Scene::default()
            };
            for (name, keys) in &moves {
                if let Err(error) = play_scene(&arsenal.template, &scene, keys) {
                    wrong.push(format!("{} {name}: {error}", weapon.pool));
                }
            }
            let learned: Vec<u32> = weapon
                .nodes
                .iter()
                .map(|node| lowercase_crc32(&node.id))
                .collect();
            let active = weapon.nodes.iter().filter(|node| node.active);
            let with_upgrades = active.flat_map(|node| {
                let alone = vec![lowercase_crc32(&node.id)];
                [
                    (node, "all upgrades", learned.clone()),
                    (node, "no upgrade", alone),
                ]
            });
            for (node, upgrades, learned) in with_upgrades {
                let scene = Scene {
                    abilities: on_the_first_key(lowercase_crc32(&node.id), learned),
                    spell_says: (node.id == PYLON).then(|| lowercase_crc32(PYLON_STANDS)),
                    ..scene.clone()
                };
                let (mut starts, mut reaches) = (false, false);
                let mut played = Vec::new();
                for (name, keys) in &casts {
                    match play_scene(&arsenal.template, &scene, keys) {
                        Err(error) => {
                            wrong.push(format!("{} {upgrades} {name}: {error}", node.id));
                        }
                        Ok(records) => {
                            starts |= asked(&records, |action| match action {
                                StepAction::AbilityStarts(ability) => Some(*ability),
                                _ => None,
                            })
                            .contains(&lowercase_crc32(&node.id));
                            reaches |= records.iter().any(|record| reaches_the_world(&record.step));
                            played.push(base(&records));
                        }
                    }
                }
                if !starts {
                    let id = &node.id;
                    wrong.push(format!("{id} {upgrades} does not start, plays {played:?}"));
                } else if !reaches {
                    wrong.push(format!("{} {upgrades} sends nothing", node.id));
                }
            }
            wrong
        });
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}
