// SPDX-License-Identifier: AGPL-3.0-or-later
//! The loot locks of the level ([`nw_content::loot_locks`]): the lids of the glyph chests, tombs,
//! tarot chests and buried treasures, each a card of its slice on its chest's place.
//!
//! Observed (retail captures, 25 kinds that players opened; `lockplay` of the night run note
//! 2026-12-26):
//!
//! - while a player opens it, its interact state counts one interactor, and none when it stops;
//! - at the end its gatherable is `Depleted`, its interact state goes off, and its delayed events
//!   start with their own delay. Each sends its end when that delay is over;
//! - it closes after its gatherable's respawn time: `Healthy`, its interact state on, and the
//!   delayed events of that way start (the tarot chest's 0.5 s).
//!
//! They are level entities of the stations' list ([`super::crafting::Stations`]), as the level
//! doors are. The players stand against a lock as against a start object
//! ([`super::encounter_roots`]).
//!
//! A lock opens only for a player with its lore pages ([`LootLock::required`]), as the client's
//! interact card says, and the chest under a closed lock is refused.
//!
//! a tomb has a guard ([`LockGuard`]): it comes out as the tomb opens, and goes when its time is over.
//! the encounter that brings it in retail has nothing to see and is not shown. one tomb has one guard
//! at a time (our choice: retail shows no tomb that opened again while its guard lived)

use std::collections::BTreeMap;
use std::sync::Arc;

use nw_content::loot_locks::{LockDelay, LockGuard, LockKind, LootLock, LootLocks};
use nw_messages::position::{PositionInTheWorldReplicatedState, Rotation, WorldPosition};
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DelayedEventState, GatherableControllerState,
    HEALTHY_GATHERABLE, InteractState, MemberState, RAW_ID_LEN,
};
use nw_sim_core::Position;
use nw_world::collision::{Body, SliceState};
use nw_world::collision_index::CollisionIndex;
use nw_world::records::VitalsSpawn;

use super::SimWorld;
use super::crafting::{Station, Stations, dynamic_ref};
use super::encounter_roots::card;
use super::gates::seconds_ms;
use super::town_stations::card_solids_in;
use crate::asset_solids::{ShownSolids, SliceSolids};
use crate::player_content::CAPITAL_ON_POINT_M;

/// Names the ids this server makes for the locks.
const LOCK_NAMESPACE: u64 = 0x6c6f_6f74_6c6f_636b;
/// The end of a delayed event that has run before: only its delay changes.
const DELAY_OVER: DelayedEventState = DelayedEventState {
    total_delay_s: Some(0.0),
    completed: None,
};

/// A change of a lock that is still to come.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Coming {
    DelayStarts { component: u64, delay_s: f32 },
    DelayEnds { component: u64 },
    Closes,
}

/// A lock in the world.
#[derive(Debug, Clone, PartialEq)]
struct LiveLock {
    kind: usize,
    gde_ref: [u8; RAW_ID_LEN],
    gatherable: u32,
    required: Option<String>,
    guards: Vec<LockGuard>,
    place: PositionInTheWorldReplicatedState,
    at: Position,
    state: u8,
}

/// a guard that came out of a lock
#[derive(Debug, Clone, Copy, PartialEq)]
struct Standing {
    lock: u64,
    entity: u64,
    /// when it goes; `None`: nothing takes it away
    goes_ms: Option<u64>,
}

/// The locks of the level, by their slot keys in the stations' list.
#[derive(Debug, Clone, Default)]
pub(super) struct LiveLocks {
    kinds: Vec<LockKind>,
    locks: BTreeMap<u64, LiveLock>,
    /// The changes to come, each with its time and lock.
    coming: Vec<(u64, u64, Coming)>,
    /// the guards to come, each with its time and lock
    called: Vec<(u64, u64, LockGuard)>,
    /// the guards that stand
    standing: Vec<Standing>,
    solids: ShownSolids,
    /// Whether a lock changed since [`Self::solids`] was made.
    stale: bool,
}

