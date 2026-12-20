// SPDX-License-Identifier: AGPL-3.0-or-later
//! The respawn points inside an expedition (retail ledgers with a 946 and a 1938).
//!
//! Observed:
//!
//! - The points are the level's landmarks of type 0 with no data and no radius: the 9 of
//!   `nw_dungeon_everfall_00` are retail's entrance and shrine points to 0.01 m, and so are
//!   points of `nw_dungeon_brimstonesands_00`, `nw_dungeon_greatcleave_00` and
//!   `nw_dungeon_shattermtn_00` ([`respawn_landmarks`]).
//! - A point's id is an entity id of the run, not of the level: the same shrine had a new id in
//!   each run, and its tag bits (`id & 7`) were 0, 2, 4 or 6, never a capital's 3
//!   ([`point_id`]).
//! - The player's home point list becomes one point, kind 10 ([`DUNGEON_POINT_KIND`]), when
//!   the player comes near it, with no message of the client: one retail run added its
//!   points with the player at 8.57 m, 6.3 m and 8.6 m and not at 10.2 m in 3.5 s or at 9.2 m
//!   ([`DUNGEON_POINT_REACH_M`]). A later point takes the place of the earlier one, and the
//!   list after the arrival is still the open world's.
//! - A 1938 that names the point lands the player on it (0 to 0.8 m, 30 to 35 ms later); the
//!   state then names the point as used, and its cooldown ends 30 s after the respawn
//!   ([`DUNGEON_POINT_COOLDOWN_MS`]).
//! - A trial on the open world level has its points too. In the retail ledger
//!   `quest_28002-SQ-The-Blind-Seraph` (`QuestSeraphim`, the 1635 of `NewWorld_VitaeEterna` at
//!   863.235 s) three 1938s named a point of the run (tag bits 0) and landed the player at
//!   4879.51 5202.16 97.49 (936.135 s, 1104.979 s, 1204.310 s): the open world's landmark at
//!   4879.506 5202.161 97.497.
//! - A trial on a level of its own lands on its level's points too. In the retail ledger
//!   `quest_18025-To-Face-the-End-1` (`NW_Trial_DW_Dracula`) six 1938s named point
//!   4584054247708029058 and landed at 1249.69 899.21 252.99 (704.855 s to 1423.307 s), one named
//!   7970898861074515323 and landed at 1248.88 899.83 253.04 (1586.770 s): the level's two
//!   landmarks at 1249.687 899.206 253.0 and 1248.860 899.829 253.746.
//! - A run's points are the level's points in the frame (`WorldBounds`) of the mode's map
//!   ([`SimWorld::respawns_of`]). Data (build 25810808, every mode with
//!   `DungeonRespawnsPermitted`): every point of a level of its own lies in its frame; of the
//!   open world's 20 points, each of its 14 trials' 96 m frames holds one and Ebonscale's frame
//!   the other 6.
//!
//! Inferred: the entrance point (`@Respawn_EntranceName`) is the point nearest the spot where
//! the group appears; the others are shrines (`@Respawn_ShrineName`).

use bevy_ecs::entity::Entity;
use nw_messages::NS_PER_MS;
use nw_messages::items::FullList;
use nw_messages::travel_states::{HomePoint, PlayerHomeState, home_point_id};
use nw_sim_core::Position;
use nw_world::records::WorldFile;
use uuid::Uuid;

use super::travel::{SINGLE_POINT, entity_ref};
use super::{Body, Player, SimWorld, Vitals};
use nw_content::instances::InstanceMode;

/// The home point kind of a respawn point inside an instance (Observed: 120 of 120 retail
/// instance points).
pub(super) const DUNGEON_POINT_KIND: u32 = 10;
/// How near the player comes before a point becomes its home point (horizontal metres;
/// module text: added at 8.6 m, not at 9.2 m).
pub(super) const DUNGEON_POINT_REACH_M: f32 = 9.0;
/// A point's cooldown after a respawn at it (Observed: a retail run at 181.010 s, the
/// cooldown end 30.01 s after the 1938).
pub(super) const DUNGEON_POINT_COOLDOWN_MS: u64 = 30_000;
/// The name of the entrance point (Observed).
pub(super) const ENTRANCE_POINT_NAME: &[u8] = b"@Respawn_EntranceName";
/// The name of a shrine point (Observed).
pub(super) const SHRINE_POINT_NAME: &[u8] = b"@Respawn_ShrineName";
/// The landmark type of the respawn points (Observed, module text).
const RESPAWN_LANDMARK_TYPE: u8 = 0;
/// The tag bits of an entity id: a run's point never has a capital's tag (module text).
const TAG_BITS: u64 = 0b111;
/// Spreads the run and the point index over the id bits (the 64-bit golden ratio).
const INDEX_SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;

