// SPDX-License-Identifier: AGPL-3.0-or-later
//! The horse of a rider goes where the client's own horse went (client trace of 2026-12-23).

use nw_sim_core::character::ScriptedStep;
use nw_sim_core::{Character, CharacterInput, Intent, MountPaces};

use super::*;
use crate::quest_walk::tests::retail_config_and_world;

/// Records 2940 to 2945.
const ROCK: [[f32; 3]; 6] = [
    [7570.641, 3775.766, 107.919],
    [7570.738, 3775.551, 108.013],
    [7570.903, 3775.357, 108.092],
    [7571.033, 3775.135, 108.188],
    [7571.174, 3774.951, 108.278],
    [7571.246, 3774.787, 108.421],
];

/// Records 5857 to 5875.
const EDGE: [[f32; 3]; 19] = [
    [7881.522, 3690.943, 175.332],
    [7881.626, 3690.822, 175.397],
    [7881.703, 3690.737, 175.456],
    [7881.777, 3690.664, 175.518],
    [7881.77, 3690.65, 175.527],
    [7881.786, 3690.612, 175.564],
    [7881.798, 3690.588, 175.595],
    [7881.805, 3690.572, 175.624],
    [7881.807, 3690.559, 175.653],
    [7881.809, 3690.55, 175.681],
    [7881.809, 3690.55, 175.721],
    [7881.808, 3690.55, 175.746],
    [7881.809, 3690.55, 175.766],
    [7881.81, 3690.551, 175.783],
    [7881.813, 3690.552, 175.800],
    [7881.815, 3690.554, 175.814],
    [7881.817, 3690.557, 175.829],
    [7881.864, 3690.556, 175.888],
    [7881.958, 3690.536, 175.957],
];

/// Records 6040 to 6050.
const CORNER: [[f32; 3]; 11] = [
    [7880.121, 3686.905, 176.069],
    [7880.113, 3686.913, 176.082],
    [7880.106, 3686.921, 176.095],
    [7880.101, 3686.928, 176.107],
    [7880.095, 3686.934, 176.118],
    [7880.091, 3686.938, 176.131],
    [7880.088, 3686.94, 176.143],
    [7880.084, 3686.943, 176.154],
    [7880.082, 3686.946, 176.166],
    [7880.079, 3686.949, 176.177],
    [7880.076, 3686.951, 176.187],
];

/// Records 5843 to 5856.
const LET_GO: [[f32; 3]; 14] = [
    [7881.102, 3690.946, 175.301],
    [7881.199, 3690.976, 175.347],
    [7881.259, 3690.757, 175.433],
    [7881.306, 3690.586, 175.520],
    [7881.31, 3690.573, 175.533],
    [7881.313, 3690.561, 175.547],
    [7881.316, 3690.55, 175.561],
    [7881.421, 3690.435, 175.618],
    [7881.521, 3690.326, 175.683],
    [7881.587, 3690.334, 175.752],
    [7881.672, 3690.36, 175.785],
    [7881.701, 3690.376, 175.803],
    [7881.706, 3690.384, 175.817],
    [7881.73, 3690.398, 175.832],
];

/// Records 25427 to 25432 of the patched client trace of 2026-12-29: the client's horse on the
/// stair ramp of a town, 38.7 degrees steep.
const RAMP: [[f32; 3]; 6] = [
    [6487.563, 8425.966, 165.226],
    [6487.339, 8425.922, 165.410],
    [6487.119, 8425.861, 165.593],
    [6486.910, 8425.789, 165.782],
    [6486.689, 8425.699, 165.951],
    [6486.480, 8425.599, 166.131],
];
/// The horse's own steps of records 25428 to 25432 on the ground plane, m: its script's speed in
/// the server log of the same play over the record's 1/30 s.
const RAMP_STEPS: [[f32; 2]; 5] = [
    [-0.2872, -0.0571],
    [-0.2826, -0.0774],
    [-0.2769, -0.0953],
    [-0.2711, -0.1112],
    [-0.2647, -0.1253],
];

/// The rise of the client's horse in the first two records that its jump lifts it, m: the means of
/// records 4719, 4720, 4774 and 4775 (client trace of 2026-12-23).
const LIFT_M: [f32; 2] = [0.216, 0.2175];
/// The height of its highest jump, m (from record 4770).
const JUMP_M: f32 = 1.6;

/// The horse jumps by its own clip and not as high as a player: ours went 1.0 m high.
#[test]
fn a_horse_jumps_as_high_as_the_client_s() {
    const NEAR_M: f32 = 0.012;
    const JUMP_RECORDS: usize = 40;
    let mut drive = Drive::new(&[], false);
    drive.mounts_horse();
    drive.hold(&[ClientKey::Forward], REST);
    let mut heights = vec![0.0];
    for record in 0..JUMP_RECORDS {
        let keys: &[ClientKey] = if record < TAP {
            &[ClientKey::Forward, ClientKey::Jump]
        } else {
            &[ClientKey::Forward]
        };
        drive.hold(keys, 1);
        heights.push(drive.at().z - FLOOR_M);
    }
    let rises: Vec<f32> = heights.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let lifted = rises
        .iter()
        .position(|rise| *rise > NEAR_M)
        .expect("a jump");
    for (ours, client) in rises[lifted..].iter().zip(LIFT_M) {
        assert!(
            (ours - client).abs() < NEAR_M,
            "{ours} m, the client {client}"
        );
    }
    let top = heights.iter().copied().fold(0.0, f32::max);
    assert!(top > JUMP_M, "{top} m high");
    assert_eq!(heights.last(), Some(&0.0), "on the floor again");
}

