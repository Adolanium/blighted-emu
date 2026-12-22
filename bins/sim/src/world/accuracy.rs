// SPDX-License-Identifier: AGPL-3.0-or-later
//! The weapon accuracy bonus of a player: the `SetWeaponAccuracyBonus` of the fragments its
//! script plays ([`nw_content::player_abilities::PlayerAbilities::accuracy_of`]).
//!
//! The compiled script names no accuracy, so the values are those of the action list data, picked
//! by the fragments the script plays. Observed (1,267 retail ledgers, the stance accuracy, ALC
//! child 36): 12.25 at rest and on the move, 25 with an aim, 13 with a rifle's aim, 12 with a
//! blunderbuss drawn, 12.5 crouched and 12.75 prone. Inferred: the entry is picked again as the
//! tags change.

use nw_content::player_abilities::PlayerAbilities;
use nw_formats::mannequin::{AccuracyBonus, CageWorld, CooldownTest, TimeTest};

use super::script_step::ScriptTags;

/// The stance tag of a blunderbuss.
const BLUNDERBUSS_TAG: &str = "Blunderbuss";
/// The movement accuracy with a blunderbuss drawn and no movement bonus ([`accuracy_after`]).
const BLUNDERBUSS_MOVEMENT: f32 = 0.0;

/// What the conditions of the accuracy entries read of a player after a record.
pub(super) struct AccuracyFacts<'a> {
    /// The tags of its script.
    pub(super) tags: ScriptTags,
    /// The stance tags of its drawn weapon; none for a sheathed one.
    pub(super) weapon_tags: &'a [String],
    /// The fragment its full body plays.
    pub(super) body: Option<&'a str>,
    /// The fragments its upper layers play, the newest start first, and whether each started in
    /// the record.
    pub(super) uppers: &'a [(&'a str, bool)],
    /// The cooldowns that ran as the record started: the CRC-32 of the lowercase ability id and
    /// the end, ms.
    pub(super) cooldowns: &'a [(u32, u64)],
    /// The time of the record, ms.
    pub(super) now_ms: u64,
}

impl CageWorld for AccuracyFacts<'_> {
    fn tag(&self, tag: &str) -> bool {
        self.tags.holds(tag)
            || self
                .weapon_tags
                .iter()
                .any(|own| own.eq_ignore_ascii_case(tag))
    }

    fn marker(&self, _marker: &str) -> bool {
        false
    }

    fn input(&self, _input: &str) -> bool {
        false
    }

    fn fragment_playing(&self, fragment: Option<&str>, _time: Option<TimeTest>) -> bool {
        fragment.is_none_or(|name| {
            self.uppers
                .iter()
                .map(|&(own, _)| own)
                .chain(self.body)
                .any(|own| own.eq_ignore_ascii_case(name))
        })
    }

    fn cooldown(&self, test: &CooldownTest) -> bool {
        test.holds(self.now_ms, self.cooldowns.iter().copied())
    }
}

/// The weapon accuracy bonus after a record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AccuracyAfter {
    /// What only the next own state gives: the bonus of an upper fragment that started in the
    /// record and that the full body takes back.
    pub(super) at_start: Option<AccuracyBonus>,
    /// What holds in the own states after it.
    pub(super) held: AccuracyBonus,
}

