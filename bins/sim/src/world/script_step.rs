// SPDX-License-Identifier: AGPL-3.0-or-later
//! The world's side of a player's script ([`super::script_facts`] has the player's own): what the
//! script asks of the wars, the game modes, the gathers and the performances around the player,
//! read before its input records run, and the run of one record with all it changes on the
//! player ([`run_record`]).

use std::collections::BTreeMap;

use bevy_ecs::entity::Entity;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::music::PerformanceStage;
use nw_messages::paperdoll::{SlotBits, slot};
use nw_messages::{AlcPosture, BUILDER_IDLE, InputRecord, Shields};
use nw_sim_core::Posture;
use nw_sim_core::among::AmongCharacters;
use nw_sim_core::movement::Ground;
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::buses::{Interaction, PlayerBuses, PlayerGameModes, Warfare};
use nw_sim_core::slayer_script::components::{ComponentTables, PlayerHit};
use nw_sim_core::slayer_script::layers::Layer;
use nw_sim_core::slayer_script::motion::{ClipStep, ScriptMotion};
use nw_sim_core::slayer_script::runner::{PlayerRunner, RunnerFacts, RunnerStep, RunnerTemplate};
use nw_sim_core::slayer_script::steps::{StepAction, StepEvent};
use nw_sim_core::slayer_script::{CollisionIgnores, HandMaps};
use nw_sim_core::traversal::TraversalFacts;

use crate::player_content::PlayerContent;
use nw_content::combat::CombatData;

use super::abilities::{AbilityRecord, MoveMarkers, OWN_EFFECT_POTENCY, held_abilities};
use super::attack::Vitals;
use super::camps::CampBuild;
use super::gathering::cage_gather;
use super::gear::{Gear, HandMove};
use super::script_events::ScriptHitsMade;
use super::script_facts::{
    BodyClock, LastStep, Surroundings, control_byte, held_status_effects, mapped_abilities,
    script_abilities, script_body, script_gear, script_state,
};
use super::slayer::{PULL_ANGLE_DEG, PULL_POWER_LEVEL};
use super::{Player, SimWorld, duel, unix_ns};

/// The script's marker bits the server reads (the names are the CRC-32 of the bits' hashes,
/// Observed): the ability's aim view (`AimDownSightsAbility`), the strafe (`ForceStrafeNav`), the
/// walk (`ForceWalk`) and the tool's impact (`GatherMomentOfImpact`).
const AIMS_BIT: u32 = 0x7;
const STRAFES_BIT: u32 = 0xa0;
const WALKS_BIT: u32 = 0xa1;
const GATHER_IMPACT_BIT: u32 = 0xa3;
/// The script's tag bits the server reads (the names are the CRC-32 of the bits' hashes,
/// Observed): the posture the body has and the one it is asked for, the moves back, the mount.
const CROUCH_BIT: u32 = 0x10;
const CROUCH_DESIRED_BIT: u32 = 0x11;
const PRONE_BIT: u32 = 0x12;
const PRONE_DESIRED_BIT: u32 = 0x13;
const BACK_NAV_BITS: [u32; 3] = [0x17, 0x1c, 0x1d];
const MOUNT_BIT: u32 = 0x57;
/// How many tags, from the first on, the own state carries as its slayer script flags. Observed
/// (client C text): `FUN_142a2bc70` copies the field into the state's `+0x430`, and
/// `FUN_142a2cbc0` copies that word into the script's tags 0 to 12. Retail's flags of a loaded
/// musket shot (449 loads) are two of them: `0x400` is `GenericTagA` (Power Shot), `0x1000` is
/// `GenericTagC` (Powder Burn).
const WIRE_TAGS: u32 = 13;
/// Microseconds in a millisecond of the input clock.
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
    /// The stage of the performance it plays in; `Unknown` (0) for none.
    pub(super) performance: PerformanceStage,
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
            crouch: tag(CROUCH_BIT)?,
            crouch_desired: tag(CROUCH_DESIRED_BIT)?,
            prone: tag(PRONE_BIT)?,
            prone_desired: tag(PRONE_DESIRED_BIT)?,
            mount: tag(MOUNT_BIT)?,
        })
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

