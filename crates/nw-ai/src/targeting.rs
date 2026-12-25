// SPDX-License-Identifier: AGPL-3.0-or-later
//! Whom a targeting profile (`.curveconfiglist`) picks.
//!
//! Observed, in the 54 profiles of build 25810808: a profile holds curves, each over one named
//! input of a candidate, a selection method, limits and tag filters. The client holds no curve
//! math (searched over its full sweep), so the formula here is **Inferred**, from the fields and
//! from what the profiles' file names say they do:
//! - The input is brought to 0..1 over its limits and clamped there. A drop outside the limits
//!   cannot be: `default_melee` reads the distance over 0..10 m, and retail mobs of that profile
//!   still ran at a player 28 m away.
//! - `y = Slope * (x - XIntercept)^Konstant + YIntercept`, clamped to the output limits, times
//!   `OutputScalar`. `Threshold` gives the greatest output from `XIntercept` on and else the
//!   least, `ThresholdInverse` the other way round. No file uses the types 2, 5 and 6, so
//!   content-tool refuses them.
//! - The curves of a profile are multiplied, and a candidate of score 0 is not picked:
//!   `target_greaterthan_10m_random` gives 0 to a target nearer than 10 m by its distance curve
//!   alone, while its `Confidence` curve is 1 for everyone, so a sum could not leave that target
//!   out. `random_detected_enemy` has no curve and must pick someone: an empty product is 1.
//! - A curve counts only for a candidate that has its input ([`Candidate::input`]).
//!
//! Observed, in retail captures: the spells of actions with a named profile fit it. Of 92 spells
//! of the two `furthest_target` profiles 56 hit the farthest player, where chance gives 25; of 25
//! for a target beyond 5 or 10 m 24 hit one, where chance gives 13 (findings
//! `2026-12-24-mob-target-choice.md`).
//!
//! **Unknown**: how `target_between_5m_to_10m` leaves out a target beyond 10 m. Its distance
//! curve rises over 5..10 m, so a target beyond 10 m has the full score here.

use serde::{Deserialize, Serialize};

use crate::rng::Rng48;
use crate::value::NameId;

/// The score a candidate must pass to be picked (module notes).
const NO_SCORE: f32 = 0.0;
/// The health share below which `LowHealth` holds: the client's default
/// `AITargetableComponentServerFacet.m_lowHealthPercentThreshold` (Observed).
const LOW_HEALTH_SHARE: f32 = 0.5;
/// The greatest count of a selection without one ([`SelectionLimits::max`]).
pub const NO_LIMIT: usize = 0;
/// What a yes-or-no input reads.
const YES: f32 = 1.0;
const NO: f32 = 0.0;

/// The input of a curve (`Identifier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetInput {
    /// Metres to a target it sees.
    VisualProximity,
    /// Metres to a target it only hears.
    AudioProximity,
    /// Milliseconds since it last saw the target (Inferred from the input range of 0..5000).
    Confidence,
    /// The target's threat on it.
    Threat,
    /// Milliseconds since a `TargetSelectionModified` stimulus (Inferred: its duration, 8000 ms,
    /// is the curve's input range).
    ModificationPotential,
    /// 1 for an ally, 0 for a foe (Inferred from `nearest_ally` and `randomally`).
    TargetAllegiance,
    /// Metres to the last known place of a target it lost.
    LastKnownPositionProximity,
    /// Milliseconds since it lost the target (Inferred, as [`Self::ModificationPotential`]).
    LastKnownPositionConfidence,
    /// The target's healing. Every curve over it gives 1.
    Healing,
    /// 1 while the target fights.
    InCombat,
    /// Metres the target stands above it.
    HeightDifference,
    /// 1 while the target's health is low.
    LowHealth,
    /// **Unknown**; only `prey` reads it.
    VerificationDistance,
}

