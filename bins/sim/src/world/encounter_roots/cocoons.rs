// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spider cocoons and the scorpion nests ([`nw_world::cocoons`]): each stands as a start object
//! that the players hit. Once a cocoon broke, a rat (a wolf from a large one) or a loot container
//! comes out at its place; out of a nest comes one small scorpion.
//!
//! Observed (game paks of build 25810808): the death of a cocoon starts its spawner 0.1 s later;
//! the spawner picks the mob or the container, 50 each, one time. The broken cocoon goes 600 s
//! after that, and its own spawner in the capital brings the next one 60 s later (159 cocoons)
//! or 600 s later (19). The mob slice takes its mob away 600 s after it came; a mob killed
//! before that comes back by its own spawner's 360 s, or as the refresh zone around it says
//! ([`crate::mobs`]).
//!
//! Observed (retail captures of the dunwood quests, 22 breaks from the whole cocoon on): the
//! card of the content came 0.10 to 0.21 s after the break (two of a lagging capture 0.6 s), 12
//! mobs and 10 containers. The container stands at the spawner's place with the spawner's turn (8
//! of 8 are turned by -90 degrees against their cocoon). A cocoon came again 60.01 s after it
//! went (`quest_28002`: 417.908 to 477.918 s and 456.571 to 516.586 s). A container's events
//! ended 590 s and 600 s after its card, and it went a tick later (446.653, 456.653 and
//! 456.671 s). It stayed after a player looted it: `m_instancedLootType` 0, `m_aoiRadius` 120 m.
//!
//! No solid: the collision of the cocoon slices holds no body, and four retail players stood
//! 0.49 to 0.64 m from the centre of a whole cocoon, on the ground.
//!
//! The nests. Observed (game paks of build 25810808): the death of a nest turns its spawner on (live
//! count 1) at once. The slice does not take the scorpion away. The nest's own spawner brings the next
//! nest 360 s after the broken one went (a group's area spawner); the nest of a random encounter
//! scene has a point spawner without `m_respawnAfterDeath`, so it does not come again
//! ([`nw_world::spawner_mobs::respawn_of`]).
//!
//! Observed (a retail capture of a Brimstone Sands hunt, 28 breaks): the scorpion's card came 0.12
//! to 0.52 s after the break, 0.1 to 1.0 m from the nest, at level 1; four or five breaks show no
//! scorpion (Unknown why). No scorpion came out of a whole nest. A hit breaks a nest, a spell area's
//! too. A step does not: two nests stayed whole with a player on them, 0.41 m and 0.47 m from their
//! middle, although the slice has a volume of 1 m for players (`ProximityTrigger`) that starts the
//! same death. So that volume is left out here. Inferred: a killed scorpion stays dead, since its
//! spawner goes with the broken nest 4 s after the break.
//!
//! A nest is solid. Observed (game paks): its top entity has a rigid body of filter
//! `DamageableStructure`, which stops a player, with the shape of `hauntedmound2.rnr` (a mound of
//! 2.2 m radius and 1.6 m height) and a stored scale of 0.4, so 0.87 m and 0.64 m. Observed (the same
//! capture): 15 places of players within 0.7 m of 7 nests are 0.42 to 0.69 m high, 0.02 to 0.20 m over
//! the place where a player's round foot stands on that mound; at 0.95 to 1.5 m players stood on the
//! ground. The body stays after the break ([`super::object_solids`]).

use std::sync::Arc;

use nw_content::gathering::InstancedObject;
use nw_messages::RAW_ID_LEN;
use nw_sim_core::Position;
use nw_world::cocoons::{SCORPION_NEST, container_of, is_container};

use super::super::SimWorld;
use super::super::gates::seconds_ms;
use super::{EncounterObjects, StartObject};
use crate::player_content::LevelCocoon;

