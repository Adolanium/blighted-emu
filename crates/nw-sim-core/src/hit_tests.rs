// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tests of the player's reaction table that a hit and the grit answer
//! (`playerreactiontableharness.actionlist`).

use nw_formats::mannequin::{EngineTest, ValueCompare};

/// `IfDamaged` and its settings as the client reads them (Observed: the reader `FUN_142c09c90`
/// reads these nine names, any case; the lists' `FailifDamageSettoNoReaction` and
/// `RequireRangedAttack` are names it does not read, so they change nothing).
const DAMAGED_TEST: &str = "IfDamaged";
const REQUIRE_BLOCKED_ATTRIBUTE: &str = "RequireDamageWasBlocked";
const REQUIRE_CRITICAL_ATTRIBUTE: &str = "RequireCriticalHit";
const REQUIRE_DEPLETED_ATTRIBUTE: &str = "RequireDamageDepletedStamina";
const REQUIRE_DEFLECT_ATTRIBUTE: &str = "RequireDeflectDamage";
const FAIL_ON_NO_REACTION_ATTRIBUTE: &str = "FailOnNoReactionDamage";
const IGNORE_DEFLECT_ATTRIBUTE: &str = "IgnoreDeflectDamage";
const REQUIRE_RANGED_ATTRIBUTE: &str = "RequireRanged";
const REQUIRE_HIT_VOLUME_ATTRIBUTE: &str = "RequireHitVolumeName";
/// `IfDamagedByPowerLevel Comparison Value FailOnNoReactionDamage` (Observed reader
/// `FUN_142c0a920`; its `QueryData` is in no player list).
pub const DAMAGED_POWER_TEST: &str = "IfDamagedByPowerLevel";
/// `IsStunned`: a status effect or a reaction stuns the player. Its client function: Unknown.
pub const STUNNED_TEST: &str = "IsStunned";
/// `IfGritValue RequireGritActive ComparisonType ComparisonValue ComparisonValueIsPercentage`.
const GRIT_TEST: &str = "IfGritValue";
const REQUIRE_GRIT_ACTIVE_ATTRIBUTE: &str = "RequireGritActive";
/// The settings that more than one test has.
const COMPARISON_ATTRIBUTE: &str = "Comparison";
const COMPARISON_TYPE_ATTRIBUTE: &str = "ComparisonType";
const COMPARISON_VALUE_ATTRIBUTE: &str = "ComparisonValue";
const VALUE_IS_PERCENTAGE_ATTRIBUTE: &str = "ComparisonValueIsPercentage";
const TRUE_TEXT: &str = "true";
const VALUE_ATTRIBUTE: &str = "Value";
/// Hundredths of a degree in a degree.
const CENTI_PER_DEGREE: i32 = 100;

/// The grit of a character (`GritComponent` of `slices/player.dynamicslice`): on while an attack
/// that turns it on plays (`ActivateGrit`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GritLevel {
    /// It is on.
    pub active: bool,
    /// Its value.
    pub value: f64,
    /// Its max (`m_initMax`).
    pub max: f64,
}

impl GritLevel {
    /// Its answer to `IfGritValue`; `None` for another test.
    #[must_use]
    pub fn answer(self, test: &EngineTest) -> Option<bool> {
        (test.name == GRIT_TEST).then(|| self.holds(test))
    }

    /// `IfGritValue`: grit on when the test requires it, and its value (or its share of the max
    /// with `ComparisonValueIsPercentage`) compares so.
    fn holds(self, test: &EngineTest) -> bool {
        let required = test
            .attribute(REQUIRE_GRIT_ACTIVE_ATTRIBUTE)
            .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_TEXT));
        if required && !self.active {
            return false;
        }
        let share = test
            .attribute(VALUE_IS_PERCENTAGE_ATTRIBUTE)
            .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_TEXT));
        let value = if share {
            if self.max > 0.0 {
                self.value / self.max
            } else {
                0.0
            }
        } else {
            self.value
        };
        compare_value(
            test,
            COMPARISON_TYPE_ATTRIBUTE,
            COMPARISON_VALUE_ATTRIBUTE,
            value,
        )
    }
}

/// One hit the character took, as the damage tests of its lists read it (`IfDamaged`,
/// `IfDamagedByPowerLevel`, `IfDamagedByAngle`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Damage {
    /// The hit's power level.
    pub power_level: u32,
    /// A block met it.
    pub blocked: bool,
    /// It took the blocker's last stamina (a guard break).
    pub depleted_stamina: bool,
    /// It was deflected.
    pub deflected: bool,
    /// It was a critical hit.
    pub critical: bool,
    /// It came from a ranged attack.
    pub ranged: bool,
    /// It plays no reaction: the character's grit took it (`GritComponent`
    /// `m_setNoReactionWhenActive` true) or the hit has no reaction.
    pub no_reaction: bool,
    /// The hit volume it struck (`Head`), any case.
    pub hit_volume: Option<String>,
    /// The side it came from: degrees clockwise of the character's facing, -180 to 180.
    pub angle_deg: f32,
}

