// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status effects of this sim's mobs. The open world holds thousands of buffed mobs, most of
//! them asleep, and few of them hold a buff whose ability an event of the mob fires
//! ([`runs_on_mob_events`]). This home keeps those few, so a tick does not look at every mob.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::ops::Deref;

use nw_content::passive_abilities::runs_on_mob_events;
use nw_content::status_effects::StatusEffectRules;

use super::status_effects::StatusEffects;

/// The status effects of the mobs that have any, by entity number. Reads go to the map; each
/// change goes through a method here.
#[derive(Debug, Default)]
pub(super) struct MobEffects {
    of: HashMap<u64, StatusEffects>,
    /// The mobs whose effects may have changed since the last [`Self::event_holders`].
    touched: Vec<u64>,
    /// The mobs that held an ability of [`runs_on_mob_events`] then.
    event_holders: BTreeSet<u64>,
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
        self.touched.push(mob);
        self.of.entry(mob)
    }

    /// The effects of `mob` when it has any, to change them.
    pub(super) fn get_mut(&mut self, mob: &u64) -> Option<&mut StatusEffects> {
        let effects = self.of.get_mut(mob)?;
        self.touched.push(*mob);
        Some(effects)
    }

    /// `mob` holds nothing any more.
    pub(super) fn remove(&mut self, mob: &u64) {
        self.of.remove(mob);
        self.event_holders.remove(mob);
    }

    /// Takes the effects of the mobs that `keeps` says no to.
    pub(super) fn retain(&mut self, keeps: impl Fn(u64, &StatusEffects) -> bool) {
        let event_holders = &mut self.event_holders;
        self.of.retain(|mob, effects| {
            let kept = keeps(*mob, effects);
            if !kept {
                event_holders.remove(mob);
            }
            kept
        });
    }

    /// Runs `step` on the effects of every mob; it says whether they changed.
    pub(super) fn step_each(&mut self, mut step: impl FnMut(u64, &mut StatusEffects) -> bool) {
        for (mob, effects) in &mut self.of {
            if step(*mob, effects) {
                self.touched.push(*mob);
            }
        }
    }

    /// The mobs that hold an effect whose ability an event of the mob fires.
    pub(super) fn event_holders(&mut self, rules: &StatusEffectRules) -> &BTreeSet<u64> {
        for mob in self.touched.drain(..) {
            let holds = self.of.get(&mob).is_some_and(|effects| {
                effects
                    .equip_abilities(rules)
                    .into_iter()
                    .any(runs_on_mob_events)
            });
            if holds {
                self.event_holders.insert(mob);
            } else {
                self.event_holders.remove(&mob);
            }
        }
        &self.event_holders
    }
}

#[cfg(test)]
mod tests {
    use nw_content::status_effects::{EffectSourceRow, StatusEffectSource};
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::passives::tests::effect_row;
    use super::super::status_effects::PLAIN_POTENCY;
    use super::*;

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

    #[test]
    fn a_buff_that_ends_by_its_time_ends_the_holder() {
        let rules = rules();
        let mut effects = buffed(&rules);
        assert_eq!(holders(&mut effects, &rules), [ELITE]);
        for (now_ms, expected) in [
            (NOW_MS + LASTS_MS / 2, &[ELITE][..]),
            (NOW_MS + 2 * LASTS_MS, &[]),
        ] {
            effects.step_each(|_, held| {
                let before = held.holds(lowercase_crc32(AURA_BUFF));
                held.tick(&rules, now_ms, MAX_HEALTH);
                before != held.holds(lowercase_crc32(AURA_BUFF))
            });
            assert_eq!(holders(&mut effects, &rules), expected);
        }
    }

    /// Both before the next look and after it.
    #[test]
    fn a_mob_that_goes_is_no_holder() {
        let rules = rules();
        for looked in [false, true] {
            let mut removed = buffed(&rules);
            let mut dropped = buffed(&rules);
            for effects in [&mut removed, &mut dropped] {
                if looked {
                    assert_eq!(holders(effects, &rules), [ELITE]);
                }
            }
            removed.remove(&ELITE);
            dropped.retain(|mob, _| mob != ELITE);
            assert!(holders(&mut removed, &rules).is_empty(), "{looked}");
            assert!(holders(&mut dropped, &rules).is_empty(), "{looked}");
        }
    }
}
