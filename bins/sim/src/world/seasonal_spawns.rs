// SPDX-License-Identifier: AGPL-3.0-or-later
//! The seasonal spawn groups of the open world ([`nw_world::seasonal_spawns`]): while a group's
//! schedule is open ([`SimWorld::schedule_open`]: the game data's dates, a remote config
//! override, or a game master's `!schedule <schedule id> <hours>`), the sim keeps the group's
//! live count of its slice standing at places picked at random among the group's locations, as
//! start objects ([`super::encounter_roots::EncounterObjects`]). An object a player gathered
//! goes, and the group spawns another at a free place after its respawn time. When the schedule
//! closes, the group's objects go.
//!
//! **Observed** (game paks of build 25810808, own retail capture of 2026-11-30): each territory
//! has one `WintConv_Activity_LostPresent_SpawnGroup_Standard_*` area spawner with about 100 to
//! 160 locations, a live count (105 for Monarch's Bluffs), a respawn range of 180 s, spawn on
//! enable and maintain population; it spawns `winterconv_activity_lostpresent_standard_00`, the
//! gatherable `LostPresent00`. Retail sent a present as its own entity with a card of that slice
//! at one of the Windsward group's locations (0.00 m off), and no card of it came again after its
//! gather.
//!
//! **Inferred**: the schedule of a group is this server's switch: the retail slices hold no
//! schedule constraint, and retail showed the presents on 2026-11-30. A sim keeps the share of a
//! group's live count that its share of the group's locations gives. A gathered present goes at
//! once (its slice's own delayed event was not timed).
//!
//! # Gimmick spawn groups (explosive barrels)
//!
//! The same file's gimmick groups ([`nw_world::seasonal_spawns::GimmickSpawnGroup`]) have no
//! schedule: the sim keeps their live count standing all the time, by the same rule
//! ([`SimWorld::keep_group`]). Each barrel is a start object with retail's own members that
//! takes the players' hits and breaks (the barrel rows of the encounter objects file,
//! `DEFENDED_OBJECTS` of [`super::encounter_roots`]: its card, health, break and end).
//!
//! **Observed** (own retail capture of 2026-11-30, the pirate shore camp of Monarch's Bluffs):
//! - A barrel is its own entity with the card of `gimmick_static_pirate_explosive_barrel_10_12mb06`
//!   (asset `0fe19e4f...`), a position, three vitals states (`Explosive_Barrel_10_12MB06`, level
//!   10, 48 health), two damage receivers and two delayed events (3648112.30 s at 6852.78,
//!   2314.38, the group's location at -2.22, 28.38; 17 such places, none at the capital). Its
//!   place is the location's, height too (the raw height 4445 there is 42.44 m, the capital's
//!   42 m and the location's 0.44 m).
//! - One hit of the player broke each of 10 barrels (3648140.07 s to 3648515.80 s).
//! - 3.04 s to 3.07 s after that hit (10 of 10) came the card of
//!   `gimmick_static_pirate_explosive_barrel_explosion` (asset `5d758eab...`) at the barrel's
//!   place: a position with no turn on component 1 (`010d0101...`), a delayed event of 0.1 s on
//!   component 2 (`02833101032e6600`) that completed 0.08 s later, and one of 2 s on component
//!   4 (`0483310103400000`; 3648143.135 s).
//! - The level has two vitals spawns of the barrel at the group's capital; no barrel stood there.
//!
//! **Inferred**: the barrel's 3.0 s delayed event is the fuse ([`FUSE_MS`]); the explosion's row
//! hits the players in its radius as a hit of the barrel ([`SimWorld::land_area_impact`]).
//!
//! **Unknown**: whether the explosion hurts mobs and other barrels (the capture holds the hits
//! on the own player only, and the player took none).
//!
//! # Free-for-all chest groups (cursed doubloon chests)
//!
//! The same file's free-for-all chest groups have no schedule: the sim keeps their live count of
//! cursed doubloon chests standing all the time, by the same rule
//! ([`SimWorld::keep_ffa_chests`]). A chest is a start object; a player without the
//! free-for-all flag cannot gather it (`GatherRefusal::NoFfaFlag` of [`super::gathering`]: its
//! gatherable is `IsFFARestricted`), its gather rolls its variant's loot table, and it goes in the
//! tick after its gather ([`super::encounter_roots`]).
//!
//! **Observed** (game paks and data of build 25810808): the 35 capitals of
//! `WorldEvent_SpawnGroup_PVPDoubloonChest_*` stand in territory 10 (Cutlass Keys) and in the
//! free-for-all areas 9120 and 9202 to 9208 (`IsFFA`); each has one area spawner of
//! `master_lootcontainer_pvp` (27, "Cursed Stash") or `master_lootcontainer_pvp_large` (8,
//! "Cursed Hoard"). The spawner of `_419218286` has a live count of 5, a respawn range of 600 to
//! 900 s and 10 locations. Retail removed a chest in the tick after its gather
//! (`FFA_CursedStashAndEliteDoubloonCache` 108.886 s).
//!
//! **Inferred**: a gathered chest comes back by its spawner's respawn range: the chest goes, so
//! no node is left to grow back by the gatherable row's `MinRespawnRate` and `MaxRespawnRate`
//! (900 and 1000 s). No capture shows a new chest at a location after a gather.
//!
//! **Unknown**: the places of the `10ws_DoubloonChestPvP_Medium` chest (no spawner of the paks
//! spawns its variant).

