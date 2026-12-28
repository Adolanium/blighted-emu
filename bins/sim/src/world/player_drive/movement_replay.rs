// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replay keys through the installed Slayer script and check both movement and clip changes.
//! The built-in scenarios run in the player_drive group. File replays are opt-in.

use nw_messages::{LevelSpec, OPEN_WORLD_LEVEL, TUTORIAL_LEVEL};
use nw_sim_core::character::{
    PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M, SPRINT_SPEED_MPS, swim_floor,
};
use nw_sim_core::test_support::installed_player_ground;
use nw_sim_core::tick::TICKS_PER_SECOND;

use super::*;
use crate::world::tests::{OCEAN_LEVEL_M, admit_at, running, standing};
use crate::world::{OWN_STATE_LEAD_RETAIL, Order, tutorial_flow};

const RECORD_S: f32 = 1.0 / 30.0;

/// Observed: a retail own position has a 1/64 m step (see
/// the_move_into_the_water_drops_the_player_into_the_sea).
const PLACE_STEP_M: f32 = 1.0 / 64.0;

// how much a run's speed may be off, m/s
const SPEED_TOLERANCE_MPS: f32 = 0.05;

/// Observed: FUN_1423f5430 brakes a jump by 5 m/s² (0x147f9fe60) while no move key is held.
const RELEASED_JUMP_BRAKE_MPS2: f32 = 5.0;

/// Observed: retail plays Land_SprintV2 for 4 records in 3,737 of 4,064 landings.
const SPRINT_LANDING_RECORDS: u16 = 4;

/// Observed: a retail swimmer's Swim_Nav stays at 0.033 s in all 3,366 states of one capture,
/// so the script starts it again on every record. Every other clip plays on in one run.
const RESTARTED_EACH_RECORD: &str = "Swim_Nav";

// a shore route that worked goes further than this
const SHORE_ROUTE_M: f32 = 5.0;

// the beach of the tutorial shore, and the look up it out of the sea
const BEACH_XY: [f32; 2] = [735.0549, 350.641_17];
const SHOREWARD: LookDir = LookDir {
    yaw: 1.12,
    pitch: 0.0,
};

fn on_level(level: LevelSpec, at: Position) -> Drive {
    let (ground, sea) = installed_player_ground(level.folder);
    let mut world = installed_world(&[], |settings| {
        settings.level = level;
        settings.ocean_level_m = sea;
        settings.own_state_lead = OWN_STATE_LEAD_RETAIL;
    });
    // Share the mesh, but let each route open its own doors.
    let states = Arc::new(ground.collision().entity_states().fresh());
    let ground = Arc::new(ground.with_entity_states(Arc::clone(&states)));
    world.ground = ground.clone();
    world.set_entity_states(states, Some(ground));
    let mut admit = admit_at(PLAYER, at.x, true);
    admit.position = at.into();
    world
        .admit(&admit, NOW, SERVER_AHEAD_MS + NOW)
        .expect("admit");
    let entity = world.player_by_number(PLAYER).expect("player");
    Drive::of(world, entity)
}

fn body_clip(drive: &Drive) -> (&str, u32) {
    let Some(play) = drive
        .player()
        .slayer
        .layers()
        .iter()
        .find(|play| play.layer == 0)
    else {
        return ("", 0);
    };
    let slayer = drive.world.combat.data.player_slayer();
    let name = play
        .sequence
        .and_then(|sequence| slayer.fragment_name(sequence));
    (name.unwrap_or_default(), play.run)
}

// These files have no gateway timestamps. Simulate one input per server tick
// independently of the client's frame duration in bit_5.
fn arrival_ms(tick: u64) -> u64 {
    NOW + tick * 1000 / TICKS_PER_SECOND
}

fn frame(drive: &mut Drive, keys: ClientControls) {
    drive.now_ms = arrival_ms(u64::from(drive.counter - 1));
    drive.send_with(keys, |record| record.bit_5 = Some(RECORD_S));
}

