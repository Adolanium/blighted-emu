// SPDX-License-Identifier: AGPL-3.0-or-later
//! the leap of a mob's `NavLinkTraversal` clip, from its take-off to the place its tree picked
//! (`Nav_Link_End_Pos`).
//!
//! Observed: the client names the clip's params and has no math for the path, so the path is the
//! server's. each curve is the median of the retail leaps of one animation, by the time from the
//! start of its fragment (1,470 retail ledgers: 19 lion, 60 gorilla, 32 corvid and 32 werewolf
//! leaps). half of the retail samples in flight are within 0.5 m of their curve.

use nw_sim_core::{Position, yaw_toward};

/// time between two samples of a curve
const STEP_MS: u64 = 50;

const GORILLA_ADB: &str = "animations/mannequin/adb/npc_gorilla_anims.adb";
const LION_ADB: &str = "animations/mannequin/adb/npc_lion_anims.adb";
const CORVID_ADB: &str = "animations/mannequin/adb/npc_hercyne_anims.adb";
const WEREWOLF_ADB: &str = "animations/mannequin/adb/npc_werewolf_anims.adb";
const POUNCE: &str = "Pounce";
const POUNCE_UP: &str = "Pounce_Up";
const BLEND: &str = "NavLink_Lerp_Blend";
const PROGRAMMATIC: &str = "NavLink_Lerp_Programmatic";

/// the leap of one animation: its shares of the way at each [`STEP_MS`] from take-off
#[derive(Debug, PartialEq)]
pub struct LeapCurve {
    /// the creature's animation database
    adb: &'static str,
    fragment: &'static str,
    /// the clip's `LerpType`
    lerp: &'static str,
    /// take-off, from the start of the fragment
    from_ms: u64,
    /// of the ground way
    along: &'static [f32],
    /// of the height between the two places
    rise: &'static [f32],
    /// height above that line per metre of ground way; empty: none
    lift: &'static [f32],
}

/// a programmatic leap goes up with its ground way, under its lift
const WEREWOLF_ALONG: [f32; 22] = [
    0.0, 0.081, 0.117, 0.18, 0.217, 0.279, 0.316, 0.377, 0.414, 0.478, 0.514, 0.575, 0.61, 0.671,
    0.712, 0.771, 0.811, 0.874, 0.911, 0.975, 0.988, 1.0,
];
const WEREWOLF_UP_ALONG: [f32; 22] = [
    0.0, 0.05, 0.088, 0.152, 0.19, 0.25, 0.286, 0.35, 0.392, 0.457, 0.495, 0.546, 0.589, 0.65,
    0.694, 0.743, 0.782, 0.85, 0.886, 0.948, 0.961, 1.0,
];