/// What a container leaves in its looter's loot tracker: every player has loot of its own.
const CONTAINER_LOOT: InstancedObject = InstancedObject {
    loot_type: 0,
    aoi_radius_m: Some(120.0),
};
/// The time from the break to the content.
const OPENS_MS: u64 = 100;
/// How long the mob stays.
const MOB_STAYS_MS: u64 = 600_000;
/// All of a chance.
const CERTAIN_PERCENT: f64 = 100.0;
/// The next one of an object that does not come again.
const NEVER_MS: u64 = u64::MAX;

/// How the mob of a broken object comes and goes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Opening {
    /// The time from the break to the content.
    after_ms: u64,
    /// How long the mob stays; `None` for one that nothing takes away.
    mob_stays_ms: Option<u64>,
    /// A killed mob comes back by its spawn's respawn times.
    mob_comes_back: bool,
}

/// The opening of a cocoon.
const COCOON_OPENING: Opening = Opening {
    after_ms: OPENS_MS,
    mob_stays_ms: Some(MOB_STAYS_MS),
    mob_comes_back: true,
};
/// The opening of a scorpion nest.
const NEST_OPENING: Opening = Opening {
    after_ms: 0,
    mob_stays_ms: None,
    mob_comes_back: false,
};

impl Opening {
    /// The opening of an object of slice `slice`.
    fn of(slice: &str) -> Self {
        if slice == SCORPION_NEST {
            NEST_OPENING
        } else {
            COCOON_OPENING
        }
    }
}

/// One cocoon or nest as this sim runs it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct CocoonRun {
    /// The start object of the cocoon, whole or broken.
    object: Option<u64>,
    /// Its content came out, or could not.
    opened: bool,
    /// What came out and still stands: a scorpion that no one kills outlives its nest.
    contents: Vec<Content>,
    /// When the next one comes.
    due_ms: u64,
}

/// What came out of a cocoon or a nest.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Content {
    Mob { entity: u64, goes_ms: Option<u64> },
    Container { object: u64 },
}

impl StartObject {
    /// Whether every player has loot of its own in it, so it stays when one took its share.
    pub(super) fn is_instanced(&self) -> bool {
        is_container(&self.slice)
    }
}

impl EncounterObjects {
    /// The loot tracker values of the standing start object of id `gde_ref`, when every player
    /// has loot of its own in it.
    pub(in crate::world) fn instanced_loot(
        &self,
        gde_ref: &[u8; RAW_ID_LEN],
    ) -> Option<InstancedObject> {
        self.objects
            .values()
            .any(|object| object.gde_ref == *gde_ref && object.is_instanced())
            .then_some(CONTAINER_LOOT)
    }

    /// Where start object `number` stands, when every player has loot of its own in it.
    pub(in crate::world) fn instanced_place(&self, number: u64) -> Option<Position> {
        self.objects
            .get(&number)
            .filter(|object| object.is_instanced())
            .map(|object| object.position)
    }
}

impl SimWorld {
    /// The cocoons and nests of this sim's cells at `now_ms` (module doc).
    pub(in crate::world) fn tick_cocoons(&mut self, now_ms: u64) {
        let content = Arc::clone(&self.content);
        if content.cocoons.is_empty() || !self.encounter_objects.has_kinds() {
            return;
        }
        let mut runs = std::mem::take(&mut self.encounter_objects.cocoons);
        runs.resize(content.cocoons.len(), CocoonRun::default());
        for (placed, run) in content.cocoons.iter().zip(&mut runs) {
            self.tick_cocoon(placed, run, now_ms);
        }
        self.encounter_objects.cocoons = runs;
    }