use std::collections::HashMap;
use std::sync::Arc;

use nw_ai::data::DelayedEvent;
use nw_sim_core::{Damage, Position, mob_hit};
use nw_world::seasonal_spawns::{GimmickExplosion, GimmickSpawnGroup, SeasonalSpawnGroup};

use crate::combat::AttackOutcome;

use super::SimWorld;
use super::mob_shot::ImpactSlice;

/// Milliseconds in one second.
const MS_PER_SECOND: f32 = 1_000.0;
/// The time between two looks at the groups.
const CHECK_INTERVAL_MS: u64 = 1_000;
/// The time from the hit that breaks a gimmick object to its explosion (module doc: the
/// object's 3.0 s delayed event; retail's explosion card came 3.04 s to 3.07 s after the hit).
const FUSE_MS: u64 = 3_000;

/// The seasonal spawn groups as this sim runs them, in the order of the content's groups.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct SeasonalRuns {
    groups: Vec<GroupRun>,
    /// When the groups were last looked at.
    checked_at_ms: Option<u64>,
    /// The gimmick groups' runs, in the order of the content's; `None` before their first tick.
    gimmicks: Option<Vec<GimmickRun>>,
    /// When the gimmick groups were last kept at their live count.
    gimmicks_kept_at_ms: Option<u64>,
    /// The free-for-all chest groups' runs, in the order of the content's.
    ffa_chests: Vec<GroupRun>,
}

/// One gimmick group's run.
#[derive(Debug, Clone, Default, PartialEq)]
struct GimmickRun {
    run: GroupRun,
    /// Its broken objects, until they go.
    fuses: Vec<Fuse>,
}

/// A broken gimmick object: it explodes [`FUSE_MS`] after its break.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fuse {
    object: u64,
    at: Position,
    explodes_ms: u64,
    exploded: bool,
}

/// One group's run.
#[derive(Debug, Clone, Default, PartialEq)]
struct GroupRun {
    /// The start object standing at each taken location (the location's index in the group).
    standing: HashMap<usize, u64>,
    /// When each spawn it owes is due.
    due_ms: Vec<u64>,
    /// The content had no object of its slice at the last spawn (said once in the log).
    slice_missing: bool,
}

impl SimWorld {
    /// Runs the seasonal spawn groups at `now_ms` (module doc). Only the open world has them.
    pub(super) fn tick_seasonal_spawns(&mut self, now_ms: u64) {
        if self.is_tutorial() || self.settings.instance_role {
            return;
        }
        if self
            .seasonal
            .checked_at_ms
            .is_some_and(|at_ms| now_ms < at_ms.saturating_add(CHECK_INTERVAL_MS))
        {
            return;
        }
        self.seasonal.checked_at_ms = Some(now_ms);
        let content = Arc::clone(&self.content);
        let unix_ms = self.unix_now_ms();
        let groups = &content.seasonal_spawns.groups;
        self.seasonal
            .groups
            .resize_with(groups.len(), GroupRun::default);
        for (index, group) in groups.iter().enumerate() {
            let mut run = std::mem::take(&mut self.seasonal.groups[index]);
            if self.schedule_open(&group.schedule, unix_ms) {
                self.keep_group(group, &mut run, now_ms);
            } else {
                for number in run.standing.values() {
                    self.encounter_objects.remove(*number);
                }
                run = GroupRun::default();
            }
            self.seasonal.groups[index] = run;
        }
        self.keep_ffa_chests(&content.seasonal_spawns.ffa_chests, now_ms);
    }

    /// Keeps the free-for-all chest groups `groups` at their live count at `now_ms` (module
    /// doc): they have no schedule. The open world builds its start objects table in its first
    /// tick: the groups wait for it, as a spawn before it finds no object of their slice.
    fn keep_ffa_chests(&mut self, groups: &[SeasonalSpawnGroup], now_ms: u64) {
        if groups.is_empty() || !self.encounter_objects.has_kinds() {
            return;
        }
        let mut runs = std::mem::take(&mut self.seasonal.ffa_chests);
        runs.resize_with(groups.len(), GroupRun::default);
        for (group, run) in groups.iter().zip(&mut runs) {
            self.keep_group(group, run, now_ms);
        }
        self.seasonal.ffa_chests = runs;
    }

    /// Runs the gimmick spawn groups at `now_ms` (module doc): a broken object explodes and
    /// goes, and each group is kept at its live count. Gives the hits of the explosions. Only
    /// the open world has them.
    pub(super) fn tick_gimmick_spawns(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        if self.is_tutorial() || self.settings.instance_role {
            return Vec::new();
        }
        let content = Arc::clone(&self.content);
        let groups = &content.seasonal_spawns.gimmicks;
        if groups.is_empty() {
            return Vec::new();
        }
        let mut runs = match self.seasonal.gimmicks.take() {
            Some(runs) => runs,
            // The open world builds its start objects table in its first tick, after this
            // call: the runs start at the first look that has the table, as the level spawns
            // that get no mob are named by the table's objects.
            None if !self.encounter_objects.has_kinds() => return Vec::new(),
            None => self.start_gimmicks(groups),
        };
        let keep = self
            .seasonal
            .gimmicks_kept_at_ms
            .is_none_or(|at_ms| now_ms >= at_ms.saturating_add(CHECK_INTERVAL_MS));
        if keep {
            self.seasonal.gimmicks_kept_at_ms = Some(now_ms);
        }
        let mut hits = Vec::new();
        for (group, run) in groups.iter().zip(&mut runs) {
            hits.extend(self.burn_fuses(group, run, now_ms));
            if keep {
                self.keep_group(&group.spawns, &mut run.run, now_ms);
            }
        }
        self.seasonal.gimmicks = Some(runs);
        hits
    }

