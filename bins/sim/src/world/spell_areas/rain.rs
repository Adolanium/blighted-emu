// SPDX-License-Identifier: AGPL-3.0-or-later
//! the rains of the mobs ([`SpellRain`]): a spell of `CastingTypes` `Meteor` stands and throws shots
//! around it. Each shot is a thing of its own that hits in the volumes of its own slice; the rain
//! itself hits nobody.
//!
//! Observed (retail, 1,401 rains of 45 spells): the first shot comes a median 84 ms after the rain
//! (p10 48, p90 131), then one each `SpawnRate`. No player in the `Radius` of a rain was hit in its
//! first 75 ms, but by the swing of the mob. The players' own rains are not looked at.

use nw_content::player_abilities::{RainSpread, SpellRain, sunflower};
use nw_formats::rigid::{Vec3, cross, quat_about_z, quat_from_rows, quat_mul, quat_normalize};

use super::*;

/// from a rain to its first shot
const FIRST_SHOT_MS: u64 = 84;
/// a normal that leans no more than this (its height) is up. Observed (retail, 1,900 shots): from
/// a lean of 0.045 on, the shot is turned with its slope
const UP_NORMAL: f32 = 0.999;

/// what is left of a rain
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Rain {
    /// when the next shot comes
    next_ms: u64,
    thrown: u32,
    /// the places left of a sunflower; `None` before the first shot
    places: Option<Vec<[f32; 2]>>,
}

/// the turn of a shot that lies on ground of the unit normal `normal`: its y goes up the slope, and
/// on even ground it looks along the x axis of the world. Observed (retail,
/// `AI_Naga_Corrupted_Volley` and `AI_Catacombs_Naga_Corrupted_Volley`, 957 of 967 shots on slopes)
fn turn_on(normal: Vec3) -> Quat {
    let [x, y, z] = normal;
    if z > UP_NORMAL {
        let lean = quat_normalize([-y, x, 0.0, 1.0 + z]);
        return quat_mul(lean, quat_about_z(-std::f32::consts::FRAC_PI_2));
    }
    let run = x.hypot(y);
    let uphill = [-x * z / run, -y * z / run, run];
    let side = cross(uphill, normal);
    quat_from_rows(std::array::from_fn(|row| {
        [side[row], uphill[row], normal[row]]
    }))
}

impl SpellArea {
    /// a mob's area with the rain of its spell; the beams of a buff have their own code
    pub(super) fn with_rain(mut self) -> Self {
        if self.buff.is_some() || self.spell.rain.is_none() {
            return self;
        }
        let endless = self.spell.lasting_ms().is_none();
        self.rain = Some(Rain {
            next_ms: self.starts_ms.saturating_add(FIRST_SHOT_MS),
            thrown: 0,
            places: None,
        });
        self.spell.damage_row = None;
        self.spell.status_effects = Vec::new();
        if endless {
            // Observed (retail): the rocks of the werewolf lord stop within 0.1 s of its death, 5 of 5
            self.ends_ms = u64::MAX;
            self.ends_with_caster = true;
        }
        self
    }
}

impl SimWorld {
    /// opens the shots of the rains that come until `now_ms`
    pub(super) fn throw_rains(&mut self, now_ms: u64) {
        for index in 0..self.spell_areas.len() {
            while let Some(shot) = self.next_shot(index, now_ms) {
                self.open_spell_area(shot);
            }
        }
    }

    /// the next shot of the area `index`, when it is time
    fn next_shot(&mut self, index: usize, now_ms: u64) -> Option<SpellArea> {
        let area = &self.spell_areas[index];
        let left = area.rain.as_ref()?;
        let rain = area.spell.rain.as_deref()?;
        let over = rain.shots.is_some_and(|shots| left.thrown >= shots);
        if over || now_ms < left.next_ms {
            return None;
        }
        if area.ends_with_caster && !self.mob_lives(area.source) {
            return None;
        }
        let (rain, mut left, area) = (rain.clone(), left.clone(), area.clone());
        let away = self.shot_place(&rain, &mut left)?;
        let shot = self.shot_of(&area, &rain, away, now_ms);
        left.thrown += 1;
        left.next_ms = left.next_ms.saturating_add(rain.every_ms);
        let gone = rain.ends_with_last && rain.shots == Some(left.thrown);
        let area = &mut self.spell_areas[index];
        area.rain = Some(left);
        if gone {
            area.ends_ms = now_ms;
            area.thing_ends_ms = now_ms;
            if let Some(number) = area.entity {
                self.keep_spell_entity(number, now_ms);
            }
        }
        Some(shot)
    }

