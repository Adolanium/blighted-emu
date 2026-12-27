// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PvP rank and reward track of a character (world migration 0093), kept as the JSON the sim
//! carries it as. It is part of the progression ([`crate::SavedProgression`]): it loads and saves
//! with it, in the same transaction.

use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::error::DbError;

/// The stored track of a character; JSON null when it has none.
pub(crate) async fn character_pvp_track(
    world: &PgPool,
    character_id: Uuid,
) -> Result<serde_json::Value, DbError> {
    let row: Option<Json<serde_json::Value>> =
        sqlx::query_scalar("SELECT track FROM character_pvp_track WHERE character_id = $1")
            .bind(character_id)
            .fetch_optional(world)
            .await?;
    Ok(row.map(|Json(track)| track).unwrap_or_default())
}

/// Saves `track` as the track of a character whose progression row the transaction already
/// updated; JSON null stores none.
pub(crate) async fn save_character_pvp_track(
    transaction: &mut Transaction<'_, Postgres>,
    character_id: Uuid,
    track: &serde_json::Value,
) -> Result<(), DbError> {
    if track.is_null() {
        sqlx::query("DELETE FROM character_pvp_track WHERE character_id = $1")
            .bind(character_id)
            .execute(&mut **transaction)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO character_pvp_track (character_id, track) VALUES ($1, $2) \
             ON CONFLICT (character_id) DO UPDATE SET track = $2",
        )
        .bind(character_id)
        .bind(Json(track))
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}