static CURVES: [LeapCurve; 5] = [
    LeapCurve {
        adb: GORILLA_ADB,
        fragment: POUNCE,
        lerp: BLEND,
        from_ms: 900,
        along: &[
            0.0, 0.048, 0.109, 0.153, 0.259, 0.374, 0.557, 0.667, 0.823, 0.914, 0.976, 0.996, 1.0,
        ],
        rise: &[
            0.0, 0.0, 0.015, 0.044, 0.143, 0.254, 0.445, 0.565, 0.775, 0.866, 0.963, 0.987, 1.0,
        ],
        lift: &[],
    },
    // retail lions pass their place and come back to it
    LeapCurve {
        adb: LION_ADB,
        fragment: POUNCE,
        lerp: BLEND,
        from_ms: 950,
        along: &[
            0.0, 0.13, 0.29, 0.521, 0.733, 0.968, 1.037, 1.053, 1.03, 1.0,
        ],
        rise: &[
            0.0, 0.071, 0.167, 0.399, 0.587, 0.859, 0.953, 0.998, 1.0, 1.0,
        ],
        lift: &[],
    },
    LeapCurve {
        adb: CORVID_ADB,
        fragment: POUNCE,
        lerp: BLEND,
        from_ms: 800,
        along: &[
            0.0, 0.015, 0.063, 0.129, 0.256, 0.358, 0.539, 0.642, 0.801, 0.877, 0.959, 0.988,
            1.001, 1.008, 1.0,
        ],
        rise: &[
            0.0, 0.025, 0.064, 0.122, 0.206, 0.313, 0.437, 0.561, 0.692, 0.807, 0.885, 0.945,
            0.978, 0.993, 1.0,
        ],
        lift: &[],
    },
    LeapCurve {
        adb: WEREWOLF_ADB,
        fragment: POUNCE,
        lerp: PROGRAMMATIC,
        from_ms: 450,
        along: &WEREWOLF_ALONG,
        rise: &WEREWOLF_ALONG,
        lift: &[
            0.0, 0.066, 0.099, 0.157, 0.185, 0.225, 0.247, 0.267, 0.284, 0.298, 0.298, 0.3, 0.297,
            0.285, 0.274, 0.249, 0.227, 0.189, 0.161, 0.106, 0.056, 0.0,
        ],
    },
    LeapCurve {
        adb: WEREWOLF_ADB,
        fragment: POUNCE_UP,
        lerp: PROGRAMMATIC,
        from_ms: 450,
        along: &WEREWOLF_UP_ALONG,
        rise: &WEREWOLF_UP_ALONG,
        lift: &[
            0.0, 0.03, 0.062, 0.117, 0.144, 0.184, 0.202, 0.229, 0.242, 0.255, 0.259, 0.262, 0.259,
            0.246, 0.231, 0.211, 0.189, 0.147, 0.121, 0.069, 0.048, 0.0,
        ],
    },
];

impl LeapCurve {
    /// the curve of `fragment` of the database `adb` with the clip's `lerp`; None: retail showed
    /// no leap of it
    pub fn of(adb: &str, fragment: &str, lerp: &str) -> Option<&'static Self> {
        CURVES
            .iter()
            .find(|curve| curve.adb == adb && curve.fragment == fragment && curve.lerp == lerp)
    }

    fn flight_ms(&self) -> u64 {
        STEP_MS * self.along.len().saturating_sub(1) as u64
    }
}

/// one leap of a mob
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeapRun {
    curve: &'static LeapCurve,
    from: Position,
    to: Position,
    /// its fragment's start
    started_ms: u64,
}

impl LeapRun {
    /// the leap along `curve` of a fragment that starts at `started_ms`
    pub fn new(curve: &'static LeapCurve, from: Position, to: Position, started_ms: u64) -> Self {
        Self {
            curve,
            from,
            to,
            started_ms,
        }
    }

    /// when it leaves the ground
    pub fn takeoff_ms(&self) -> u64 {
        self.started_ms + self.curve.from_ms
    }

    /// it is down on its place
    pub fn landed(&self, now_ms: u64) -> bool {
        now_ms >= self.takeoff_ms() + self.curve.flight_ms()
    }

    /// the facing of the flight
    pub fn yaw(&self) -> f32 {
        yaw_toward(self.from, self.to)
    }

