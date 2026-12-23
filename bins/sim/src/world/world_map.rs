// SPDX-License-Identifier: AGPL-3.0-or-later
//! The world map points of the whole server: the corrupted breaches and the other open world
//! encounters whose slice names a map type, in the global map data of the slot-2 world entity
//! ([`nw_messages::global_map_data`]).
//!
//! **Observed** (player state study 2026-11-11, 1,171 retail ledgers): the list is the same for
//! every player of a server (808 of 811 ledger pairs less than 10 min apart share the keys with
//! equal values) and goes out whole again at each change (44,522 of 48,328 changes; median 8.2 s
//! apart). A breach point has its slice's map type (8001 to 8009) and its difficulty as its
//! number. Here each sim runs the encounters of its own cells, so each sim stores its own points
//! in the world database and reads every sim's every [`MAP_SYNC_MS`] ([`nw_db::world_map_points`]);
//! a client gets the whole list again when the read list changed. Each layer has its own
//! encounters: a client gets the list of the layer it belongs to, so a sim that all layers share
//! keeps every layer's.
//!
//! **Inferred**: the key of a point is its encounter's index in the open world script (the same
//! on every sim; the retail key rule is Unknown), the flag is set while players fight at it
//! ([`super::dungeon_script::DungeonRun::map_point`]), and a point its sim did not store again in
//! [`MAP_FRESH_MS`] is gone (its sim stopped).

use std::collections::BTreeMap;

use nw_db::{DbError, PgPool, WorldMapPoint, store_world_map_points, world_map_points};
use nw_messages::items::{FIRST_VERSION, FullList};
use nw_messages::{BundleMember, GlobalMapDataState, MapPoint, MessageError};

use nw_bus::{LayerId, Point};

use super::SimWorld;

/// How often a sim stores its points and reads every sim's (Inferred: retail's changes came a
/// median 8.2 s apart).
pub(super) const MAP_SYNC_MS: u64 = 5_000;
/// How long a stored point stays on the list without being stored again: three syncs.
pub(super) const MAP_FRESH_MS: u64 = 3 * MAP_SYNC_MS;

/// The world map as last read, and the sync job state.
#[derive(Debug, Default)]
pub(super) struct WorldMap {
    /// Every sim's points of each layer, by key.
    points: BTreeMap<u16, Vec<WorldMapPoint>>,
    /// Rises with each change of `points`.
    version: u64,
    /// Whether a sync job runs.
    running: bool,
    /// When the next sync is due, sim ms.
    next_sync_ms: u64,
}

/// A sync job: store this sim's points, then read every sim's.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MapJob {
    own: Vec<WorldMapPoint>,
}

/// The result of a [`MapJob`].
#[derive(Debug)]
pub(crate) struct MapDone {
    stored: Result<(), DbError>,
    read: Result<BTreeMap<u16, Vec<WorldMapPoint>>, DbError>,
}

impl MapJob {
    /// Runs the job against the world database for sim `sim` of `layer`; `None` for a sim that
    /// all layers share, which has no points of its own.
    pub(crate) async fn run(self, world: &PgPool, layer: Option<LayerId>, sim: &str) -> MapDone {
        let own = layer.map(LayerId::number);
        let stored = match own {
            Some(layer) => store_world_map_points(world, (layer, sim), &self.own).await,
            None => Ok(()),
        };
        let mut read = world_map_points(world, MAP_FRESH_MS).await;
        if let (Ok(layers), Some(own)) = (&mut read, own) {
            layers.retain(|layer, _| *layer == own);
        }
        MapDone { stored, read }
    }
}

impl WorldMap {
    /// The global map data member a client of `layer` with list version `sent` needs (`None`
    /// while it has not the world entity: the caller sends it first); sets `sent`.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the list cannot be encoded.
    pub(super) fn member_due(
        &self,
        layer: LayerId,
        sent: &mut Option<u64>,
    ) -> Result<Option<BundleMember>, MessageError> {
        if *sent == Some(self.version) {
            return Ok(None);
        }
        *sent = Some(self.version);
        let points = self.points.get(&layer.number());
        GlobalMapDataState {
            points: FullList {
                version: Some(FIRST_VERSION.saturating_add(self.version)),
                elements: points.into_iter().flatten().map(map_point).collect(),
            },
        }
        .member()
        .map(Some)
    }

    /// Takes a job's read list (a failed read keeps the last one).
    fn done(&mut self, done: MapDone) {
        self.running = false;
        if let Err(error) = done.stored {
            tracing::warn!(%error, "world map points not stored");
        }
        match done.read {
            Ok(points) if points != self.points => {
                self.points = points;
                self.version += 1;
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "world map points not read"),
        }
    }
}

/// A stored point as the client's map point.
const fn map_point(point: &WorldMapPoint) -> MapPoint {
    MapPoint {
        key: point.key,
        x: point.x,
        y: point.y,
        kind: point.kind,
        number: point.number,
        flag: point.engaged,
    }
}

