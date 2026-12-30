// SPDX-License-Identifier: AGPL-3.0-or-later
//! The server's facts of a player for its Slayer script ([`nw_sim_core::slayer_script`]): each
//! part of [`RunnerFacts`](nw_sim_core::slayer_script::runner::RunnerFacts) made from the
//! server's own state of the player. The client's word goes in only as its input record.

use std::collections::BTreeMap;

use nw_content::character_points::ATTRIBUTE_COUNT;
use nw_content::item_rules::{Consumable, ItemRules};
use nw_content::player_items::PlayerItems;
use nw_content::status_effects::{Control, StatusEffectRules};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::paperdoll::slot;
use nw_messages::{DATA_BITS_ACTIVE, FishingState, MAX_MAPPED_SLOTS, with_floor_bit};
use nw_sim_core::character::{PLAYER_RADIUS_M, floor_steepness};
use nw_sim_core::footing::GROUND_DISTANCE_MAX_M;
use nw_sim_core::movement::Ground;
use nw_sim_core::slayer_script::buses::PlayerAbilities;
use nw_sim_core::slayer_script::components::{
    Gauge, InteractionPlace, MappedAbility, PlayerState, PlayerVitals, PlayerWindows, RoadUnder,
    StatMultipliers,
};
use nw_sim_core::slayer_script::facets::{TRAVERSAL_KINDS, TraversalPoint};
use nw_sim_core::slayer_script::items::{AmmoType, ItemFacts, ItemUse};
use nw_sim_core::slayer_script::motion::Rotation;
use nw_sim_core::slayer_script::mounts::RiddenMount;
use nw_sim_core::slayer_script::{
    CONTROL_FREE, HeldStatusEffect, PlayerBody, PlayerGear, WornItem,
};
use nw_sim_core::steering::yaw_gap;
use nw_sim_core::traversal::TraversalFacts;
use nw_sim_core::{EquipLoad, Footing, Position, TrackedBody};

use super::Player;
use super::abilities::{HeldAbility, MAX_CHARGE};
use super::attack::Vitals;
use super::gear::Gear;
use super::hit_reaction::GRIT_MAX;
use super::music::ScriptPerformance;
use super::progression::Masteries;
use super::stamina::MAX_STAMINA;
use super::status_effects::StatusEffects;

/// The bits of the record's control byte (`FUN_142a2e1a0`): the first four are set while no
/// status effect keeps the player from it, the last two while one holds it.
const MAY_SPRINT: u8 = 1 << 0;
const MAY_RUN: u8 = 1 << 1;
const MAY_NAVIGATE: u8 = 1 << 2;
const MAY_DODGE: u8 = 1 << 3;
const SILENCED: u8 = 1 << 4;
const STUNNED: u8 = 1 << 5;
const _: () = assert!(CONTROL_FREE == MAY_SPRINT | MAY_RUN | MAY_NAVIGATE | MAY_DODGE);

/// The control byte of a player whose status effects hold it so.
pub(super) const fn control_byte(control: Control) -> u8 {
    let mut byte = CONTROL_FREE;
    if control.no_sprint {
        byte &= !MAY_SPRINT;
    }
    if control.no_run {
        byte &= !MAY_RUN;
    }
    if control.no_nav {
        byte &= !MAY_NAVIGATE;
    }
    if control.no_dodge {
        byte &= !MAY_DODGE;
    }
    if control.silenced {
        byte |= SILENCED;
    }
    if control.stunned {
        byte |= STUNNED;
    }
    byte
}

/// What the use of an item depends on now, as [`super::SimWorld::consume`] asks it.
pub(super) struct UseFacts<'a> {
    /// The consumables.
    pub(super) rules: &'a ItemRules,
    /// The player is in combat.
    pub(super) in_combat: bool,
    /// The player rides.
    pub(super) mounted: bool,
    /// Whether the loot limit of the id is at its limit.
    pub(super) limit_reached: &'a dyn Fn(&str) -> bool,
}