    /// where the next shot of `rain` comes, from its middle; `None` when its places are used up
    fn shot_place(&mut self, rain: &SpellRain, left: &mut Rain) -> Option<[f32; 2]> {
        // chances
        #[allow(clippy::cast_possible_truncation)]
        let mut fraction = || self.dice.fraction() as f32;
        match rain.spread {
            RainSpread::Chance(radius_m) => {
                let away_m = fraction() * radius_m;
                let (sin, cos) = (fraction() * std::f32::consts::TAU).sin_cos();
                Some([away_m * cos, away_m * sin])
            }
            RainSpread::Even {
                points,
                radius_m,
                inner_m,
            } => {
                // some tens of places
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    clippy::cast_sign_loss
                )]
                let mut below = |count: usize| (fraction() * count as f32) as usize;
                let places = left.places.get_or_insert_with(|| {
                    let shift = below(points as usize) as u32;
                    sunflower((points, radius_m, inner_m), shift)
                });
                let next = below(places.len()).min(places.len().checked_sub(1)?);
                Some(places.swap_remove(next))
            }
        }
    }

    /// the shot of `rain` that `area` throws at `now_ms`, `away` from its middle
    fn shot_of(
        &self,
        area: &SpellArea,
        rain: &SpellRain,
        [east_m, north_m]: [f32; 2],
        now_ms: u64,
    ) -> SpellArea {
        let mut at = Position {
            x: area.centre.x + east_m,
            y: area.centre.y + north_m,
            z: area.centre.z,
        };
        let mut turn = None;
        if rain.on_ground {
            let ground = &self.mob_ground;
            at.z = ground.floor_at(at.x, at.y, at.z).unwrap_or(at.z);
            turn = ground
                .plane_under(at)
                .filter(|_| rain.on_slope)
                .map(|plane| turn_on(plane.normal));
        }
        let turned = area.spell.attach_to_owner.then_some(area.source);
        let yaw = turned.and_then(|mob| self.mobs.facing(mob));
        SpellArea {
            turn,
            ends_with_reset: area.ends_with_reset,
            ..SpellArea::of(
                area.caster.clone(),
                area.source,
                &rain.shot,
                (at, yaw.unwrap_or(area.yaw)),
                now_ms,
                area.hit_amount,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_abilities::{
        PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume, SliceTouch,
    };
    use nw_content::player_attacks::ShapeKind;
    use nw_formats::rigid::rotate;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell, stand};
    use super::super::tests::tree_cast;
    use super::*;
    use crate::config::TICK_MS;
    use crate::mob_ai::test_support::TEST_MOB_ROW;
    use crate::world::passives::tests::{fighting_mob, row};
    use crate::world::tests::NOW;

    const RAIN: &str = "AI_Rain";
    const SHOT: &str = "AI_Rain/shot";
    const EVERY_MS: u64 = 500;
    const SHOT_LIFE_MS: u64 = 3_000;

    /// a hit of `radius_m` at `from_ms`
    fn hit(from_ms: u64, radius_m: f32) -> PulseVolume {
        PulseVolume {
            every_ms: None,
            damage_table: None,
            damage_row: TEST_MOB_ROW.to_owned(),
            base: PulseBase::Caster,
            from_ms,
            until_ms: Some(from_ms + 100),
            hits: PulseTargets::Players,
            needs_sight: false,
            unblockable: false,
            spares_downed: false,
            shape: PulseShape::Solid(ShapeKind::Sphere { radius_m }),
            path: PulsePath::default(),
            entity: None,
        }
    }

    fn rain(shots: Option<u32>, ends_with_last: bool) -> SpellRain {
        SpellRain {
            every_ms: EVERY_MS,
            shots,
            ends_with_last,
            spread: RainSpread::Chance(0.0),
            on_ground: false,
            on_slope: false,
            shot: Box::new(SpellRow::of_shot(
                SHOT.to_owned(),
                Some(SHOT_LIFE_MS),
                (vec![hit(1_000, 2.0)], Vec::new()),
            )),
        }
    }

    /// a mob that fights and has the spell `spell`
    fn caster_of(spell: SpellRow) -> SimWorld {
        let ability = row(serde_json::json!({ "ability_id": "Test", "on_hit": true }));
        fighting_mob(ability, vec![spell], Vec::new())
    }

    /// a mob whose spell `spell` stands at the mob from [`NOW`], cast as one of a buff is
    fn world_of(spell: SpellRow) -> SimWorld {
        let mut world = caster_of(spell);
        let data = std::sync::Arc::clone(&world.combat.data);
        let spell = data.spell_by_id(RAIN).expect("spell");
        let at = mob_at(&world);
        world.cast_mob_spell(mob(), spell, None, (at, NOW));
        world
    }

    fn rain_spell(duration_ms: i64, rain: SpellRain) -> SpellRow {
        SpellRow {
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            rain: Some(Box::new(rain)),
            ..spell(RAIN, Some(5.0), duration_ms, &[])
        }
    }

    fn raining(duration_ms: i64, rain: SpellRain) -> SimWorld {
        world_of(rain_spell(duration_ms, rain))
    }

    /// a rain from [`NOW`] that a clip of the mob's tree cast
    fn raining_in_fight(duration_ms: i64, rain: SpellRain) -> SimWorld {
        let mut world = caster_of(rain_spell(duration_ms, rain));
        tree_cast(&mut world, mob(), RAIN, NOW);
        world
    }

    /// the reset of the mob ends at `at_ms` after [`NOW`]
    fn reset_at(world: &mut SimWorld, at_ms: u64) {
        world.mobs.end_reset(mob());
        world.cast_mob_spells(NOW + at_ms);
    }

    /// how long after the start each shot and each hit came, and when the rain was gone, of the
    /// first `ms`
    fn run(world: &mut SimWorld, ms: u64) -> (Vec<u64>, Vec<u64>, Option<u64>) {
        let (mut shots, mut hits, mut gone) = (Vec::new(), Vec::new(), None);
        for at_ms in (0..=ms).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            world.tick_spell_areas(NOW + at_ms);
            let areas = world.spell_areas.iter();
            shots.extend(
                areas
                    .clone()
                    .filter(|area| area.spell.id == SHOT && area.starts_ms == NOW + at_ms)
                    .map(|_| at_ms),
            );
            if gone.is_none() && !areas.clone().any(|area| area.spell.id == RAIN) {
                gone = Some(at_ms);
            }
            hits.extend(world.take_spell_area_mob_hits().iter().map(|_| at_ms));
        }
        (shots, hits, gone)
    }

    /// the first tick at or after `at_ms`
    const fn tick(at_ms: u64) -> u64 {
        at_ms.next_multiple_of(TICK_MS)
    }

    /// Retail: `Werewolf_Lord_Rock_Meteor_Player` threw at 84, 584 and 1,084 ms (medians) and went
    /// with the last. A rain has a damage row, and no player is hit as it starts.
    #[test]
    fn a_rain_throws_its_shots_and_goes_with_the_last_it_names() {
        let mut world = raining(2_000, rain(Some(3), true));
        let at = mob_at(&world);
        stand(&mut world, at);
        let (shots, hits, gone) = run(&mut world, 2_600);
        let thrown = [84, 584, 1_084].map(tick);
        assert_eq!(shots, thrown);
        assert_eq!(hits, thrown.map(|at_ms| tick(at_ms + 1_000)));
        assert_eq!(gone, Some(thrown[2]));
    }

    #[test]
    fn a_rain_stands_for_its_duration_when_it_names_no_number() {
        let mut world = raining(2_000, rain(Some(4), false));
        let (shots, _, gone) = run(&mut world, 3_000);
        assert_eq!(shots, [84, 584, 1_084, 1_584].map(tick));
        assert_eq!(gone, Some(tick(2_000)));
    }

    /// Retail: `Werewolf_Lord_Rock_Meteor_Large`, 5 of 5 stopped with the death of its lord.
    #[test]
    fn a_rain_without_an_end_stops_with_its_mob() {
        const ALIVE_MS: u64 = 6_000;
        let mut world = raining(-1, rain(None, false));
        let (shots, _, gone) = run(&mut world, ALIVE_MS);
        assert_eq!((shots.len(), gone), (12, None));
        kill(&mut world);
        world.throw_rains(NOW + ALIVE_MS + EVERY_MS);
        assert!(
            world
                .spell_areas
                .iter()
                .all(|area| area.starts_ms <= NOW + ALIVE_MS)
        );
        world.tick_spell_areas(NOW + ALIVE_MS + EVERY_MS);
        assert!(!world.spell_areas.iter().any(|area| area.spell.id == RAIN));
    }

    /// a shot that is in the air goes too: nothing of it hurts after the reset
    #[test]
    fn an_endless_rain_of_a_fight_ends_with_the_reset_of_its_mob() {
        const FIGHT_MS: u64 = 1_500;
        let mut world = raining_in_fight(-1, rain(None, false));
        let at = mob_at(&world);
        stand(&mut world, at);
        let (shots, ..) = run(&mut world, FIGHT_MS);
        assert_eq!(shots.len(), 3, "it rains");
        reset_at(&mut world, FIGHT_MS);
        assert!(world.spell_areas.is_empty());
        for at_ms in (FIGHT_MS..=4_000).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            world.tick_spell_areas(NOW + at_ms);
            assert!(world.take_spell_area_mob_hits().is_empty(), "{at_ms}");
        }
        assert!(world.spell_areas.is_empty());
    }

    /// the rains that stand: who cast each, and how long after [`NOW`]
    fn rains(world: &SimWorld) -> Vec<(u64, u64)> {
        let rains = world
            .spell_areas
            .iter()
            .filter(|area| area.spell.id == RAIN);
        rains
            .map(|area| (area.source, area.starts_ms - NOW))
            .collect()
    }

    /// a boss that changes its target casts its storm again: the first one goes
    #[test]
    fn a_mob_has_one_endless_rain_of_a_spell() {
        const AGAIN_MS: u64 = 1_500;
        let mut world = raining_in_fight(-1, rain(None, false));
        run(&mut world, AGAIN_MS);
        tree_cast(&mut world, mob(), RAIN, NOW + AGAIN_MS);
        assert_eq!(rains(&world), [(mob(), AGAIN_MS)]);
    }

    /// `AI_MammothBoss_Eruption_*` has a beat and no end of its own, and hits at 2.0 s
    #[test]
    fn an_eruption_cast_again_before_its_hit_leaves_the_first_one() {
        const HIT_MS: u64 = 2_000;
        const AGAIN_MS: u64 = 1_000;
        let eruption = SpellRow {
            pulses: vec![hit(HIT_MS, 2.0)],
            ..spell(RAIN, None, -1, &[])
        };
        let mut world = caster_of(eruption);
        let at = mob_at(&world);
        stand(&mut world, at);
        tree_cast(&mut world, mob(), RAIN, NOW);
        let mut hits = Vec::new();
        for at_ms in (0..=4_000).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            if at_ms == tick(AGAIN_MS) {
                tree_cast(&mut world, mob(), RAIN, NOW + at_ms);
            }
            world.tick_spell_areas(NOW + at_ms);
            hits.extend(world.take_spell_area_mob_hits().iter().map(|_| at_ms));
        }
        assert_eq!(hits, [HIT_MS, tick(AGAIN_MS) + HIT_MS].map(tick));
    }

    /// `AI_GraveDigger_Siphon` hits each 350 ms and goes with its caster: two would hit twice
    #[test]
    fn an_endless_beat_area_on_its_caster_goes_on_once() {
        const AGAIN_MS: u64 = 1_000;
        let siphon = |attached: bool| SpellRow {
            pulses: vec![PulseVolume {
                every_ms: Some(350),
                ..hit(0, 2.0)
            }],
            attach_to_owner: attached,
            ..spell(RAIN, None, -1, &[])
        };
        let casts = |attached: bool| {
            let mut world = caster_of(siphon(attached));
            tree_cast(&mut world, mob(), RAIN, NOW);
            tree_cast(&mut world, mob(), RAIN, NOW + AGAIN_MS);
            rains(&world)
        };
        assert_eq!(casts(true), [(mob(), AGAIN_MS)]);
        assert_eq!(casts(false), [(mob(), 0), (mob(), AGAIN_MS)]);
    }

    #[test]
    fn an_endless_rain_of_a_helper_ends_with_the_reset_of_its_boss() {
        const HELPER: u32 = 1;
        const FIGHT_MS: u64 = 1_500;
        let mut world = caster_of(rain_spell(-1, rain(None, false)));
        let helper = world.mobs.make_helper(HELPER, mob());
        tree_cast(&mut world, helper, RAIN, NOW);
        run(&mut world, FIGHT_MS);
        assert_eq!(rains(&world), [(helper, 0)]);
        reset_at(&mut world, FIGHT_MS);
        assert!(world.spell_areas.is_empty());
    }

    #[test]
    fn a_rain_of_a_buff_stays_after_the_reset_of_its_mob() {
        let mut world = raining(-1, rain(None, false));
        run(&mut world, 1_000);
        reset_at(&mut world, 1_000);
        assert!(world.spell_areas.iter().any(|area| area.spell.id == RAIN));
    }

    /// retail (954 and 1018): the thorns of Typhon, 7.0 s by their row, went as its fight started anew
    #[test]
    fn a_short_rain_of_a_fight_goes_with_the_reset_too() {
        let mut world = raining_in_fight(2_000, rain(Some(3), true));
        world.tick_spell_areas(NOW);
        reset_at(&mut world, 0);
        assert_eq!(run(&mut world, 2_600), (vec![], vec![], Some(0)));
    }

    #[test]
    fn an_even_rain_throws_once_on_each_place() {
        const POINTS: u32 = 20;
        const INNER_M: f32 = 1.5;
        let even = SpellRain {
            every_ms: 150,
            spread: RainSpread::Even {
                points: POINTS,
                radius_m: 10.0,
                inner_m: INNER_M,
            },
            ..rain(Some(POINTS), false)
        };
        let mut world = raining(3_000, even);
        let middle = mob_at(&world);
        run(&mut world, 2_999);
        let mut places: Vec<[f32; 2]> = world
            .spell_areas
            .iter()
            .filter(|area| area.spell.id == SHOT)
            .map(|area| [area.centre.x - middle.x, area.centre.y - middle.y])
            .collect();
        assert_eq!(places.len(), 19, "none in the middle");
        assert!(places.iter().all(|[x, y]| x.hypot(*y) >= INNER_M));
        places.sort_by(|a, b| a[0].total_cmp(&b[0]));
        places.dedup();
        assert_eq!(places.len(), 19, "each once");
    }

    #[test]
    fn a_shot_lies_on_its_slope() {
        const NEAR: f32 = 1e-3;
        let near = |one: Vec3, other: Vec3| {
            let apart = one
                .iter()
                .zip(other)
                .map(|(one, other)| (one - other).abs());
            assert!(apart.fold(0.0, f32::max) < NEAR, "{one:?} {other:?}");
        };
        let even = turn_on([0.0, 0.0, 1.0]);
        near(rotate(even, [0.0, 1.0, 0.0]), [1.0, 0.0, 0.0]);
        // it goes up to the north
        let slope = turn_on([0.0, -0.6, 0.8]);
        near(rotate(slope, [0.0, 1.0, 0.0]), [0.0, 0.8, 0.6]);
        near(rotate(slope, [0.0, 0.0, 1.0]), [0.0, -0.6, 0.8]);
        near(rotate(slope, [1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
    }

    /// Retail (`ai_mammoth_permafrost_ball`): gone 0.5 s after it met a player, else at its own end.
    #[test]
    fn a_player_that_steps_into_a_touch_volume_ends_the_slice() {
        const BALL_MS: u64 = 4_500;
        const GONE_MS: u64 = 500;
        const MEETS_MS: u64 = 1_500;
        let ball = || {
            world_of(SpellRow {
                slice_life_ms: Some(BALL_MS),
                touch: Some(Box::new(SliceTouch {
                    from_ms: 0,
                    shape: PulseShape::Solid(ShapeKind::Sphere { radius_m: 1.3 }),
                    path: PulsePath::default(),
                    pulses: vec![hit(100, 1.5)],
                    gifts: Vec::new(),
                    gone_ms: GONE_MS,
                })),
                ..spell(RAIN, None, i64::try_from(BALL_MS).expect("ms"), &[])
            })
        };
        let mut alone = ball();
        let far = off(mob_at(&alone), [0.0, 9.0, 0.0]);
        stand(&mut alone, far);
        assert_eq!(
            run(&mut alone, 5_000),
            (vec![], vec![], Some(tick(BALL_MS)))
        );
        let mut met = ball();
        stand(&mut met, far);
        run(&mut met, MEETS_MS - TICK_MS);
        let at = mob_at(&met);
        stand(&mut met, at);
        let ticks = (tick(MEETS_MS)..=3_000).step_by(usize::try_from(TICK_MS).expect("a tick"));
        let (mut hits, mut gone) = (Vec::new(), None);
        for at_ms in ticks {
            met.tick_spell_areas(NOW + at_ms);
            hits.extend(met.take_spell_area_mob_hits().iter().map(|_| at_ms));
            if gone.is_none() && met.spell_areas.is_empty() {
                gone = Some(at_ms);
            }
        }
        let touched = tick(MEETS_MS);
        assert_eq!(hits, [tick(touched + 100)]);
        assert_eq!(gone, Some(tick(touched + GONE_MS)));
    }
}