/// The station entity of lock `lock` of kind `kind`, the `index`-th of the file; `None` when its
/// members do not read.
fn station(index: usize, lock: &LootLock, kind: &LockKind) -> Option<(Station, LiveLock)> {
    let mut asset = [0; RAW_ID_LEN];
    hex::decode_to_slice(&kind.asset, &mut asset).ok()?;
    let gde_ref = dynamic_ref(LOCK_NAMESPACE, index);
    let read = |text: &String| {
        let bytes = hex::decode(text).ok()?;
        Some(BundleMember::read_from(&bytes).ok()?.0)
    };
    let own = lock.variation.as_ref().map(read);
    let variation = match own {
        Some(member) => Some(member?),
        None => None,
    };
    let [x, y, z] = lock.position;
    let place = PositionInTheWorldReplicatedState {
        position: WorldPosition::from_metres(x, y, z),
        rotation: Some(Rotation::of_quaternion(lock.rotation)),
        scale: None,
    };
    let mut members = vec![
        card(asset, gde_ref),
        BundleMember {
            component: kind.place,
            state: MemberState::Position(place),
        },
    ];
    for text in &kind.members {
        let member = read(text)?;
        let varied = variation
            .as_ref()
            .filter(|own| own.component == member.component);
        members.push(varied.cloned().unwrap_or(member));
    }
    let at = Position { x, y, z };
    let live = LiveLock {
        kind: lock.kind,
        gde_ref,
        gatherable: nw_formats::objectstream::lowercase_crc32(&lock.gatherable),
        required: lock.required.clone(),
        guards: lock.guards.clone(),
        place,
        at,
        state: HEALTHY_GATHERABLE,
    };
    let station = Station {
        gde_ref,
        position: at,
        station_type: String::new(),
        name: Vec::new(),
        members,
    };
    Some((station, live))
}

/// Puts the change `changed` of one component into the spawn members `members`: a viewer that
/// comes later gets every field as it is then.
fn merge(members: &mut Vec<BundleMember>, changed: &BundleMember) {
    let Some(held) = members
        .iter_mut()
        .find(|member| member.component == changed.component)
    else {
        members.push(changed.clone());
        return;
    };
    match (&mut held.state, &changed.state) {
        (MemberState::DelayedEvent(held), MemberState::DelayedEvent(new)) => {
            held.total_delay_s = new.total_delay_s.or(held.total_delay_s);
            held.completed = new.completed.or(held.completed);
        }
        (MemberState::Interact(held), MemberState::Interact(new)) => {
            held.enabled = new.enabled.or(held.enabled);
            held.has_interactors = new.has_interactors.or(held.has_interactors);
        }
        (held, new) => *held = new.clone(),
    }
}

impl LiveLocks {
    /// The locks of `file`, each put into `stations`.
    pub(super) fn build(file: &LootLocks, stations: &mut Stations) -> Self {
        let locks = file
            .locks
            .iter()
            .enumerate()
            .filter_map(|(index, lock)| {
                let made = file
                    .kinds
                    .get(lock.kind)
                    .and_then(|kind| station(index, lock, kind));
                let Some((station, live)) = made else {
                    tracing::warn!(capital = lock.capital, "a loot lock does not read");
                    return None;
                };
                Some((stations.add_level_entity(station), live))
            })
            .collect();
        Self {
            kinds: file.kinds.clone(),
            locks,
            stale: true,
            ..Self::default()
        }
    }

    /// The closed lock with `GdeRef` `gde_ref` within `reach_m` of `position` that a player opens
    /// as gatherable `gatherable`.
    pub(super) fn at(
        &self,
        gde_ref: &[u8; RAW_ID_LEN],
        gatherable: Option<u32>,
        position: Position,
        reach_m: f32,
    ) -> Option<u64> {
        self.locks
            .iter()
            .find(|(_, lock)| {
                lock.gde_ref == *gde_ref
                    && Some(lock.gatherable) == gatherable
                    && lock.state == HEALTHY_GATHERABLE
                    && lock.at.horizontal_distance(position) <= reach_m
            })
            .map(|(number, _)| *number)
    }

    /// Every lock with its `GdeRef`.
    #[cfg(test)]
    pub(super) fn refs(&self) -> Vec<(u64, [u8; RAW_ID_LEN])> {
        self.locks
            .iter()
            .map(|(number, lock)| (*number, lock.gde_ref))
            .collect()
    }

    /// Where lock `number` stands.
    pub(super) fn place_of(&self, number: u64) -> Option<Position> {
        self.locks.get(&number).map(|lock| lock.at)
    }