/// The respawn point landmarks of `level` (module text).
pub(crate) fn respawn_landmarks(level: &WorldFile) -> Vec<[f32; 3]> {
    level
        .landmarks
        .iter()
        .filter(|landmark| {
            landmark.landmark_type == RESPAWN_LANDMARK_TYPE
                && landmark.landmark_data.is_empty()
                && landmark.radius == 0.0
        })
        .map(|landmark| landmark.position)
        .collect()
}

/// The id of point `index` of run `instance`: new in each run, with tag bits 0 (module text).
fn point_id(instance: Uuid, index: usize) -> u64 {
    let (high, low) = instance.as_u64_pair();
    let index = u64::try_from(index).unwrap_or(u64::MAX).wrapping_add(1);
    (high ^ low ^ index.wrapping_mul(INDEX_SPREAD)).wrapping_mul(INDEX_SPREAD) & !TAG_BITS
}

/// One respawn point of a run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DungeonPoint {
    /// Its id (the 1938's and the home point's entity).
    pub(super) id: u64,
    /// Where a respawn lands.
    pub(super) position: [f32; 3],
    /// The point where the group appears.
    pub(super) entrance: bool,
}

impl DungeonPoint {
    /// Its home point name.
    pub(super) const fn name(&self) -> &'static [u8] {
        if self.entrance {
            ENTRANCE_POINT_NAME
        } else {
            SHRINE_POINT_NAME
        }
    }

    fn horizontal_distance(&self, at: Position) -> f32 {
        let [x, y, _] = self.position;
        (x - at.x).hypot(y - at.y)
    }
}

/// The respawn points of a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DungeonRespawns {
    points: Vec<DungeonPoint>,
}

impl DungeonRespawns {
    /// The points `landmarks` of run `instance` whose group appears at `entry` (module text).
    pub(crate) fn of(landmarks: &[[f32; 3]], entry: Option<[f32; 3]>, instance: Uuid) -> Self {
        let entrance = entry.and_then(|[x, y, _]| {
            landmarks
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let a = (a[0] - x).hypot(a[1] - y);
                    let b = (b[0] - x).hypot(b[1] - y);
                    a.total_cmp(&b)
                })
                .map(|(index, _)| index)
        });
        Self {
            points: landmarks
                .iter()
                .enumerate()
                .map(|(index, &position)| DungeonPoint {
                    id: point_id(instance, index),
                    position,
                    entrance: entrance == Some(index),
                })
                .collect(),
        }
    }

    /// The run has no points.
    pub(crate) fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// The point a player at `at` reaches: the nearest within [`DUNGEON_POINT_REACH_M`].
    pub(super) fn reached(&self, at: Position) -> Option<DungeonPoint> {
        self.points
            .iter()
            .map(|point| (point, point.horizontal_distance(at)))
            .filter(|(_, distance)| *distance <= DUNGEON_POINT_REACH_M)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(point, _)| *point)
    }

    /// The point where the group appears.
    pub(super) fn entrance(&self) -> Option<DungeonPoint> {
        self.points.iter().find(|point| point.entrance).copied()
    }
}

/// A player's home point inside the run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ReachedPoint {
    /// The point.
    pub(super) point: DungeonPoint,
    /// Unix ms when its cooldown ends; 0 for none.
    pub(super) cooldown_end_ms: u64,
    /// The player respawned at it.
    pub(super) used: bool,
}

/// The home point state of a player whose point inside the expedition is `reached`: that point
/// alone, kind [`DUNGEON_POINT_KIND`], named as used after a respawn at it (module text).
pub(super) fn dungeon_home_state(version: u64, reached: ReachedPoint) -> PlayerHomeState {
    let point = reached.point;
    let id = home_point_id(point.id, SINGLE_POINT);
    PlayerHomeState {
        home_points: Some(FullList {
            version: Some(version),
            elements: vec![HomePoint {
                entity: entity_ref(point.id),
                name: point.name().to_vec(),
                position: point.position,
                cooldown_ns: DUNGEON_POINT_COOLDOWN_MS.saturating_mul(NS_PER_MS),
                cooldown_end_ns: reached.cooldown_end_ms.saturating_mul(NS_PER_MS),
                kind: DUNGEON_POINT_KIND,
                flag: false,
                extra: 0,
                id: id.clone(),
                index: SINGLE_POINT,
            }],
        }),
        home_point_id: reached.used.then_some(id),
    }
}

