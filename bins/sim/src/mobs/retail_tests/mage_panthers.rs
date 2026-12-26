// SPDX-License-Identifier: AGPL-3.0-or-later
//! the ancient mages of the open world and the panthers around them, from the built tables

use super::*;

const MAGES: [&str; 2] = [
    "FL_AncientGuardian_Mage_09FL06",
    "FL_AncientGuardian_Mage_Named_ELITE_09FL06",
];
const PANTHER: &str = "FL_AnubianGuardian_Panther_Small";
/// longer than the spawner of any mage waits
const LONGEST_WAIT_MS: u64 = 900_000;

fn plain_combat() -> CombatSettings {
    let mut source = test_source();
    source.base_types.extend(
        MAGES
            .into_iter()
            .chain([PANTHER])
            .map(|id| (id.to_owned(), MobType::PLAIN)),
    );
    let mut combat = test_combat();
    combat.data = Arc::new(CombatData::build(source, &CombatRows::default()).expect("rows"));
    combat
}

/// retail: 3 panthers around each mage; they go in the tick her body goes, and come back with her
#[test]
fn the_panthers_of_each_real_mage_go_and_come_back_with_her() {
    const LEVEL: &str = nw_world::dungeon_scripts::OPEN_WORLD_LEVEL;
    const MAGE_COUNT: usize = 5;
    const PANTHERS_OF_ONE: usize = 3;
    let layout = nw_content::layout::repo_layout();
    let level = crate::run::world_with_encounters(&layout, LEVEL).expect("the open world");
    let spawners = level.alias_spawners.expect("the alias spawners");
    let rows: FxHashSet<u32> = MAGES
        .iter()
        .chain([&PANTHER])
        .map(|id| lowercase_crc32(id))
        .collect();
    let spawns: Vec<VitalsSpawn> = level
        .world_file
        .vitals
        .into_iter()
        .filter(|spawn| rows.contains(&spawn.vitals_id))
        .map(|spawn| VitalsSpawn {
            level: TEST_LEVEL,
            ..spawn
        })
        .collect();
    let groups: Vec<_> = spawners
        .groups_in(LEVEL)
        .iter()
        .filter_map(|group| group.with_creature(&spawns))
        .collect();
    assert_eq!(groups.len(), MAGE_COUNT);

    let mut mobs = Mobs::new(spawns.into(), &plain_combat());
    mobs.set_creature_groups(spawners.groups_in(LEVEL));
    mobs.set_cells(every);
    let hold = |mobs: &mut Mobs| {
        let changed = mobs.look_at_creatures();
        if changed {
            let waiting = mobs.waiting_for_creature().clone();
            mobs.hold_spawns(|index, _| !waiting.contains(&index));
        }
        changed
    };
    assert!(!hold(&mut mobs), "every mage stands");
    let mut now_ms = TICK_MS;
    for group in groups {
        let mage = mob_entity(group.creature.expect("the mage has a spawn"));
        let mut panthers: Vec<u64> = group.members.iter().copied().map(mob_entity).collect();
        panthers.sort_unstable();
        assert_eq!(panthers.len(), PANTHERS_OF_ONE, "around mage {mage}");
        let before = mobs.live_entities().len();

        let health = &mut mobs.get_mut(mage).expect("the mage").health;
        health.take(health.max());
        mobs.died(mage, now_ms);
        assert!(!hold(&mut mobs), "her body lies there");
        mobs.bury(mage);
        assert!(hold(&mut mobs));
        let mut left = mobs.take_left();
        left.sort_unstable();
        assert_eq!(left, panthers, "these and no other mob");

        now_ms = (now_ms..now_ms + LONGEST_WAIT_MS)
            .step_by(TICK_MS as usize)
            .find(|at_ms| {
                mobs.tick(&[], *at_ms, &Flat, 1);
                mobs.take_respawned().contains(&mage)
            })
            .expect("the mage comes back");
        assert!(hold(&mut mobs));
        let mut back = mobs.take_respawned();
        back.sort_unstable();
        assert_eq!(back, panthers);
        assert_eq!(mobs.live_entities().len(), before);
    }
}