    /// The runs of the gimmick groups `groups`, none standing yet: the level spawns at their
    /// capitals, and those of their objects' vitals ids, get no mob from now on
    /// ([`crate::mobs::Mobs::set_area_groups`]).
    ///
    /// **Observed** (local bot stack, 2026-12-01, bot ledger at 27.175 s): with the runs
    /// started before the table was built, the table named no vitals id, and the two level
    /// spawns of the boat landing (6766.87, 2175.18) went out as mobs with a creature's card.
    fn start_gimmicks(&mut self, groups: &[GimmickSpawnGroup]) -> Vec<GimmickRun> {
        self.mobs.set_area_groups(
            groups.iter().map(|group| place(group.capital)).collect(),
            self.encounter_objects.player_target_vitals(),
        );
        vec![GimmickRun::default(); groups.len()]
    }

    /// The broken objects of `group` at `now_ms`: one that broke since the last look gets its
    /// fuse, and one whose fuse ran out explodes. Gives the hits of the explosions.
    fn burn_fuses(
        &mut self,
        group: &GimmickSpawnGroup,
        run: &mut GimmickRun,
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        for object in run.run.standing.values() {
            if run.fuses.iter().any(|fuse| fuse.object == *object) {
                continue;
            }
            if let Some((at, broken_ms)) = self.encounter_objects.broken_at(*object) {
                run.fuses.push(Fuse {
                    object: *object,
                    at,
                    explodes_ms: broken_ms.saturating_add(FUSE_MS),
                    exploded: false,
                });
            }
        }
        let mut hits = Vec::new();
        for fuse in &mut run.fuses {
            if fuse.exploded || now_ms < fuse.explodes_ms {
                continue;
            }
            fuse.exploded = true;
            if let Some(explosion) = &group.explosion {
                hits.extend(self.explode(explosion, fuse.object, fuse.at, now_ms));
            }
        }
        run.fuses
            .retain(|fuse| !fuse.exploded || self.encounter_objects.stands(fuse.object));
        hits
    }

    /// The explosion `explosion` of gimmick object `object` at `at` at `now_ms`: its entity
    /// spawns with no turn and its row hits the creatures in its radius, never a player.
    /// Observed: in two retail captures (a camp, 10 blasts; a barrel quest, blasts 3.1 s after
    /// a melee break) the player took no hit from a blast, and each blast's hits on creatures
    /// came as `DamageDealt` of the player.
    fn explode(
        &mut self,
        explosion: &GimmickExplosion,
        object: u64,
        at: Position,
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        let delayed_events: Vec<DelayedEvent> = explosion
            .delayed_events
            .iter()
            .map(|event| DelayedEvent {
                component: event.component,
                delay_s: event.delay_s,
            })
            .collect();
        let impact = ImpactSlice {
            asset: explosion.asset,
            ownership_component: explosion.ownership_component,
            position_component: explosion.position_component,
            delayed_events: &delayed_events,
            lasts_ms: None,
        };
        self.spawn_impact_slice(&impact, (at, None), now_ms);
        let mut hits = Vec::new();
        if let Some((attack, _)) = self.hit_source(object)
            && let Some(row) = self
                .combat
                .data
                .mob_attack(&explosion.table, &explosion.row)
        {
            let blast = (f64::from(mob_hit(&attack, 0.0).amount) * row.coefficient).round() as u32;
            if blast > 0 {
                for mob in self.living_mobs_within(at, explosion.radius_m) {
                    if let Some((damage, left)) = self
                        .mobs
                        .get_mut(mob)
                        .map(|m| (m.health.take(blast), m.health.current()))
                    {
                        tracing::debug!(mob, attacker = object, amount = blast, left, "mob hurt");
                        let outcome = match damage {
                            Damage::Killed => {
                                self.mobs.died(mob, now_ms);
                                AttackOutcome::Killed { target: mob }
                            }
                            Damage::Hurt | Damage::AlreadyDead => AttackOutcome::Hit {
                                target: mob,
                                amount: blast,
                            },
                        };
                        hits.push(outcome);
                    }
                }
            }
        }
        hits
    }