impl SimWorld {
    /// The respawn points of run `instance` of `mode` on this sim's level: the level's points
    /// in the frame of the mode's map (module text); none when the mode has no respawns.
    pub(super) fn respawns_of(&self, mode: &InstanceMode, instance: Uuid) -> DungeonRespawns {
        let Some(map) = mode
            .map_of(self.settings.level.folder)
            .filter(|_| mode.respawns)
        else {
            return DungeonRespawns::default();
        };
        let landmarks: Vec<[f32; 3]> = self
            .content
            .dungeon_landmarks
            .iter()
            .copied()
            .filter(|&[x, y, _]| map.frames(x, y))
            .collect();
        let entry = map.teleports.first().map(|teleport| teleport.position);
        DungeonRespawns::of(&landmarks, entry, instance)
    }

    /// Each living player near a respawn point of the running expedition gets it as its home
    /// point (module text).
    pub(super) fn reach_dungeon_points(&mut self) {
        let Some(run) = &self.instance_run else {
            return;
        };
        if run.respawns.is_empty() {
            return;
        }
        let mut query = self.world.query::<(&mut Player, &Body, &Vitals)>();
        for (mut player, body, vitals) in query.iter_mut(&mut self.world) {
            if vitals.health.is_dead() {
                continue;
            }
            if let Some(point) = run.respawns.reached(body.motion.position()) {
                player.travel.reach_dungeon_point(point);
            }
        }
    }

    /// Where the dead player `entity` respawns inside the running expedition: at its home point
    /// there, else at the entrance point (Inferred: retail's respawn before the first point is
    /// Unknown); `None` outside an expedition with respawn points.
    pub(super) fn dungeon_respawn(&mut self, entity: Entity) -> Option<Position> {
        let run = self.instance_run.as_ref()?;
        if run.respawns.is_empty() {
            return None;
        }
        let entrance = run.respawns.entrance();
        let cooldown_end_ms = self.unix_ms().saturating_add(DUNGEON_POINT_COOLDOWN_MS);
        let mut player = self.world.get_mut::<Player>(entity)?;
        let [x, y, z] = player
            .travel
            .use_dungeon_point(cooldown_end_ms)
            .or_else(|| entrance.map(|point| point.position))?;
        Some(Position { x, y, z })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entrance and two shrines of `nw_dungeon_everfall_00` (module text).
    const ENTRANCE: [f32; 3] = [956.0, 577.0, 317.0];
    const SHRINE: [f32; 3] = [820.76, 636.0, 317.03];
    const FAR_SHRINE: [f32; 3] = [701.02, 485.33, 325.19];
    /// A spot where the group appears, nearest the entrance.
    const ENTRY: [f32; 3] = [960.0, 560.0, 317.0];

    fn at(x: f32, y: f32) -> Position {
        Position { x, y, z: 0.0 }
    }

    fn points(instance: u128) -> DungeonRespawns {
        DungeonRespawns::of(
            &[SHRINE, ENTRANCE, FAR_SHRINE],
            Some(ENTRY),
            Uuid::from_u128(instance),
        )
    }

    #[test]
    fn a_point_is_reached_within_its_reach_and_the_nearest_wins() {
        let points = points(1);
        let [x, y, _] = SHRINE;
        assert_eq!(
            points.reached(at(x + 8.6, y)).map(|point| point.position),
            Some(SHRINE),
            "added at 8.6 m"
        );
        assert!(points.reached(at(x + 9.2, y)).is_none(), "not at 9.2 m");
        assert!(points.reached(at(x + 10.2, y)).is_none(), "not at 10.2 m");
    }

    #[test]
    fn the_point_nearest_the_entry_is_the_entrance() {
        let points = points(1);
        let [x, y, _] = ENTRANCE;
        let entrance = points.reached(at(x, y)).expect("entrance");
        assert!(entrance.entrance);
        assert_eq!(entrance.name(), ENTRANCE_POINT_NAME);
        let [x, y, _] = SHRINE;
        assert_eq!(
            points.reached(at(x, y)).expect("shrine").name(),
            SHRINE_POINT_NAME
        );
    }

    #[test]
    fn each_run_gives_its_points_new_ids_that_are_never_capital_tags() {
        let first = points(1);
        let second = points(2);
        let [x, y, _] = SHRINE;
        let id = first.reached(at(x, y)).expect("point").id;
        assert_ne!(Some(id), second.reached(at(x, y)).map(|point| point.id));
        for point in &first.points {
            assert_eq!(point.id & TAG_BITS, 0);
        }
        assert_eq!(first.entrance().map(|point| point.position), Some(ENTRANCE));
    }
}
