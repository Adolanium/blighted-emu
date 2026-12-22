// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layer of a character (world migration 0092): the one it was on last, and its last move to
//! another one by hand.

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::DbError;
use crate::progression::{from_column, to_column};

const LAYER_FIELD: &str = "layer";
const MOVED_FIELD: &str = "layer move time";

/// The layer a character was on last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedLayer {
    /// The layer's number, from 1.
    pub layer: u16,
    /// Unix milliseconds of its last move to another layer by hand; 0 for none.
    pub moved_ms: u64,
}

/// The saved layer of `character`; `None` when it was on none yet.
///
/// # Errors
///
/// Returns [`DbError::NoSuchCharacter`] for an unknown character, [`DbError::OutOfRange`] for a
/// stored value the program's types do not hold, and [`DbError::Database`] when the query fails.
pub async fn character_layer(
    world: &PgPool,
    character: Uuid,
) -> Result<Option<SavedLayer>, DbError> {
    let row: Option<(Option<i32>, i64)> = sqlx::query_as(
        "SELECT layer, layer_moved_ms FROM player_character WHERE character_id = $1",
    )
    .bind(character)
    .fetch_optional(world)
    .await?;
    let (layer, moved_ms) = row.ok_or(DbError::NoSuchCharacter)?;
    layer
        .map(|layer| {
            Ok(SavedLayer {
                layer: from_column(i64::from(layer), LAYER_FIELD)?,
                moved_ms: from_column(moved_ms, MOVED_FIELD)?,
            })
        })
        .transpose()
}

/// Saves the layer of `character`. A move by hand that is older than the saved one does not
/// take its place, so a late save never shortens the wait.
///
/// # Errors
///
/// Returns [`DbError::NoSuchCharacter`] for an unknown character, [`DbError::OutOfRange`] for a
/// value its column cannot hold, and [`DbError::Database`] when the query fails.
pub async fn save_character_layer(
    world: &PgPool,
    character: Uuid,
    layer: SavedLayer,
) -> Result<(), DbError> {
    let updated = sqlx::query(
        "UPDATE player_character SET layer = $2, layer_moved_ms = GREATEST(layer_moved_ms, $3) \
         WHERE character_id = $1",
    )
    .bind(character)
    .bind(i32::from(layer.layer))
    .bind(to_column(layer.moved_ms, MOVED_FIELD)?)
    .execute(world)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(DbError::NoSuchCharacter);
    }
    Ok(())
}

#[cfg(all(test, feature = "infra"))]
mod infra_tests {
    use super::*;
    use crate::migrate::WORLD_MIGRATOR;
    use crate::test_db::with_test_schema;
    use crate::{NewCharacter, insert_character};

    #[tokio::test]
    async fn a_character_keeps_its_layer_and_the_time_of_its_newest_move() {
        with_test_schema(async |pool| {
            WORLD_MIGRATOR.run(pool).await.expect("migrate");
            let character = insert_character(
                pool,
                &NewCharacter {
                    id: Uuid::new_v4(),
                    account_id: Uuid::new_v4(),
                    name: "Layera".to_owned(),
                    appearance: serde_json::json!({}),
                },
            )
            .await
            .expect("character")
            .id;
            assert_eq!(character_layer(pool, character).await.expect("read"), None);
            let saved = |layer, moved_ms| SavedLayer { layer, moved_ms };
            save_character_layer(pool, character, saved(2, 900))
                .await
                .expect("save");
            save_character_layer(pool, character, saved(3, 0))
                .await
                .expect("save");
            assert_eq!(
                character_layer(pool, character).await.expect("read"),
                Some(saved(3, 900))
            );
            assert!(matches!(
                save_character_layer(pool, Uuid::new_v4(), saved(1, 0)).await,
                Err(DbError::NoSuchCharacter)
            ));
        })
        .await;
    }
}
