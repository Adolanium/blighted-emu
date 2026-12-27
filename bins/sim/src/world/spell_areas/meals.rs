// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells that the effects of a vampire's meal cast (`CastSpell`), whoever gave the effect: the
//! vampire and the meatbag it called each get a tagged thing by which their trees find each other,
//! and the vampire that ate gets the cloud or the arc of the meatbag's colour.
//!
//! Observed (retail, 37 calls and 16 meals): the thing goes with its owner and with the effect. The
//! cloud or the arc opened 0.0 to 0.1 s after the start of the meal, then each 5 s. The arc goes
//! from player to player ([`super::chains`]), and each gets a ring ([`super::player_casts`]).

use super::mob_buff_areas::BuffArea;
use super::pulses::Pulses;
use super::*;

/// The spells of the things (`TaggedUpyr`, `TaggedMeatbag`).
const THINGS: [&str; 2] = [
    "AI_Upyr_SpawnTaggedEntity",
    "AI_Upyr_Meatbag_SpawnTaggedEntity",
];
/// The cloud of a green meatbag. Its slice gives its effect (`AI_Upyr_Green_Meatbag_Cloud`).
const CLOUD: &str = "AI_Upyr_Consumed_Green_Meatbag";
/// The arc of a purple meatbag.
const ARC: &str = "AI_Upyr_Consumed_Purple_Meatbag";

/// Whether `spell` makes the tagged thing of a vampire or of a called meatbag.
fn is_meal_thing(spell: &str) -> bool {
    THINGS.iter().any(|thing| thing.eq_ignore_ascii_case(spell))
}

/// Whether `spell` opens by the rule of the meal, not as the spells of other effects do.
pub(super) fn is_meal_spell(spell: &str) -> bool {
    is_meal_thing(spell)
        || [ARC, CLOUD]
            .iter()
            .any(|own| own.eq_ignore_ascii_case(spell))
}

impl SimWorld {
    /// The effects `applied` (CRC-32 of the lowercase id) came on mob `mob`: those of a meal cast
    /// their spells at `now_ms`.
    pub(in crate::world) fn cast_meal_spells(&mut self, mob: u64, applied: &[u32], now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let data = std::sync::Arc::clone(&self.combat.data);
        for effect in applied
            .iter()
            .filter_map(|crc| content.status_effects.get(*crc))
        {
            let spell = effect
                .cast_spell
                .as_deref()
                .and_then(|id| data.spell_by_id(id))
                .filter(|spell| is_meal_spell(&spell.row.id));
            let at = self.mobs.get(mob).map(|state| state.position);
            let Some((spell, at)) = spell.zip(at) else {
                continue;
            };
            if is_meal_thing(&spell.row.id) {
                self.open_meal_thing((mob, at), (effect.crc, spell), now_ms);
            } else {
                self.cast_mob_spell(mob, spell, None, (at, now_ms));
            }
        }
    }