impl TargetInput {
    /// The input a profile file names.
    pub fn named(identifier: &str) -> Option<Self> {
        Some(match identifier {
            "VisualProximity" => Self::VisualProximity,
            "AudioProximity" => Self::AudioProximity,
            "Confidence" => Self::Confidence,
            "Threat" => Self::Threat,
            "ModificationPotential" => Self::ModificationPotential,
            "TargetAllegiance" => Self::TargetAllegiance,
            "lastKnownPositionProximity" => Self::LastKnownPositionProximity,
            "lastKnownPositionConfidence" => Self::LastKnownPositionConfidence,
            "Healing" => Self::Healing,
            "InCombat" => Self::InCombat,
            "HeightDifference" => Self::HeightDifference,
            "LowHealth" => Self::LowHealth,
            "VerificationDistance" => Self::VerificationDistance,
            _ => return None,
        })
    }
}

/// The form of a curve (`Type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurveForm {
    /// `Linear` (0) and `Quadratic` (1): one formula.
    Power,
    /// `Threshold` (3).
    Threshold,
    /// `ThresholdInverse` (4).
    ThresholdInverse,
}

impl CurveForm {
    /// The form of `Type` `kind`; `None` for one that no file uses.
    pub const fn of(kind: i64) -> Option<Self> {
        match kind {
            0 | 1 => Some(Self::Power),
            3 => Some(Self::Threshold),
            4 => Some(Self::ThresholdInverse),
            _ => None,
        }
    }
}

/// One curve of a profile (`CurveConfiguration`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    /// `Identifier`.
    pub input: TargetInput,
    /// `Type`.
    pub form: CurveForm,
    /// `Slope`.
    pub slope: f32,
    /// `Konstant`: the exponent.
    pub exponent: f32,
    /// `XIntercept`.
    pub x_intercept: f32,
    /// `YIntercept`.
    pub y_intercept: f32,
    /// `InputMin`, `InputMax`.
    pub input_limits: [f32; 2],
    /// `OutputMin`, `OutputMax`.
    pub output_limits: [f32; 2],
    /// `OutputScalar`.
    pub scale: f32,
}

impl Curve {
    /// The output for `value` (module notes).
    pub fn output(&self, value: f32) -> f32 {
        let [low, high] = self.input_limits;
        let span = high - low;
        // `deaf` reads the audio distance over 0..0.
        let x = if span > 0.0 {
            ((value - low) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let [least, greatest] = self.output_limits;
        let step = |on: bool| if on { greatest } else { least };
        let y = match self.form {
            CurveForm::Power => {
                let base = x - self.x_intercept;
                let power = base.powf(self.exponent);
                // Our choice: a fractional power left of the intercept (`deaf`, `invasion_*`)
                // has no real value; the curve is taken the same to both sides.
                let power = if power.is_nan() {
                    base.abs().powf(self.exponent)
                } else {
                    power
                };
                (self.slope * power + self.y_intercept).clamp(least, greatest)
            }
            CurveForm::Threshold => step(x >= self.x_intercept),
            CurveForm::ThresholdInverse => step(x < self.x_intercept),
        };
        y * self.scale
    }
}

/// `TargetSelectionMethod` (Observed: the client's enum; no file uses `Lowest_Score`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetSelectionMethod {
    /// The best score first.
    HighestScore,
    /// The worst score first.
    LowestScore,
    /// Any order.
    Random,
}

impl TargetSelectionMethod {
    /// The method of the enum value `value`.
    pub const fn of(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::HighestScore),
            1 => Some(Self::LowestScore),
            2 => Some(Self::Random),
            _ => None,
        }
    }
}

/// How many targets a selection takes. The range behavior is `Normal` in every profile and unset
/// in every node (Observed), so `Random Range` is not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionLimits {
    /// `m_minTargets`: with fewer it picks nobody.
    pub min: usize,
    /// `m_maxTargets`; [`NO_LIMIT`] (Inferred: `non_tank_target_lessthan_10m` has 0 and must
    /// pick someone).
    pub max: usize,
    /// `m_topTargetsToExclude`: how many of the best scores are left out.
    pub top_exclude: usize,
}

/// The limits a node sets over its profile's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LimitsOverride {
    /// Over [`SelectionLimits::min`].
    pub min: Option<usize>,
    /// Over [`SelectionLimits::max`].
    pub max: Option<usize>,
    /// Over [`SelectionLimits::top_exclude`].
    pub top_exclude: Option<usize>,
}