    /// Keeps open group `group` at this sim's share of its live count at `now_ms`: an object
    /// that went owes a spawn after the group's respawn time, and every other object the share
    /// lacks spawns at once (the first look, and each look after the sim's cells grew). An
    /// object at a location this sim does not own goes: that cell's sim keeps it.
    ///
    /// **Observed** (local bot stack, 2026-12-01): a sim's first tick runs before the director
    /// gives it its cells, so its first look at a group owns no location. A rule that spawned
    /// the whole share only at the first look left every group that is open at the start (the
    /// gimmick groups) empty for the sim's whole run.
    fn keep_group(&mut self, group: &SeasonalSpawnGroup, run: &mut GroupRun, now_ms: u64) {
        let own: Vec<usize> = group
            .locations
            .iter()
            .enumerate()
            .filter(|(_, location)| self.owns_position(place(location.position)))
            .map(|(index, _)| index)
            .collect();
        let wanted = own_share(group.live_count, own.len(), group.locations.len());
        run.standing.retain(|index, number| {
            let kept = own.contains(index);
            if !kept {
                self.encounter_objects.remove(*number);
            }
            kept
        });
        let before = run.standing.len();
        run.standing
            .retain(|_, number| self.encounter_objects.stands(*number));
        for _ in run.standing.len()..before {
            let wait_ms = self.respawn_wait_ms(group);
            run.due_ms.push(now_ms.saturating_add(wait_ms));
        }
        run.due_ms.retain(|due_ms| now_ms < *due_ms);
        let lacking = wanted.saturating_sub(run.standing.len() + run.due_ms.len());
        let mut free: Vec<usize> = own
            .into_iter()
            .filter(|index| !run.standing.contains_key(index))
            .collect();
        let mut first_place = None;
        let mut spawned = 0_usize;
        while spawned < lacking && !free.is_empty() {
            let pick = self
                .dice
                .below(u32::try_from(free.len()).unwrap_or(u32::MAX));
            let index = free.swap_remove(usize::try_from(pick).unwrap_or_default());
            let location = &group.locations[index];
            let object =
                self.encounter_objects
                    .spawn(&group.slice, location.position, location.yaw_deg);
            let Some(number) = object else {
                if !run.slice_missing {
                    tracing::warn!(slice = %group.slice, "the content has no object of a spawn group's slice");
                }
                run.slice_missing = true;
                break;
            };
            run.slice_missing = false;
            run.standing.insert(index, number);
            first_place.get_or_insert(location.position);
            spawned += 1;
        }
        if let Some(first_place) = first_place {
            tracing::info!(
                group = %group.name,
                slice = %group.slice,
                spawned,
                standing = run.standing.len(),
                wanted,
                ?first_place,
                "spawn group objects spawned"
            );
        }
    }

    /// The time to a group's next spawn after one of its objects went: a roll in its respawn
    /// range.
    fn respawn_wait_ms(&mut self, group: &SeasonalSpawnGroup) -> u64 {
        let [shortest, longest] = group.respawn_s.map(seconds_ms);
        let spread = u32::try_from(longest.saturating_sub(shortest)).unwrap_or(u32::MAX);
        shortest.saturating_add(u64::from(self.dice.below(spread.saturating_add(1))))
    }
}

/// The position of place `at`.
const fn place(at: [f32; 3]) -> Position {
    let [x, y, z] = at;
    Position { x, y, z }
}

/// `seconds` in whole milliseconds, at least 0.
fn seconds_ms(seconds: f32) -> u64 {
    // A respawn time of some minutes.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a respawn time of some minutes, at least 0"
    )]
    let ms = (seconds.max(0.0) * MS_PER_SECOND).round() as u64;
    ms
}

/// The share of `live_count` that `own` of a group's `total` locations give, rounded, and no
/// more than the own locations.
fn own_share(live_count: u32, own: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let live = usize::try_from(live_count).unwrap_or(usize::MAX);
    let share = live.saturating_mul(own).saturating_add(total / 2) / total;
    share.min(own)
}

#[cfg(test)]
mod tests {
    use nw_content::town_props::TownProps;
    use nw_world::seasonal_spawns::{SeasonalSpawns, SpawnLocation};

    use nw_messages::{BundleMember, MemberState, ServerMessage};
    use nw_reflect::Envelope;
    use nw_world::seasonal_spawns::ExplosionEvent;

    use super::super::encounter_roots::EncounterObjects;
    use super::super::encounter_roots::tests::{
        BARREL_HEALTH, BARREL_SLICE, SMALL_CURSED_CHEST, barrel_table, cursed_chest_table,
    };
    use super::super::tests::{CELL_M, connection, join, table, test_spawn, world_with_spawns};
    use super::*;
    use crate::combat::AttackRefusal;
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::mob_entity;
    use crate::world::Vitals;

    const SCHEDULE: &str = "EventWinter";
    const SLICE: &str = "slices/holiday/winterconvergence/activities/lostpresent/winterconv_activity_lostpresent_standard_00.dynamicslice";
    const NOW: u64 = 10_000;
    const ONE_HOUR: u64 = 1;
    const LIVE: u32 = 2;
    const LOCATIONS: usize = 4;
    const RESPAWN_S: f32 = 180.0;
    const RESPAWN_MS: u64 = 180_000;

