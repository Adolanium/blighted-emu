// SPDX-License-Identifier: AGPL-3.0-or-later
//! The floor of the Lost Legacy trial (`QuestGawain`, a frame of the open world level): our body
//! stands where the retail player stood.

use super::sim_line::drive_at;
use crate::quest_walk::offline_world;
use crate::quest_walk::tests::retail_config_and_world;

/// Where the retail player stood still in the trial, from its arrival to the crown and at the
/// door outside (second retail recording of the trial, 22.6 to 124.2 s).
const RETAIL_STANDS: [[f32; 3]; 15] = [
    [6822.376, 2897.888, 77.198],
    [6826.223, 2903.025, 77.198],
    [6830.39, 2905.583, 77.250],
    [6844.134, 2920.481, 77.282],
    [6851.741, 2928.249, 77.232],
    [6859.915, 2923.133, 77.618],
    [6861.311, 2932.076, 78.240],
    [6858.881, 2934.059, 78.404],
    [6859.485, 2931.245, 78.176],
    [6854.418, 2929.134, 77.216],
    [6845.214, 2936.634, 77.604],
    [6846.453, 2937.993, 77.601],
    [6869.144, 2944.098, 76.158],
    [6863.725, 2939.71, 76.158],
    [6860.672, 2925.136, 77.128],
];
/// The map row's arrival: retail showed the body 0.56 m over the floor it then fell to.
const ARRIVAL: [f32; 3] = [6831.0, 2907.0, 78.0];
/// The floor by that arrival.
const ARRIVAL_FLOOR_Z: f32 = 77.25;
/// How far our floor may be from retail's, m: a third of a step.
const FLOOR_GAP_M: f32 = 0.1;

#[test]
fn the_body_stands_in_the_lost_legacy_trial_where_retail_s_did() {
    let (config, level, _) = retail_config_and_world("trial-floor");
    let stands_at = |place: [f32; 3]| {
        let world = offline_world(&config, &level, false).expect("world");
        drive_at(world, place).at()
    };
    let gaps: Vec<_> = RETAIL_STANDS
        .into_iter()
        .map(|place| (place, stands_at(place)))
        .filter(|([x, y, z], at)| {
            (x - at.x).hypot(y - at.y) > FLOOR_GAP_M || (z - at.z).abs() > FLOOR_GAP_M
        })
        .collect();
    assert!(gaps.is_empty(), "(retail, ours): {gaps:?}");
    let landed = stands_at(ARRIVAL);
    assert!(
        (landed.z - ARRIVAL_FLOOR_Z).abs() <= FLOOR_GAP_M,
        "the arrival lands on the floor: {landed:?}"
    );
}