impl SimWorld {
    /// The map points of the open world encounters this sim runs ([`Self::runs_here`]): each
    /// shown encounter whose slice names a map type, at its place, with its difficulty (0
    /// without one).
    fn own_map_points(&self) -> Vec<WorldMapPoint> {
        let Some(run) = &self.world_events else {
            return Vec::new();
        };
        run.script()
            .encounters
            .iter()
            .enumerate()
            .filter_map(|(index, encounter)| {
                let kind = encounter.map_type?;
                let [x, y, z] = encounter.position;
                if !self.owns(Point { x, y, z }) {
                    return None;
                }
                let engaged = run.map_point(index)?;
                Some(WorldMapPoint {
                    key: u64::try_from(index).ok()?,
                    x,
                    y,
                    kind,
                    number: encounter.difficulty.unwrap_or_default(),
                    engaged,
                })
            })
            .collect()
    }

    /// The world map sync job due at sim ms `now_ms`: one each [`MAP_SYNC_MS`], never two at
    /// once.
    pub(crate) fn take_map_job(&mut self, now_ms: u64) -> Option<MapJob> {
        if self.world_map.running || now_ms < self.world_map.next_sync_ms {
            return None;
        }
        self.world_map.running = true;
        self.world_map.next_sync_ms = now_ms.saturating_add(MAP_SYNC_MS);
        Some(MapJob {
            own: self.own_map_points(),
        })
    }

    /// Takes the result of a world map sync job: the clients get a changed list at their next
    /// tick.
    pub(crate) fn map_done(&mut self, done: MapDone) {
        self.world_map.done(done);
    }

    /// A world map sync job whose task failed: the next one comes at its time.
    pub(crate) fn map_job_lost(&mut self) {
        self.world_map.running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_messages::GLOBAL_MAP_DATA_COMPONENT;
    use nw_messages::MemberState;

    const NOW_MS: u64 = 1_000;
    const LAYER: LayerId = LayerId::FIRST;
    /// The retail point of the module text (N0 1792695698348).
    const BREACH: WorldMapPoint = WorldMapPoint {
        key: 0x566e_9728_a86a_026c,
        x: 10_836.2,
        y: 5_982.0,
        kind: 8001,
        number: 2,
        engaged: false,
    };

    fn read(points: Vec<WorldMapPoint>) -> MapDone {
        MapDone {
            stored: Ok(()),
            read: Ok(BTreeMap::from([(LAYER.number(), points)])),
        }
    }

    fn body(member: &BundleMember) -> &[u8] {
        match &member.state {
            MemberState::Recorded { body, .. } => body,
            other => panic!("not recorded: {other:?}"),
        }
    }

    #[test]
    fn a_client_gets_the_list_once_and_again_after_a_change() {
        let mut map = WorldMap::default();
        let mut sent = None;
        let first = map
            .member_due(LAYER, &mut sent)
            .expect("encode")
            .expect("first");
        assert_eq!(first.component, GLOBAL_MAP_DATA_COMPONENT);
        assert_eq!(body(&first), [1, 1, 0, 1, 3, 0], "the empty first list");
        assert_eq!(map.member_due(LAYER, &mut sent), Ok(None), "no change");
        map.done(read(vec![BREACH]));
        let changed = map
            .member_due(LAYER, &mut sent)
            .expect("encode")
            .expect("changed");
        assert_eq!(
            body(&changed),
            [
                &[1, 1, 0, 1, 4, 1][..],
                &BREACH.key.to_be_bytes(),
                &BREACH.x.to_be_bytes(),
                &BREACH.y.to_be_bytes(),
                &BREACH.kind.to_be_bytes(),
                &BREACH.number.to_be_bytes(),
                &[0],
            ]
            .concat(),
            "the next version, whole"
        );
        map.done(read(vec![BREACH]));
        assert_eq!(
            map.member_due(LAYER, &mut sent),
            Ok(None),
            "the same list read again"
        );
    }

    #[test]
    fn a_client_gets_the_points_of_its_own_layer() {
        let other = LayerId::try_from(2).expect("a layer");
        let mut map = WorldMap::default();
        map.done(read(vec![BREACH]));
        let list = |layer| {
            let mut sent = None;
            map.member_due(layer, &mut sent)
                .expect("encode")
                .expect("list")
        };
        assert_eq!(body(&list(other)), [1, 1, 0, 1, 4, 0], "an empty list");
        assert_ne!(body(&list(LAYER)), body(&list(other)));
    }

    #[test]
    fn a_failed_read_keeps_the_list() {
        let mut map = WorldMap::default();
        map.done(read(vec![BREACH]));
        map.done(MapDone {
            stored: Ok(()),
            read: Err(DbError::OutOfRange { field: "test" }),
        });
        assert_eq!(map.points[&LAYER.number()], [BREACH]);
        assert_eq!(map.version, 1);
    }

    #[test]
    fn syncs_are_due_every_interval_and_never_two_at_once() {
        let mut world = crate::world::tests::world();
        assert!(world.take_map_job(NOW_MS).is_some());
        assert!(
            world.take_map_job(NOW_MS + MAP_SYNC_MS).is_none(),
            "one runs"
        );
        world.map_done(read(Vec::new()));
        assert!(
            world.take_map_job(NOW_MS + MAP_SYNC_MS - 1).is_none(),
            "not yet"
        );
        assert!(world.take_map_job(NOW_MS + MAP_SYNC_MS).is_some());
        world.map_job_lost();
        assert!(world.take_map_job(NOW_MS + 2 * MAP_SYNC_MS).is_some());
    }
}