    /// The achievements that lock `number` asks for.
    pub(super) fn required(&self, number: u64) -> Option<&str> {
        self.locks.get(&number)?.required.as_deref()
    }

    /// Whether a closed lock stands on the chest at `chest`.
    pub(super) fn covers(&self, chest: Position) -> bool {
        let on = |a: f32, b: f32| (a - b).abs() <= CAPITAL_ON_POINT_M;
        self.locks.values().any(|lock| {
            lock.state == HEALTHY_GATHERABLE
                && on(lock.at.x, chest.x)
                && on(lock.at.y, chest.y)
                && on(lock.at.z, chest.z)
        })
    }

    /// A player starts to open lock `number`, or stops.
    fn used(&self, number: u64, started: bool) -> Option<BundleMember> {
        let kind = self.kinds.get(self.locks.get(&number)?.kind)?;
        Some(BundleMember {
            component: kind.interact?,
            state: MemberState::Interact(InteractState {
                enabled: None,
                has_interactors: Some(u32::from(started)),
            }),
        })
    }

    /// Lock `number` was opened at `now_ms` and closes `closed_ms` later: what its viewers get.
    fn opened(&mut self, number: u64, now_ms: u64, closed_ms: u64) -> Vec<BundleMember> {
        self.coming.retain(|(_, lock, _)| *lock != number);
        self.coming
            .push((now_ms.saturating_add(closed_ms), number, Coming::Closes));
        let guards = self.locks.get(&number).map(|lock| lock.guards.clone());
        let called = guards.into_iter().flatten().map(|guard| {
            let comes_ms = now_ms.saturating_add(seconds_ms(guard.after_s));
            (comes_ms, number, guard)
        });
        self.called.extend(called);
        let off = InteractState {
            enabled: Some(false),
            has_interactors: Some(0),
        };
        self.turns(number, DEPLETED_GATHERABLE, off, now_ms, |kind| {
            &kind.opened
        })
    }

    /// Lock `number` takes the gatherable state `state` and the interact state `interact` at
    /// `now_ms`, and the delayed events `delays` picks start.
    fn turns(
        &mut self,
        number: u64,
        state: u8,
        interact: InteractState,
        now_ms: u64,
        delays: impl Fn(&LockKind) -> &[LockDelay],
    ) -> Vec<BundleMember> {
        let Some(lock) = self.locks.get_mut(&number) else {
            return Vec::new();
        };
        let Some(kind) = self.kinds.get(lock.kind) else {
            return Vec::new();
        };
        lock.state = state;
        self.stale = true;
        self.coming.extend(delays(kind).iter().map(|delay| {
            let starts = Coming::DelayStarts {
                component: delay.component,
                delay_s: delay.delay_s,
            };
            (
                now_ms.saturating_add(seconds_ms(delay.after_s)),
                number,
                starts,
            )
        }));
        let gatherable = kind.members.iter().find_map(|text| {
            let bytes = hex::decode(text).ok()?;
            let (member, _) = BundleMember::read_from(&bytes).ok()?;
            matches!(member.state, MemberState::GatherableController(_)).then_some(BundleMember {
                component: member.component,
                state: MemberState::GatherableController(GatherableControllerState {
                    gatherable_state: Some(state),
                }),
            })
        });
        let interact = kind.interact.map(|component| BundleMember {
            component,
            state: MemberState::Interact(interact),
        });
        gatherable.into_iter().chain(interact).collect()
    }

    /// The changes that are due at `now_ms`, each with its lock.
    fn due(&mut self, now_ms: u64) -> Vec<(u64, Vec<BundleMember>)> {
        let mut changes = Vec::new();
        while let Some(at) = self.coming.iter().position(|(due, ..)| *due <= now_ms) {
            let (due_ms, number, coming) = self.coming.swap_remove(at);
            let delayed = |component, state| {
                vec![BundleMember {
                    component,
                    state: MemberState::DelayedEvent(state),
                }]
            };
            let members = match coming {
                Coming::DelayStarts { component, delay_s } => {
                    let ends_ms = due_ms.saturating_add(seconds_ms(delay_s));
                    self.coming
                        .push((ends_ms, number, Coming::DelayEnds { component }));
                    delayed(
                        component,
                        DelayedEventState {
                            total_delay_s: Some(delay_s),
                            completed: None,
                        },
                    )
                }
                Coming::DelayEnds { component } => delayed(component, DELAY_OVER),
                Coming::Closes => {
                    let on = InteractState {
                        enabled: Some(true),
                        has_interactors: None,
                    };
                    self.turns(number, HEALTHY_GATHERABLE, on, due_ms, |kind| &kind.closed)
                }
            };
            changes.push((number, members));
        }
        changes
    }

