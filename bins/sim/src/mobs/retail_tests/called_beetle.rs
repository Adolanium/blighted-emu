// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;

const SWARMANCER_ID: &str = "Withered_Swarmancer_Staff_Named";
const SWARMANCER: &str = "e2e12f5b2d9b5fea8be499ca042a6632";
const BEETLE_ID: &str = "Withered_Beetle_Minion";
const BEETLE: &str = "c852c32c09f9558b83abedb241b1fcd7";
const CALL: &str = "Swarmancer_CommandMinion";
const CHARGE: &str = "Attack_Scarab_Charge";
/// `CharacterScale` of the swarmancer's vitals row
const SWARMANCER_SCALE: f32 = 1.3;

/// The one beetle of a swarmancer's first call.
#[derive(Debug, Default)]
struct Beetle {
    came_ms: u64,
    /// How far from the swarmancer it came.
    beside_m: f32,
    /// How far in front of it for each metre to its right.
    front_share: f32,
    hittable_ms: Option<u64>,
    charged_ms: Option<u64>,
    gone_ms: Option<u64>,
}

/// Each call of a swarmancer brings one beetle to the place of its slice, that stands up, charges
/// and goes, in the times of the retail ones ([`crate::mob_ai`]'s `called_beetle`).
/// Ours called nothing.
#[test]
fn a_swarmancer_calls_a_beetle_that_charges_and_goes() {
    const PLAYER_M: f32 = 8.0;
    const FIGHT_MS: u64 = 30_000;
    const BESIDE_M: std::ops::RangeInclusive<f32> = 1.4..=1.65;
    const FRONT_SHARE: std::ops::RangeInclusive<f32> = 0.72..=0.78;
    const HITTABLE_MS: std::ops::RangeInclusive<u64> = 580..=650;
    const CHARGES_MS: std::ops::RangeInclusive<u64> = 600..=790;
    const LIVES_MS: std::ops::RangeInclusive<u64> = 3_300..=3_460;
    let mut mobs = typed_retail_mobs(
        vec![spawn_at(SPAWN_X, SWARMANCER_ID, TEST_LEVEL)],
        &[
            (SWARMANCER_ID, asset(SWARMANCER)),
            (BEETLE_ID, asset(BEETLE)),
        ],
        Arc::default(),
        &MobType {
            scale: SWARMANCER_SCALE,
            ..MobType::PLAIN
        },
    );
    let swarmancer = mob_entity(0);
    let (mut seen, mut played_all) = (None, Vec::new());
    let mut beetles: std::collections::BTreeMap<u64, Beetle> = std::collections::BTreeMap::new();
    for now in (0..FIGHT_MS).step_by(TICK_MS as usize) {
        mobs.tick(&[player_at(SPAWN_X + PLAYER_M)], now, &Flat, 1);
        played(&mobs, swarmancer, &mut seen, &mut played_all);
        let live = mobs.live_entities();
        for mob in live.iter().copied().filter(|mob| *mob != swarmancer) {
            let place = at(&mobs, spawn_index(mob).expect("index"));
            let yaw_rad = mobs.facing(mob).expect("its turn");
            let (sin, cos) = yaw_rad.sin_cos();
            let caller = at(&mobs, 0);
            let off = [place.x - caller.x, place.y - caller.y];
            let beetle = beetles.entry(mob).or_insert_with(|| Beetle {
                came_ms: now,
                beside_m: place.horizontal_distance(caller),
                front_share: (off[1] * cos - off[0] * sin) / (off[0] * cos + off[1] * sin),
                ..Beetle::default()
            });
            let age_ms = now - beetle.came_ms;
            if mobs.invulnerable(mob).is_none() {
                beetle.hittable_ms.get_or_insert(age_ms);
            }
            if mobs.shown(mob).is_some_and(|(.., name)| name == CHARGE) {
                beetle.charged_ms.get_or_insert(age_ms);
            }
        }
        for (mob, beetle) in &mut beetles {
            if !live.contains(mob) {
                beetle.gone_ms.get_or_insert(now - beetle.came_ms);
            }
        }
    }
    let calls = played_all.iter().filter(|name| *name == CALL).count();
    assert!(calls > 0, "it calls: {played_all:?}");
    assert_eq!(beetles.len(), calls, "one beetle for each call");
    let beetle = beetles.values().next().expect("a beetle");
    let within = |range: &std::ops::RangeInclusive<u64>, ms: Option<u64>| {
        ms.is_some_and(|ms| range.contains(&ms))
    };
    assert!(BESIDE_M.contains(&beetle.beside_m), "{beetle:?}");
    assert!(FRONT_SHARE.contains(&beetle.front_share), "{beetle:?}");
    assert!(within(&HITTABLE_MS, beetle.hittable_ms), "{beetle:?}");
    assert!(within(&CHARGES_MS, beetle.charged_ms), "{beetle:?}");
    assert!(within(&LIVES_MS, beetle.gone_ms), "{beetle:?}");
}
