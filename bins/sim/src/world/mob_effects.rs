// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status effects of this sim's mobs. The open world holds thousands of buffed mobs, most of
//! them asleep with buffs that never end, so a tick looks only at a mob whose effects changed, that
//! died or left ([`crate::mobs::Mobs::take_ended`]), or that has a change or an end due.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::ops::Deref;

use nw_content::passive_abilities::runs_on_mob_events;
use nw_content::status_effects::StatusEffectRules;

use super::status_effects::StatusEffects;
use crate::mob_ai::HeldEffects;

/// Due at the next step, whatever the clock says.
const AT_ONCE_MS: u64 = 0;

/// What a step made of the effects of a mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stepped {
    /// It holds the same effects.
    Same,
    /// An effect came or went.
    Changed,
    /// The mob holds nothing any more, or it is dead or gone.
    Gone,
}

/// The status effects of the mobs that have any, by entity number. Reads go to the map; each
/// change goes through a method here.
#[derive(Debug, Default)]
pub(super) struct MobEffects {
    of: HashMap<u64, StatusEffects>,
    /// The mobs whose effects may have changed since the last [`Self::take_changed`].
    touched: Vec<u64>,
    /// How many of `touched` [`Self::look`] saw.
    looked: usize,
    /// The mobs that hold an ability of [`runs_on_mob_events`].
    event_holders: BTreeSet<u64>,
    /// those whose slice gives them one, while they hold an effect
    own_holders: BTreeSet<u64>,
    /// When a step has something to do for a mob (server ms, mob). A time that no longer holds
    /// costs one step that changes nothing.
    due: BTreeSet<(u64, u64)>,
}

impl Deref for MobEffects {
    type Target = HashMap<u64, StatusEffects>;

    fn deref(&self) -> &Self::Target {
        &self.of
    }
}