/// The accuracy bonus after a record that left `facts`, of a player whose stance bonus was `last`.
///
/// The entry of the newest upper fragment that has one gives it, else the full body's. Observed
/// (all retail ledgers, the states of children 36 and 37): an upper entry with a stance bonus,
/// the blunderbuss abilities', goes out in the state its fragment starts in (stance 0, movement
/// 25 or 75, also with the full body going on), and the full body's entry comes again (12 or
/// 25, and 0; 2,399 upper starts, 33 ms at the median); an entry with no stance bonus, the
/// bow's 10, holds until its fragment ends, through the starts of the full body; and with a
/// blunderbuss drawn a full body with no stance and movement of its own gives the movement 0
/// (7,704 of 7,704 starts at stance 12).
pub(super) fn accuracy_after(
    last: Option<f32>,
    table: &PlayerAbilities,
    facts: &AccuracyFacts<'_>,
) -> AccuracyAfter {
    let entry = |fragment: &str| {
        table
            .accuracy_of(fragment)
            .filter(|activity| activity.condition.holds_in(facts))
            .and_then(|activity| activity.case_in(facts))
            .copied()
    };
    let blunderbuss = facts
        .weapon_tags
        .iter()
        .any(|own| own.eq_ignore_ascii_case(BLUNDERBUSS_TAG));
    let body = facts.body.and_then(entry).map(|own| match own {
        AccuracyBonus {
            stance: Some(_),
            movement: Some(_),
        } => own,
        _ if blunderbuss => AccuracyBonus {
            movement: Some(BLUNDERBUSS_MOVEMENT),
            ..own
        },
        _ => own,
    });
    let upper = facts
        .uppers
        .iter()
        .find_map(|&(fragment, started)| Some((entry(fragment)?, started)));
    let given = |bonus: Option<AccuracyBonus>| AccuracyBonus {
        stance: bonus
            .and_then(|bonus| bonus.stance)
            .or_else(|| body?.stance)
            .or(last),
        movement: bonus
            .and_then(|bonus| bonus.movement)
            .or(blunderbuss.then_some(BLUNDERBUSS_MOVEMENT)),
    };
    match upper {
        Some((bonus, started)) if bonus.stance.is_some() && body.is_some() => AccuracyAfter {
            at_start: started.then(|| given(Some(bonus))),
            held: given(body),
        },
        Some((bonus, _)) => AccuracyAfter {
            at_start: None,
            held: given(Some(bonus)),
        },
        None => AccuracyAfter {
            at_start: None,
            held: given(body),
        },
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_abilities::FragmentAccuracy;
    use nw_formats::mannequin::{AccuracyActivity, Condition};

    use super::*;

    const BODY: &str = "Idle";
    const CLAW: &str = "Claw";
    const RAPID: &str = "Rapid";
    const BASE_STANCE: f32 = 12.0;
    const CLAW_BONUS: AccuracyBonus = AccuracyBonus {
        stance: Some(0.0),
        movement: Some(75.0),
    };
    const RAPID_MOVEMENT: f32 = 10.0;

    fn after(uppers: &[(&str, bool)], weapon: &str) -> AccuracyAfter {
        let row = |fragment: &str, stance, movement| FragmentAccuracy {
            fragments: vec![fragment.to_owned()],
            activity: AccuracyActivity {
                condition: Condition::True,
                resets: true,
                cases: Vec::new(),
                default: Some(AccuracyBonus { stance, movement }),
            },
        };
        let table = PlayerAbilities {
            accuracy: vec![
                row(BODY, Some(BASE_STANCE), None),
                row(CLAW, CLAW_BONUS.stance, CLAW_BONUS.movement),
                row(RAPID, None, Some(RAPID_MOVEMENT)),
            ],
            ..PlayerAbilities::default()
        };
        let facts = AccuracyFacts {
            tags: ScriptTags::default(),
            weapon_tags: &[weapon.to_owned()],
            body: Some(BODY),
            uppers,
            cooldowns: &[],
            now_ms: 0,
        };
        accuracy_after(None, &table, &facts)
    }

    #[test]
    fn the_full_body_takes_a_bonus_with_a_stance_back_after_its_start() {
        let at_rest = AccuracyBonus {
            stance: Some(BASE_STANCE),
            movement: Some(BLUNDERBUSS_MOVEMENT),
        };
        let started = after(&[(CLAW, true)], BLUNDERBUSS_TAG);
        assert_eq!(started.at_start, Some(CLAW_BONUS));
        assert_eq!(started.held, at_rest);
        let goes_on = AccuracyAfter {
            at_start: None,
            held: at_rest,
        };
        assert_eq!(after(&[(CLAW, false)], BLUNDERBUSS_TAG), goes_on);
        assert_eq!(after(&[], BLUNDERBUSS_TAG), goes_on);
    }

    #[test]
    fn a_movement_bonus_with_no_stance_holds_while_its_fragment_plays() {
        for started in [true, false] {
            let held = AccuracyBonus {
                stance: Some(BASE_STANCE),
                movement: Some(RAPID_MOVEMENT),
            };
            let at_start = None;
            assert_eq!(
                after(&[(RAPID, started)], "Bow"),
                AccuracyAfter { at_start, held }
            );
        }
        assert_eq!(after(&[], "Bow").held.movement, None);
    }
}
