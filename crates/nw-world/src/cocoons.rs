// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spider cocoons of a level: the objects of the held spawners
//! ([`crate::random_encounters::HoldingObject`]), each with the listed spawn of its mob.
//!
//! Observed (data, build 25810808): 178 cocoons stand in the open world (108 small, 70 large).
//! The level lists each one's own vitals entity ([`COCOON_ROW`]) and its rat or wolf as spawns on
//! one place. Retail shows the cocoon as an object with delayed events, and its mob only after
//! the cocoon broke (500 whole cocoon cards, 22 breaks).

use std::collections::HashSet;

use nw_formats::objectstream::lowercase_crc32;

use crate::alias_spawners::on_place;
use crate::level_script::SpawnerKind;
use crate::random_encounters::{HeldSpawner, RandomEncounters};
use crate::records::{Position, SpawnAi, SpawnerRespawn, VitalsSpawn, WorldFile};
use crate::refresh_zones::{ZoneUse, set_refresh_zones};

/// The small cocoon.
pub const SMALL_COCOON: &str =
    "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_damageable_small.dynamicslice";
/// The large cocoon.
pub const LARGE_COCOON: &str =
    "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_damageable_large.dynamicslice";
/// The loot container that comes out of a small cocoon.
pub const SMALL_CONTAINER: &str =
    "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_lootcontainer_small.dynamicslice";
/// The loot container that comes out of a large cocoon.
pub const LARGE_CONTAINER: &str =
    "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_lootcontainer_large.dynamicslice";
/// The container of each cocoon.
const CONTAINERS: [(&str, &str); 2] = [
    (SMALL_COCOON, SMALL_CONTAINER),
    (LARGE_COCOON, LARGE_CONTAINER),
];
/// The vitals row of a cocoon.
const COCOON_ROW: &str = "Gimmick_Normal";
/// The cooldown of the spawner of a mob that came out, seconds: the point spawner of
/// `spidergimmick_cocoon_rat_wander` and `spidergimmick_cocoon_wolf_wander`
/// (`m_respawnAfterDeath` 1, both cooldowns 360, an agent `Spawner` that the refresh zones count).
const MOB_RESPAWN_S: f32 = 360.0;
/// The chance of a mob whose spawner names none.
const CERTAIN_PERCENT: f32 = 100.0;

/// A cocoon and the mob that may come out of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cocoon {
    /// Its slice.
    pub slice: String,
    /// Its world place.
    pub position: Position,
    /// Its turn, a quaternion x, y, z, w.
    pub turn: [f32; 4],
    /// The turn of what comes out of it.
    pub content_turn: [f32; 4],
    /// The time from its end to its next one, seconds.
    pub respawn_s: f32,
    /// The listed spawn of its mob, on the place where its content comes out, with the respawn
    /// times of the spawner that brings it.
    pub mob: VitalsSpawn,
    /// The AI of its mob.
    pub ai: SpawnAi,
    /// The chance that the mob comes out, percent; else a loot container does.
    pub mob_percent: f32,
}

/// The loot container of cocoon slice `cocoon`.
pub fn container_of(cocoon: &str) -> Option<&'static str> {
    CONTAINERS
        .iter()
        .find(|(of, _)| *of == cocoon)
        .map(|(_, container)| *container)
}

/// Whether `slice` is the loot container of a cocoon.
pub fn is_container(slice: &str) -> bool {
    CONTAINERS.iter().any(|(_, container)| *container == slice)
}

/// The cocoons of `encounters` in `world`, in the order of the held spawners; one whose mob the
/// level does not list is left out.
pub fn cocoons_of(encounters: &RandomEncounters, world: &WorldFile) -> Vec<Cocoon> {
    if encounters.level != world.level.name {
        return Vec::new();
    }
    let rows: HashSet<u32> = encounters
        .held
        .iter()
        .filter(|held| held.object.is_some())
        .flat_map(|held| &held.mobs)
        .map(|mob| lowercase_crc32(&mob.vitals_id))
        .collect();
    let listed: Vec<usize> = world
        .vitals
        .iter()
        .enumerate()
        .filter(|(_, spawn)| rows.contains(&spawn.vitals_id))
        .map(|(index, _)| index)
        .collect();
    encounters
        .held
        .iter()
        .filter_map(|held| cocoon_of(held, world, &listed))
        .collect()
}

/// The cocoon of held spawner `held`, whose mob is one of the spawns `listed` of `world`.
fn cocoon_of(held: &HeldSpawner, world: &WorldFile, listed: &[usize]) -> Option<Cocoon> {
    let object = held.object.as_ref()?;
    let mob = held.mobs.first()?;
    let vitals_id = lowercase_crc32(&mob.vitals_id);
    let index = *listed.iter().find(|index| {
        let spawn = &world.vitals[**index];
        spawn.vitals_id == vitals_id && on_place(&spawn.position, &mob.position)
    })?;
    let mut spawn = VitalsSpawn {
        respawn: Some(SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [MOB_RESPAWN_S; 2],
            zone_use: ZoneUse::Refresh,
            zones: Vec::new(),
        }),
        ..world.vitals[index].clone()
    };
    set_refresh_zones(std::slice::from_mut(&mut spawn), &world.refresh_zones);
    Some(Cocoon {
        slice: object.slice.clone(),
        position: object.position,
        turn: object.turn,
        content_turn: object.content_turn,
        respawn_s: object.respawn_s,
        mob: spawn,
        ai: world.vitals_ai.get(index).cloned().unwrap_or_default(),
        mob_percent: mob.luck_percent.unwrap_or(CERTAIN_PERCENT),
    })
}