impl UseFacts<'_> {
    /// Which use tests the item passes; an item that is no consumable has none to fail.
    fn of(&self, consumable: Option<&Consumable>) -> ItemUse {
        let limit = consumable.and_then(|item| item.required_inactive_limit.as_deref());
        ItemUse {
            now: true,
            combat: !(self.in_combat && consumable.is_some_and(|item| item.disabled_in_combat)),
            mount: self.mounted || !consumable.is_some_and(|item| item.mount_only),
            loot_limit: !limit.is_some_and(self.limit_reached),
        }
    }
}

/// The gear of a player for its script.
pub(super) fn script_gear(
    items: &PlayerItems,
    gear: &Gear,
    equip_load: EquipLoad,
    uses: &UseFacts<'_>,
) -> PlayerGear {
    let hands = gear.hands();
    let worn = gear
        .shown_items()
        .into_iter()
        .filter_map(|(slot_id, item_id)| {
            let item = items.get(&item_id)?;
            let consumable = uses.rules.consumable(&item_id);
            let loaded_ammo = slot_id
                .checked_sub(slot::MAIN_HAND_OPTION_1)
                .and_then(|option| hands.ammo.get(option as usize).copied().flatten())
                .map_or(0, |ammo| ammo.count);
            Some(WornItem {
                slot: slot_id,
                classes: item.classes.clone(),
                facts: ItemFacts {
                    weapon: item.weapon,
                    // The server wears only what the player may wear.
                    equippable: true,
                    usable: uses.of(consumable),
                    consumable: consumable.map(|item| lowercase_crc32(&item.id)),
                    tags: item.tags.clone(),
                    off_hand_tags: item.off_hand_tags.clone(),
                    // The client's tool search leaves out an item whose method 0x180 holds
                    // (`FUN_146988ff0`, Observed); that it means no durability left is Inferred.
                    gathers: if gear.shown_broken(slot_id) {
                        Vec::new()
                    } else {
                        item.gathers.clone()
                    },
                    ammo: item
                        .ammo_type
                        .as_deref()
                        .and_then(AmmoType::of)
                        .unwrap_or_default(),
                },
                loaded_ammo,
            })
        })
        .collect();
    PlayerGear {
        active: hands.active(),
        sheathed: hands.sheathed(),
        attached: hands.attached(),
        worn,
        equip_load,
    }
}

/// The status effects a player holds; `counter`: the input record that the script runs.
pub(super) fn held_status_effects(
    effects: &StatusEffects,
    rules: &StatusEffectRules,
    counter: Option<u16>,
) -> Vec<HeldStatusEffect> {
    effects
        .stacked_rules(rules)
        .map(|(rule, stacks)| HeldStatusEffect {
            id: rule.crc,
            categories: rule
                .categories
                .iter()
                .map(|category| lowercase_crc32(category))
                .collect(),
            stacks,
            jump: rule.jump,
            over: counter.is_some_and(|counter| effects.is_over_in(rule.crc, counter)),
        })
        .collect()
}

/// What the script reads of a player's surroundings that the player itself does not hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Surroundings {
    /// The weight of its bag as a share of its encumbrance limit.
    pub(super) encumbrance: f32,
    /// It wears the tool of the object it gathers, or the object needs none.
    pub(super) gathering_item_valid: bool,
    /// The tag of the animation its gather plays.
    pub(super) gathering_tag: Option<u32>,
    /// Where it goes for its gather.
    pub(super) gather_place: Option<InteractionPlace>,
    /// It has a crafting station open.
    pub(super) at_station: bool,
    /// The tag of the animation of the crafting station it has open.
    pub(super) crafting_tag: Option<&'static str>,
    /// The obstacles ahead of its body.
    pub(super) obstacles: TraversalFacts,
    /// The mount it rides or summons ([`super::mount::PlayerMount::script_mount`]).
    pub(super) mount: Option<RiddenMount>,
    /// The performance it plays in.
    pub(super) performance: ScriptPerformance,
    /// The value of each attribute.
    pub(super) attributes: [u32; ATTRIBUTE_COUNT],
    /// The fishing state its record counts for ([`super::fishing::PlayerFishing::record_state`]).
    pub(super) fishing: FishingState,
    /// The emote its record asks for, when it may play it.
    pub(super) emote_allowed: Option<u32>,
    /// It is in the tutorial.
    pub(super) in_tutorial: bool,
    /// The road under it.
    pub(super) road: RoadUnder,
    /// What its status effects make of its speeds.
    pub(super) multipliers: StatMultipliers,
}