/// A targeting profile (`CurveConfigurationListAsset`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetingProfile {
    /// Its asset GUID, by which the nodes and the archetypes name it.
    pub asset: [u8; 16],
    /// Its lower-case pak path.
    pub path: NameId,
    /// `Configurations`.
    pub curves: Vec<Curve>,
    /// `TargetSelectionMethod`.
    pub method: TargetSelectionMethod,
    /// `TargetSelectionLimits`.
    pub limits: SelectionLimits,
    /// `TargetTagFilters`: only a candidate with one of these tags; empty: any.
    pub tag_filters: Vec<NameId>,
}

/// What the curves read of an ally alone: every profile with an `InCombat` or a `LowHealth` curve
/// also has a `TargetAllegiance` curve that gives a foe 0 (Observed).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ally {
    /// It fights.
    pub in_combat: bool,
    /// Its health, 0 to 1.
    pub health_share: f32,
}

/// What a profile's curves read of one candidate the mob sees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    /// Metres to it.
    pub distance_m: f32,
    /// Metres it stands above the mob.
    pub height_m: f32,
    /// Its threat on the mob.
    pub threat: f32,
    /// What it is as the mob's ally; `None` for a foe.
    pub ally: Option<Ally>,
}

impl Candidate {
    /// The value of `input`; `None` when the candidate has none, so the curve does not count.
    /// A candidate the mob sees is not one it only hears or has lost. Nothing gives the stimulus
    /// of `ModificationPotential`, nor healing, and the verification distance is **Unknown**.
    pub fn input(&self, input: TargetInput) -> Option<f32> {
        let yes = |on: bool| Some(if on { YES } else { NO });
        match input {
            TargetInput::VisualProximity => Some(self.distance_m),
            // Seen now: no time has passed.
            TargetInput::Confidence => Some(0.0),
            TargetInput::Threat => Some(self.threat),
            TargetInput::TargetAllegiance => yes(self.ally.is_some()),
            TargetInput::InCombat => yes(self.ally?.in_combat),
            TargetInput::HeightDifference => Some(self.height_m),
            TargetInput::LowHealth => yes(self.ally?.health_share < LOW_HEALTH_SHARE),
            TargetInput::AudioProximity
            | TargetInput::ModificationPotential
            | TargetInput::LastKnownPositionProximity
            | TargetInput::LastKnownPositionConfidence
            | TargetInput::Healing
            | TargetInput::VerificationDistance => None,
        }
    }
}

impl TargetingProfile {
    /// The output of each curve that counts for `candidate`.
    pub fn outputs(&self, candidate: &Candidate) -> impl Iterator<Item = f32> {
        self.curves
            .iter()
            .filter_map(|curve| Some(curve.output(candidate.input(curve.input)?)))
    }

    /// The score of `candidate` (module notes).
    pub fn score(&self, candidate: &Candidate) -> f32 {
        self.outputs(candidate).product()
    }

    /// Whether it weighs whose side a candidate is on. Inferred: allies are candidates of a
    /// profile that does not (`default_random`, `furthest_target`) only when a tag names them.
    pub fn weighs_allegiance(&self) -> bool {
        self.curves
            .iter()
            .any(|curve| curve.input == TargetInput::TargetAllegiance)
    }

    /// Whom it picks of `candidates`, as indexes in the order of the pick, under `limits`. Our
    /// choice: equal scores keep the order of `candidates` (**Unknown** in retail).
    pub fn pick(
        &self,
        candidates: &[Candidate],
        limits: LimitsOverride,
        rng: &mut Rng48,
    ) -> Vec<usize> {
        let mut scored: Vec<(usize, f32)> = candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| (index, self.score(candidate)))
            .filter(|(_, score)| *score > NO_SCORE)
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top_exclude = limits.top_exclude.unwrap_or(self.limits.top_exclude);
        let mut picked: Vec<usize> = scored
            .into_iter()
            .skip(top_exclude)
            .map(|(index, _)| index)
            .collect();
        match self.method {
            TargetSelectionMethod::HighestScore => {}
            TargetSelectionMethod::LowestScore => picked.reverse(),
            TargetSelectionMethod::Random => shuffle(&mut picked, rng),
        }
        if picked.len() < limits.min.unwrap_or(self.limits.min) {
            return Vec::new();
        }
        let max = limits.max.unwrap_or(self.limits.max);
        if max != NO_LIMIT {
            picked.truncate(max);
        }
        picked
    }
}