    /// its place at `now_ms`; None before take-off
    pub fn place(&self, now_ms: u64) -> Option<Position> {
        let since_ms = now_ms.checked_sub(self.takeoff_ms())?;
        // a few samples of a few seconds
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "a few samples of a few seconds"
        )]
        let (sample, part) = (
            (since_ms / STEP_MS) as usize,
            (since_ms % STEP_MS) as f32 / STEP_MS as f32,
        );
        let at = |curve: &[f32]| {
            let Some(last) = curve.len().checked_sub(1) else {
                return 0.0;
            };
            let (before, after) = (curve[sample.min(last)], curve[(sample + 1).min(last)]);
            before + (after - before) * part
        };
        let (along, rise) = (at(self.curve.along), at(self.curve.rise));
        let lift = at(self.curve.lift) * self.from.horizontal_distance(self.to);
        Some(Position {
            x: self.from.x + (self.to.x - self.from.x) * along,
            y: self.from.y + (self.to.y - self.from.y) * along,
            z: self.from.z + (self.to.z - self.from.z) * rise + lift,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_ai::data::AiData;

    const FROM: Position = Position {
        x: 100.0,
        y: 200.0,
        z: 30.0,
    };
    const TO: Position = Position {
        x: 108.0,
        y: 206.0,
        z: 35.0,
    };

    fn near(a: Position, b: Position) -> bool {
        a.horizontal_distance(b) < 1e-3 && (a.z - b.z).abs() < 1e-3
    }

    #[test]
    fn each_leap_takes_off_from_its_place_and_lands_on_the_picked_one() {
        const START_MS: u64 = 10_000;
        for curve in &CURVES {
            assert_eq!(curve.along.len(), curve.rise.len(), "{curve:?}");
            assert!(
                curve.lift.is_empty() || curve.lift.len() == curve.along.len(),
                "{curve:?}"
            );
            let run = LeapRun::new(curve, FROM, TO, START_MS);
            assert_eq!(run.place(run.takeoff_ms() - 1), None);
            let off = run.place(run.takeoff_ms()).expect("in the air");
            assert!(near(off, FROM), "{off:?}");
            let landing_ms = run.takeoff_ms() + curve.flight_ms();
            assert!(!run.landed(landing_ms - 1) && run.landed(landing_ms));
            let down = run.place(landing_ms).expect("down");
            assert!(near(down, TO), "{curve:?} {down:?}");
        }
    }

    #[test]
    fn a_werewolf_leap_goes_over_the_line_between_its_places() {
        let curve = LeapCurve::of(WEREWOLF_ADB, POUNCE, PROGRAMMATIC).expect("its curve");
        let run = LeapRun::new(curve, FROM, FROM_EAST, 0);
        let middle = run
            .place(run.takeoff_ms() + curve.flight_ms() / 2)
            .expect("in the air");
        let lifted = middle.z - FROM.z;
        assert!(
            (2.5..=3.5).contains(&lifted),
            "retail 3.1 m over 10 m: {lifted}"
        );
    }

    const FROM_EAST: Position = Position {
        x: FROM.x + 10.0,
        ..FROM
    };

    #[test]
    fn a_leap_without_a_retail_path_has_no_curve() {
        assert!(LeapCurve::of(GORILLA_ADB, POUNCE, BLEND).is_some());
        assert_eq!(LeapCurve::of(GORILLA_ADB, "Attack_Rush", BLEND), None);
        assert_eq!(LeapCurve::of(WEREWOLF_ADB, POUNCE, BLEND), None);
    }

    #[test]
    fn the_game_data_has_the_clip_of_every_curve() {
        let ai = AiData::load(&nw_content::layout::repo_layout())
            .expect("run `content-tool ai-data` first");
        for curve in &CURVES {
            let has_clip = |action: u32| {
                let cage = &ai.cage_actions[action as usize];
                ai.name(cage.fragment) == curve.fragment
                    && cage
                        .variants
                        .iter()
                        .flat_map(|variant| &variant.windows)
                        .any(|window| {
                            ai.name(window.kind) == "NavLinkTraversal"
                                && window.params.iter().any(|(key, value)| {
                                    ai.name(*key) == "LerpType" && ai.name(*value) == curve.lerp
                                })
                        })
            };
            let found = ai.archetypes.iter().any(|arch| {
                arch.animation_database.map(|adb| ai.name(adb)) == Some(curve.adb)
                    && arch.grid.is_some_and(|grid| {
                        ai.grids[grid as usize]
                            .tasks
                            .iter()
                            .any(|(_, action)| has_clip(*action))
                    })
            });
            assert!(found, "{curve:?}");
        }
    }
}