/// Observed: FUN_142a29f70 applies the clip's root and the script's jump.
/// The newchar capture at record 24186 has a running jump followed by a
/// landing and a run (see a_running_jump_rises_as_in_retail). Repeat the
/// jump with forward released to check both landings for a restart.
#[test]
fn two_running_jumps_land_once_each() {
    let mut drive = Drive::new(&["2hBowCastT5"], false);
    drive
        .player_mut()
        .gear
        .as_mut()
        .expect("gear")
        .draw(0, NOW, 0);
    let mut air = false;
    let mut landings = Vec::new();
    let mut sprint_land_start = None;
    let mut resumed = false;
    let mut saw_stop = false;
    const RUNNING_JUMP: u16 = 45;
    const STOPPING_JUMP: u16 = 125;
    const LAST_RUN: u16 = 130;
    const IN_THE_AIR_UNTIL: u16 = 139;
    const STOPPED_MPS: f32 = 0.01;
    for counter in 1..=180u16 {
        let mut keys = if counter <= LAST_RUN {
            running()
        } else {
            standing()
        };
        if matches!(counter, RUNNING_JUMP | STOPPING_JUMP) {
            keys.keys.push(ClientKey::Jump);
        }
        frame(&mut drive, keys);
        let tracked = &drive.player().tracked;
        let lifted = tracked.is_lifted();
        let [x, y] = tracked.velocity();
        let speed = x.hypot(y);
        if (LAST_RUN + 1..=IN_THE_AIR_UNTIL).contains(&counter) {
            let braked_s = f32::from(counter - LAST_RUN) * RECORD_S;
            let expected = SPRINT_SPEED_MPS - RELEASED_JUMP_BRAKE_MPS2 * braked_s;
            assert!(
                (speed - expected).abs() < SPEED_TOLERANCE_MPS,
                "released at {counter}: {speed}"
            );
        }
        if air && !lifted {
            landings.push(counter);
        }
        let (clip, run) = body_clip(&drive);
        match clip {
            "Land_SprintV2" if counter < STOPPING_JUMP => {
                let (_, first_run) = sprint_land_start.get_or_insert((counter, run));
                assert_eq!(*first_run, run, "landing restarted at {counter}");
                assert!(
                    (speed - SPRINT_SPEED_MPS).abs() < SPEED_TOLERANCE_MPS,
                    "landing at {counter}: {speed}"
                );
            }
            "Sprint" if !resumed && counter < STOPPING_JUMP => {
                if let Some((start, _)) = sprint_land_start {
                    assert_eq!(counter - start, SPRINT_LANDING_RECORDS);
                    assert!(!lifted, "sprint resumed in the air at {counter}");
                    resumed = true;
                }
            }
            "Land" if counter >= STOPPING_JUMP => saw_stop = true,
            _ => {}
        }
        if let Some(&touch) = landings.get(1)
            && counter == touch + 2
        {
            assert!(speed < STOPPED_MPS, "still sliding at {counter}: {speed}");
        }
        air = lifted;
    }
    assert_eq!(landings.len(), 2, "{landings:?}");
    let clips = drive.ends("jumps");
    assert_no_error(&drive.errors);
    assert!(resumed && saw_stop, "{clips:?}");
    for clip in ["Land_SprintV2", "Land"] {
        assert_eq!(
            clips.iter().filter(|name| *name == clip).count(),
            1,
            "{clips:?}"
        );
    }
}