    /// Opens at `now_ms` the tagged thing `spell` that `effect` gives mob `mob` at `at`: it goes with
    /// the effect. One that is still open stays as it is.
    fn open_meal_thing(
        &mut self,
        (mob, at): (u64, Position),
        (effect, spell): (u32, &MobSpell),
        now_ms: u64,
    ) {
        let open = |area: &SpellArea| {
            area.source == mob
                && matches!(&area.buff, Some(BuffArea::Pulses(own)) if own.effect == effect)
        };
        if self.spell_areas.iter().any(open) {
            return;
        }
        let Some(area) = self.mob_spell_area(mob, spell, None, (at, now_ms)) else {
            return;
        };
        self.open_spell_area(SpellArea {
            buff: Some(BuffArea::Pulses(Pulses { effect })),
            // The end of the effect ends it.
            ends_ms: u64::MAX,
            ..area
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::{SpellChain, SpellPlace};
    use nw_content::passive_abilities::PassiveAbilities;
    use nw_content::spell_slices::SpellSlices;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};

    use super::super::mob_buff_areas::tests::{off, spell};
    use super::super::tests::mob_spell;
    use super::*;
    use crate::combat::test_support::{test_data_of, test_source};
    use crate::mob_ai::ThrowAim;
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::mob_entity;
    use crate::world::passives::tests::{effect_row, row};
    use crate::world::tests::{CELL_M, NOW, join, table, test_spawn, world_with_spawns};

    const CALL: &str = "AI_Upyr_Call_Meatbag";
    const EAT: &str = "AI_Upyr_Consume_Meatbag";
    const BAG_THING: &str = THINGS[1];
    const CALLED: &str = "AI_Upyr_Meatbag_HasBeenCalled";
    const GREEN: &str = "AI_Upyr_Green_Meatbag";
    const GREEN_EATEN: &str = "AI_Meatbag_Green_Consumed";
    const GREEN_POWER: &str = "AI_Upyr_ConsumedGreenMeatbag";
    const GREEN_TICK: &str = "AI_Upyr_ConsumedGreenMeatbag_Tick";
    const PURPLE_TICK: &str = "AI_Upyr_ConsumedPurpleMeatbag_Tick";
    const HERO: &str = "Legion_Signifer_HeroOfLegion";
    const ARC_DAMAGE: &str = "AI_Upyr_Meatbag_Arc_Damage";
    const ARC_RING: &str = "AI_Upyr_Meatbag_Arc_Range";
    const RING: &str = "AI_Upyr_Consumed_Purple_Arc_Range";
    const ARC_STEP_MS: u64 = 1_300;
    const ARC_MOST: usize = 5;
    const ARC_MS: i64 = 4_000;
    const STAND_X: f32 = CELL_M / 2.0;
    const POWER_EVERY_S: f64 = 5.0;
    const AREA_MS: i64 = 5_000;
    const PLAYERS: u32 = 6;

    fn vampire() -> u64 {
        mob_entity(0)
    }

    fn called_bag() -> u64 {
        mob_entity(1)
    }

    fn other_bag() -> u64 {
        mob_entity(2)
    }

    fn friend_spell(id: &str, effects: &[&str], damage_row: Option<&str>) -> MobSpell {
        let row = SpellRow {
            target_types: Some("Friend".to_owned()),
            damage_row: damage_row.map(ToOwned::to_owned),
            clear_on_exit: false,
            clear_on_end: false,
            ..spell(id, Some(5.0), AREA_MS, effects)
        };
        let place = SpellPlace {
            one_friend: true,
            ..SpellPlace::default()
        };
        with_table(mob_spell(row, false, place))
    }

    fn own_spell(id: &str, targets: &str, effects: &[&str]) -> MobSpell {
        let row = SpellRow {
            attach_to_owner: true,
            target_types: Some(targets.to_owned()),
            ..spell(id, Some(4.8), AREA_MS, effects)
        };
        with_table(mob_spell(row, false, SpellPlace::default()))
    }

    fn arc_spell() -> MobSpell {
        let arc = own_spell(ARC, "Enemy", &[ARC_RING, ARC_DAMAGE]);
        MobSpell {
            row: SpellRow {
                duration_ms: Some(ARC_MS),
                clear_on_exit: false,
                clear_on_end: false,
                ..arc.row
            },
            place: SpellPlace {
                chain: Some(SpellChain {
                    most: ARC_MOST,
                    step_ms: ARC_STEP_MS,
                    spares_caster: true,
                    at_target: false,
                }),
                ..arc.place
            },
            ..arc
        }
    }

    /// [`HERO`]: a chain of one for friends and enemies.
    fn hero_spell() -> MobSpell {
        let hero = own_spell(HERO, "All", &[HERO]);
        MobSpell {
            place: SpellPlace {
                chain: Some(SpellChain {
                    most: 1,
                    step_ms: ARC_STEP_MS,
                    spares_caster: true,
                    at_target: true,
                }),
                ..hero.place
            },
            ..hero
        }
    }

    fn with_table(spell: MobSpell) -> MobSpell {
        MobSpell {
            table: Some(TEST_MOB_TABLE.to_owned()),
            ..spell
        }
    }

    /// A vampire with two green meatbags beside each other and player 1 near.
    fn meal_world() -> SimWorld {
        let spawns = [0.0, 2.0, 3.0].map(|away_m| test_spawn(STAND_X + away_m));
        let mut world = world_with_spawns(spawns.to_vec());
        world.settings.max_players = PLAYERS;
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, STAND_X + 1.0);
        let mut source = test_source();
        source.mob_spells.extend([
            friend_spell(CALL, &[CALLED], None),
            friend_spell(EAT, &[], Some(TEST_MOB_ROW)),
            own_spell(BAG_THING, "All", &[]),
            own_spell(CLOUD, "Self", &[]),
            arc_spell(),
            hero_spell(),
            own_spell(RING, "Enemy", &[]),
        ]);
        world.combat.data = Arc::new(test_data_of(source));
        let casts = |id: &str, spell: &str| EffectSourceRow {
            cast_spell: Some(spell.to_owned()),
            ..effect_row(id)
        };
        let content = Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                casts(CALLED, BAG_THING),
                casts(GREEN_TICK, CLOUD),
                casts(PURPLE_TICK, ARC),
                effect_row(ARC_DAMAGE),
                effect_row(HERO),
                EffectSourceRow {
                    target_owns_spell: true,
                    ..casts(ARC_RING, RING)
                },
                EffectSourceRow {
                    equip_ability: Some(GREEN_EATEN.to_owned()),
                    ..effect_row(GREEN)
                },
                EffectSourceRow {
                    tick_s: Some(POWER_EVERY_S),
                    on_tick: Some(GREEN_TICK.to_owned()),
                    ..effect_row(GREEN_POWER)
                },
            ],
            ..StatusEffectSource::default()
        });
        let eaten = row(serde_json::json!({
            "ability_id": GREEN_EATEN, "on_hit_taken": true, "damage_table_row": TEST_MOB_ROW,
            "other_apply_status_effect": GREEN_POWER,
        }));
        content.passive_abilities = PassiveAbilities::build(&[eaten], []);
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32(BAG_THING),
            "asset": "936323a80c2d52a4b3676921668fd72b",
            "spell_component": null,
            "ownership_component": null,
            "position_component": 3,
            "members": [],
            "nw_tags": [TEST_MOB_TABLE],
            "unfilled": [],
        }, {
            "spell": lowercase_crc32(CLOUD),
            "asset": "552ab0d903bd59d38dfb285e58c84c4b",
            "spell_component": 1,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "unfilled": [],
        }]});
        content.spell_slices = SpellSlices::parse(&slices.to_string()).expect("slices");
        for mob in [vampire(), called_bag(), other_bag()] {
            world.mobs.wake(mob);
        }
        for bag in [called_bag(), other_bag()] {
            give(&mut world, bag, GREEN);
        }
        world
    }

    fn give(world: &mut SimWorld, mob: u64, effect: &str) {
        let content = Arc::clone(&world.content);
        let server_ms = world.server_ms;
        let held = world.mob_effects.entry(mob).or_default();
        assert!(held.add_by_id(&content.status_effects, effect, 1.0, mob, server_ms));
    }

    fn holds(world: &SimWorld, mob: u64, effect: &str) -> bool {
        let held = world.mob_effects.get(&mob);
        held.is_some_and(|held| held.holds(lowercase_crc32(effect)))
    }

    fn place(world: &SimWorld, mob: u64) -> Position {
        world.mobs.get(mob).expect("mob").position
    }

    fn health(world: &SimWorld, mob: u64) -> u32 {
        world.mobs.get(mob).expect("mob").health.current()
    }

    /// The vampire casts `spell` at `target`, and the world runs its effects and areas once.
    fn cast(world: &mut SimWorld, spell: &str, target: u64) {
        let at = place(world, vampire());
        let cast = SpellCast {
            spell: spell.to_owned(),
            target: Some((target, at)),
            aim: true,
            throw: ThrowAim::default(),
            weapon: None,
            table: None,
        };
        world.open_mob_casts(vec![(vampire(), cast)], NOW);
        run(world);
    }

    fn run(world: &mut SimWorld) {
        world.tick_spell_areas(NOW);
        world.tick_status_effects(NOW);
        world.tick_spell_areas(NOW);
    }

    fn open(world: &SimWorld, spell: &str) -> Vec<u64> {
        let of = |area: &&SpellArea| area.spell.id == spell;
        let areas = world.spell_areas.iter().filter(of);
        areas.map(|area| area.source).collect()
    }

    /// Retail: each of 37 calls called one meatbag, though the spell reaches 5 m.
    #[test]
    fn a_call_takes_one_meatbag_and_its_thing_goes_with_it() {
        let mut world = meal_world();
        cast(&mut world, CALL, called_bag());
        assert!(holds(&world, called_bag(), CALLED));
        assert!(!holds(&world, other_bag(), CALLED), "one bag");
        assert!(!holds(&world, vampire(), CALLED), "not the vampire");
        assert_eq!(open(&world, BAG_THING), [called_bag()]);

        let walked = off(place(&world, called_bag()), [0.0, 3.0, 0.0]);
        world.mobs.get_mut(called_bag()).expect("bag").position = walked;
        run(&mut world);
        let things = world.mobs.tagged(TEST_MOB_TABLE);
        let places: Vec<_> = things.iter().map(|(_, at)| *at).collect();
        assert_eq!(places, [walked], "it goes with its meatbag");

        let held = world.mob_effects.get_mut(&called_bag()).expect("effects");
        held.remove(lowercase_crc32(CALLED));
        run(&mut world);
        assert_eq!(open(&world, BAG_THING), [0_u64; 0], "it ends with the call");
    }

    /// The spell takes nobody else near when its bag dies before it lands, or when it aims at a
    /// player.
    #[test]
    fn a_call_without_a_living_meatbag_takes_nobody() {
        let player = 1;
        for (target, dies) in [(called_bag(), true), (player, false)] {
            let mut world = meal_world();
            if dies {
                let bag = world.mobs.get_mut(called_bag()).expect("bag");
                let left = bag.health.current();
                bag.health.take(left);
            }
            for spell in [CALL, EAT] {
                cast(&mut world, spell, target);
                assert_eq!(open(&world, spell), [0_u64; 0], "{spell} at {target}");
            }
            for mob in [vampire(), called_bag(), other_bag()] {
                assert!(!holds(&world, mob, CALLED), "{mob} at {target}");
            }
            assert_eq!(open(&world, BAG_THING), [0_u64; 0]);
        }
    }

    /// Retail: the vampire bites the bag at the thing, the bag lives, and its colour comes at once.
    #[test]
    fn a_bite_at_the_thing_hurts_its_meatbag_and_gives_its_colour() {
        let mut world = meal_world();
        cast(&mut world, CALL, called_bag());
        let (thing, _) = world.mobs.tagged(TEST_MOB_TABLE)[0];
        let [vampire_was, bag_was, other_was] =
            [vampire(), called_bag(), other_bag()].map(|mob| health(&world, mob));
        cast(&mut world, EAT, thing);
        let bitten = health(&world, called_bag());
        assert!(0 < bitten && bitten < bag_was);
        assert_eq!(health(&world, other_bag()), other_was);
        assert_eq!(health(&world, vampire()), vampire_was);
        assert!(holds(&world, vampire(), GREEN_POWER));
        assert!(!holds(&world, called_bag(), GREEN_POWER));
        assert_eq!(open(&world, CLOUD), [vampire()], "its cloud");
        run(&mut world);
        assert_eq!(health(&world, called_bag()), bitten, "one bite");
    }

    /// Retail: a slice with a `SpellComponent` gives its effects the hit of its caster (the cloud),
    /// one without does not, whatever its spell.
    #[test]
    fn a_slice_with_a_spell_component_knows_the_hit_of_its_caster() {
        let mut world = meal_world();
        give(&mut world, vampire(), GREEN_TICK);
        give(&mut world, called_bag(), CALLED);
        run(&mut world);
        let hit = |spell: &str, slices: &SpellSlices| {
            let area = world.spell_areas.iter().find(|area| area.spell.id == spell);
            area.map(|area| area.slice_hit_amount(slices))
        };
        for (spell, caster) in [(CLOUD, vampire()), (BAG_THING, called_bag())] {
            let slices = |component: Option<u64>| {
                let slice = serde_json::json!({ "spells": [{
                    "spell": lowercase_crc32(spell),
                    "asset": "552ab0d903bd59d38dfb285e58c84c4b",
                    "spell_component": component,
                    "ownership_component": null,
                    "position_component": null,
                    "members": [],
                    "unfilled": [],
                }]});
                SpellSlices::parse(&slice.to_string()).expect("slices")
            };
            let caster_hit = world.mob_plain_hit(caster);
            assert!(caster_hit.is_some_and(|hit| hit > 0.0));
            assert_eq!(hit(spell, &slices(Some(1))), caster_hit, "{spell}");
            assert_eq!(hit(spell, &slices(None)), Some(0.0), "{spell}");
        }
    }

    /// Puts the players 1 to 6 at `away_m` from the vampire, along a line, and gives it its arc.
    fn arc_world(away_m: [f32; 6]) -> SimWorld {
        let mut world = meal_world();
        for player in 2..=6 {
            join(&mut world, player, STAND_X);
        }
        for (player, away_m) in (1..).zip(away_m) {
            move_player(&mut world, player, away_m);
        }
        give(&mut world, vampire(), PURPLE_TICK);
        world.tick_status_effects(NOW);
        world
    }

    fn move_player(world: &mut SimWorld, player: u64, away_m: f32) {
        let at = off(place(world, vampire()), [0.0, away_m, 0.0]);
        let limits = world.settings.limits;
        let entity = world.player_by_number(player).expect("player");
        world.world.get_mut::<Body>(entity).expect("body").motion =
            nw_sim_core::Motion::new(at, NOW, &limits);
    }

    /// The players that hold `effect`, each once; it is off them after.
    fn take_from_players(world: &mut SimWorld, effect: &str) -> Vec<u64> {
        let crc = lowercase_crc32(effect);
        let mut got = Vec::new();
        let mut players = world.world.query::<&mut Player>();
        for mut player in players.iter_mut(&mut world.world) {
            if player.status_effects.holds(crc) {
                player.status_effects.remove(crc);
                got.push(player.number);
            }
        }
        got.sort_unstable();
        got
    }

    /// Who the arc strikes, and when after its start.
    fn strikes(world: &mut SimWorld) -> Vec<(u64, u64)> {
        const TICK_MS: usize = 100;
        let mut strikes = Vec::new();
        for after_ms in (0..=ARC_MS.unsigned_abs() + ARC_STEP_MS).step_by(TICK_MS) {
            world.tick_spell_areas(NOW + after_ms);
            world.run_applied_effects(NOW + after_ms);
            let struck = take_from_players(world, ARC_DAMAGE);
            strikes.extend(struck.into_iter().map(|player| (player, after_ms)));
        }
        strikes
    }

    /// Retail: one player each 1.3 s, never one twice, each time the nearest to the last one, for
    /// 4 s; nobody that stands out of reach of the last one.
    #[test]
    fn an_arc_goes_from_player_to_player() {
        let mut world = arc_world([1.0, 5.0, 9.0, 13.5, 30.0, 3.0]);
        assert_eq!(open(&world, ARC), [vampire()]);
        let first = strikes(&mut world);
        assert_eq!(first, [(1, 0), (6, 1_300), (2, 2_600), (3, 3_900)]);
        assert_eq!(open(&world, ARC), [0_u64; 0], "its 4 s are over");
    }

    /// Retail: 2.7 s with one player in reach (4 of 4 arcs), 4.0 s with none.
    #[test]
    fn an_arc_strikes_a_lone_player_once() {
        let mut world = arc_world([1.0, 30.0, 40.0, 50.0, 60.0, 70.0]);
        assert_eq!(strikes(&mut world), [(1, 0)]);

        let mut world = arc_world([20.0, 30.0, 40.0, 50.0, 60.0, 70.0]);
        world.tick_spell_areas(NOW);
        assert_eq!(take_from_players(&mut world, ARC_DAMAGE), [0_u64; 0]);
        assert_eq!(open(&world, ARC), [vampire()], "it waits");
        move_player(&mut world, 1, 2.0);
        world.tick_spell_areas(NOW + 1_000);
        assert_eq!(take_from_players(&mut world, ARC_DAMAGE), [1]);
    }

    /// Retail: the buff of a signifer went to the mob that its move meant, 6.2 m away, with a player
    /// at 1.0 m.
    #[test]
    fn a_chain_of_one_for_all_goes_to_the_target_of_its_move() {
        let player = 1;
        for target in [other_bag(), player] {
            let mut world = meal_world();
            cast(&mut world, HERO, target);
            world.run_applied_effects(NOW);
            for mob in [vampire(), called_bag(), other_bag()] {
                assert_eq!(holds(&world, mob, HERO), mob == target, "{mob} at {target}");
            }
            let players = take_from_players(&mut world, HERO);
            assert_eq!(players.contains(&player), target == player, "at {target}");
        }
    }

    /// Retail: the ring is the player's and goes with it; no other player gets one.
    #[test]
    fn a_struck_player_gets_a_ring_of_its_own() {
        let mut world = arc_world([1.0, 30.0, 40.0, 50.0, 60.0, 70.0]);
        world.tick_spell_areas(NOW);
        world.run_applied_effects(NOW);
        let rings: Vec<&SpellArea> = {
            let areas = world.spell_areas.iter();
            areas.filter(|area| area.spell.id == RING).collect()
        };
        let [ring] = rings[..] else {
            panic!("one ring, not {}", rings.len());
        };
        assert_eq!((ring.source, ring.owned_by), (vampire(), Some(1)));
        assert_eq!(world.area_owner(ring), Some(1));
        let ring = ring.clone();
        move_player(&mut world, 1, 3.0);
        let entity = world.player_by_number(1).expect("player");
        let at = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position();
        assert_eq!(world.area_owner_at(&ring), Some(at));
    }
}