    /// Makes the solids of the locks again from `solids` when a lock changed.
    fn sync_solids(&mut self, solids: &SliceSolids) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let bodies: Vec<Body> = self
            .locks
            .values()
            .flat_map(|lock| {
                let mut asset = [0; RAW_ID_LEN];
                let state = if lock.state == HEALTHY_GATHERABLE {
                    SliceState::Healthy
                } else {
                    SliceState::Depleted
                };
                let read = self
                    .kinds
                    .get(lock.kind)
                    .is_some_and(|kind| hex::decode_to_slice(&kind.asset, &mut asset).is_ok());
                if read {
                    card_solids_in(solids, asset, &lock.place, state)
                } else {
                    Vec::new()
                }
            })
            .collect();
        self.solids.show(solids, bodies);
    }

    /// The solids of the locks, over the level's ground; `None` without any.
    pub(super) fn solids(&self) -> Option<Arc<CollisionIndex>> {
        self.solids.index().cloned()
    }
}

impl SimWorld {
    /// Player's gather of lock `number` started, or stopped undone.
    pub(super) fn loot_lock_used(&mut self, number: u64, started: bool) {
        if let Some(change) = self.loot_locks.used(number, started) {
            self.change_lock(number, vec![change]);
        }
    }

    /// Player's gather of lock `number` is done at `now_ms`; it closes `closed_ms` later.
    pub(super) fn loot_lock_opened(&mut self, number: u64, now_ms: u64, closed_ms: u64) {
        let changes = self.loot_locks.opened(number, now_ms, closed_ms);
        self.change_lock(number, changes);
    }

    /// The locks' changes that are due at `now_ms`, and their solids.
    pub(super) fn tick_loot_locks(&mut self, now_ms: u64) {
        for (number, changes) in self.loot_locks.due(now_ms) {
            self.change_lock(number, changes);
        }
        self.tick_lock_guards(now_ms);
        self.loot_locks.sync_solids(&self.content.slice_solids);
    }

    /// the guards whose time is over go, and those that are due at `now_ms` come out
    fn tick_lock_guards(&mut self, now_ms: u64) {
        let mut standing = std::mem::take(&mut self.loot_locks.standing);
        standing.retain(|guard| {
            if guard.goes_ms.is_some_and(|goes_ms| now_ms >= goes_ms) {
                self.remove_gm(&[guard.entity]);
            }
            self.mobs.get(guard.entity).is_some()
        });
        let called = std::mem::take(&mut self.loot_locks.called);
        let (due, called) = called.into_iter().partition(|(at_ms, ..)| *at_ms <= now_ms);
        self.loot_locks.called = called;
        for (_, lock, guard) in due {
            let lives = standing.iter().any(|other| {
                let health = self.mobs.health(other.entity);
                other.lock == lock && health.is_some_and(|health| health > 0)
            });
            if !lives {
                standing.extend(self.lock_guard_comes(lock, &guard, now_ms));
            }
        }
        self.loot_locks.standing = standing;
    }

    /// the guard `guard` of lock `lock` comes out at `now_ms`; `None` without its rows. a killed one
    /// does not come back
    fn lock_guard_comes(&mut self, lock: u64, guard: &LockGuard, now_ms: u64) -> Option<Standing> {
        let spawn = VitalsSpawn {
            vitals_id: guard.row.vitals_id,
            category_id: guard.row.category_id,
            level: guard.row.level,
            position: guard.position,
            yaw_rad: guard.yaw_rad,
            territory_ids: guard.territory_ids.clone(),
            ..VitalsSpawn::default()
        };
        let Some(entity) = self.mobs.spawn_gm(spawn, None, None) else {
            tracing::warn!(
                vitals_id = guard.row.vitals_id,
                "no rows for the guard of a lock"
            );
            return None;
        };
        self.mobs.hold_gm(entity);
        Some(Standing {
            lock,
            entity,
            goes_ms: guard
                .stays_s
                .map(|stays_s| now_ms.saturating_add(seconds_ms(stays_s))),
        })
    }