/// The road of `ground` under feet at `feet`.
pub(super) fn road_under(ground: &(impl Ground + ?Sized), feet: Position) -> RoadUnder {
    RoadUnder {
        share: ground.road_share(feet.x, feet.y),
        off_terrain_m: ground
            .height_at(feet.x, feet.y)
            .map_or(f32::INFINITY, |terrain| (feet.z - terrain).abs()),
    }
}

/// The places where the body of `tracked` meets the obstacles ahead, in the script's order. Each
/// is the ledge the client's last cast touches, with the turn from the body's front (Observed: the
/// ends of `FUN_1441601e0`, `FUN_144160ad0` and `FUN_14415f540`).
fn traversal_points(
    tracked: &TrackedBody,
    obstacles: TraversalFacts,
) -> [Option<TraversalPoint>; TRAVERSAL_KINDS] {
    let front = tracked.body_yaw().unwrap_or_default();
    [obstacles.step_up, obstacles.vault, obstacles.mantle].map(|ledge| {
        let ledge = ledge?;
        let [into_x, into_y] = ledge.into_face;
        Some(TraversalPoint {
            place: [ledge.place.x, ledge.place.y, ledge.place.z],
            length_m: ledge.length_m.unwrap_or_default(),
            turn_rad: yaw_gap(front, (-into_x).atan2(into_y)),
            landing_m: ledge.landing_m,
        })
    })
}

/// The vitals, gauges and windows of `player` at `now_ms`.
pub(super) fn script_state(
    player: &Player,
    vitals: &Vitals,
    around: Surroundings,
    now_ms: u64,
) -> PlayerState {
    // Points up to some ten thousands.
    #[allow(clippy::cast_precision_loss)]
    let points = |value: u32| value as f32;
    PlayerState {
        vitals: PlayerVitals {
            health: points(vitals.health.current()),
            max_health: points(vitals.health.max()),
            dead: vitals.dead_since_ms.is_some(),
            deaths_door: vitals.deaths_door_since_ms.is_some(),
        },
        stamina: Gauge {
            now: player.stamina.current(),
            most: MAX_STAMINA,
        },
        mana: Gauge {
            now: player.abilities.mana.current,
            most: player.abilities.mana.max,
        },
        multipliers: around.multipliers,
        grit: Gauge {
            now: vitals.grit.value_at(now_ms),
            most: GRIT_MAX,
        },
        grit_active: player.script.grit,
        charge: Gauge {
            now: player.abilities.charge.points(),
            most: MAX_CHARGE,
        },
        attributes: around.attributes,
        in_group: player.social.group().is_some(),
        charge_over_time: player.abilities.charge.drains(),
        combo_points: player.combo.whole(),
        riding: player.mount.rides(),
        mount: around.mount,
        points: traversal_points(&player.tracked, around.obstacles),
        settings: player.slayer.settings(),
        in_combat: player.combat.in_combat(),
        // On foot it is the unstuck's kneel (`script_step::kneels_for_travel`).
        fast_travel: player.travel.channel_holds_player() && player.mount.rides(),
        performance_stage: around.performance.stage as u8,
        performance_grade: around.performance.grade,
        performance_instrument: around.performance.instrument,
        fishing: around.fishing,
        emote_allowed: around.emote_allowed,
        stealthed: player.stealthed,
        in_tutorial: around.in_tutorial,
        encumbrance: around.encumbrance,
        windows: PlayerWindows {
            loadout: player.looking_through_loadout,
            store: player.in_store.unwrap_or_default(),
            mount_choice: player.mount.chooses_mount(),
            transmog: player.in_transmog,
            mount_attachments: player.mount.shows_attachments(),
            armor_dyeing: player.dyes_armor,
        },
        gathering_item_valid: around.gathering_item_valid,
        gathering_tag: around.gathering_tag,
        at_station: around.at_station,
        crafting_tag: around.crafting_tag,
        homing: player.script.homes(),
        road: around.road,
        interaction: around.gather_place,
    }
}