/// Observed: FUN_1421ad840 tests swim entry and FUN_142405410 brings the body
/// back towards the swim depth. A correction to the depth must not restart idle.
#[test]
fn swimming_stays_idle_then_drops_in_and_returns_to_shore() {
    let at = Position {
        x: 763.127_9,
        y: 341.634_8,
        z: swim_floor(OCEAN_LEVEL_M),
    };
    let mut drive = on_level(TUTORIAL_LEVEL, at);
    drive.view = LookDir {
        yaw: 1.79816,
        pitch: 0.3,
    };
    for _ in 0..60 {
        frame(&mut drive, standing());
    }
    let (clip, run) = body_clip(&drive);
    assert_eq!(clip, "Swim_Idle");
    drive.ends("enter water");
    for tick in 1..=600 {
        frame(&mut drive, standing());
        assert!(drive.player().tracked.is_swimming(), "left water at {tick}");
        assert_eq!(body_clip(&drive), ("Swim_Idle", run), "at {tick}");
        let now = drive.at();
        assert!(
            now.horizontal_distance(at) < PLACE_STEP_M && (now.z - at.z).abs() < PLACE_STEP_M,
            "idle drift at {tick}: {now:?}"
        );
    }
    let idle = drive.ends("idle");
    assert!(idle.is_empty(), "idle restarted: {idle:?}");
    let water = Position::of_point(tutorial_flow::tests::WATER_AT);
    drive.view = SHOREWARD;
    for (start, keys, count, clips) in [
        (water, standing(), 119, ["Swim_DropIn", "Swim_Idle"]),
        (beach(), running(), 161, ["Swim_Nav", "Swim_Exit"]),
    ] {
        drive.world.carry_out(
            PLAYER,
            vec![Order::MoveTo(start, drive.view.yaw)],
            drive.now_ms,
        );
        // A sequence can change inside one state. Layer::starts_after
        // only reports state starts, so read the active clip each tick.
        let mut seen: Vec<String> = Vec::new();
        let mut run_before = 0;
        let mut ashore = false;
        for tick in 0..count {
            frame(&mut drive, keys.clone());
            let (name, run) = body_clip(&drive);
            if seen.last().map(String::as_str) != Some(name) {
                seen.push(name.to_owned());
            } else if name != RESTARTED_EACH_RECORD {
                assert_eq!(run, run_before, "{name} restarted at {tick}");
            }
            run_before = run;
            // the drop also leaves a swim, the one before the move
            ashore |= name == "Swim_Exit" && clips.contains(&name);
            assert!(
                !(ashore && drive.player().tracked.is_swimming()),
                "swims again at {tick} in {name}"
            );
        }
        drive.ends(clips[0]);
        let mut plays = seen.iter();
        for clip in clips {
            assert!(
                plays.any(|name| name == clip),
                "{clip} missing or out of order: {seen:?}"
            );
        }
    }
    assert_no_error(&drive.errors);
}

fn beach() -> Position {
    let [x, y] = BEACH_XY;
    Position {
        x,
        y,
        z: swim_floor(OCEAN_LEVEL_M),
    }
}

/// A swim leaves nothing behind on land: the same run, jump and stop along the beach for a player
/// who swam ashore and for one who was never in the water.
#[test]
fn a_swimmer_ashore_runs_and_jumps_as_one_who_never_swam() {
    const SWIM_ASHORE: u32 = 148;
    const SETTLE: u32 = 60;
    const JUMP: u32 = 50;
    const RUN: u32 = 100;
    const STOP: u32 = 20;
    let mut swam = on_level(TUTORIAL_LEVEL, beach());
    swam.view = SHOREWARD;
    let mut was_swimming = false;
    for _ in 0..SWIM_ASHORE {
        frame(&mut swam, running());
        was_swimming |= swam.player().tracked.is_swimming();
    }
    assert!(was_swimming, "the route starts in the water");
    for _ in 0..SETTLE {
        frame(&mut swam, standing());
    }
    let mut dry = on_level(TUTORIAL_LEVEL, swam.at());
    dry.view = SHOREWARD;
    for _ in 0..SETTLE {
        frame(&mut dry, standing());
    }
    let gap = |swam: &Drive, dry: &Drive| {
        let (a, b) = (swam.at(), dry.at());
        a.horizontal_distance(b).hypot(a.z - b.z)
    };
    // an arrival settles a few cm off on the slope, so only a growing gap counts
    let settled_gap = gap(&swam, &dry);
    let along_the_beach = LookDir {
        yaw: SHOREWARD.yaw - std::f32::consts::FRAC_PI_2,
        ..SHOREWARD
    };
    let from = swam.at();
    let mut clips = Vec::new();
    for tick in 0..RUN + STOP {
        let mut keys = if tick < RUN { running() } else { standing() };
        if tick == JUMP {
            keys.keys.push(ClientKey::Jump);
        }
        for drive in [&mut swam, &mut dry] {
            drive.view = along_the_beach;
            frame(drive, keys.clone());
            assert!(
                !drive.player().tracked.is_swimming(),
                "swims on land at {tick}"
            );
        }
        let (clip, _) = body_clip(&swam);
        assert_eq!(clip, body_clip(&dry).0, "at {tick}");
        if clips.last().map(String::as_str) != Some(clip) {
            clips.push(clip.to_owned());
        }
        let now = gap(&swam, &dry);
        assert!(
            now < settled_gap + PLACE_STEP_M,
            "apart at {tick}: {now} m, {settled_gap} m before"
        );
    }
    assert_eq!(
        clips,
        [
            "Sprint_Start",
            "Sprint",
            "JumpV2",
            "Land_SprintV2",
            "Sprint",
            "Nav_Stop"
        ]
    );
    assert!(swam.at().horizontal_distance(from) > SHORE_ROUTE_M);
    assert_no_error(&swam.errors);
    assert_no_error(&dry.errors);
}