    fn change_lock(&mut self, number: u64, changes: Vec<BundleMember>) {
        if changes.is_empty() {
            return;
        }
        self.stations.change_camp(
            number,
            |members| changes.iter().for_each(|change| merge(members, change)),
            changes.clone(),
        );
    }
}

#[cfg(test)]
mod tests {
    use nw_content::slice_signals::SpawnRow;

    use super::super::tests::{CELL_M, test_spawn, world_with_spawns};
    use super::*;

    const NOW: u64 = 10_000;
    const CLOSES_MS: u64 = 60_000;
    /// the fire tomb of `enc_worldevent_fm_1617`: 1.5 s, then 360, 10 and 10 s
    const AFTER_S: f32 = 1.5;
    const AFTER_MS: u64 = 1_500;
    const STAYS_S: f32 = 380.0;
    const STAYS_MS: u64 = 380_000;
    const AT: f32 = CELL_M / 2.0;

    /// a world with one tomb, and its number
    fn tomb_world() -> (SimWorld, u64) {
        let mob = test_spawn(AT);
        let file = LootLocks {
            kinds: vec![LockKind {
                asset: hex::encode([7; RAW_ID_LEN]),
                place: 1,
                ..LockKind::default()
            }],
            locks: vec![LootLock {
                position: mob.position,
                rotation: [0.0, 0.0, 0.0, 1.0],
                guards: vec![LockGuard {
                    after_s: AFTER_S,
                    stays_s: Some(STAYS_S),
                    row: SpawnRow {
                        vitals_id: mob.vitals_id,
                        category_id: mob.category_id,
                        level: mob.level,
                    },
                    position: mob.position,
                    yaw_rad: 0.0,
                    territory_ids: Vec::new(),
                }],
                ..LootLock::default()
            }],
        };
        let mut world = world_with_spawns(Vec::new());
        world.loot_locks = LiveLocks::build(&file, &mut world.stations);
        let [(number, _)] = world.loot_locks.refs()[..] else {
            panic!("one tomb stands");
        };
        (world, number)
    }

    /// retail (52 guards): 1.50 to 1.61 s after the tomb opened
    #[test]
    fn a_guard_comes_out_of_an_opened_tomb_and_goes_when_nobody_kills_it() {
        let (mut world, tomb) = tomb_world();
        world.tick_loot_locks(NOW);
        assert!(world.mobs.gm_mobs().is_empty(), "the tomb is closed");
        world.loot_lock_opened(tomb, NOW, CLOSES_MS);
        world.tick_loot_locks(NOW + AFTER_MS - 1);
        assert!(world.mobs.gm_mobs().is_empty());
        let came = NOW + AFTER_MS;
        world.tick_loot_locks(came);
        assert_eq!(world.mobs.gm_mobs().len(), 1);
        world.tick_loot_locks(came + STAYS_MS - 1);
        assert_eq!(world.mobs.gm_mobs().len(), 1);
        world.tick_loot_locks(came + STAYS_MS);
        assert!(world.mobs.gm_mobs().is_empty());
    }

    #[test]
    fn a_tomb_that_opens_again_has_a_new_guard_only_when_the_first_is_dead() {
        let (mut world, tomb) = tomb_world();
        let opens = |world: &mut SimWorld, now_ms: u64| {
            world.loot_lock_opened(tomb, now_ms, CLOSES_MS);
            world.tick_loot_locks(now_ms + AFTER_MS);
            world.mobs.gm_mobs()
        };
        let first = opens(&mut world, NOW);
        let [guard] = first[..] else {
            panic!("one guard: {first:?}");
        };
        let again = NOW + CLOSES_MS;
        assert_eq!(opens(&mut world, again), first, "it still stands");
        let mob = world.mobs.get_mut(guard).expect("it stands");
        mob.health.take(mob.health.max());
        world.mobs.died(guard, again + AFTER_MS);
        let both = opens(&mut world, again + CLOSES_MS);
        assert_eq!(both.len(), 2, "its body and the next one");
    }
}