/// The abilities of a player whose weapon in the hand is of the tree of pool `held`, with those
/// that are `on` (ids), and the hits in a row of each that counts them; `tracked_spell_lives`: a thing
/// it placed is in the world.
pub(super) fn script_abilities(
    masteries: &Masteries,
    held: Option<u32>,
    on: &[HeldAbility<'_>],
    hits_in_a_row: BTreeMap<u32, u8>,
    tracked_spell_lives: bool,
) -> PlayerAbilities {
    PlayerAbilities {
        held: held
            .map(|pool| masteries.learned_in(pool).collect())
            .unwrap_or_default(),
        learned: masteries.spent_points().map(lowercase_crc32).collect(),
        on: on
            .iter()
            .map(|(ability, _)| lowercase_crc32(ability))
            .collect(),
        hits_in_a_row,
        mapped: masteries
            .mapped()
            .find(|(pool, _)| Some(*pool) == held)
            .map_or([None; MAX_MAPPED_SLOTS], |(_, slots)| slots),
        tracked_spell_lives,
    }
}

/// The abilities on the keys of a player's weapons `trees` (the pools of their trees, the one
/// in the hand `held`).
pub(super) fn mapped_abilities(
    masteries: &Masteries,
    held: Option<u32>,
    trees: &[u32],
) -> Vec<MappedAbility> {
    masteries
        .mapped()
        .filter(|(pool, _)| trees.contains(pool))
        .flat_map(|(pool, slots)| {
            slots
                .into_iter()
                .enumerate()
                .filter_map(move |(key, slot)| {
                    Some(MappedAbility {
                        ability: slot?,
                        key,
                        in_hand: Some(pool) == held,
                    })
                })
        })
        .collect()
}

/// The body's last two steps, for the velocities the script reads.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct LastStep {
    /// The velocity the last step moved the body by, m/s ([`output_velocity`]).
    pub(super) output_mps: [f32; 3],
    /// How far the body went in it, over its time, m/s.
    pub(super) went_mps: [f32; 3],
    /// The velocity of the body's own motion in it, m/s
    /// ([`nw_sim_core::slayer_script::motion::BodyStep::own_mps`]).
    pub(super) own_mps: [f32; 3],
    /// The yaw it left the body with, rad, and the rotation of that yaw.
    pub(super) facing: Option<(f32, Rotation)>,
}

/// the velocity a step of `asked_mps` moves the body by, m/s: along the floor of `normal` while
/// the body follows it ([`TrackedBody::follows_floor`]) and gravity pulls it, else level with its
/// own rise (`FUN_142a2ac20`)
pub(super) fn output_velocity(
    asked_mps: [f32; 2],
    (normal, gravity): (Option<[f32; 3]>, f32),
    rise_mps: f32,
) -> [f32; 3] {
    match normal.filter(|_| gravity > 0.0) {
        Some(normal) => along_ground(asked_mps, normal),
        None => [asked_mps[0], asked_mps[1], rise_mps],
    }
}

/// The state a record's body is in: its number, and its time on the client's clock, µs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BodyClock {
    /// The own state number of the record.
    pub(super) number: u16,
    /// The record's time.
    pub(super) time_us: u64,
}

