// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells that the effects of a vampire's meal cast (`CastSpell`), whoever gave the effect: the
//! vampire and the meatbag it called each get a tagged thing by which their trees find each other,
//! and the vampire that ate gets the cloud or the arc of the meatbag's colour.
//!
//! Observed (retail, 37 calls and 16 meals): the thing goes with its owner and with the effect. The
//! cloud or the arc opened 0.0 to 0.1 s after the start of the meal, then each 5 s.
//!
//! Not built: the ring around a player that an arc can reach (`AI_Upyr_Consumed_Purple_Arc_Range`,
//! it only shows) and the most targets of an arc (`MaxChainNum` 5).

use super::*;

/// The spells of the things (`TaggedUpyr`, `TaggedMeatbag`).
const THINGS: [&str; 2] = [
    "AI_Upyr_SpawnTaggedEntity",
    "AI_Upyr_Meatbag_SpawnTaggedEntity",
];
/// The cloud of a green meatbag. Its slice gives its effect (`AI_Upyr_Green_Meatbag_Cloud`).
const CLOUD: &str = "AI_Upyr_Consumed_Green_Meatbag";
/// The arc of a purple meatbag: it strikes once.
const ARC: &str = "AI_Upyr_Consumed_Purple_Meatbag";

/// Whether `spell` makes the tagged thing of a vampire or of a called meatbag.
pub(super) fn is_meal_thing(spell: &str) -> bool {
    THINGS.iter().any(|thing| thing.eq_ignore_ascii_case(spell))
}

impl SpellArea {
    /// The hit that the effects of its slice take their share of (`HealthModifierDamageBased`): that
    /// of the vampire for its cloud. The other slices give their effects without a hit.
    pub(in crate::world) fn slice_hit_amount(&self) -> f64 {
        if self.spell.id.eq_ignore_ascii_case(CLOUD) {
            self.hit_amount
        } else {
            0.0
        }
    }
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
            let Some(id) = effect.cast_spell.as_deref() else {
                continue;
            };
            if is_meal_thing(id) {
                self.cast_effect_spell(mob, effect, now_ms);
                continue;
            }
            let strikes_once = id.eq_ignore_ascii_case(ARC);
            if !strikes_once && !id.eq_ignore_ascii_case(CLOUD) {
                continue;
            }
            let Some((spell, at)) = data
                .spell_by_id(id)
                .zip(self.mobs.get(mob).map(|state| state.position))
            else {
                continue;
            };
            let Some(area) = self.mob_spell_area(mob, spell, None, (at, now_ms)) else {
                continue;
            };
            let ends_ms = if strikes_once { now_ms } else { area.ends_ms };
            self.open_spell_area(SpellArea { ends_ms, ..area });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::SpellPlace;
    use nw_content::passive_abilities::PassiveAbilities;
    use nw_content::spell_slices::SpellSlices;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};

    use super::super::mob_buff_areas::tests::{off, spell, stand};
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
    const ARC_DAMAGE: &str = "AI_Upyr_Meatbag_Arc_Damage";
    const STAND_X: f32 = CELL_M / 2.0;
    const POWER_EVERY_S: f64 = 5.0;
    const AREA_MS: i64 = 5_000;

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
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, STAND_X + 1.0);
        let mut source = test_source();
        source.mob_spells.extend([
            friend_spell(CALL, &[CALLED], None),
            friend_spell(EAT, &[], Some(TEST_MOB_ROW)),
            own_spell(BAG_THING, "All", &[]),
            own_spell(CLOUD, "Self", &[]),
            own_spell(ARC, "Enemy", &[ARC_DAMAGE]),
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

    /// Only the cloud's effect takes a share of the hit.
    #[test]
    fn a_cloud_knows_the_hit_of_its_vampire() {
        let mut world = meal_world();
        give(&mut world, vampire(), GREEN_TICK);
        give(&mut world, called_bag(), CALLED);
        run(&mut world);
        let hit = |spell: &str| {
            let area = world.spell_areas.iter().find(|area| area.spell.id == spell);
            area.map(SpellArea::slice_hit_amount)
        };
        assert!(hit(CLOUD).expect("a cloud") > 0.0);
        assert_eq!(hit(BAG_THING), Some(0.0));
    }

    /// `AI_Upyr_Meatbag_Arc_Damage` lasts 1 s: an arc that stood would give it again.
    #[test]
    fn an_arc_strikes_the_players_near_once() {
        let mut world = meal_world();
        let near = place(&world, vampire());
        stand(&mut world, near);
        give(&mut world, vampire(), PURPLE_TICK);
        world.tick_status_effects(NOW);
        assert_eq!(open(&world, ARC), [vampire()]);
        world.tick_spell_areas(NOW);
        assert_eq!(open(&world, ARC), [0_u64; 0], "one pass");
    }
}
