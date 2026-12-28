// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use crate::mob_ai::RemoteFact;
use nw_ai::value::Value;

const BOSS_ID: &str = "Test_Intro_Boss";
const INTRO_COMPLETE: &str = "Intro_Complete";
const INTRO_MS: u64 = 5_000;

/// what the boss of slice `slice` does in its intro: its `Enable*` triggers and its events, each
/// with the time after the intro starts
fn intro_of(slice: &str) -> (Vec<u64>, Vec<(String, u64)>) {
    const PLAYER_M: f32 = 6.0;
    const WATCH_MS: u64 = 35_000;
    let mut mobs = retail_mobs(
        vec![spawn_at(SPAWN_X, BOSS_ID, TEST_LEVEL)],
        &[(BOSS_ID, asset(slice))],
    );
    let boss = mob_entity(0);
    let (mut bars, mut events) = (Vec::new(), Vec::new());
    for now in (0..WATCH_MS).step_by(TICK_MS as usize) {
        for (name, value) in [
            ("Intro_Phase", i64::from(now >= INTRO_MS)),
            ("Boss_Phase", i64::from(now >= INTRO_MS)),
        ] {
            let key = mobs.ai.data().key(name).expect(name);
            let value = Value::Int(value);
            let mind = mobs.tree_mut(boss).expect("its tree");
            if mind.brain().fact(key) != Some(value) {
                mind.set_remote_fact(&RemoteFact {
                    mob: boss,
                    key,
                    value,
                    overwrite: true,
                });
            }
        }
        mobs.tick(&[player_at(SPAWN_X + PLAYER_M)], now, &Flat, 1);
        for (_, trigger) in mobs.take_triggers() {
            if mobs.ai.data().name(trigger.name).starts_with("Enable") {
                bars.push(now - INTRO_MS);
            }
        }
        let sent = mobs.take_encounter_events().into_iter();
        events.extend(sent.map(|(_, event)| (event, now - INTRO_MS)));
    }
    (bars, events)
}

/// the trees of these bosses run the bar trigger on their own, at the retail time after the intro
/// starts: Loth 3.80 s (`Glacial-964a...`), the torso boss 24.2 s (`Lazarus-b017...`)
#[test]
fn a_tree_with_an_intro_shows_its_own_bar() {
    const SLACK_MS: u64 = 300;
    for (slice, bar_ms) in [
        ("9e9786d435bf5a4bbabadfdac90fff10", 3_801),
        ("69795c8f1ffe5f7483eb68e741beb6e7", 24_214),
    ] {
        let (bars, _) = intro_of(slice);
        let first = bars.first().copied();
        assert!(
            first.is_some_and(|first| first.abs_diff(bar_ms) <= SLACK_MS),
            "{slice}: {first:?}"
        );
    }
}

/// the trees of the siren, the leviathan and the Angry Earth naga end their intro and show no bar:
/// the sim shows it with their event (`BarTime::WithIntroEnd`)
#[test]
fn a_tree_that_ends_its_intro_before_the_marker_shows_no_bar() {
    for slice in [
        "5b9503c0b24e56ce8d2c8ee4dd33a82b",
        "a9ed13e3fc005814bc08cd92d6c0bc97",
        "43b5098c3c2d58bbb5050725c7f5fc79",
    ] {
        let (bars, events) = intro_of(slice);
        assert!(bars.is_empty(), "{slice}: {bars:?}");
        assert!(
            events.iter().any(|(event, _)| event == INTRO_COMPLETE),
            "{slice}: {events:?}"
        );
    }
}

/// the `Intro` that the raid script calls shows the bar of each guard of the Heiress
#[test]
fn a_called_intro_shows_the_bar_of_a_guard() {
    const FREES: (bool, bool) = (false, true);
    const CALL_MS: u64 = 1_000;
    const WATCH_MS: u64 = 15_000;
    for guard in [
        "cc58548bcbd25758a3070ffaf4cf3561",
        "09699487244158959ab01462908b7a7c",
        "0400b5cfb1eb5c8780098fa0ffd632d7",
        "d59c7b6e5dbf5f35952f3c75e18c7d95",
    ] {
        let mut mobs = retail_mobs(
            vec![spawn_at(SPAWN_X, BOSS_ID, TEST_LEVEL)],
            &[(BOSS_ID, asset(guard))],
        );
        let mut shown = Vec::new();
        for now in (0..WATCH_MS).step_by(TICK_MS as usize) {
            if now / TICK_MS == CALL_MS / TICK_MS {
                assert!(mobs.call_moves(mob_entity(0), &["Intro"], None, FREES));
            }
            mobs.tick(&[player_at(SPAWN_X + 6.0)], now, &Flat, 1);
            for (_, trigger) in mobs.take_triggers() {
                shown.push((mobs.ai.data().name(trigger.name).to_owned(), now));
            }
        }
        assert!(
            shown.iter().any(|(name, _)| name == "UnhideNameplate"),
            "{guard}: {shown:?}"
        );
    }
}