impl MobEffects {
    /// The effects of `mob`, to change them.
    pub(super) fn entry(&mut self, mob: u64) -> Entry<'_, u64, StatusEffects> {
        self.touch(mob);
        self.of.entry(mob)
    }

    /// The effects of `mob` when it has any, to change them.
    pub(super) fn get_mut(&mut self, mob: &u64) -> Option<&mut StatusEffects> {
        let effects = self.of.get_mut(mob)?;
        self.touched.push(*mob);
        Some(effects)
    }

    /// the slice of `mob` gives it an ability of [`runs_on_mob_events`]
    pub(super) fn holds_own_ability(&mut self, mob: u64) {
        self.own_holders.insert(mob);
        self.touch(mob);
    }

    /// `mob` holds nothing any more.
    pub(super) fn remove(&mut self, mob: &u64) {
        self.own_holders.remove(mob);
        if self.of.remove(mob).is_some() {
            self.touch(*mob);
        }
    }

    /// The next step looks at `mob`.
    pub(super) fn touch(&mut self, mob: u64) {
        self.touched.push(mob);
    }

    /// Notes for each mob touched since the last look whether it is an event holder, and that the
    /// next step looks at it.
    fn look(&mut self, rules: &StatusEffectRules) {
        for mob in &self.touched[self.looked..] {
            let holds = self.of.get(mob).is_some_and(|effects| {
                self.due.insert((AT_ONCE_MS, *mob));
                let mut equips = effects.equip_abilities(rules).into_iter();
                self.own_holders.contains(mob) || equips.any(runs_on_mob_events)
            });
            if holds {
                self.event_holders.insert(*mob);
            } else {
                self.event_holders.remove(mob);
            }
        }
        self.looked = self.touched.len();
    }

    /// The mobs that hold an effect, or are of a slice, whose ability an event of the mob fires.
    pub(super) fn event_holders(&mut self, rules: &StatusEffectRules) -> &BTreeSet<u64> {
        self.look(rules);
        &self.event_holders
    }

    /// The mobs whose effects changed since the last call, with what their trees read of them;
    /// `None` for a mob that holds none.
    pub(super) fn take_changed(
        &mut self,
        rules: &StatusEffectRules,
    ) -> Vec<(u64, Option<HeldEffects>)> {
        self.look(rules);
        self.looked = 0;
        let changed: BTreeSet<u64> = self.touched.drain(..).collect();
        changed
            .into_iter()
            .map(|mob| (mob, self.of.get(&mob).map(|held| held.held_view(rules))))
            .collect()
    }

    /// Runs `step` on the effects of each mob that was touched since the last step or has
    /// something due at `now_ms`, in the order of their numbers.
    pub(super) fn step_due(
        &mut self,
        rules: &StatusEffectRules,
        now_ms: u64,
        mut step: impl FnMut(u64, &mut StatusEffects) -> Stepped,
    ) {
        self.look(rules);
        let mut mobs = BTreeSet::new();
        while let Some(&(due_ms, mob)) = self.due.first()
            && due_ms <= now_ms
        {
            self.due.pop_first();
            mobs.insert(mob);
        }
        for mob in mobs {
            let Some(effects) = self.of.get_mut(&mob) else {
                continue;
            };
            let stepped = step(mob, effects);
            let next_ms = effects.due_ms(rules);
            match stepped {
                Stepped::Same => {}
                Stepped::Changed => self.touched.push(mob),
                Stepped::Gone => {
                    self.remove(&mob);
                    continue;
                }
            }
            if let Some(next_ms) = next_ms {
                self.due.insert((next_ms, mob));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_content::status_effects::{EffectSourceRow, StatusEffectSource};
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::passives::tests::effect_row;
    use super::super::status_effects::{PLAIN_POTENCY, VitalsTick};
    use super::*;
    use crate::config::TICK_MS;
    use nw_sim_core::Dice;

    const ELITE: u64 = 1;
    const PLAIN: u64 = 2;
    const AURA_BUFF: &str = "Test_Aura_Buff";
    const HEALTH_BUFF: &str = "Test_Health_Buff";
    const NOW_MS: u64 = 1_000;
    const LASTS_S: f32 = 10.0;
    const LASTS_MS: u64 = 10_000;
    const MAX_HEALTH: f64 = 100.0;

    /// A buff of 10 s with the frost aura, and one with no ability.
    fn rules() -> StatusEffectRules {
        StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    equip_ability: Some("AI_Frost_Aura".to_owned()),
                    base_duration_s: Some(LASTS_S.into()),
                    ..effect_row(AURA_BUFF)
                },
                effect_row(HEALTH_BUFF),
            ],
            ..StatusEffectSource::default()
        })
    }

    /// [`ELITE`] with the aura and the health buff, [`PLAIN`] with the health buff.
    fn buffed(rules: &StatusEffectRules) -> MobEffects {
        let mut effects = MobEffects::default();
        for (mob, id) in [
            (ELITE, AURA_BUFF),
            (ELITE, HEALTH_BUFF),
            (PLAIN, HEALTH_BUFF),
        ] {
            assert!(effects.entry(mob).or_default().add_by_id(
                rules,
                id,
                PLAIN_POTENCY,
                mob,
                NOW_MS
            ));
        }
        effects
    }

    fn holders(effects: &mut MobEffects, rules: &StatusEffectRules) -> Vec<u64> {
        effects.event_holders(rules).iter().copied().collect()
    }

    #[test]
    fn only_a_mob_with_an_event_ability_is_a_holder_until_the_buff_goes() {
        let rules = rules();
        let mut effects = buffed(&rules);
        assert_eq!(holders(&mut effects, &rules), [ELITE]);
        assert_eq!(holders(&mut effects, &rules), [ELITE], "it stays one");
        effects
            .get_mut(&ELITE)
            .expect("effects")
            .remove(lowercase_crc32(AURA_BUFF));
        assert!(holders(&mut effects, &rules).is_empty());
        assert!(effects.contains_key(&ELITE), "the other buff stays");
    }

    /// Steps `effects` at `now_ms`, the mobs of `dead` as dead ones: who changed and how.
    fn step(
        effects: &mut MobEffects,
        rules: &StatusEffectRules,
        now_ms: u64,
        dead: &[u64],
    ) -> Vec<(u64, VitalsTick)> {
        let mut changes = Vec::new();
        effects.step_due(rules, now_ms, |mob, held| {
            if dead.contains(&mob) {
                return Stepped::Gone;
            }
            let (ticks, _, stepped) = held.step(rules, now_ms, MAX_HEALTH);
            changes.extend(ticks.into_iter().map(|tick| (mob, tick)));
            stepped
        });
        changes
    }

    /// Retail (986, the whirl of the fire champion): the balls of a round come 0.2 s apart. and of the
    /// gusts of the siren (930), the one whose change is at its end and the one whose change is at
    /// the end of its ability never come. `DelayInitialTick` is a yes or a no in the client
    /// (`FUN_1444b5570`), so the 0.1 of the rows delays by a whole beat
    #[test]
    fn the_effects_of_an_ability_give_theirs_at_their_beat() {
        const SPIN: &str = "Test_Spin";
        const ROUND: &str = "Test_Spin_Round";
        /// that of the siren. the champion's is 0.8, and none of his balls comes so late
        const BEAT_S: f64 = 1.1;
        const STEP_MS: u64 = 50;
        // its time and its beat, s
        const GIVEN: [(&str, f64, f64); 6] = [
            ("F", 0.3, 0.2),
            ("R", 0.5, 0.4),
            ("B", 0.7, 0.6),
            ("L", 0.9, 0.8),
            ("at_its_end", 0.1, 0.1),
            ("at_the_end_of_the_round", 1.5, 1.0),
        ];
        let ball = |id: &str| format!("Ball_{id}");
        let mut rows = vec![
            EffectSourceRow {
                base_duration_s: Some(1.5),
                tick_s: Some(BEAT_S),
                on_tick: Some(ROUND.to_owned()),
                ..effect_row(SPIN)
            },
            EffectSourceRow {
                base_duration_s: Some(1.0),
                equip_ability: Some("Test_Spin_Ability".to_owned()),
                on_equip: Some(GIVEN.map(|(id, _, _)| id).join(",")),
                ..effect_row(ROUND)
            },
        ];
        for (id, lasts_s, beat_s) in GIVEN {
            rows.push(EffectSourceRow {
                base_duration_s: Some(lasts_s),
                tick_s: Some(beat_s),
                delay_s: Some(0.1),
                on_tick: Some(ball(id)),
                ..effect_row(id)
            });
            rows.push(EffectSourceRow {
                base_duration_s: Some(0.05),
                ..effect_row(&ball(id))
            });
        }
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: rows,
            ..StatusEffectSource::default()
        });
        let balls = GIVEN.map(|(id, _, _)| (id, lowercase_crc32(&ball(id))));
        let mut held = StatusEffects::default();
        assert!(held.add_by_id(&rules, SPIN, PLAIN_POTENCY, ELITE, NOW_MS));
        let mut thrown = Vec::new();
        for now_ms in (NOW_MS..NOW_MS + LASTS_MS).step_by(STEP_MS as usize) {
            let (_, applied, _) = held.step(&rules, now_ms, MAX_HEALTH);
            let came = balls.iter().filter(|(_, crc)| applied.contains(crc));
            thrown.extend(came.map(|(id, _)| (now_ms, *id)));
        }
        let (first_ms, _) = thrown[0];
        let since: Vec<(u64, &str)> = thrown
            .iter()
            .map(|(at_ms, id)| (at_ms - first_ms, *id))
            .collect();
        let round = [(0, "F"), (200, "R"), (400, "B"), (600, "L")];
        assert_eq!(since[..round.len()], round);
        assert!(thrown.iter().all(|(_, id)| !id.starts_with("at_")));
    }

    #[test]
    fn a_buff_that_ends_by_its_time_ends_the_holder() {
        let rules = rules();
        let mut effects = buffed(&rules);
        for (now_ms, expected) in [
            (NOW_MS + LASTS_MS / 2, &[ELITE][..]),
            (NOW_MS + LASTS_MS, &[]),
        ] {
            step(&mut effects, &rules, now_ms, &[]);
            assert_eq!(holders(&mut effects, &rules), expected);
        }
    }

    /// Both before the next look and after it.
    #[test]
    fn a_mob_that_dies_or_goes_is_no_holder() {
        let rules = rules();
        for looked in [false, true] {
            let mut removed = buffed(&rules);
            let mut died = buffed(&rules);
            for effects in [&mut removed, &mut died] {
                if looked {
                    assert_eq!(holders(effects, &rules), [ELITE]);
                }
            }
            removed.remove(&ELITE);
            died.touch(ELITE);
            step(&mut died, &rules, NOW_MS, &[ELITE]);
            for effects in [&mut removed, &mut died] {
                assert!(holders(effects, &rules).is_empty(), "{looked}");
                assert!(!effects.contains_key(&ELITE), "{looked}");
            }
        }
    }

    #[test]
    fn a_mob_whose_buffs_stay_the_same_is_looked_at_once() {
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![effect_row(AURA_BUFF), effect_row(HEALTH_BUFF)],
            ..StatusEffectSource::default()
        });
        let mut effects = buffed(&rules);
        let mut looks = 0;
        for now_ms in (NOW_MS..NOW_MS + LASTS_MS).step_by(TICK_MS as usize) {
            effects.take_changed(&rules);
            effects.step_due(&rules, now_ms, |_, held| {
                looks += 1;
                held.step(&rules, now_ms, MAX_HEALTH).2
            });
        }
        // One look at the new buffs, and one after the step that read their flag.
        assert_eq!(looks, 2 * effects.len());
    }

    /// Effects of each kind that a mob takes: over time with an end, over time without one, one
    /// that adds another at its end, one that stacks, and one with no time.
    fn every_kind() -> StatusEffectRules {
        let timed = |id: &str, lasts_s: f64| EffectSourceRow {
            base_duration_s: Some(lasts_s),
            refresh_duration: Some(true),
            ..effect_row(id)
        };
        StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    tick_s: Some(0.7),
                    health: Some(-3.0),
                    stack_max: Some(3),
                    ..timed("Test_Bleed", 5.0)
                },
                EffectSourceRow {
                    tick_s: Some(1.1),
                    health: Some(2.0),
                    ..effect_row("Test_Regen")
                },
                EffectSourceRow {
                    on_end: Some("Test_Bleed".to_owned()),
                    ..timed("Test_Fuse", 2.3)
                },
                EffectSourceRow {
                    remove_effects: Some("Test_Bleed".to_owned()),
                    ..timed("Test_Cleanse", 0.4)
                },
                effect_row(HEALTH_BUFF),
            ],
            ..StatusEffectSource::default()
        })
    }

    /// The control looks at every mob in every tick, as a sim did before: the same changes in the
    /// same ticks, and the trees read the same effects.
    #[test]
    fn a_step_of_the_due_mobs_does_what_a_step_of_all_mobs_does() {
        const SEED: u64 = 11;
        const MOBS: u32 = 12;
        const TICKS: u64 = 4_000;
        const ADDS_ONE_IN: u32 = 5;
        const DIES_ONE_IN: u32 = 60;
        const IDS: [&str; 5] = [
            "Test_Bleed",
            "Test_Regen",
            "Test_Fuse",
            "Test_Cleanse",
            HEALTH_BUFF,
        ];
        let rules = every_kind();
        let mut dice = Dice::new(SEED);
        let mut effects = MobEffects::default();
        let mut all: BTreeMap<u64, StatusEffects> = BTreeMap::new();
        let mut views: BTreeMap<u64, HeldEffects> = BTreeMap::new();
        let (mut vitals_changes, mut deaths) = (0, 0);
        for tick in 0..TICKS {
            let now_ms = NOW_MS + tick * TICK_MS;
            for (mob, view) in effects.take_changed(&rules) {
                match view {
                    Some(view) => views.insert(mob, view),
                    None => views.remove(&mob),
                };
            }
            let expected: BTreeMap<u64, HeldEffects> = all
                .iter()
                .map(|(mob, held)| (*mob, held.held_view(&rules)))
                .collect();
            assert_eq!(views, expected, "tick {tick}");

            let mob = u64::from(dice.below(MOBS));
            if dice.below(ADDS_ONE_IN) == 0 {
                let id = IDS[dice.below(IDS.len() as u32) as usize];
                for held in [effects.entry(mob).or_default(), all.entry(mob).or_default()] {
                    held.add_by_id(&rules, id, PLAIN_POTENCY, mob, now_ms);
                }
            }
            let mut dead = Vec::new();
            if dice.below(DIES_ONE_IN) == 0 {
                effects.touch(mob);
                dead.push(mob);
                deaths += usize::from(all.contains_key(&mob));
            }
            let mut control = Vec::new();
            all.retain(|mob, held| {
                let (ticks, _, stepped) = held.step(&rules, now_ms, MAX_HEALTH);
                let stays = !dead.contains(mob) && stepped != Stepped::Gone;
                if stays {
                    control.extend(ticks.into_iter().map(|tick| (*mob, tick)));
                }
                stays
            });
            assert_eq!(
                step(&mut effects, &rules, now_ms, &dead),
                control,
                "tick {tick}"
            );
            vitals_changes += control.len();
        }
        assert!(vitals_changes > 0, "effects over time ran");
        assert!(deaths > 0, "mobs with effects died");
    }
}
