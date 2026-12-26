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

use std::collections::BTreeMap;
use std::sync::Arc;

use nw_content::loot_locks::{LockDelay, LockKind, LootLock, LootLocks};
use nw_messages::position::{PositionInTheWorldReplicatedState, Rotation, WorldPosition};
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DelayedEventState, GatherableControllerState,
    HEALTHY_GATHERABLE, InteractState, MemberState, RAW_ID_LEN,
};
use nw_sim_core::Position;
use nw_world::collision::{Body, SliceState};
use nw_world::collision_index::CollisionIndex;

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
    place: PositionInTheWorldReplicatedState,
    at: Position,
    state: u8,
}

/// The locks of the level, by their slot keys in the stations' list.
#[derive(Debug, Clone, Default)]
pub(super) struct LiveLocks {
    kinds: Vec<LockKind>,
    locks: BTreeMap<u64, LiveLock>,
    /// The changes to come, each with its time and lock.
    coming: Vec<(u64, u64, Coming)>,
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
        self.loot_locks.sync_solids(&self.content.slice_solids);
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