/// Puts `items` in a random order.
fn shuffle(items: &mut [usize], rng: &mut Rng48) {
    for last in (1..items.len()).rev() {
        // A handful of targets.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            clippy::cast_sign_loss,
            reason = "a handful of targets"
        )]
        let other = rng.whole(0, last as i64) as usize;
        items.swap(last, other);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIDENCE_MS: f32 = 5000.0;
    const HEALTHY: Ally = Ally {
        in_combat: true,
        health_share: 1.0,
    };
    const SEED: u64 = 7;
    const DRAWS: usize = 200;

    fn curve(
        input: TargetInput,
        form: CurveForm,
        [slope, exponent, x_intercept, y_intercept]: [f32; 4],
        input_limits: [f32; 2],
    ) -> Curve {
        Curve {
            input,
            form,
            slope,
            exponent,
            x_intercept,
            y_intercept,
            input_limits,
            output_limits: [0.0, 1.0],
            scale: 1.0,
        }
    }

    /// `Confidence` of the `spellcurves` files: 1 for everyone.
    fn sure() -> Curve {
        curve(
            TargetInput::Confidence,
            CurveForm::Power,
            [0.0, 1.0, 0.0, 1.0],
            [0.0, CONFIDENCE_MS],
        )
    }

    fn sight(line: [f32; 4], limits: [f32; 2]) -> Curve {
        curve(TargetInput::VisualProximity, CurveForm::Power, line, limits)
    }

    fn profile(method: TargetSelectionMethod, curves: Vec<Curve>) -> TargetingProfile {
        TargetingProfile {
            asset: [0; 16],
            path: 0,
            curves,
            method,
            limits: SelectionLimits {
                min: 1,
                max: 1,
                top_exclude: 0,
            },
            tag_filters: Vec::new(),
        }
    }

    fn at(distance_m: f32) -> Candidate {
        Candidate {
            distance_m,
            height_m: 0.0,
            threat: 0.0,
            ally: None,
        }
    }

    fn pick(profile: &TargetingProfile, candidates: &[Candidate]) -> Vec<usize> {
        profile.pick(candidates, LimitsOverride::default(), &mut Rng48::new(SEED))
    }

    /// Who comes out over many draws.
    fn drawn(
        profile: &TargetingProfile,
        candidates: &[Candidate],
        limits: LimitsOverride,
    ) -> Vec<usize> {
        let mut rng = Rng48::new(SEED);
        let mut seen: Vec<usize> = (0..DRAWS)
            .flat_map(|_| profile.pick(candidates, limits, &mut rng))
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    }

    /// `spellcurves/furthest_target.curveconfiglist`, build 25810808.
    #[test]
    fn furthest_target_picks_the_farthest() {
        let threat = Curve {
            y_intercept: 0.2,
            ..curve(
                TargetInput::Threat,
                CurveForm::Power,
                [0.0, 1.0, 0.0, 0.2],
                [0.0, 1.0],
            )
        };
        let furthest = profile(
            TargetSelectionMethod::HighestScore,
            vec![sight([1.0, 1.0, 0.0, 0.0], [1.0, 50_000.0]), sure(), threat],
        );
        let near_foe = Candidate {
            threat: 900.0,
            ..at(4.0)
        };
        assert_eq!(pick(&furthest, &[near_foe, at(22.0), at(9.0)]), [1]);
    }

    /// `spellcurves/nearest_target.curveconfiglist`, build 25810808: it wants an ally.
    #[test]
    fn nearest_target_picks_the_nearest_ally() {
        let nearest = profile(
            TargetSelectionMethod::HighestScore,
            vec![
                sight([-1.0, 1.0, 0.0, 1.0], [1.0, 100.0]),
                sure(),
                curve(
                    TargetInput::TargetAllegiance,
                    CurveForm::Threshold,
                    [0.0, 1.0, 1.0, 0.0],
                    [0.0, 1.0],
                ),
            ],
        );
        let ally = |distance_m| Candidate {
            ally: Some(HEALTHY),
            ..at(distance_m)
        };
        assert_eq!(pick(&nearest, &[at(2.0), ally(30.0), ally(8.0)]), [2]);
    }

    /// `spellcurves/target_greaterthan_10m_random.curveconfiglist`, build 25810808.
    #[test]
    fn a_target_nearer_than_10_m_is_left_out() {
        let far = profile(
            TargetSelectionMethod::Random,
            vec![sight([1.0, 1.0, 0.0, 0.0], [10.0, 50.0]), sure()],
        );
        let crowd = [at(3.0), at(12.0), at(9.9), at(35.0), at(80.0)];
        assert_eq!(drawn(&far, &crowd, LimitsOverride::default()), [1, 3, 4]);
        assert!(pick(&far, &crowd[..1]).is_empty());
    }

    /// `spellcurves/non_tank_target_lessthan_10m.curveconfiglist`, build 25810808: no greatest
    /// count, the best score (the nearest) left out.
    #[test]
    fn non_tank_leaves_out_the_nearest_and_the_far() {
        let others = TargetingProfile {
            limits: SelectionLimits {
                min: 1,
                max: NO_LIMIT,
                top_exclude: 1,
            },
            ..profile(
                TargetSelectionMethod::Random,
                vec![sight([-1.0, 1.0, 1.0, 0.0], [1.0, 10.0]), sure()],
            )
        };
        let mut picked = pick(&others, &[at(5.0), at(2.0), at(7.0), at(14.0)]);
        picked.sort_unstable();
        assert_eq!(picked, [0, 2]);
    }

    /// `spellcurves/random_detected_enemy.curveconfiglist`, build 25810808: no curve. A node may
    /// set its own limits (`spellcurves/default_random` with 1 to 5 targets, `icegolem` phase 3).
    #[test]
    fn a_profile_without_curves_picks_any_foe_and_a_node_sets_the_count() {
        let any = profile(TargetSelectionMethod::Random, Vec::new());
        let crowd = [at(2.0), at(30.0), at(9.0)];
        assert_eq!(drawn(&any, &crowd, LimitsOverride::default()), [0, 1, 2]);
        let limits = |min, max| LimitsOverride {
            min: Some(min),
            max: Some(max),
            top_exclude: None,
        };
        let count = |limits| any.pick(&crowd, limits, &mut Rng48::new(SEED)).len();
        assert_eq!(count(limits(1, 2)), 2);
        assert_eq!(count(limits(1, 5)), 3);
        assert_eq!(count(limits(4, 5)), 0, "fewer than the least count");
    }

    /// `HeightDifference` of `deaf.curveconfiglist`, build 25810808: the fractional power 3.6
    /// about 0.5.
    #[test]
    fn a_fractional_power_falls_to_both_sides() {
        let level = profile(
            TargetSelectionMethod::HighestScore,
            vec![curve(
                TargetInput::HeightDifference,
                CurveForm::Power,
                [-27.0, 3.6, 0.5, 1.0],
                [-5.0, 5.0],
            )],
        );
        let high = |height_m| Candidate {
            height_m,
            ..at(2.0)
        };
        assert_eq!(pick(&level, &[high(-3.0), high(0.0), high(3.0)]), [1]);
        let (below, above) = (level.score(&high(-1.0)), level.score(&high(1.0)));
        assert!(below.is_finite() && (below - above).abs() < 1e-4);
    }

    /// `healally.curveconfiglist`, build 25810808: a hurt ally in a fight, no other.
    #[test]
    fn a_healer_picks_a_hurt_ally_that_fights() {
        let yes = |input| {
            curve(
                input,
                CurveForm::Threshold,
                [0.0, 1.0, 1.0, 0.0],
                [0.0, 1.0],
            )
        };
        let heal = profile(
            TargetSelectionMethod::HighestScore,
            vec![
                sight([-0.5, 1.0, 0.0, 1.0], [0.0, 15.0]),
                yes(TargetInput::TargetAllegiance),
                yes(TargetInput::LowHealth),
                yes(TargetInput::InCombat),
            ],
        );
        let ally = |in_combat, health_share| Candidate {
            ally: Some(Ally {
                in_combat,
                health_share,
            }),
            ..at(6.0)
        };
        let crowd = [at(1.0), ally(true, 0.9), ally(false, 0.2), ally(true, 0.2)];
        assert_eq!(pick(&heal, &crowd), [3]);
    }
}