/// The camera position and optional support fields in older logs are deliberately
/// skipped. Only the first position places the body. Later positions measure drift.
#[derive(Debug, PartialEq)]
struct Frame {
    counter: u16,
    dt: f32,
    at: Position,
    view: LookDir,
    keys: ClientControls,
}

impl Frame {
    fn parse(line: &str) -> Self {
        let fields: Vec<_> = line.split_whitespace().collect();
        let value = |s: &str| s.parse::<f32>().expect("numeric field");
        let (counter, dt, xyz, yaw, pitch, forward, right, jump) = match fields.as_slice() {
            [n, x, y, z, yaw, f, r] => (n, RECORD_S, [x, y, z], yaw, 0., f, r, false),
            [n, dt, x, y, z, _, _, _, yaw, pitch, f, r, jump]
            | [n, dt, x, y, z, _, _, _, yaw, pitch, f, r, jump, _, _] => (
                n,
                value(dt),
                [x, y, z],
                yaw,
                value(pitch),
                f,
                r,
                value(jump) > 0.,
            ),
            _ => panic!("expected 7, 13 or 15 fields in replay row"),
        };
        assert!(dt.is_finite() && dt > 0.);
        let (forward, right) = (value(forward), value(right));
        let mut keys = standing();
        for (down, key) in [
            (forward > 0., ClientKey::Forward),
            (forward < 0., ClientKey::Back),
            (right > 0., ClientKey::Right),
            (right < 0., ClientKey::Left),
            (jump, ClientKey::Jump),
        ] {
            if down {
                keys.keys.push(key);
            }
        }
        let [x, y, z] = xyz.map(|v| value(v));
        Self {
            counter: counter.parse().expect("input number"),
            dt,
            at: Position { x, y, z },
            view: LookDir {
                yaw: value(yaw),
                pitch,
            },
            keys,
        }
    }
}

#[test]
fn replay_reads_keys_and_look_without_camera_position_or_ground() {
    let old = Frame::parse("1 10 20 30 0 1 0");
    assert_eq!(old.dt, RECORD_S);
    assert_eq!(old.keys, running());
    let sample = Frame::parse("2 0.05 10 20 30 11 21 31 1 0.2 1 -1 1");
    assert_eq!(sample.dt, 0.05);
    assert_eq!(
        sample.view,
        LookDir {
            yaw: 1.,
            pitch: 0.2
        }
    );
    assert_eq!(
        sample.keys,
        standing().with_keys(&[ClientKey::Forward, ClientKey::Left, ClientKey::Jump])
    );
    assert_eq!(
        sample,
        Frame::parse("2 0.05 10 20 30 0 0 0 1 0.2 1 -1 1 1 0")
    );
    assert_eq!(
        sample,
        Frame::parse("2 0.05 10 20 30 99 90 80 1 0.2 1 -1 1 0 65535")
    );
}