    fn tick_cocoon(&mut self, placed: &LevelCocoon, run: &mut CocoonRun, now_ms: u64) {
        let cocoon = &placed.cocoon;
        let [x, y, z] = cocoon.position;
        if !self.owns_position(Position { x, y, z }) {
            self.drop_cocoon(run);
            return;
        }
        run.contents
            .retain(|content| self.keep_content(*content, now_ms));
        match run.object {
            Some(object) if self.encounter_objects.stands(object) => {
                let after_ms = Opening::of(&cocoon.slice).after_ms;
                let opens = self
                    .encounter_objects
                    .broken_at(object)
                    .is_some_and(|(_, broken_ms)| now_ms >= broken_ms.saturating_add(after_ms));
                if opens && !run.opened {
                    run.opened = true;
                    run.contents.extend(self.open_cocoon(placed, now_ms));
                }
            }
            Some(_) => {
                run.object = None;
                run.due_ms = cocoon.respawn_s.map_or(NEVER_MS, |respawn_s| {
                    now_ms.saturating_add(seconds_ms(respawn_s))
                });
            }
            None if now_ms >= run.due_ms => {
                run.object = self.encounter_objects.spawn_turned(
                    &cocoon.slice,
                    cocoon.position,
                    cocoon.turn,
                );
                run.opened = false;
            }
            None => {}
        }
    }

    /// Whether `content` still stands at `now_ms`; a mob whose time ended goes.
    fn keep_content(&mut self, content: Content, now_ms: u64) -> bool {
        match content {
            Content::Mob { entity, goes_ms } => {
                if goes_ms.is_some_and(|goes_ms| now_ms >= goes_ms) {
                    self.remove_gm(&[entity]);
                }
                self.mobs.get(entity).is_some()
            }
            Content::Container { object } => self.encounter_objects.stands(object),
        }
    }

    /// The content of broken cocoon `placed` comes out at `now_ms`; `None` without its rows.
    fn open_cocoon(&mut self, placed: &LevelCocoon, now_ms: u64) -> Option<Content> {
        let cocoon = &placed.cocoon;
        let opening = Opening::of(&cocoon.slice);
        let content = if self
            .dice
            .chance(f64::from(cocoon.mob_percent) / CERTAIN_PERCENT)
        {
            let entity = self
                .mobs
                .spawn_gm(cocoon.mob.clone(), placed.mob_ai.clone(), None);
            if let Some(entity) = entity.filter(|_| !opening.mob_comes_back) {
                self.mobs.hold_gm(entity);
            }
            entity.map(|entity| Content::Mob {
                entity,
                goes_ms: opening
                    .mob_stays_ms
                    .map(|stays_ms| now_ms.saturating_add(stays_ms)),
            })
        } else {
            container_of(&cocoon.slice)
                .and_then(|container| {
                    self.encounter_objects.spawn_turned(
                        container,
                        cocoon.mob.position,
                        cocoon.content_turn,
                    )
                })
                .map(|object| Content::Container { object })
        };
        if content.is_none() {
            tracing::warn!(slice = %cocoon.slice, "the content has no rows of what comes out of a cocoon");
        }
        content
    }