    /// The retail present row of the start object table (build 25810808, capture of 2026-11-30).
    fn present_table() -> TownProps {
        TownProps::parse(
            r#"{"props": [{"asset": "62ae29535cc35d65900665ee3dc089bf",
                "slice": "slices/holiday/winterconvergence/activities/lostpresent/winterconv_activity_lostpresent_standard_00.dynamicslice",
                "members": ["010e010101", "020d010346127d5f4522857c15e5008190800ca683",
                    "030c010104", "0583310103000000", "078b22010100"]}]}"#,
        )
        .expect("table")
    }

    /// A world of `sim-a` with one group of [`LOCATIONS`] places in its cell and [`LIVE`]
    /// objects alive.
    fn winter_world() -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.encounter_objects = EncounterObjects::build(&present_table());
        let mut content = (*world.content).clone();
        content.seasonal_spawns = SeasonalSpawns::of([SeasonalSpawnGroup {
            schedule: SCHEDULE.to_owned(),
            name: "Presents".to_owned(),
            slice: SLICE.to_owned(),
            live_count: LIVE,
            respawn_s: [RESPAWN_S, RESPAWN_S],
            locations: cell_locations(),
        }]);
        world.content = Arc::new(content);
        world
    }

    /// [`LOCATIONS`] places a metre apart in the cell of `sim-a`.
    fn cell_locations() -> Vec<SpawnLocation> {
        (0..LOCATIONS)
            .map(|index| {
                #[allow(clippy::cast_precision_loss, reason = "an index below four")]
                let step = index as f32;
                SpawnLocation {
                    position: [CELL_M / 2.0 + step, 10.0, 50.0],
                    yaw_deg: 0.0,
                }
            })
            .collect()
    }

    /// The objects standing for `run`, in number order.
    fn numbers(run: &GroupRun) -> Vec<u64> {
        let mut numbers: Vec<u64> = run.standing.values().copied().collect();
        numbers.sort_unstable();
        numbers
    }

    fn standing(world: &SimWorld) -> Vec<u64> {
        numbers(&world.seasonal.groups[0])
    }

    /// The respawn range of the test chest group, seconds and milliseconds: retail's spawner
    /// range (`worldevent_spawngroup_pvpdoubloonchest_419218286`).
    const CHEST_RESPAWN_S: [f32; 2] = [600.0, 900.0];
    const CHEST_RESPAWN_MS: [u64; 2] = [600_000, 900_000];

    /// A world of `sim-a` with one group of the small cursed doubloon chest of [`LOCATIONS`]
    /// places in its cell and [`LIVE`] chests alive; the start objects table is built when
    /// `built`.
    fn chest_world(built: bool) -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        let (slice, chest_table) = cursed_chest_table(SMALL_CURSED_CHEST);
        if built {
            world.encounter_objects = EncounterObjects::build(&chest_table);
        }
        let mut content = (*world.content).clone();
        content.seasonal_spawns.ffa_chests = vec![SeasonalSpawnGroup {
            schedule: String::new(),
            name: "AreaSpawner".to_owned(),
            slice: slice.to_owned(),
            live_count: LIVE,
            respawn_s: CHEST_RESPAWN_S,
            locations: cell_locations(),
        }];
        world.content = Arc::new(content);
        world
    }

    fn chests(world: &SimWorld) -> Vec<u64> {
        numbers(&world.seasonal.ffa_chests[0])
    }

    #[test]
    fn a_free_for_all_chest_group_stands_with_no_schedule_and_respawns_by_its_spawner() {
        let mut world = chest_world(true);
        world.tick_seasonal_spawns(NOW);
        let first = chests(&world);
        assert_eq!(first.len(), 2, "the live count, with no schedule open");
        assert!(
            first
                .iter()
                .all(|number| world.encounter_objects.stands(*number))
        );
        // A player gathers one: it goes in the next tick, and another comes in the spawner's
        // respawn range.
        world.encounter_objects.gathered(first[0], NOW);
        world.encounter_objects.tick(NOW + 1, 0);
        let gathered = NOW + CHECK_INTERVAL_MS;
        world.tick_seasonal_spawns(gathered);
        assert_eq!(chests(&world), vec![first[1]]);
        let [shortest, longest] = CHEST_RESPAWN_MS;
        world.tick_seasonal_spawns(gathered + shortest - CHECK_INTERVAL_MS);
        assert_eq!(chests(&world).len(), 1, "not before the shortest respawn");
        world.tick_seasonal_spawns(gathered + longest);
        let second = chests(&world);
        assert_eq!(second.len(), 2, "back by the longest respawn");
        assert!(!second.contains(&first[0]), "a new chest");
    }

    #[test]
    fn a_free_for_all_chest_group_waits_for_the_start_objects_table() {
        let mut world = chest_world(false);
        world.tick_seasonal_spawns(NOW);
        assert!(world.seasonal.ffa_chests.is_empty(), "no table, no run");
        world.encounter_objects =
            EncounterObjects::build(&cursed_chest_table(SMALL_CURSED_CHEST).1);
        world.tick_seasonal_spawns(NOW + CHECK_INTERVAL_MS);
        assert_eq!(chests(&world).len(), 2, "the live count");
        assert!(!world.seasonal.ffa_chests[0].slice_missing);
    }

    #[test]
    fn a_group_keeps_its_live_count_while_its_schedule_is_open() {
        let mut world = winter_world();
        world.tick_seasonal_spawns(NOW);
        assert!(standing(&world).is_empty(), "a closed schedule spawns none");
        let unix_ms = world.unix_now_ms();
        world.open_schedule(SCHEDULE, ONE_HOUR, unix_ms);
        let opened = NOW + CHECK_INTERVAL_MS;
        world.tick_seasonal_spawns(opened);
        let first = standing(&world);
        assert_eq!(
            first.len(),
            2,
            "the live count stands when the schedule opens"
        );
        assert!(
            first
                .iter()
                .all(|number| world.encounter_objects.stands(*number))
        );
        // A player gathers one: it goes, and another comes after the respawn time.
        world.encounter_objects.gathered(first[0], opened);
        let gathered = opened + CHECK_INTERVAL_MS;
        world.tick_seasonal_spawns(gathered);
        assert_eq!(standing(&world), vec![first[1]]);
        world.tick_seasonal_spawns(gathered + RESPAWN_MS - CHECK_INTERVAL_MS);
        assert_eq!(standing(&world).len(), 1, "not before the respawn time");
        world.tick_seasonal_spawns(gathered + RESPAWN_MS);
        let second = standing(&world);
        assert_eq!(second.len(), 2);
        assert!(!second.contains(&first[0]), "a new object");
        // The schedule closes: every object of the group goes.
        world.open_schedule(SCHEDULE, 0, unix_ms);
        world.tick_seasonal_spawns(gathered + RESPAWN_MS + CHECK_INTERVAL_MS);
        assert!(standing(&world).is_empty());
        assert!(
            second
                .iter()
                .all(|number| !world.encounter_objects.stands(*number))
        );
    }

    #[test]
    fn a_group_open_before_the_sim_has_its_cells_fills_up_when_they_come() {
        let mut world = winter_world();
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        let unix_ms = world.unix_now_ms();
        world.open_schedule(SCHEDULE, ONE_HOUR, unix_ms);
        world.tick_seasonal_spawns(NOW);
        assert!(standing(&world).is_empty(), "no cell, no object");
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.tick_seasonal_spawns(NOW + CHECK_INTERVAL_MS);
        assert_eq!(standing(&world).len(), 2, "the live count");
    }

    /// The capital of the test gimmick group, where the level has its spawn.
    const CAPITAL_X: f32 = CELL_M / 2.0;
    /// `gimmick_static_pirate_explosive_barrel_10_12mb06.dynamicslice` and its explosion (asset
    /// GUIDs of build 25810808).
    const BARREL_ASSET: [u8; 16] = [
        0x0f, 0xe1, 0x9e, 0x4f, 0x7a, 0x29, 0x57, 0x8c, 0xb5, 0xb0, 0x60, 0x15, 0xce, 0xab, 0x6b,
        0x53,
    ];
    const EXPLOSION_ASSET: [u8; 16] = [
        0x5d, 0x75, 0x8e, 0xab, 0x1c, 0x54, 0x51, 0xf2, 0xb6, 0xaf, 0xb3, 0xa2, 0x72, 0x76, 0xad,
        0xca,
    ];
    /// The retail explosion's radius and its states: the position on 1, a delayed event of
    /// 0.1 s on 2 and one of 2 s on 4.
    const EXPLOSION_RADIUS_M: f32 = 5.0;
    const EXPLOSION_POSITION: u64 = 1;
    const EXPLOSION_EVENTS: [(u64, f32); 2] = [(2, 0.1), (4, 2.0)];
    /// The live count, locations and respawn time of the test gimmick group.
    const BARRELS: u32 = 2;
    const BARREL_PLACES: usize = 3;
    const BARREL_RESPAWN_S: f32 = 8.0;
    const BARREL_RESPAWN_MS: u64 = 8_000;
    /// The first location is this far east of the capital, and each next one a metre more.
    const FIRST_PLACE_M: f32 = 10.0;
    /// The time of one sim tick.
    const TICK_MS: u64 = 33;
    /// A second level spawn of the barrel's vitals id stands this far east of the capital (an
    /// encounter's barrel entry).
    const ENCOUNTER_M: f32 = 40.0;
    /// The barrel's last delayed event ends this long after its break (retail: 3.5 s).
    const END_MS: u64 = 3_500;
    /// The server time of the test ticks (ms since 2000-01-01).
    const SERVER_MS: u64 = 834_931_103_792;
    /// A light sword swing of the test combat rows.
    const LIGHT: &str = "1H_Sword_Attack1";

    /// A world of `sim-a` with the level spawn of a gimmick group at its capital and one more of
    /// its vitals id [`ENCOUNTER_M`] east of it, the group
    /// with [`BARREL_PLACES`] locations in the cell, and player 1 at the second location. The
    /// barrel is retail's row, its vitals named as the level spawn's (the test world's rows).
    fn barrel_world() -> SimWorld {
        let spawn = test_spawn(CAPITAL_X);
        let barrel_vitals = Some((spawn.vitals_id, spawn.level));
        let mut world = world_with_spawns(vec![spawn, test_spawn(CAPITAL_X + ENCOUNTER_M)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.encounter_objects = EncounterObjects::build(&barrel_table(barrel_vitals));
        join(&mut world, 1, CAPITAL_X + FIRST_PLACE_M + 1.0);
        let mut content = (*world.content).clone();
        content.seasonal_spawns.gimmicks = vec![GimmickSpawnGroup {
            capital: [CAPITAL_X, 10.0, 50.0],
            asset: BARREL_ASSET,
            level: nw_world::seasonal_spawns::ROW_LEVEL,
            spawns: SeasonalSpawnGroup {
                schedule: String::new(),
                name: "Barrels".to_owned(),
                slice: BARREL_SLICE.to_owned(),
                live_count: BARRELS,
                respawn_s: [BARREL_RESPAWN_S, BARREL_RESPAWN_S],
                locations: (0..BARREL_PLACES)
                    .map(|index| {
                        // Three places a metre apart.
                        #[allow(clippy::cast_precision_loss, reason = "an index below three")]
                        let step = index as f32;
                        SpawnLocation {
                            position: [CAPITAL_X + FIRST_PLACE_M + step, 10.0, 50.0],
                            yaw_deg: 0.0,
                        }
                    })
                    .collect(),
            },
            explosion: Some(GimmickExplosion {
                slice: "explosion.dynamicslice".to_owned(),
                asset: EXPLOSION_ASSET,
                table: TEST_MOB_TABLE.to_owned(),
                row: TEST_MOB_ROW.to_owned(),
                radius_m: EXPLOSION_RADIUS_M,
                ownership_component: None,
                position_component: Some(EXPLOSION_POSITION),
                delayed_events: EXPLOSION_EVENTS
                    .iter()
                    .map(|(component, delay_s)| ExplosionEvent {
                        component: *component,
                        delay_s: *delay_s,
                    })
                    .collect(),
            }),
        }];
        world.content = Arc::new(content);
        world
    }

    fn barrels(world: &SimWorld) -> Vec<u64> {
        let runs = world.seasonal.gimmicks.as_ref().expect("gimmick runs");
        let mut numbers: Vec<u64> = runs[0].run.standing.values().copied().collect();
        numbers.sort_unstable();
        numbers
    }

    fn player_health(world: &mut SimWorld) -> u32 {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get::<Vitals>(entity)
            .expect("vitals")
            .health
            .current()
    }

    /// The states of the explosion entities that stand: (component, state) of each.
    fn explosions(world: &SimWorld) -> Vec<Vec<BundleMember>> {
        world
            .live_shots
            .iter()
            .filter_map(|shot| world.stations.members(shot.number))
            .filter(|members| {
                members.iter().any(|member| {
                    matches!(&member.state, MemberState::GdeMetadata(card)
                        if card.asset.is_some_and(|asset| asset.id == EXPLOSION_ASSET))
                })
            })
            .map(<[BundleMember]>::to_vec)
            .collect()
    }

    /// One tick of the start objects and the gimmick groups at `now_ms`: the explosions' hits.
    fn step(world: &mut SimWorld, now_ms: u64) -> Vec<AttackOutcome> {
        world.encounter_objects.tick(now_ms, SERVER_MS);
        world.tick_gimmick_spawns(now_ms)
    }

    #[test]
    fn a_gimmick_group_fills_up_when_the_sim_gets_its_cells_after_the_first_tick() {
        let mut world = barrel_world();
        let table_built = std::mem::take(&mut world.encounter_objects);
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        // The first tick: no start objects table yet and no cell.
        step(&mut world, NOW);
        assert!(
            world.seasonal.gimmicks.is_none(),
            "no run without the table"
        );
        world.encounter_objects = table_built;
        step(&mut world, NOW + CHECK_INTERVAL_MS);
        assert!(
            barrels(&world).is_empty(),
            "no object in a cell of another sim"
        );
        // The director gives the sim its cells: the whole share stands at the next look.
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        step(&mut world, NOW + 2 * CHECK_INTERVAL_MS);
        let standing = barrels(&world);
        assert_eq!(standing.len(), 2, "the live count");
        assert!(
            world.mobs.get(mob_entity(0)).is_none() && world.mobs.get(mob_entity(1)).is_none(),
            "the table names the vitals id of the level spawns that get no mob"
        );
        // The sim loses its cells: its objects go, and they owe no spawn.
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        step(&mut world, NOW + 3 * CHECK_INTERVAL_MS);
        assert!(barrels(&world).is_empty());
        assert!(
            standing
                .iter()
                .all(|number| !world.encounter_objects.stands(*number))
        );
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        step(&mut world, NOW + 4 * CHECK_INTERVAL_MS);
        assert_eq!(barrels(&world).len(), 2, "at once, with no respawn wait");
    }

    #[test]
    fn a_gimmick_group_keeps_its_live_count_at_its_locations_and_none_at_its_capital() {
        let mut world = barrel_world();
        assert!(world.mobs.get(mob_entity(0)).is_some(), "the level spawn");
        assert!(world.mobs.get(mob_entity(1)).is_some());
        step(&mut world, NOW);
        assert!(
            world.mobs.get(mob_entity(0)).is_none(),
            "no object stands at the capital"
        );
        assert!(
            world.mobs.get(mob_entity(1)).is_none(),
            "a level spawn of the barrel's vitals id is no mob at any place"
        );
        let standing = barrels(&world);
        assert_eq!(standing.len(), 2, "the live count");
        let targets: HashMap<u64, Position> = world
            .encounter_objects
            .player_targets()
            .map(|(number, at, _)| (number, at))
            .collect();
        for barrel in &standing {
            let at = targets.get(barrel).expect("a barrel that takes hits");
            let east_m = at.x - CAPITAL_X - FIRST_PLACE_M;
            assert!(
                (0.0..3.0).contains(&east_m) && east_m.fract() == 0.0,
                "{at:?}"
            );
            assert_eq!(
                world.encounter_objects.slice_of(*barrel),
                Some(BARREL_SLICE),
                "a start object of the group's slice"
            );
        }
        assert_eq!(
            world.object_places().len(),
            2,
            "an attack meets each barrel"
        );
        // The cells come again: the level spawn still gets no mob.
        world.mobs.set_cells(|_| true);
        assert!(world.mobs.get(mob_entity(0)).is_none());
    }

    #[test]
    fn a_barrel_a_player_breaks_explodes_after_its_fuse_and_another_comes() {
        let mut world = barrel_world();
        step(&mut world, NOW);
        let first = barrels(&world);
        let full = player_health(&mut world);
        let card = world
            .encounter_objects
            .card_id_of(first[0])
            .expect("the barrel's id");
        // A player's hit lands on the barrel, and the player gets its 2071.
        let lit = NOW + TICK_MS;
        world.take_messages();
        let hit = world.attack(&connection(1), first[0], LIGHT, lit);
        let Ok(AttackOutcome::Hit { target, amount }) = hit else {
            panic!("{hit:?}");
        };
        assert_eq!(target, first[0]);
        assert_eq!(
            world.encounter_objects.defended_health(first[0]),
            Some(BARREL_HEALTH.saturating_sub(amount)),
            "the barrel lost the hit's health"
        );
        let dealt: Vec<nw_messages::combat::DamageDealtMsg> = world
            .take_messages()
            .iter()
            .flat_map(|outgoing| &outgoing.envelopes)
            .filter_map(|bytes| {
                match ServerMessage::from_envelope(&Envelope::decode(bytes).expect("envelope")) {
                    Some(Ok(ServerMessage::DamageDealt(dealt))) => Some(dealt),
                    _ => None,
                }
            })
            .collect();
        let [dealt] = dealt.try_into().expect("one 2071");
        assert_eq!((dealt.raw_16, dealt.u64_c), card, "it names the barrel");
        assert_eq!(dealt.items.len(), 1, "one damage item, as retail");
        // The test world's hit may be weaker than a retail one: the barrel breaks now.
        world.encounter_objects.hurt(first[0], BARREL_HEALTH, lit);
        assert_eq!(
            world
                .encounter_objects
                .broken_at(first[0])
                .map(|(_, ms)| ms),
            Some(lit)
        );
        assert_eq!(
            world.object_places().len(),
            1,
            "a broken barrel is no target"
        );
        assert!(matches!(
            world.attack(&connection(1), first[0], LIGHT, lit),
            Err(AttackRefusal::TargetDead)
        ));
        assert!(
            step(&mut world, lit + FUSE_MS - 1).is_empty(),
            "not before the fuse ran out"
        );
        assert!(explosions(&world).is_empty());
        assert_eq!(player_health(&mut world), full);
        // The fuse ran out: the explosion's entity, with retail's states, and no hit on the
        // player in its radius (retail captures: no player took a blast hit).
        let hits = step(&mut world, lit + FUSE_MS);
        assert!(hits.is_empty(), "no hit on the player: {hits:?}");
        assert_eq!(player_health(&mut world), full);
        let [explosion] = explosions(&world).try_into().expect("one explosion");
        let states: Vec<(u64, Option<f32>)> = explosion
            .iter()
            .filter_map(|member| match &member.state {
                MemberState::DelayedEvent(event) => Some((member.component, event.total_delay_s)),
                MemberState::Position(position) => {
                    assert!(position.rotation.is_none(), "retail sent no turn");
                    Some((member.component, None))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            [(EXPLOSION_POSITION, None), (2, Some(0.1)), (4, Some(2.0))]
        );
        // Retail's own bytes of the two delayed events (3648143.135 s).
        let sent: Vec<String> = explosion
            .iter()
            .filter(|member| matches!(member.state, MemberState::DelayedEvent(_)))
            .map(|member| hex::encode(member.encode().expect("encodes")))
            .collect();
        assert_eq!(sent, ["02833101032e6600", "0483310103400000"]);
        assert_eq!(explosion.len(), 4, "the card and retail's three states");
        assert!(
            step(&mut world, lit + FUSE_MS + TICK_MS).is_empty(),
            "one explosion"
        );
        // The barrel stays to the end of its last event, then goes; another comes after the
        // respawn time.
        step(&mut world, lit + END_MS - 1);
        assert!(world.encounter_objects.stands(first[0]));
        step(&mut world, lit + END_MS);
        let gone = lit + END_MS + TICK_MS;
        step(&mut world, gone);
        assert!(!world.encounter_objects.stands(first[0]));
        let noticed = gone + CHECK_INTERVAL_MS;
        step(&mut world, noticed);
        assert_eq!(barrels(&world), vec![first[1]]);
        step(&mut world, noticed + BARREL_RESPAWN_MS - 1);
        assert_eq!(barrels(&world).len(), 1, "not before the respawn time");
        step(&mut world, noticed + BARREL_RESPAWN_MS + CHECK_INTERVAL_MS);
        let second = barrels(&world);
        assert_eq!(second.len(), 2);
        assert!(!second.contains(&first[0]), "a new barrel");
    }

    #[test]
    fn a_sim_keeps_the_share_of_the_live_count_of_its_locations() {
        assert_eq!(own_share(105, 159, 159), 105);
        assert_eq!(own_share(105, 80, 159), 53);
        assert_eq!(own_share(105, 0, 159), 0);
        assert_eq!(own_share(3, 2, 4), 2, "no more than its own locations");
        assert_eq!(own_share(1, 0, 0), 0);
    }
}
