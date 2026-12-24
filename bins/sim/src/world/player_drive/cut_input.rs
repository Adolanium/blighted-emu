// SPDX-License-Identifier: AGPL-3.0-or-later
//! A big input cut into parts ([`SimWorld::older_inputs`]) does what the whole one does.

use super::*;

/// The most records a client sent at once after a change of sim (live 2026-12-23 22:10:27 UTC).
const WAITED: u16 = 11;
/// The new records of the last input, which runs after its older parts.
const LAST: u16 = 2;

/// An input of [`WAITED`] new records that go forward, the newest first.
fn waited_input(drive: &Drive) -> ClientInputMsg {
    let keys = ClientControls::new(drive.device).with_keys(&[ClientKey::Forward]);
    let records = (0..WAITED)
        .rev()
        .map(|record| {
            let mut record = camera_record(
                drive.counter + record,
                drive.at(),
                drive.view,
                [0.0; 2],
                &keys,
                &ClientControls::new(drive.device),
            );
            record.bit_5 = Some(FRAME_S);
            record.bit_0 = Some(drive.device.record_flags());
            record
        })
        .collect();
    ClientInputMsg {
        records,
        ..ClientInputMsg::default()
    }
}

#[test]
fn an_input_in_parts_moves_the_player_as_the_whole_one() {
    const WENT_M: f32 = 0.5;
    let [mut whole, mut cut] = [(); 2].map(|()| {
        let mut drive = Drive::new(&[], false);
        drive.hold(&[], REST);
        drive.now_ms += u64::from(WAITED) * FRAME_MS;
        drive
    });
    let from = whole.at();
    let player = connection(PLAYER);
    let input = waited_input(&whole);
    let _ = whole.world.client_input(&player, &input, whole.now_ms);

    let parts = cut.world.older_inputs(&player, &input);
    let older: Vec<u16> = parts
        .iter()
        .flat_map(|part| part.records.iter().rev())
        .map(|record| record.u16_after_mask)
        .collect();
    let first = whole.counter;
    let expected: Vec<u16> = (first..first + WAITED - LAST).collect();
    assert_eq!(older, expected, "each older record once, the oldest first");
    for part in parts.iter().chain([&input]) {
        assert!(cut.world.older_inputs(&player, part).is_empty(), "small");
        let _ = cut.world.client_input(&player, part, cut.now_ms);
    }
    assert_eq!(cut.at(), whole.at());
    assert_eq!(cut.player().slayer.layers(), whole.player().slayer.layers());
    assert_eq!(cut.player().input_counter, whole.player().input_counter);
    assert!(from.horizontal_distance(whole.at()) > WENT_M, "it went");
}