    /// Another sim has the cocoon of `run` now: what stands of it here goes.
    fn drop_cocoon(&mut self, run: &mut CocoonRun) {
        let run = std::mem::take(run);
        if let Some(object) = run.object {
            self.encounter_objects.remove(object);
        }
        for content in run.contents {
            match content {
                Content::Mob { entity, .. } => {
                    self.remove_gm(&[entity]);
                }
                Content::Container { object } => self.encounter_objects.remove(object),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nw_content::town_props::TownProps;
    use nw_messages::{BundleMember, MemberState};
    use nw_world::cocoons::{Cocoon, SMALL_COCOON, SMALL_CONTAINER};
    use nw_world::level_script::SpawnerKind;
    use nw_world::records::SpawnerRespawn;
    use nw_world::refresh_zones::ZoneUse;

    use super::super::super::slots::Slot;
    use super::super::super::tests::{CELL_M, admit_at, table, test_spawn, world_with_spawns};
    use super::*;
    use crate::mobs::RESPAWN_LOOK_MS;

    const NOW: u64 = 10_000;
    const TICK_MS: u64 = 33;
    /// The server time of the test ticks (ms since 2000-01-01).
    const SERVER_MS: u64 = 834_931_103_792;
    /// More than a cocoon has.
    const DEADLY: u32 = 1_000;
    const BROKEN_STAYS_MS: u64 = 600_000;
    const RESPAWN_S: f32 = 60.0;
    const RESPAWN_MS: u64 = 60_000;
    const ALWAYS: f32 = 100.0;
    const NEVER: f32 = 0.0;
    const AT: [f32; 3] = [CELL_M / 2.0, 10.0, 50.0];
    /// The turns of a retail pair (`quest_18030`, 4270.77, 6439.56): the cocoon, and the
    /// container turned by -90 degrees against it.
    const TURN: [f32; 4] = [0.0, 0.0, 0.994_08, 0.108_65];
    const CONTENT_TURN: [f32; 4] = [0.0, 0.0, 0.626_15, 0.779_7];

    /// The members of the small cocoon as the slice's rest states and its vitals row give them:
    /// whole health, no event done.
    const COCOON_MEMBERS: [&str; 9] = [
        "010f01ff446cc00000000000000bb677ab8927c93e0000000000000000ff00446cc00000003f8000004b00001c37446e0000004103b3",
        "02b81701030000000020",
        "050d0103458ef7a045bc0a4416f60098fe7a3682be",
        "0783310103000000",
        "0883310103000000",
        "0983310103000000",
        "0a83310103000000",
        "0b83310103000000",
        "0c83310103000000",
    ];
    /// The small container's (`quest_18030`, 129.686 s).
    const CONTAINER_MEMBERS: [&str; 5] = [
        "010d0103459d863045cace081fca4085668169fbb5",
        "020c010104",
        "0383310103609c00",
        "048331010360b000",
        "0583310103609c00",
    ];
    const CONTAINER_INTERACT: &str = "06b22d010200000000";
    /// The members of the scorpion nest (retail's card, with event 6 as the slice's rest state gives
    /// it: not done).
    const NEST_MEMBERS: [&str; 10] = [
        "010f01ff41d8000000000000000bbacade137df7220000000000000000ff0041d8000000003f8000004b00000429e2f90000003f001b",
        "02b81701030000000020",
        "050d010745e7d1ed45fd4c862dbd007e577ffc97b800",
        "0683310103000000",
        "0aa22c010101",
        "0b83310103000000",
        "0c83310103000000",
        "0d83310103000000",
        "0e83310103000000",
        "0f83310103000000",
    ];

    fn object_table() -> TownProps {
        let row = |asset: &str, slice: &str, members: &[&str]| {
            format!(
                r#"{{"asset": "{asset}", "slice": "{slice}", "members": ["{}"]}}"#,
                members.join("\",\"")
            )
        };
        let mut container = CONTAINER_MEMBERS.to_vec();
        container.push(CONTAINER_INTERACT);
        TownProps::parse(&format!(
            r#"{{"props": [{}, {}, {}]}}"#,
            row(
                "fc16356f893b5426808f5793cc72a0d4",
                SMALL_COCOON,
                &COCOON_MEMBERS
            ),
            row(
                "ef55ed9a067b5d25a89f38ee03243ccd",
                SMALL_CONTAINER,
                &container
            ),
            row(
                "6d3d3eb94f35588f83cb3a637aef830e",
                SCORPION_NEST,
                &NEST_MEMBERS
            ),
        ))
        .expect("table")
    }

    /// A world of `sim-a` with one small cocoon in its cell, whose mob comes out in
    /// `mob_percent` of the breaks.
    fn cocoon_world(mob_percent: f32) -> SimWorld {
        world_with(Cocoon {
            slice: SMALL_COCOON.to_owned(),
            respawn_s: Some(RESPAWN_S),
            mob_percent,
            ..Cocoon::default()
        })
    }

    /// A world of `sim-a` with one scorpion nest in its cell, which comes again after `respawn_s`.
    fn nest_world(respawn_s: Option<f32>) -> SimWorld {
        world_with(Cocoon {
            slice: SCORPION_NEST.to_owned(),
            respawn_s,
            mob_percent: ALWAYS,
            ..Cocoon::default()
        })
    }

    /// A world of `sim-a` with `cocoon` at [`AT`].
    fn world_with(cocoon: Cocoon) -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.encounter_objects = EncounterObjects::build(&object_table());
        let mut content = (*world.content).clone();
        content.cocoons = vec![LevelCocoon {
            cocoon: Cocoon {
                position: AT,
                turn: TURN,
                content_turn: CONTENT_TURN,
                mob: test_spawn(AT[0]),
                ..cocoon
            },
            mob_ai: None,
        }];
        world.content = Arc::new(content);
        tick(&mut world, NOW);
        world
    }

    fn tick(world: &mut SimWorld, now_ms: u64) {
        world.encounter_objects.tick(now_ms, SERVER_MS);
        world.tick_cocoons(now_ms);
    }

    fn cocoon(world: &SimWorld) -> Option<u64> {
        world.encounter_objects.cocoons[0].object
    }

    fn content(world: &SimWorld) -> Option<Content> {
        world.encounter_objects.cocoons[0].contents.last().copied()
    }

    fn members(world: &SimWorld, number: u64, new: bool) -> Vec<BundleMember> {
        world
            .encounter_objects
            .group(number, Slot { new, interest: 0 }, &mut HashMap::new())
            .expect("its states")
            .members
    }

    fn encoded(members: &[BundleMember]) -> Vec<String> {
        members
            .iter()
            .map(|member| hex::encode(member.encode().expect("encodes")))
            .collect()
    }

    /// Breaks the cocoon at `now_ms` and gives it.
    fn break_cocoon(world: &mut SimWorld, now_ms: u64) -> u64 {
        let object = cocoon(world).expect("a cocoon");
        assert!(world.encounter_objects.hurt(object, DEADLY, now_ms));
        object
    }

    /// Retail's 500 cards of a whole cocoon: 94 of 947 health and event 12 done.
    #[test]
    fn a_cocoon_comes_with_retail_s_health_and_first_event() {
        const HEALTH: f32 = 94.0;
        const MAX_HEALTH: f32 = 947.0;
        let world = cocoon_world(ALWAYS);
        let object = cocoon(&world).expect("a cocoon");
        assert!(world.encounter_objects.is_player_target(object));
        let card = members(&world, object, true);
        let vitals = card
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Vitals(vitals) => vitals.slot_0.as_ref(),
                _ => None,
            })
            .expect("vitals");
        assert_eq!(vitals.health_amount, Some(HEALTH));
        assert_eq!(vitals.health_max, Some(MAX_HEALTH));
        let card = encoded(&card);
        assert!(card.contains(&"0c83310103000001".to_owned()), "{card:?}");
        assert!(card.contains(&"0983310103000000".to_owned()), "{card:?}");
        assert_eq!(content(&world), None);
    }