/// The unit normal of the floor under `feet`: on foot the plane at the one point under the middle
/// ([`floor_steepness`]), on a mount the rise across the body's capsule.
pub(super) fn ground_normal(ground: &dyn Ground, feet: Position, mounted: bool) -> [f32; 3] {
    let floor = |x: f32, y: f32| ground.floor_at(x, y, feet.z);
    let across = |[x, y]: [f32; 2]| {
        let [side_x, side_y] = [x * PLAYER_RADIUS_M, y * PLAYER_RADIUS_M];
        floor(feet.x + side_x, feet.y + side_y)
            .zip(floor(feet.x - side_x, feet.y - side_y))
            .map_or(0.0, |(ahead, behind)| {
                (ahead - behind) / (2.0 * PLAYER_RADIUS_M)
            })
    };
    let slope = [[1.0, 0.0], [0.0, 1.0]].map(|way| {
        if mounted {
            across(way)
        } else {
            floor_steepness(ground, feet, way)
        }
    });
    let length = (slope[0] * slope[0] + slope[1] * slope[1] + 1.0).sqrt();
    [-slope[0] / length, -slope[1] / length, 1.0 / length]
}

/// The velocity (`x`, `y`) turned along a floor of the unit normal `normal`: as fast, the same way
/// (`FUN_142a2ac20`).
fn along_ground([x, y]: [f32; 2], normal: [f32; 3]) -> [f32; 3] {
    let rise_mps = -(normal[0] * x + normal[1] * y) / normal[2];
    let speed = x.hypot(y);
    let along = speed.hypot(rise_mps);
    if along > 0.0 {
        [x, y, rise_mps].map(|part| part * speed / along)
    } else {
        [0.0; 3]
    }
}