/// Local traces can come from a different build. Report drift by default and
/// opt into an exact comparison for a trace made with this server and level.
fn replay(level: LevelSpec, frames: &[Frame], ends_swimming: Option<bool>) {
    const BODY_MIDDLE_M: f32 = PLAYER_CAPSULE_LINE_M / 2.0 + PLAYER_RADIUS_M;
    // one record at the 3 m/s of a swim is 0.10 m
    const SWIM_STEP_LIMIT_M: f32 = 0.11;
    let first = frames.first().expect("empty route");
    let mut drive = on_level(level, first.at);
    let mut expected = first.counter;
    let mut first_drift = None;
    let mut max_gap = 0.0_f32;
    let trace = std::env::var("NW_MOVEMENT_TRACE").as_deref() == Ok("1");
    for (tick, frame) in (0_u64..).zip(frames) {
        let counter = frame.counter;
        assert_eq!(counter, expected, "gap in route");
        expected = counter.wrapping_add(1);
        let now = arrival_ms(tick);
        let prior = drive.at();
        let mut record = camera_record(
            counter,
            prior,
            frame.view,
            [0.; 2],
            &frame.keys,
            &drive.before,
        );
        record.bit_5 = Some(frame.dt);
        let (result, _) = drive
            .world
            .move_from_input(&connection(PLAYER), &[record], now)
            .expect("new input");
        assert!(result.is_ok(), "rejected record {counter} {result:?}");
        drive.world.tick(now, SERVER_AHEAD_MS + now).expect("tick");
        drive.before.clone_from(&frame.keys);
        let player = drive.player();
        let at = drive.at();
        if trace {
            eprintln!(
                "input {counter} {at:?} {:?} {:?} {:?}",
                player.footing,
                player.slayer.script_tags(),
                player.slayer.layers()
            );
        }
        let gap = at.horizontal_distance(frame.at).hypot(at.z - frame.at.z);
        assert!(gap.is_finite(), "invalid position at {counter}");
        max_gap = max_gap.max(gap);
        if first_drift.is_none() && at != frame.at {
            first_drift = Some(counter);
            eprintln!(
                "first drift at {counter}, expected {:?}, got {at:?}",
                frame.at
            );
        }
        if ends_swimming.is_some() {
            assert!(
                !drive.world.ground.inside_solid(Position {
                    z: at.z + BODY_MIDDLE_M,
                    ..at
                }),
                "inside a blocker at {counter} {at:?}"
            );
            if player.tracked.is_swimming() {
                assert!(
                    prior.horizontal_distance(at) < SWIM_STEP_LIMIT_M,
                    "swim jump at {counter}, {prior:?} to {at:?}"
                );
            }
        }
    }
    eprintln!(
        "{} records from {}: maximum drift {max_gap:.4} m",
        frames.len(),
        first.counter
    );
    if let Some(swimming) = ends_swimming {
        assert!(
            drive.at().horizontal_distance(first.at) > SHORE_ROUTE_M,
            "no progress on shore route"
        );
        assert_eq!(
            drive.player().tracked.is_swimming(),
            swimming,
            "unexpected final swim state"
        );
    } else if std::env::var("NW_JUMP_EXACT").as_deref() == Ok("1") {
        assert_eq!(first_drift, None, "first divergence from server trace");
    }
    assert!(
        !drive.player().slayer.layers().is_empty(),
        "missing Slayer output"
    );
    drive.ends("route");
    assert_no_error(&drive.errors);
}

fn read_frames(var: &str) -> Vec<Frame> {
    std::fs::read_to_string(std::env::var_os(var).expect("missing input file path"))
        .expect("input file")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(Frame::parse)
        .collect()
}

/// Set NW_MOVEMENT_TRACE=1 and use --nocapture for per-record Slayer output.
/// NW_JUMP_EXACT=1 requires an exact replay. Start with a stationary sample.
/// Rows: counter dt x y z camera_x camera_y camera_z yaw pitch forward right jump
/// and optionally a 0/1 support flag and a raw ground distance.
#[test]
#[ignore = "requires NW_JUMP_INPUT with a local open world trace"]
fn replay_open_world_inputs() {
    replay(OPEN_WORLD_LEVEL, &read_frames("NW_JUMP_INPUT"), None);
}

/// Rows: counter x y z yaw forward right, at 30 Hz. NW_FTUE_RANGES selects
/// inclusive intervals, e.g. 1:90:swim,120:240:shore. Each starts a fresh world.
#[test]
#[ignore = "requires NW_FTUE_INPUT and NW_FTUE_RANGES with a local shore trace"]
fn replay_ftue_shore_inputs() {
    let frames = read_frames("NW_FTUE_INPUT");
    for range in std::env::var("NW_FTUE_RANGES").expect("ranges").split(',') {
        let fields: Vec<_> = range.split(':').collect();
        let [start, end, arrival] = fields.as_slice() else {
            panic!("invalid range {range}")
        };
        let start = start.parse::<u16>().expect("first counter");
        let end = end.parse::<u16>().expect("last counter");
        assert!(matches!(*arrival, "swim" | "shore"));
        let index = frames
            .iter()
            .position(|row| row.counter == start)
            .expect("missing first frame");
        let count = usize::from(end.wrapping_sub(start)) + 1;
        replay(
            TUTORIAL_LEVEL,
            &frames[index..index + count],
            Some(*arrival == "swim"),
        );
    }
}