    /// The level's other spawns of the cocoon's vitals row keep their mobs.
    #[test]
    fn a_cocoon_s_vitals_row_takes_no_level_spawn_away() {
        let world = cocoon_world(ALWAYS);
        assert!(world.encounter_objects.player_target_vitals().is_empty());
    }

    /// Retail's break: events 7, 8, 10 and 11 start 0.1 s and event 9 starts 600 s.
    #[test]
    fn a_broken_cocoon_starts_retail_s_events() {
        let mut world = cocoon_world(ALWAYS);
        let object = break_cocoon(&mut world, NOW);
        let sent = members(&world, object, false);
        let started: Vec<(u64, Option<f32>)> = sent
            .iter()
            .filter_map(|member| match &member.state {
                MemberState::DelayedEvent(event) => Some((member.component, event.total_delay_s)),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            [
                (7, Some(0.1)),
                (8, Some(0.1)),
                (10, Some(0.1)),
                (11, Some(0.1)),
                (9, Some(600.0)),
            ]
        );
    }

    #[test]
    fn a_mob_comes_out_after_a_tenth_of_a_second_and_stays_ten_minutes() {
        const AT_COCOON_M: f32 = 0.1;
        let mut world = cocoon_world(ALWAYS);
        break_cocoon(&mut world, NOW);
        tick(&mut world, NOW + OPENS_MS - 1);
        assert_eq!(content(&world), None);
        let came = NOW + OPENS_MS;
        tick(&mut world, came);
        let Some(Content::Mob { entity, .. }) = content(&world) else {
            panic!("a mob: {:?}", content(&world));
        };
        let (at, _) = world.mobs.places(entity).expect("it stands");
        let [x, y, z] = AT;
        assert!(
            at.horizontal_distance(Position { x, y, z }) < AT_COCOON_M,
            "{at:?}"
        );
        tick(&mut world, came + MOB_STAYS_MS - 1);
        assert!(world.mobs.gm_mobs().contains(&entity));
        tick(&mut world, came + MOB_STAYS_MS);
        assert!(world.mobs.gm_mobs().is_empty());
    }

    /// The mob's spawner in both mob slices: `m_respawnAfterDeath` 1, both cooldowns 360 s.
    #[test]
    fn a_killed_mob_comes_back_after_its_spawner_s_six_minutes() {
        const MOB_RESPAWN_S: f32 = 360.0;
        const MOB_RESPAWN_MS: u64 = 360_000;
        let mut world = cocoon_world(ALWAYS);
        let mut player_content = (*world.content).clone();
        player_content.cocoons[0].cocoon.mob.respawn = Some(SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [MOB_RESPAWN_S; 2],
            zone_use: ZoneUse::Refresh,
            zones: Vec::new(),
        });
        world.content = Arc::new(player_content);
        break_cocoon(&mut world, NOW);
        let came = NOW + OPENS_MS;
        tick(&mut world, came);
        let Some(Content::Mob { entity, .. }) = content(&world) else {
            panic!("a mob");
        };
        let mob = world.mobs.get_mut(entity).expect("it stands");
        mob.health.take(mob.health.max());
        world.mobs.died(entity, came);
        let back = came + MOB_RESPAWN_MS;
        world.tick_mobs(back - RESPAWN_LOOK_MS);
        assert_eq!(world.mobs.health(entity), Some(0));
        world.tick_mobs(back.next_multiple_of(RESPAWN_LOOK_MS));
        assert!(world.mobs.health(entity).is_some_and(|health| health > 0));
    }