/// The indexes of the spawns `vitals` that are the cocoons `cocoons` themselves: objects, no
/// mobs.
pub fn cocoon_spawns(cocoons: &[Cocoon], vitals: &[VitalsSpawn]) -> HashSet<usize> {
    let row = lowercase_crc32(COCOON_ROW);
    vitals
        .iter()
        .enumerate()
        .filter(|(_, spawn)| {
            spawn.vitals_id == row
                && cocoons
                    .iter()
                    .any(|cocoon| on_place(&spawn.position, &cocoon.position))
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random_encounters::{HoldingObject, SceneMob};
    use crate::refresh_zones::{RefreshZone, ZoneShape};

    const LEVEL: &str = "newworld_vitaeeterna";
    const RAT: &str = "Rat_PlagueRat_70";
    const SPIDER: &str = "Spider_Wildlife_Baby";
    /// A small cocoon of a retail capture (its card at 206.582 s) and its rat of the level file.
    const COCOON_AT: Position = [4270.751, 6439.483, 162.25];
    const RAT_AT: Position = [4270.77, 6439.56, 162.46];
    const FAR: Position = [4300.0, 6439.483, 162.25];
    const TURN: [f32; 4] = [0.0, 0.0, 0.6, 0.8];
    const CONTENT_TURN: [f32; 4] = [0.0, 0.0, -0.8, 0.6];
    const RESPAWN_S: f32 = 60.0;
    const MOB_PERCENT: f32 = 50.0;

    fn listed(row: &str, position: Position) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: lowercase_crc32(row),
            position,
            ..VitalsSpawn::default()
        }
    }

    fn world() -> WorldFile {
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.vitals = vec![
            listed(COCOON_ROW, FAR),
            listed(SPIDER, RAT_AT),
            listed(COCOON_ROW, COCOON_AT),
            listed(RAT, FAR),
            listed(RAT, RAT_AT),
        ];
        world.vitals_ai = vec![SpawnAi::default(); world.vitals.len()];
        world.vitals_ai[4].profile = Some("wander".to_owned());
        world
    }

    fn encounters(mob_at: Position) -> RandomEncounters {
        let held = |object| HeldSpawner {
            mobs: vec![SceneMob {
                vitals_id: RAT.to_owned(),
                position: mob_at,
                luck_percent: Some(MOB_PERCENT),
                ..SceneMob::default()
            }],
            object,
            ..HeldSpawner::default()
        };
        RandomEncounters {
            level: LEVEL.to_owned(),
            held: vec![
                held(None),
                held(Some(HoldingObject {
                    slice: SMALL_COCOON.to_owned(),
                    position: COCOON_AT,
                    turn: TURN,
                    content_turn: CONTENT_TURN,
                    respawn_s: RESPAWN_S,
                })),
            ],
            ..RandomEncounters::default()
        }
    }

    /// The times of the mob's own spawner (both mob slices, build 25810808).
    fn respawn(zones: Vec<u32>) -> SpawnerRespawn {
        SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [360.0, 360.0],
            zone_use: ZoneUse::Refresh,
            zones,
        }
    }

    /// Its spawner is an agent `Spawner`, so a refresh zone around it counts it.
    #[test]
    fn a_cocoon_s_mob_belongs_to_the_refresh_zone_around_it() {
        const HALF_M: f32 = 20.0;
        let [x, y, z] = RAT_AT;
        let mut world = world();
        world.refresh_zones = vec![RefreshZone {
            spawners: ZoneShape {
                corners: vec![
                    [x - HALF_M, y - HALF_M],
                    [x + HALF_M, y - HALF_M],
                    [x + HALF_M, y + HALF_M],
                    [x - HALF_M, y + HALF_M],
                ],
                heights: [z - HALF_M, z + HALF_M],
                ignores_height: false,
            },
            ..RefreshZone::default()
        }];
        let cocoons = cocoons_of(&encounters(RAT_AT), &world);
        assert_eq!(cocoons[0].mob.respawn, Some(respawn(vec![0])));
    }

    #[test]
    fn a_cocoon_has_its_place_and_the_listed_spawn_of_its_mob() {
        let world = world();

        let cocoons = cocoons_of(&encounters(RAT_AT), &world);

        assert_eq!(
            cocoons,
            vec![Cocoon {
                slice: SMALL_COCOON.to_owned(),
                position: COCOON_AT,
                turn: TURN,
                content_turn: CONTENT_TURN,
                respawn_s: RESPAWN_S,
                mob: VitalsSpawn {
                    respawn: Some(respawn(Vec::new())),
                    ..world.vitals[4].clone()
                },
                ai: world.vitals_ai[4].clone(),
                mob_percent: MOB_PERCENT,
            }]
        );
    }

    /// The level lists two baby spiders within 1 m of cocoons, and 33 other spawns of the row.
    #[test]
    fn only_the_cocoon_itself_leaves_the_level_s_spawns() {
        let world = world();
        let cocoons = cocoons_of(&encounters(RAT_AT), &world);
        assert_eq!(cocoon_spawns(&cocoons, &world.vitals), HashSet::from([2]));
    }

    #[test]
    fn a_cocoon_without_a_listed_mob_or_of_another_level_is_none() {
        const NOWHERE: Position = [0.0, 0.0, 0.0];
        let mut world = world();
        assert!(cocoons_of(&encounters(NOWHERE), &world).is_empty());
        world.level.name.clear();
        assert!(cocoons_of(&encounters(RAT_AT), &world).is_empty());
    }
}
