// SPDX-License-Identifier: AGPL-3.0-or-later
//! The live world map points of the whole server (world migration 0055), for each layer (0092):
//! each sim stores the points of its own cells ([`store_world_map_points`]) and reads every fresh
//! point ([`world_map_points`]), so the clients of a layer get one list on every sim, as retail
//! sends one list for the whole server (player state study 2026-11-11: 808 of 811 retail ledger
//! pairs less than 10 minutes apart share the keys with equal values).

use std::collections::BTreeMap;

use sqlx::PgPool;

use crate::error::DbError;
use crate::progression::{from_column, to_column};

const KIND_FIELD: &str = "world map point kind";
const NUMBER_FIELD: &str = "world map point number";
const LAYER_FIELD: &str = "world map point layer";
const FRESH_FIELD: &str = "world map point freshness";
/// Milliseconds in a second, for the freshness interval.
const MS_PER_SECOND: f64 = 1_000.0;

/// One live world map point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldMapPoint {
    /// Its key.
    pub key: u64,
    /// The world x, metres.
    pub x: f32,
    /// The world y, metres.
    pub y: f32,
    /// Its map type.
    pub kind: u16,
    /// Its number (a breach's difficulty).
    pub number: u32,
    /// Whether players fight at it.
    pub engaged: bool,
}

type PointRow = (i32, i64, f32, f32, i32, i64, bool);

/// A key as its column: the same 64 bits.
const fn key_column(key: u64) -> i64 {
    i64::from_be_bytes(key.to_be_bytes())
}

fn point_of(row: PointRow) -> Result<(u16, WorldMapPoint), DbError> {
    let (layer, key, x, y, kind, number, engaged) = row;
    let point = WorldMapPoint {
        key: u64::from_be_bytes(key.to_be_bytes()),
        x,
        y,
        kind: from_column(i64::from(kind), KIND_FIELD)?,
        number: from_column(number, NUMBER_FIELD)?,
        engaged,
    };
    Ok((from_column(i64::from(layer), LAYER_FIELD)?, point))
}

/// Stores `points` as every point of sim `sim` of layer `layer` now: its other points go, a
/// point another sim of the layer stored under the same key becomes this sim's.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn store_world_map_points(
    world: &PgPool,
    (layer, sim): (u16, &str),
    points: &[WorldMapPoint],
) -> Result<(), DbError> {
    let mut transaction = world.begin().await?;
    sqlx::query("DELETE FROM world_map_point WHERE sim = $1")
        .bind(sim)
        .execute(&mut *transaction)
        .await?;
    for point in points {
        sqlx::query(
            "INSERT INTO world_map_point (point_key, sim, x, y, kind, number, engaged, layer) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (layer, point_key) DO UPDATE SET sim = excluded.sim, x = excluded.x, \
             y = excluded.y, kind = excluded.kind, number = excluded.number, \
             engaged = excluded.engaged, written = now()",
        )
        .bind(key_column(point.key))
        .bind(sim)
        .bind(point.x)
        .bind(point.y)
        .bind(i32::from(point.kind))
        .bind(i64::from(point.number))
        .bind(point.engaged)
        .bind(i32::from(layer))
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Every point some sim stored in the last `fresh_ms` milliseconds: the list of each layer that
/// has one, by key.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails and [`DbError::OutOfRange`] for a stored
/// value the program's type cannot hold.
pub async fn world_map_points(
    world: &PgPool,
    fresh_ms: u64,
) -> Result<BTreeMap<u16, Vec<WorldMapPoint>>, DbError> {
    let fresh_ms = to_column(fresh_ms, FRESH_FIELD)?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "a freshness of a few seconds is exact in a double"
    )]
    let fresh_s = fresh_ms as f64 / MS_PER_SECOND;
    let rows: Vec<PointRow> = sqlx::query_as(
        "SELECT layer, point_key, x, y, kind, number, engaged FROM world_map_point \
         WHERE written > now() - make_interval(secs => $1)",
    )
    .bind(fresh_s)
    .fetch_all(world)
    .await?;
    let mut layers: BTreeMap<u16, Vec<WorldMapPoint>> = BTreeMap::new();
    for row in rows {
        let (layer, point) = point_of(row)?;
        layers.entry(layer).or_default().push(point);
    }
    for points in layers.values_mut() {
        points.sort_by_key(|point| point.key);
    }
    Ok(layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::WORLD_MIGRATOR;
    use crate::test_db::with_test_schema;

    /// Two made-up sims and points (a key with its top bit set checks the 64 bits).
    const SIM_A: &str = "sim-a";
    const SIM_B: &str = "sim-b";
    const LAYER: u16 = 1;
    const FRESH_MS: u64 = 60_000;
    const HIGH_KEY: u64 = 0x866e_9728_a86a_026c;
    const BREACH: WorldMapPoint = WorldMapPoint {
        key: HIGH_KEY,
        x: 10_836.2,
        y: 5_982.0,
        kind: 8001,
        number: 2,
        engaged: false,
    };
    const OTHER: WorldMapPoint = WorldMapPoint {
        key: 7,
        x: 9_000.5,
        y: 4_000.25,
        kind: 8005,
        number: 4,
        engaged: true,
    };

    #[tokio::test]
    async fn each_sim_stores_its_own_points_and_every_sim_reads_them_all() {
        with_test_schema(async |pool| {
            WORLD_MIGRATOR.run(pool).await.expect("migrate");
            assert!(
                world_map_points(pool, FRESH_MS)
                    .await
                    .expect("read")
                    .is_empty()
            );
            store_world_map_points(pool, (LAYER, SIM_A), &[BREACH])
                .await
                .expect("store a");
            store_world_map_points(pool, (LAYER, SIM_B), &[OTHER])
                .await
                .expect("store b");
            assert_eq!(
                world_map_points(pool, FRESH_MS).await.expect("read"),
                BTreeMap::from([(LAYER, vec![OTHER, BREACH])]),
                "by key: 7, then the high key"
            );
            let engaged = WorldMapPoint {
                engaged: true,
                ..BREACH
            };
            store_world_map_points(pool, (LAYER, SIM_A), &[engaged])
                .await
                .expect("store a again");
            store_world_map_points(pool, (LAYER, SIM_B), &[])
                .await
                .expect("b's point goes");
            assert_eq!(
                world_map_points(pool, FRESH_MS).await.expect("read"),
                BTreeMap::from([(LAYER, vec![engaged])])
            );
            store_world_map_points(pool, (LAYER, SIM_B), &[engaged])
                .await
                .expect("b takes the key");
            store_world_map_points(pool, (LAYER, SIM_A), &[])
                .await
                .expect("a has none");
            assert_eq!(
                world_map_points(pool, FRESH_MS).await.expect("read"),
                BTreeMap::from([(LAYER, vec![engaged])]),
                "a sim's store takes away only its own points"
            );
            // The same point runs on another layer at the same time.
            const SIM_C: &str = "sim-c";
            store_world_map_points(pool, (LAYER + 1, SIM_C), &[BREACH])
                .await
                .expect("store on layer 2");
            assert_eq!(
                world_map_points(pool, FRESH_MS).await.expect("read"),
                BTreeMap::from([(LAYER, vec![engaged]), (LAYER + 1, vec![BREACH])])
            );
            assert!(
                world_map_points(pool, 0).await.expect("read").is_empty(),
                "a point not written again in the freshness time is left out"
            );
        })
        .await;
    }
}