    /// Retail (`quest_28002`): the cocoon went 600 s after its break and came again 60 s later.
    #[test]
    fn a_broken_cocoon_goes_after_ten_minutes_and_comes_again_whole() {
        let mut world = cocoon_world(ALWAYS);
        let object = break_cocoon(&mut world, NOW);
        tick(&mut world, NOW + OPENS_MS);
        let ends = NOW + BROKEN_STAYS_MS;
        tick(&mut world, ends);
        assert!(world.encounter_objects.stands(object));
        let went = ends + TICK_MS;
        tick(&mut world, went);
        assert_eq!(cocoon(&world), None);
        tick(&mut world, went + RESPAWN_MS - 1);
        assert_eq!(cocoon(&world), None);
        tick(&mut world, went + RESPAWN_MS);
        let next = cocoon(&world).expect("the next cocoon");
        assert!(world.encounter_objects.is_player_target(next));
        break_cocoon(&mut world, went + RESPAWN_MS);
        tick(&mut world, went + RESPAWN_MS + OPENS_MS);
        assert!(content(&world).is_some(), "the next one opens too");
    }

    /// Retail (`quest_18030` card at 129.686 s; `quest_28002` ends).
    #[test]
    fn a_container_stays_after_a_gather_and_goes_ten_minutes_after_its_card() {
        const FIRST_ENDS_MS: u64 = 590_000;
        const LAST_ENDS_MS: u64 = 600_000;
        let mut world = cocoon_world(NEVER);
        break_cocoon(&mut world, NOW);
        let came = NOW + OPENS_MS;
        tick(&mut world, came);
        let Some(Content::Container { object }) = content(&world) else {
            panic!("a container: {:?}", content(&world));
        };
        let card = encoded(&members(&world, object, true));
        for retail in &CONTAINER_MEMBERS[1..] {
            assert!(card.contains(&(*retail).to_owned()), "{retail} in {card:?}");
        }
        let (gde_ref, _) = world.encounter_objects.card_id_of(object).expect("its id");
        assert_eq!(
            world.encounter_objects.instanced_loot(&gde_ref),
            Some(CONTAINER_LOOT)
        );
        world.encounter_objects.gather_started(object);
        world.encounter_objects.gathered(object, came);
        assert_eq!(
            encoded(&members(&world, object, false)),
            [CONTAINER_INTERACT]
        );
        tick(&mut world, came + FIRST_ENDS_MS);
        assert_eq!(
            encoded(&members(&world, object, false)),
            ["0383310103000001", "0583310103000001"]
        );
        tick(&mut world, came + LAST_ENDS_MS);
        assert_eq!(
            encoded(&members(&world, object, false)),
            ["0483310103000001"]
        );
        tick(&mut world, came + LAST_ENDS_MS + TICK_MS);
        assert!(!world.encounter_objects.stands(object));
    }

