// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spider cocoons ([`nw_world::cocoons`]): each stands as a start object that the players
//! hit. Once it broke, a rat (a wolf from a large one) or a loot container comes out at its place.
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

use std::sync::Arc;

use nw_content::gathering::InstancedObject;
use nw_messages::RAW_ID_LEN;
use nw_sim_core::Position;
use nw_world::cocoons::{container_of, is_container};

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

/// One cocoon as this sim runs it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct CocoonRun {
    /// The start object of the cocoon, whole or broken.
    object: Option<u64>,
    /// Its content came out, or could not.
    opened: bool,
    content: Option<Content>,
    /// When the next one comes.
    due_ms: u64,
}

/// What came out of a cocoon.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Content {
    Mob { entity: u64, goes_ms: u64 },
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
    /// The cocoons of this sim's cells at `now_ms` (module doc).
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
        if let Some(Content::Mob { entity, goes_ms }) = run.content
            && now_ms >= goes_ms
        {
            self.remove_gm(&[entity]);
            run.content = None;
        }
        match run.object {
            Some(object) if self.encounter_objects.stands(object) => {
                let opens = self
                    .encounter_objects
                    .broken_at(object)
                    .is_some_and(|(_, broken_ms)| now_ms >= broken_ms.saturating_add(OPENS_MS));
                if opens && !run.opened {
                    run.opened = true;
                    run.content = self.open_cocoon(placed, now_ms);
                }
            }
            Some(_) => {
                run.object = None;
                run.due_ms = now_ms.saturating_add(seconds_ms(cocoon.respawn_s));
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

    /// The content of broken cocoon `placed` comes out at `now_ms`; `None` without its rows.
    fn open_cocoon(&mut self, placed: &LevelCocoon, now_ms: u64) -> Option<Content> {
        let cocoon = &placed.cocoon;
        let content = if self
            .dice
            .chance(f64::from(cocoon.mob_percent) / CERTAIN_PERCENT)
        {
            self.mobs
                .spawn_gm(cocoon.mob.clone(), placed.mob_ai.clone(), None)
                .map(|entity| Content::Mob {
                    entity,
                    goes_ms: now_ms.saturating_add(MOB_STAYS_MS),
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
        match run.content {
            Some(Content::Mob { entity, .. }) => {
                self.remove_gm(&[entity]);
            }
            Some(Content::Container { object }) => self.encounter_objects.remove(object),
            None => {}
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
    use super::super::super::tests::{CELL_M, table, test_spawn, world_with_spawns};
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
            r#"{{"props": [{}, {}]}}"#,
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
        ))
        .expect("table")
    }

    /// A world of `sim-a` with one small cocoon in its cell, whose mob comes out in
    /// `mob_percent` of the breaks.
    fn cocoon_world(mob_percent: f32) -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.encounter_objects = EncounterObjects::build(&object_table());
        let mut content = (*world.content).clone();
        content.cocoons = vec![LevelCocoon {
            cocoon: Cocoon {
                slice: SMALL_COCOON.to_owned(),
                position: AT,
                turn: TURN,
                content_turn: CONTENT_TURN,
                respawn_s: RESPAWN_S,
                mob: test_spawn(AT[0]),
                mob_percent,
                ..Cocoon::default()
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
        world.encounter_objects.cocoons[0].content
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