impl Damage {
    /// Its answer to a damage test (`IfDamaged`, `IfDamagedByPowerLevel`); `None` for another
    /// test. Each `Require...` setting that is true asks for its fact; one that is false asks
    /// nothing (Inferred from the lists: `Reaction` writes `Not IfDamaged RequireDamageWasBlocked`
    /// for an unblocked hit).
    #[must_use]
    pub fn answer(&self, test: &EngineTest) -> Option<bool> {
        let on = |key: &str| {
            test.attribute(key)
                .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_TEXT))
        };
        let reacts = !on(FAIL_ON_NO_REACTION_ATTRIBUTE) || !self.no_reaction;
        Some(match test.name.as_str() {
            DAMAGED_TEST => {
                let volume = test
                    .attribute(REQUIRE_HIT_VOLUME_ATTRIBUTE)
                    .filter(|name| !name.is_empty());
                reacts
                    && (!on(REQUIRE_BLOCKED_ATTRIBUTE) || self.blocked)
                    && (!on(REQUIRE_CRITICAL_ATTRIBUTE) || self.critical)
                    && (!on(REQUIRE_DEPLETED_ATTRIBUTE) || self.depleted_stamina)
                    && (!on(REQUIRE_DEFLECT_ATTRIBUTE) || self.deflected)
                    && (!on(IGNORE_DEFLECT_ATTRIBUTE) || !self.deflected)
                    && (!on(REQUIRE_RANGED_ATTRIBUTE) || self.ranged)
                    && volume.is_none_or(|volume| {
                        self.hit_volume
                            .as_deref()
                            .is_some_and(|own| own.eq_ignore_ascii_case(volume))
                    })
            }
            DAMAGED_POWER_TEST => {
                let level = test
                    .attribute(VALUE_ATTRIBUTE)
                    .and_then(|value| value.trim().parse::<i32>().ok())
                    .unwrap_or_default();
                reacts
                    && ValueCompare::of(test.attribute(COMPARISON_ATTRIBUTE))
                        .holds(i32::try_from(self.power_level).unwrap_or(i32::MAX), level)
            }
            _ => return None,
        })
    }

    /// `IfDamagedByAngle Min Max Tolerance`: it came from between `min_deg` and `max_deg`, each
    /// widened by `tolerance_centi_deg` hundredths of a degree.
    #[must_use]
    pub fn from_side(&self, min_deg: i32, max_deg: i32, tolerance_centi_deg: i32) -> bool {
        // Hundredths of a degree within one turn.
        let angle = (self.angle_deg * CENTI_PER_DEGREE as f32).round() as i32;
        let centi = |deg: i32| deg.saturating_mul(CENTI_PER_DEGREE);
        (centi(min_deg) - tolerance_centi_deg..=centi(max_deg) + tolerance_centi_deg)
            .contains(&angle)
    }
}