/// The body of a player for its script, before a record at `clock`: `tracked` over `ground` with
/// the sea at `sea_level_m`, after the step `last`.
pub(super) fn script_body(
    tracked: &TrackedBody,
    (ground, sea_level_m): (&dyn Ground, f32),
    clock: BodyClock,
    last: LastStep,
) -> PlayerBody {
    let feet = tracked.position();
    // Before its first input it faces yaw 0.
    let yaw = tracked.body_yaw().unwrap_or_default();
    PlayerBody {
        state_number: clock.number,
        time_anchor_us: clock.time_us,
        time_offset_ms: 0,
        place: [feet.x, feet.y, feet.z],
        data_bits: with_floor_bit(DATA_BITS_ACTIVE, tracked.is_grounded()),
        more_data_bits: 0,
        extra_network_data: 0,
        water_depth: Footing::of(ground, feet, sea_level_m).water.wire(),
        // the swim tests take a bed near the feet for a shore (`FUN_1421ad840`, `FUN_1421ad980`)
        ground_distance_m: if tracked.is_grounded() && !tracked.is_swimming() {
            0.0
        } else {
            ground
                .floor_at(feet.x, feet.y, feet.z)
                .map_or(GROUND_DISTANCE_MAX_M, |floor| {
                    (feet.z - floor).clamp(0.0, GROUND_DISTANCE_MAX_M)
                })
        },
        ground_normal: ground_normal(ground, feet, tracked.is_mounted()),
        on_character: false,
        velocity: last.own_mps,
        fall_mps: tracked.fall_mps(),
        output_velocity: last.output_mps,
        moved_velocity: last.went_mps,
        water_height_m: ground.water_at_feet(feet, sea_level_m),
        yaw,
        rotation: last
            .facing
            .filter(|(left_at, _)| *left_at == yaw)
            .map(|(_, rotation)| rotation),
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::CombatSource;
    use nw_content::generated::Tables;
    use nw_content::table::Table;
    use nw_sim_core::character::{ScriptedStep, swim_floor};
    use nw_sim_core::traversal::Ledge;
    use nw_sim_core::{CharacterInput, Intent};

    use super::*;

    fn table<T>(row: T) -> Table<T> {
        Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows: vec![row],
        }
    }

    /// Each status effect flag moves its own bit of the control byte: the first four are
    /// cleared, the last two set.
    #[test]
    fn each_flag_of_the_control_moves_its_own_bit() {
        let free = Control::default();
        assert_eq!(control_byte(free), CONTROL_FREE);
        let cases = [
            (
                Control {
                    no_sprint: true,
                    ..free
                },
                CONTROL_FREE & !MAY_SPRINT,
            ),
            (
                Control {
                    no_run: true,
                    ..free
                },
                CONTROL_FREE & !MAY_RUN,
            ),
            (
                Control {
                    no_nav: true,
                    ..free
                },
                CONTROL_FREE & !MAY_NAVIGATE,
            ),
            (
                Control {
                    no_dodge: true,
                    ..free
                },
                CONTROL_FREE & !MAY_DODGE,
            ),
            (
                Control {
                    silenced: true,
                    ..free
                },
                CONTROL_FREE | SILENCED,
            ),
            (
                Control {
                    stunned: true,
                    ..free
                },
                CONTROL_FREE | STUNNED,
            ),
        ];
        for (control, byte) in cases {
            assert_eq!(control_byte(control), byte, "{control:?}");
        }
    }

    /// A tool gathers its types until it has no durability left.
    #[test]
    fn a_broken_tool_gathers_nothing() {
        const TYPE: &str = "Mining";
        let weapon_slot = slot::MAIN_HAND_OPTION_1;
        let mut gear = super::super::gear::tests::starter_gear().expect("gear");
        let item_id = gear.worn_item(weapon_slot).expect("a worn item").to_owned();
        let master = serde_json::from_value(serde_json::json!({
            "item_id": item_id, "item_stats_ref": "tool",
        }))
        .expect("item row");
        let tool = serde_json::from_value(serde_json::json!({
            "weapon_id": "tool", "gathering_types": TYPE,
        }))
        .expect("weapon row");
        let items = PlayerItems::of(&CombatSource::from_tables(&Tables {
            master_item_definitions: vec![table(master)],
            weapon_item_definitions: vec![table(tool)],
            ..Tables::default()
        }));
        let gathers = |gear: &Gear| {
            let uses = UseFacts {
                rules: &ItemRules::from_tables(&Tables::default()),
                in_combat: false,
                mounted: false,
                limit_reached: &|_| false,
            };
            script_gear(&items, gear, EquipLoad::default(), &uses)
                .worn
                .into_iter()
                .find(|worn| worn.slot == weapon_slot)
                .expect("the tool")
                .facts
                .gathers
        };
        assert_eq!(gathers(&gear), [lowercase_crc32(TYPE)]);
        assert!(gear.wear_slot(weapon_slot, u32::MAX));
        assert!(gathers(&gear).is_empty());
    }

    /// The script starts the use of a consumable only while its row allows the use:
    /// `DisableUseInCombat` (`FUN_145c60620`), `IsMountConsumable` (`FUN_145c60790`) and
    /// `RequiredInactiveLootLimitID` (`FUN_145c606e0`).
    #[test]
    fn a_consumable_is_used_only_when_its_row_allows_it() {
        const FOOD: &str = "Food";
        const LIMIT: &str = "Mount_FoodDailyXP_Limit";
        let row = |fight: bool, mount: bool, limit: Option<&str>| {
            let row = serde_json::from_value(serde_json::json!({
                "consumable_id": FOOD, "disable_use_in_combat": fight,
                "is_mount_consumable": mount, "required_inactive_loot_limit_id": limit,
            }))
            .expect("consumable row");
            ItemRules::from_tables(&Tables {
                consumable_item_definitions: vec![table(row)],
                ..Tables::default()
            })
        };
        let passes = |rules: &ItemRules, in_combat: bool, mounted: bool, reached: bool| {
            let uses = UseFacts {
                rules,
                in_combat,
                mounted,
                limit_reached: &|limit| reached && limit == LIMIT,
            };
            let ItemUse {
                combat,
                mount,
                loot_limit,
                ..
            } = uses.of(Some(rules.consumable(FOOD).expect("the food")));
            [combat, mount, loot_limit]
        };
        let peaceful = row(true, false, None);
        assert_eq!(passes(&peaceful, true, false, false), [false, true, true]);
        assert_eq!(passes(&peaceful, false, false, false), [true; 3]);
        let mount_food = row(false, true, Some(LIMIT));
        assert_eq!(passes(&mount_food, true, false, false), [true, false, true]);
        assert_eq!(passes(&mount_food, true, true, true), [true, true, false]);
    }

    /// Each obstacle ahead is the place its cast touches, with the turn to it from the body's
    /// front.
    #[test]
    fn an_obstacle_ahead_is_a_place_with_the_turn_to_it() {
        const LENGTH_M: f32 = 0.5;
        const LANDING_M: f32 = 0.1;
        const TURN_RAD: f32 = 0.3;
        const TOLERANCE_RAD: f32 = 1e-5;
        let place = Position {
            x: 10.1,
            y: 20.6,
            z: 31.0,
        };
        let obstacles = TraversalFacts {
            vault: Some(Ledge {
                place,
                length_m: Some(LENGTH_M),
                into_face: [-TURN_RAD.sin(), TURN_RAD.cos()],
                landing_m: LANDING_M,
                face_m: 0.6,
                rise_m: 1.0,
            }),
            ..TraversalFacts::default()
        };
        // a body with no input yet faces north
        let [step_up, vault, mantle] = traversal_points(&TrackedBody::new(place), obstacles);
        assert_eq!((step_up, mantle), (None, None));
        let vault = vault.expect("the vault");
        assert_eq!(vault.place, [place.x, place.y, place.z]);
        assert_eq!((vault.length_m, vault.landing_m), (LENGTH_M, LANDING_M));
        assert!((vault.turn_rad - TURN_RAD).abs() < TOLERANCE_RAD);
    }

    /// the client's own trace of 2026-12-23, records 2240 to 2246: it runs down a hill
    /// (0.1407 m on the ground, 0.118 m down) and jumps, and keeps that speed in the jump
    /// (0.1411 m). ours cut it by the hill's slope once more
    #[test]
    fn a_jump_down_a_hill_keeps_its_speed() {
        const RECORD_S: f32 = 1.0 / 30.0;
        const RUN_DOWN_M: [f32; 3] = [-0.1400, -0.0142, -0.118];
        const JUMP_M: f32 = 0.1411;
        const NO_GRAVITY: f32 = 0.0;
        const CLOSE_MPS: f32 = 0.05;
        let [x, y, z] = RUN_DOWN_M;
        let flat = x.hypot(y);
        let steep = z / flat;
        let up = 1.0 / steep.hypot(1.0);
        let normal = [-steep * x / flat * up, -steep * y / flat * up, up];
        let asked = [x, y].map(|part| part / RECORD_S);
        let [jump_x, jump_y, rise] = output_velocity(asked, (Some(normal), NO_GRAVITY), 0.0);
        assert!((jump_x.hypot(jump_y) - JUMP_M / RECORD_S).abs() < CLOSE_MPS);
        assert!(rise.abs() < CLOSE_MPS);
    }

    /// the client's own trace of 2026-12-23, records 1474 to 1476: it sprints off a ledge 1.92 m
    /// high, 0.12 m past the edge, and keeps 0.183 m a record into its jump. ours took the ledge
    /// for a steep slope and cut the jump to 0.100 m
    #[test]
    fn a_ledge_beside_the_middle_is_no_slope() {
        const LEDGE_M: f32 = 1.92;
        const PAST_EDGE_M: f32 = 0.12;
        const RECORD_S: f32 = 1.0 / 30.0;
        const CLIENT_STEP_M: [f32; 2] = [-0.073, 0.168];
        const GRAVITY: f32 = 1.0;
        const CLOSE_MPS: f32 = 0.05;
        struct Ledge;
        impl Ground for Ledge {
            fn height_at(&self, _: f32, y: f32) -> Option<f32> {
                Some(if y < 0.0 { LEDGE_M } else { 0.0 })
            }
        }
        let feet = Position {
            x: 0.0,
            y: PAST_EDGE_M,
            z: LEDGE_M,
        };
        let asked = CLIENT_STEP_M.map(|part| part / RECORD_S);
        let normal = ground_normal(&Ledge, feet, false);
        let [x, y, _] = output_velocity(asked, (Some(normal), GRAVITY), 0.0);
        assert!((x - asked[0]).abs() < CLOSE_MPS, "{x}");
        assert!((y - asked[1]).abs() < CLOSE_MPS, "{y}");
    }

    /// Live 2026-12-13 05:32:06.076 UTC, record 207: the client sprinted down a slope, from
    /// 6472.329, 7945.479, 118.091 to 6472.433, 7945.376, 117.974, and stopped in the next record
    /// with the stop of a run (`Nav_Stop` 1369), as its speed over the ground was under a sprint's.
    #[test]
    fn a_sprint_down_a_slope_is_slower_over_the_ground() {
        const SPRINT_MPS: f32 = 5.5;
        const RECORD_S: f32 = 1.0 / 30.0;
        const CLIENT_M: [f32; 3] = [0.104, -0.103, -0.117];
        const CLOSE_MPS: f32 = 0.1;
        let [x, y, z] = CLIENT_M;
        let flat = x.hypot(y);
        let steep = z / flat;
        let up = 1.0 / steep.hypot(1.0);
        let normal = [-steep * x / flat * up, -steep * y / flat * up, up];
        let went = along_ground([x, y].map(|part| part / flat * SPRINT_MPS), normal);
        for (ours, client) in went.into_iter().zip(CLIENT_M) {
            assert!((ours - client / RECORD_S).abs() < CLOSE_MPS, "{went:?}");
        }
        assert!(
            along_ground([0.0; 2], normal)
                .iter()
                .all(|part| part.abs() < CLOSE_MPS)
        );
    }

    /// A slope up to the north: its normal leans south and has length 1.
    #[test]
    fn the_ground_normal_leans_away_from_the_rise() {
        const RISE: f32 = 0.5;
        const SEA_M: f32 = -100.0;
        const NORTH_M: f32 = 4.0;
        const TOLERANCE: f32 = 1e-3;
        struct Slope;
        impl Ground for Slope {
            fn height_at(&self, _: f32, y: f32) -> Option<f32> {
                Some(y * RISE)
            }
        }
        let feet = Position {
            x: 1.0,
            y: NORTH_M,
            z: NORTH_M * RISE,
        };
        let clock = BodyClock {
            number: 7,
            time_us: 9,
        };
        let body = script_body(
            &TrackedBody::new(feet),
            (&Slope, SEA_M),
            clock,
            LastStep::default(),
        );
        let [x, y, z] = body.ground_normal;
        assert!(x.abs() < TOLERANCE, "{x}");
        assert!((y / z + RISE).abs() < TOLERANCE, "{y} {z}");
        assert!((x * x + y * y + z * z - 1.0).abs() < TOLERANCE);
        assert_eq!(body.water_height_m, Some(SEA_M));
        assert_eq!((body.state_number, body.time_anchor_us), (7, 9));
        assert_eq!(body.data_bits, DATA_BITS_ACTIVE, "it stands on its floor");
    }

    /// the script of a swimmer gets the bed's distance, not the 0 of a body on its floor
    #[test]
    fn a_swimmer_is_as_far_from_the_ground_as_the_bed_is() {
        const SEA_M: f32 = 8.0;
        const TOLERANCE: f32 = 1e-3;
        struct Bed;
        impl Ground for Bed {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }
        }
        let rest_m = swim_floor(SEA_M);
        let mut tracked = TrackedBody::new(Position {
            x: 0.0,
            y: 0.0,
            z: rest_m,
        });
        let record = CharacterInput {
            intent: Intent::default(),
            yaw: 0.0,
            dt_s: 1.0 / 30.0,
        };
        let still = ScriptedStep {
            move_m: [0.0; 2],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 0.0,
        };
        tracked.record_scripted(record, still, &Bed, SEA_M);
        assert!(tracked.is_swimming());
        let clock = BodyClock {
            number: 1,
            time_us: 0,
        };
        let body = script_body(&tracked, (&Bed, SEA_M), clock, LastStep::default());
        assert!((body.ground_distance_m - rest_m).abs() < TOLERANCE);
    }
}
