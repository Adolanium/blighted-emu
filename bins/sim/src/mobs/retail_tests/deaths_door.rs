// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use crate::mob_ai::HeldEffects;

/// vitals row `Skeleton_1H_Sword_MSQ_39`: `DifficultyTierOverride` 2, 6 s at death's door
const SKELETON_ID: &str = "Skeleton_1H_Sword_MSQ_39";
const SKELETON: &str = "67b05bb4f09e5c119e1ea9751c161480";
const SKELETON_DOOR_MS: u64 = 6_000;
const REVIVING_TIER: u32 = 2;
/// `ReviveFromDeathsDoor` `HealthPercent` of `broken_reaction.actionlist`
const REVIVE_SHARE: f64 = 0.45;
/// enough that the draws of the spawn entries give both kinds
const SKELETONS: u32 = 40;
const PLAYER_M: f32 = 20.0;
/// longer than the revive fragment of 9.09 s
const REVIVED_MS: u64 = 10_000;
const DECIDES_MS: u64 = 1_000;

fn skeletons(tier: u32) -> Mobs {
    let spawns = (0..SKELETONS)
        .map(|index| spawn_at(SPAWN_X + index as f32, SKELETON_ID, TEST_LEVEL))
        .collect();
    let kind = MobType {
        door_ms: SKELETON_DOOR_MS,
        difficulty_tier: Some(tier),
        ..MobType::PLAIN
    };
    typed_retail_mobs(
        spawns,
        &[(SKELETON_ID, asset(SKELETON))],
        Arc::default(),
        &kind,
    )
}

/// ticks `mobs` for `span_ms` from `from_ms`, ending the mobs whose own move kills them
fn play(mobs: &mut Mobs, from_ms: u64, span_ms: u64, died: &mut Vec<u64>) {
    let player = player_at(SPAWN_X + PLAYER_M);
    for now in (from_ms..from_ms + span_ms).step_by(TICK_MS as usize) {
        mobs.tick(&[player], now, &Flat, 1);
        for (mob, _) in mobs.take_own_deaths() {
            mobs.died(mob, now);
            died.push(mob);
        }
    }
}

fn fell(mobs: &mut Mobs, entities: &[u64], now_ms: u64) {
    for entity in entities {
        let mob = mobs.get_mut(*entity).expect("mob");
        mob.health.take(mob.health.max());
        assert!(mobs.knock_down(*entity, now_ms));
    }
}

/// retail revives the tier 2 skeletons whose spawn entry set `EnableRevive`, about one in five,
/// with 45 % of their health (ledger `1126_0101_stonecoldsecrets`: down at 184.330 s, up at
/// 184.430 s, dead for good at 195.960 s). ours revived none
#[test]
fn a_skeleton_with_the_revive_tag_stands_up_one_time() {
    let mut mobs = skeletons(REVIVING_TIER);
    let mut died = Vec::new();
    play(&mut mobs, 0, DECIDES_MS, &mut died);
    let all = mobs.live_entities();
    fell(&mut mobs, &all, DECIDES_MS);
    play(&mut mobs, DECIDES_MS, DECIDES_MS, &mut died);
    let up: Vec<u64> = all
        .iter()
        .copied()
        .filter(|mob| !died.contains(mob))
        .collect();
    assert!(!up.is_empty(), "some stand up");
    assert!(!died.is_empty(), "the others end");
    for mob in &up {
        assert!(!mobs.at_door(*mob));
        let health = &mobs.get(*mob).expect("mob").health;
        let wanted = (f64::from(health.max()) * REVIVE_SHARE).round();
        assert_eq!(f64::from(health.current()), wanted);
    }
    play(&mut mobs, 2 * DECIDES_MS, REVIVED_MS, &mut died);
    let again = 2 * DECIDES_MS + REVIVED_MS;
    fell(&mut mobs, &up, again);
    died.clear();
    play(&mut mobs, again, DECIDES_MS, &mut died);
    for mob in &up {
        assert!(died.contains(mob), "the second fall is the last");
    }
}

#[test]
fn a_tier_one_skeleton_does_not_stand_up() {
    let mut mobs = skeletons(REVIVING_TIER - 1);
    let mut died = Vec::new();
    play(&mut mobs, 0, DECIDES_MS, &mut died);
    let all = mobs.live_entities();
    fell(&mut mobs, &all, DECIDES_MS);
    play(&mut mobs, DECIDES_MS, DECIDES_MS, &mut died);
    assert_eq!(died.len(), all.len());
}

/// vitals row `Corrupted_Tiger_Named_DG_Ebonscale_00_01`, 9999 s at death's door
const TIGER_ID: &str = "Corrupted_Tiger_Named_DG_Ebonscale_00_01";
const ORO: &str = "0382365ea1115c3f89c5eba9b39df778";
const TIGER_DOOR_MS: u64 = 9_999_000;
/// `TriggerEntity` of the tiger's `r_deathsdoor`, which turns on its `SignalStatusEffect`
const DEATH_SIGNAL: &str = "TriggerDeath";
const DEATH_EFFECT: &str = "AI_Joven_Oro_Death";

fn tiger_at_the_door() -> (Mobs, u64) {
    let kind = MobType {
        door_ms: TIGER_DOOR_MS,
        ..MobType::PLAIN
    };
    let spawns = vec![spawn_at(SPAWN_X, TIGER_ID, TEST_LEVEL)];
    let mut mobs = typed_retail_mobs(spawns, &[(TIGER_ID, asset(ORO))], Arc::default(), &kind);
    let tiger = mob_entity(0);
    mobs.tick(&[player_at(SPAWN_X + PLAYER_M)], 0, &Flat, 1);
    fell(&mut mobs, &[tiger], 0);
    (mobs, tiger)
}

/// the retail tiger lies until both have fallen (ledger 964: down at 1557.84 s, gone at 1559.54 s,
/// 0.82 s after the other fell). as it lies down it calls on its own volume
#[test]
fn a_tiger_at_the_door_sends_its_death_signal_and_lies() {
    let (mut mobs, tiger) = tiger_at_the_door();
    let mut sent = Vec::new();
    for now in (TICK_MS..REVIVED_MS).step_by(TICK_MS as usize) {
        mobs.tick(&[player_at(SPAWN_X + PLAYER_M)], now, &Flat, 1);
        sent.extend(mobs.take_triggers());
    }
    let signals = |name: &str| {
        sent.iter()
            .any(|(mob, trigger)| *mob == tiger && mobs.ai.data().name(trigger.name) == name)
    };
    assert!(signals(DEATH_SIGNAL), "{sent:?}");
    assert!(mobs.take_own_deaths().is_empty(), "one tiger alone lies on");
    assert!(mobs.at_door(tiger));
}

/// two stacks, one of each tiger's volume, and its tree ends it
#[test]
fn a_tiger_with_both_death_effects_ends() {
    let (mut mobs, tiger) = tiger_at_the_door();
    let held = HeldEffects {
        effects: vec![(DEATH_EFFECT.to_owned(), 2)],
        ..HeldEffects::default()
    };
    mobs.set_held_effects([(tiger, Some(held))]);
    let mut died = Vec::new();
    play(&mut mobs, TICK_MS, REVIVED_MS, &mut died);
    assert_eq!(died, [tiger]);
}