/// Whether `value` compares with the test's number (attribute `number`) as its comparison
/// (attribute `comparison`) says; false without a number. Observed (the client's value tests,
/// slot 18 of each test's vtable: `IfStaminaValue` `FUN_142c4d6c0`, `IfManaValue`
/// `FUN_142c36250`, `IfHealthPercentage` `FUN_142c24650`, `IfOnRoad` `FUN_142c41000`,
/// `IfMountStamina` `FUN_142c3b070`, `IfGritValue` `FUN_142c1daf0`): each compares in `f32`
/// within [`f32::EPSILON`] (`DAT_147f41070`): `Equal` is `|value - number| <= eps`, `LessThan`
/// `value < number - eps`, `LessThanOrEqual` `value < number + eps`, `GreaterThan`
/// `number + eps < value`, `GreaterThanOrEqual` `number - eps < value` (the `Equal` of
/// `IfHealthPercentage` leaves out its two bounds: no other value differs). So a stamina share
/// of 0.999999 is not `Equal 1.00`, and a share of 0.004 is not `LessThanOrEqual 0.00`.
/// `IfAmmoLoaded` (`FUN_142bed070`) compares whole counts, which this rule compares the same.
fn compare_value(test: &EngineTest, comparison: &str, number: &str, value: f64) -> bool {
    let Some(limit) = test
        .attribute(number)
        .and_then(|limit| limit.trim().parse::<f32>().ok())
    else {
        return false;
    };
    // The client's values are `f32`.
    let value = value as f32;
    match ValueCompare::of(test.attribute(comparison)) {
        ValueCompare::Equal => (value - limit).abs() <= f32::EPSILON,
        ValueCompare::Below => value < limit - f32::EPSILON,
        ValueCompare::AtMost => value < limit + f32::EPSILON,
        ValueCompare::Above => limit + f32::EPSILON < value,
        ValueCompare::AtLeast => limit - f32::EPSILON < value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_test(name: &str, attributes: &[(&str, &str)]) -> EngineTest {
        EngineTest {
            name: name.to_owned(),
            attributes: attributes
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    /// The damage tests of `Reaction`, `UpperBodyReaction` and the reaction table
    /// (`playeractions_reaction.actionlist`, `playerreactiontableharness.actionlist`).
    #[test]
    fn a_hit_answers_the_damage_tests_as_its_settings_ask() {
        let guard_break = Damage {
            power_level: 2,
            blocked: true,
            depleted_stamina: true,
            ..Damage::default()
        };
        let blocked = engine_test(DAMAGED_TEST, &[(REQUIRE_BLOCKED_ATTRIBUTE, "true")]);
        let broke = engine_test(
            DAMAGED_TEST,
            &[
                (REQUIRE_BLOCKED_ATTRIBUTE, "false"),
                (REQUIRE_DEPLETED_ATTRIBUTE, "true"),
            ],
        );
        assert_eq!(guard_break.answer(&blocked), Some(true));
        assert_eq!(guard_break.answer(&broke), Some(true), "false asks nothing");
        let plain = Damage {
            power_level: 2,
            ..Damage::default()
        };
        assert_eq!(plain.answer(&blocked), Some(false));
        let stagger = engine_test(
            DAMAGED_POWER_TEST,
            &[(COMPARISON_ATTRIBUTE, "LessThan"), (VALUE_ATTRIBUTE, "4")],
        );
        assert_eq!(plain.answer(&stagger), Some(true));
        let reacting = engine_test(
            DAMAGED_POWER_TEST,
            &[
                (COMPARISON_ATTRIBUTE, "GreaterThanOrEqual"),
                (VALUE_ATTRIBUTE, "0"),
                (FAIL_ON_NO_REACTION_ATTRIBUTE, "true"),
            ],
        );
        let gritted = Damage {
            no_reaction: true,
            ..plain.clone()
        };
        assert_eq!(gritted.answer(&reacting), Some(false));
        assert_eq!(plain.answer(&reacting), Some(true));
        let deflect = Damage {
            deflected: true,
            ..plain.clone()
        };
        let not_deflected = engine_test(DAMAGED_TEST, &[(IGNORE_DEFLECT_ATTRIBUTE, "true")]);
        assert_eq!(deflect.answer(&not_deflected), Some(false));
        let unread = engine_test(DAMAGED_TEST, &[("RequireRangedAttack", "true")]);
        assert_eq!(
            plain.answer(&unread),
            Some(true),
            "a name the client does not read"
        );
        let head = engine_test(DAMAGED_TEST, &[(REQUIRE_HIT_VOLUME_ATTRIBUTE, "Head")]);
        let headshot = Damage {
            hit_volume: Some("head".to_owned()),
            ..plain.clone()
        };
        assert_eq!(headshot.answer(&head), Some(true));
        assert_eq!(plain.answer(&head), Some(false));
        assert_eq!(plain.answer(&engine_test("IfDead", &[])), None);
    }

    /// The four sides of `playerreactiontableharness.actionlist`: front within 45 degrees, back
    /// past 135, right and left between, each widened by a hundredth of a degree.
    #[test]
    fn a_hit_comes_from_the_side_its_angle_names() {
        let from = |angle_deg| Damage {
            angle_deg,
            ..Damage::default()
        };
        assert!(from(30.0).from_side(0, 45, 1));
        assert!(from(-45.005).from_side(-45, 0, 1), "within the tolerance");
        assert!(!from(-45.02).from_side(-45, 0, 1));
        assert!(from(90.0).from_side(45, 135, 1));
        assert!(from(-170.0).from_side(-180, -135, 1));
    }

    #[test]
    fn grit_answers_its_value_only_while_it_is_on() {
        let test = engine_test(
            GRIT_TEST,
            &[
                (REQUIRE_GRIT_ACTIVE_ATTRIBUTE, "true"),
                (COMPARISON_VALUE_ATTRIBUTE, "0.00"),
                (VALUE_IS_PERCENTAGE_ATTRIBUTE, "false"),
                (COMPARISON_TYPE_ATTRIBUTE, "LessThanOrEqual"),
            ],
        );
        let broken = GritLevel {
            active: true,
            value: 0.0,
            max: 10_000.0,
        };
        assert_eq!(broken.answer(&test), Some(true));
        assert_eq!(broken.answer(&engine_test("IfDead", &[])), None);
        assert!(
            !GritLevel {
                active: false,
                ..broken
            }
            .holds(&test)
        );
        assert!(
            !GritLevel {
                value: 500.0,
                ..broken
            }
            .holds(&test)
        );
    }
}