    /// Retail's nest card: 27 of 27 health and event 6 done, the others not.
    #[test]
    fn a_nest_comes_with_retail_s_health_and_first_event() {
        const HEALTH: u32 = 27;
        let world = nest_world(None);
        let nest = cocoon(&world).expect("a nest");
        assert!(world.encounter_objects.is_player_target(nest));
        assert_eq!(world.encounter_objects.defended_health(nest), Some(HEALTH));
        let card = encoded(&members(&world, nest, true));
        assert!(card.contains(&"0683310103000001".to_owned()), "{card:?}");
        for waits in [
            "0b83310103000000",
            "0c83310103000000",
            "0d83310103000000",
            "0e83310103000000",
            "0f83310103000000",
        ] {
            assert!(card.contains(&waits.to_owned()), "{waits} in {card:?}");
        }
    }

    /// Retail (28 breaks): events 11 and 14 start 0.6 s, 12 starts 0.7 s, 13 starts 4 s, 15 does not
    /// start; the scorpion's card came 0.12 to 0.52 s after the break.
    #[test]
    fn a_hit_opens_a_nest_and_brings_one_scorpion() {
        const RETAIL_LATEST_MS: u64 = 520;
        let mut world = nest_world(None);
        tick(&mut world, NOW + RETAIL_LATEST_MS);
        assert!(world.mobs.gm_mobs().is_empty(), "a whole nest gives none");
        let broken = NOW + RETAIL_LATEST_MS;
        let nest = break_cocoon(&mut world, broken);
        let started: Vec<(u64, Option<f32>)> = members(&world, nest, false)
            .iter()
            .filter_map(|member| match &member.state {
                MemberState::DelayedEvent(event) => Some((member.component, event.total_delay_s)),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            [
                (11, Some(0.6)),
                (14, Some(0.6)),
                (12, Some(0.7)),
                (13, Some(4.0)),
            ]
        );
        for later_ms in (TICK_MS..=RETAIL_LATEST_MS).step_by(33) {
            tick(&mut world, broken + later_ms);
            assert_eq!(world.mobs.gm_mobs().len(), 1, "{later_ms} ms");
        }
    }

    /// Retail: two nests stayed whole with a player 0.41 m and 0.47 m from their middle.
    #[test]
    fn a_player_on_a_nest_does_not_open_it() {
        const PLAYER: u64 = 42;
        let mut world = nest_world(None);
        world
            .admit(&admit_at(PLAYER, AT[0], true), NOW, SERVER_MS)
            .expect("player");
        let nest = cocoon(&world).expect("a nest");
        for later_ms in (TICK_MS..=1_000).step_by(33) {
            tick(&mut world, NOW + later_ms);
        }
        assert!(world.encounter_objects.is_player_target(nest));
        assert_eq!(content(&world), None);
    }

    /// The spawner goes with the broken nest, so a killed scorpion stays dead; an old spawn's
    /// respawn time does not bring it back.
    #[test]
    fn a_killed_scorpion_stays_dead() {
        const RESPAWN_S: f32 = 5.0;
        const LONG_MS: u64 = 60_000;
        let mut world = nest_world(None);
        let mut player_content = (*world.content).clone();
        player_content.cocoons[0].cocoon.mob.respawn = Some(SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [RESPAWN_S; 2],
            zone_use: ZoneUse::None,
            zones: Vec::new(),
        });
        world.content = Arc::new(player_content);
        break_cocoon(&mut world, NOW);
        let came = NOW + TICK_MS;
        tick(&mut world, came);
        let Some(Content::Mob { entity, .. }) = content(&world) else {
            panic!("a scorpion");
        };
        let mob = world.mobs.get_mut(entity).expect("it stands");
        mob.health.take(mob.health.max());
        world.mobs.died(entity, came);
        world.tick_mobs((came + LONG_MS).next_multiple_of(RESPAWN_LOOK_MS));
        assert_eq!(world.mobs.health(entity), Some(0));
    }