/// A player's script and what the server keeps for it from record to record.
#[derive(Default)]
pub(super) struct PlayerScript {
    /// The runner, made at the first input record.
    runner: Option<PlayerRunner>,
    /// The body's last step.
    pub(super) last: LastStep,
    /// The hit it took since the last record.
    pub(super) hit: Option<PlayerHit>,
    /// The hits in a row its abilities count, by the CRC-32 of the ability's id.
    pub(super) hits_in_a_row: BTreeMap<u32, u8>,
    /// The immunities that are on, by the step that gave each: whether a hit shows the text.
    immune: BTreeMap<Option<u32>, bool>,
    /// Its grit is on.
    pub(super) grit: bool,
    /// It takes no reaction to hits.
    pub(super) no_reaction: bool,
    /// The melee hits it made lately.
    pub(super) hits_made: ScriptHitsMade,
    /// The quick slot its last quick slot key named (a paperdoll slot).
    pub(super) quick_slot: Option<u32>,
}

impl PlayerScript {
    /// A mob pulls the player: a hit of power level [`PULL_POWER_LEVEL`] from the front.
    pub(super) fn pulled(&mut self) {
        self.hit = Some(PlayerHit {
            reactions: 1,
            power_level: PULL_POWER_LEVEL as i32,
            angle_deg: PULL_ANGLE_DEG,
            ..PlayerHit::default()
        });
    }

    /// The immunities that are on as the shields of the player.
    fn shields(&self) -> Shields {
        self.immune
            .values()
            .fold(Shields::NONE, |sum, shown| sum.and(Shields::one(*shown)))
    }

    /// Takes the immunities, the grit and the reaction switch out of `events` and gives back the
    /// others, in order.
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
    /// Its time on the client's clock, ms.
    pub(super) clock_ms: u64,
    /// The sim time, ms, and the server time, ms since 2000-01-01.
    pub(super) at_ms: (u64, u64),
    /// The player's vitals.
    pub(super) vitals: &'a Vitals,
    /// The world around it.
    pub(super) world: &'a WorldFacts,
    /// The height of the sea, m.
    pub(super) sea_level_m: f32,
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
fn tree_of(content: &PlayerContent, item: &str) -> Option<u32> {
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

/// Applies what the script asks of the stamina and the loaded ammo of `player` at `now_ms`, and
/// gives back the other events, in order. A cost over time is its table cost a second
/// (`FUN_1446146f0`).
fn spend_costs(
    player: &mut Player,
    events: Vec<StepEvent>,
    tables: &ComponentTables,
    now_ms: u64,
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
            StepAction::StaminaRegen(runs) => player.stamina.script_regen(runs),
            StepAction::ConsumeAmmo(count) => {
                if let Some(gear) = player.gear.as_mut() {
                    gear.take_loaded(count, now_ms);
                }
            }
            _ => others.push(event),
        }
    }
    others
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
    let rules = &content.status_effects;
    let abilities_on = held_abilities(
        (
            &player.masteries,
            player.gear.as_ref(),
            &player.attributes,
            &player.status_effects,
        ),
        content,
    );
    let stats = content
        .attribute_bonuses
        .stats_of(abilities_on.iter().copied());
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
        .free_cooldowns_of(abilities_on.iter().copied())
    {
        *free.entry(lowercase_crc32(id)).or_default() += count;
    }
    let free_uses = free
        .into_iter()
        .filter(|(ability, given)| player.abilities.free_use_left(*ability, *given))
        .map(|(ability, _)| ability)
        .collect();
    let mut cooldowns = player
        .abilities
        .script_cooldowns(server_ms, (mapped.clone(), free_uses));
    cooldowns.consumables = player
        .cooldowns
        .iter()
        .map(|cooldown| (cooldown.consumable, cooldown.end_us))
        .collect();
    let gear = player
        .gear
        .as_ref()
        .map(|gear| script_gear(data.player_items(), gear, player.tracked.equip_load()))
        .unwrap_or_default();
    let feet = player.tracked.position();
    let body = script_body(
        &player.tracked,
        (ground.ground, facts.sea_level_m),
        BodyClock {
            number: facts.counter,
            time_us: facts.clock_ms.saturating_mul(US_PER_MS),
        },
        player.script.last,
    );
    let state = script_state(
        player,
        facts.vitals,
        Surroundings {
            encumbrance: facts.world.encumbrance,
            gathering_item_valid: facts.world.gathering_item_valid,
            obstacles: TraversalFacts::ahead(ground.ground, feet, player.tracked.traversal_way()),
            mount: player.mount.script_mount(
                &content.mounts,
                player.tracked.mount_now(),
                player.mount.walks_slowly(),
            ),
            performance: facts.world.performance,
            emote_allowed: emote_allowed(content, player, facts.record),
            in_tutorial: facts.world.in_tutorial,
        },
        now_ms,
    );
    let buses = PlayerBuses {
        abilities: script_abilities(
            &player.masteries,
            held,
            &abilities_on,
            player.script.hits_in_a_row.clone(),
        ),
        auto_traverse: player.slayer.auto_traverse(),
        unstuck: player.travel.unstuck_due(),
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
        ..PlayerBuses::default()
    };
    let hit = player.script.hit.take();
    if let Some(key) = facts.record.quick_slot_key() {
        player.script.quick_slot = Some(slot::QUICK_SLOTS[key]);
    }
    let before = HandMaps {
        active: gear.active,
        sheathed: gear.sheathed,
    };
    let runner = match &mut player.script.runner {
        Some(runner) => runner,
        none => none.insert(template.player(player.number, &body, &gear)?),
    };
    let step = runner.step(
        facts.record,
        facts.frame_s,
        RunnerFacts {
            control: control_byte(player.status_effects.script_control(rules)),
            body,
            gear: &gear,
            state,
            cooldowns,
            buses,
            status_effects: held_status_effects(&player.status_effects, rules),
            hit: hit.as_ref(),
            builder: player
                .travel
                .camp_build
                .as_ref()
                .map_or(BUILDER_IDLE, CampBuild::builder_state),
        },
    )?;
    let markers = MoveMarkers {
        aiming: runner.marker(AIMS_BIT)?,
        strafing: runner.marker(STRAFES_BIT)?,
        force_walking: runner.marker(WALKS_BIT)?,
    };
    let gather_impact = runner.marker(GATHER_IMPACT_BIT)?;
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
            key: 0,
            counter: facts.counter,
            now_ms,
            server_ms,
        },
    );
    let events = spend_costs(player, events, tables, now_ms);
    for id in status_effects {
        player
            .status_effects
            .add_own(rules, id, (OWN_EFFECT_POTENCY, number), server_ms);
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
    Ok(RecordRun {
        layers,
        tags,
        motion,
        clip_step,
        events,
        hand_move,
        ignores,
    })
}