/// The places of a horse that starts at `start` and takes the steps `moves` (m on the ground
/// plane), one a record.
fn ridden(start: [f32; 3], moves: impl IntoIterator<Item = [f32; 2]>) -> Vec<Position> {
    let (_, level, _) = retail_config_and_world("horse-edges");
    let mounts = &installed().content.mounts;
    let kind = mounts
        .mount(lowercase_crc32(HORSE))
        .and_then(|horse| mounts.mount_type(horse))
        .expect("the horse's type");
    let paces = MountPaces::of(mounts.movement(kind, 0).expect("its movement"));
    let mut horse = Character::new(place(start));
    horse.mount(paces);
    moves
        .into_iter()
        .map(|move_m| {
            let step = ScriptedStep {
                move_m,
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            let input = CharacterInput {
                intent: Intent::default(),
                yaw: 0.0,
                dt_s: FRAME_S,
            };
            horse.step_scripted(input, step, &level.ground, f32::NEG_INFINITY);
            horse.position()
        })
        .collect()
}

/// The place of a client trace's `[x, y, z]`.
fn place([x, y, z]: [f32; 3]) -> Position {
    Position { x, y, z }
}

/// How far the client's horse and ours, moved over the ground as the client's went, are apart in
/// height at each record of `trace`.
fn height_gaps(trace: &[[f32; 3]]) -> Vec<f32> {
    let moves = trace
        .windows(2)
        .map(|pair| [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]]);
    ridden(trace[0], moves)
        .iter()
        .zip(&trace[1..])
        .map(|(ours, client)| ours.z - client[2])
        .collect()
}

/// The horse goes into a curb, a crate's corner and a fence and rises on them as the client's did.
/// Ours stood before them, up to 1.1 m off.
#[test]
fn a_horse_rises_on_an_edge_as_the_client_s() {
    for (name, trace, near_m) in [
        // the client also gets 0.1 m sideways into this rock, ours goes round it
        ("rock", &ROCK[..], 0.22),
        ("edge", &EDGE, 0.07),
        ("corner", &CORNER, 0.03),
        ("let go", &LET_GO, 0.09),
    ] {
        let gaps = height_gaps(trace);
        assert!(
            gaps.iter().all(|gap| gap.abs() < near_m),
            "{name}: {gaps:.3?}"
        );
    }
}

/// The horse goes up a stair ramp as the client's did (owner's play of 2026-12-29: a rubber band
/// at the top of a town's stairs). Ours took an edge between two triangles of the ramp for a low
/// solid, rose 0.09 m a record where the client rose 0.18 m, sank 0.3 m into the ramp and stood
/// there for 28 records, the client's horse 0.3 to 1 m ahead.
#[test]
fn a_horse_rides_up_a_stair_ramp_as_the_client_s() {
    // the fixed body went within 0.016 m of the client's in a probe; the old one 0.18 m and more
    const NEAR_M: f32 = 0.03;
    let places = ridden(RAMP[0], RAMP_STEPS);
    for (record, (ours, client)) in places.iter().zip(&RAMP[1..]).enumerate() {
        let gap_m = ours.distance(place(*client));
        assert!(gap_m < NEAR_M, "record {record}: {gap_m} m off, {ours:?}");
    }
}

/// The horse speeds up and slows down in the records that the client's own does, counted from the
/// key (client trace of 2026-12-23): faster from the second record after the press (records 938,
/// 959, 1552, 2508 and 5452), still at full speed long after a tap of three records (938), and
/// slower from the first record after the key of a long dash is up (1009, 1789, 2227 and 2522).
/// Ours began one record early and ended a tap at once: 0.11 m apart.
#[test]
fn a_horse_dashes_in_the_records_of_the_client_s() {
    const TAP_RECORDS: usize = 3;
    const FASTER_AT: usize = 2;
    const STILL_FAST_AT: usize = 8;
    const LONG_RECORDS: usize = 30;
    const NEAR_MPS: f32 = 0.05;
    let mut drive = Drive::new(&[], false);
    drive.mounts_horse();
    drive.hold(&[ClientKey::Forward], 2 * REST);
    let mut speeds = |keys: &[ClientKey], records: usize| -> Vec<f32> {
        (0..records)
            .map(|_| {
                let from = drive.at();
                drive.hold(keys, 1);
                from.horizontal_distance(drive.at()) / FRAME_S
            })
            .collect()
    };
    let (rides, dashes) = ([ClientKey::Forward], [ClientKey::Forward, ClientKey::Dodge]);
    let run = speeds(&rides, 1)[0];
    let mut tap = speeds(&dashes, TAP_RECORDS);
    tap.extend(speeds(&rides, REST));
    let faster = tap.iter().position(|speed| *speed > run + NEAR_MPS);
    assert_eq!(faster, Some(FASTER_AT), "{tap:?}");
    let top = tap.iter().copied().fold(0.0, f32::max);
    assert!(tap[STILL_FAST_AT] > top - NEAR_MPS, "{tap:?}");
    assert!(tap[tap.len() - 1] < run + NEAR_MPS, "{tap:?}");
    speeds(&dashes, LONG_RECORDS);
    let let_go = speeds(&rides, 2);
    assert!(let_go[0] > top - NEAR_MPS, "{let_go:?}");
    assert!(let_go[1] < top - NEAR_MPS, "{let_go:?}");
}