    /// Retail: the broken nest's slot stopped a tick after event 13's 4 s. The group's
    /// `m_minRespawnRange` and `m_maxRespawnRange` are 360. The first scorpion stands all the time.
    #[test]
    fn a_group_s_nest_is_whole_again_six_minutes_after_the_broken_one_went() {
        const BROKEN_NEST_STAYS_MS: u64 = 4_000;
        const NEST_RESPAWN_S: f32 = 360.0;
        const NEST_RESPAWN_MS: u64 = 360_000;
        let mut world = nest_world(Some(NEST_RESPAWN_S));
        let nest = break_cocoon(&mut world, NOW);
        tick(&mut world, NOW + TICK_MS);
        let ends = NOW + BROKEN_NEST_STAYS_MS;
        tick(&mut world, ends);
        assert!(world.encounter_objects.stands(nest));
        let went = ends + TICK_MS;
        tick(&mut world, went);
        assert_eq!(cocoon(&world), None);
        tick(&mut world, went + NEST_RESPAWN_MS - 1);
        assert_eq!(cocoon(&world), None);
        let back = went + NEST_RESPAWN_MS;
        tick(&mut world, back);
        assert!(cocoon(&world).is_some(), "the next nest");
        assert_eq!(world.mobs.gm_mobs().len(), 1);
        break_cocoon(&mut world, back);
        tick(&mut world, back + TICK_MS);
        assert_eq!(world.mobs.gm_mobs().len(), 2, "a scorpion of its own");
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        tick(&mut world, back + TICK_MS + TICK_MS);
        assert!(world.mobs.gm_mobs().is_empty(), "both go with the cell");
    }

    /// The nest of `randomencounter_scorplings_16bs_generic`: its spawner has no
    /// `m_respawnAfterDeath`.
    #[test]
    fn a_scene_s_nest_does_not_come_again() {
        const ONE_DAY_MS: u64 = 86_400_000;
        let mut world = nest_world(None);
        break_cocoon(&mut world, NOW);
        for later_ms in [TICK_MS, 4_000, 4_000 + TICK_MS, ONE_DAY_MS] {
            tick(&mut world, NOW + later_ms);
        }
        assert_eq!(cocoon(&world), None);
    }

    #[test]
    fn a_cocoon_and_its_content_go_with_their_cell() {
        let mut world = cocoon_world(ALWAYS);
        let object = break_cocoon(&mut world, NOW);
        tick(&mut world, NOW + OPENS_MS);
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        tick(&mut world, NOW + OPENS_MS + TICK_MS);
        assert!(!world.encounter_objects.stands(object));
        assert!(world.mobs.gm_mobs().is_empty());
    }
}