impl SimWorld {
    /// What the script of player `entity` asks of the world now; `None` for no such player.
    pub(super) fn script_world(&self, entity: Entity) -> Option<WorldFacts> {
        let player = self.world.get::<Player>(entity)?;
        let number = player.number;
        let mode = self
            .arena_matches
            .game_mode_of(number)
            .or_else(|| self.duels.dueling(number).then_some(duel::DUEL_GAME_MODE));
        let gather = cage_gather(&self.open_gathers, number);
        let gear = player.gear.as_ref();
        let interaction = if gear.and_then(super::gear::Gear::open_storage_id).is_some() {
            Interaction::Storage
        } else if gather.is_some() || player.open_interaction.is_some() {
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
            gathering_item_valid: gather
                .and_then(|gather| gather.tool_slot)
                .is_none_or(|slot| gear.is_some_and(|gear| gear.worn_item(slot).is_some())),
            performance: self.performances.stage_of(number),
            in_tutorial: self.tutorials.contains_key(&number),
        })
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::gear::Hands;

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
                gathering_item_valid: true,
                performance: PerformanceStage::Unknown,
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
        assert_eq!((hit.power_level, hit.reactions), (LEVEL, 1));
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
        assert_eq!(spend_costs(&mut player, events, &tables, 0), [used]);
        let left = full - STAMINA * (HALF + FRAME_S);
        assert!((player.stamina.current() - left).abs() < f32::EPSILON);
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

    use nw_messages::client_keys::{ClientControls, InputDevice};
    use nw_sim_core::slayer_script::components::ComponentTables;

    use super::super::tests::{NOW, connection, join, runner_world};
    use super::*;
    use crate::combat::test_support::test_scripts;

    const FRAME_S: f32 = 1.0 / 30.0;
    const SEA_M: f32 = -100.0;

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
                        clock_ms: NOW,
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
}
