// SPDX-License-Identifier: AGPL-3.0-or-later
//! The quests of a character (admin studio spec section 6.3): the running quests, the
//! finished objectives, the cooldowns of the finished repeatable ones (world migration 0061) and
//! the pushed objectives that may not be given again (world migration 0094).
//! `sim` saves them; the director loads them at a join. The run is the sim's own value, kept as
//! JSON.
//!
//! Each save carries the time its state was taken; an older state never overwrites a newer one.

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::DbError;
use crate::position::SaveOutcome;
use crate::progression::{from_column, to_column};

/// Milliseconds per second, for the stored time.
const MILLIS_PER_SECOND: f64 = 1000.0;
const ACTIVE: &str = "active";
const DONE: &str = "done";

type QuestRow = (String, String, Option<serde_json::Value>, Option<i64>);

/// A character's quests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SavedQuests {
    /// The running objectives and their runs.
    pub active: Vec<(String, serde_json::Value)>,
    /// The finished objectives, sorted.
    pub done: Vec<String>,
    /// The end of the cooldown of finished objectives, Unix ms, sorted; one of an objective
    /// not in `done` is not saved.
    pub cooldowns: Vec<(String, u64)>,
    /// pushed quests the game may not give again
    pub pushed: Vec<String>,
}

/// The saved quests of a character: `Ok(None)` when it exists and never saved quests.
///
/// # Errors
///
/// Returns [`DbError::NoSuchCharacter`] when the world has no such character.
pub async fn character_quests(
    world: &PgPool,
    character_id: Uuid,
) -> Result<Option<SavedQuests>, DbError> {
    let saved: Option<(bool, Vec<String>)> = sqlx::query_as(
        "SELECT quests_saved_at IS NOT NULL, pushed_objectives FROM player_character \
         WHERE character_id = $1",
    )
    .bind(character_id)
    .fetch_optional(world)
    .await?;
    let (ever_saved, pushed) = saved.ok_or(DbError::NoSuchCharacter)?;
    if !ever_saved {
        return Ok(None);
    }
    let rows: Vec<QuestRow> = sqlx::query_as(
        "SELECT objective_id, state, run, cooldown_ends_ms FROM character_quest \
         WHERE character_id = $1 ORDER BY objective_id",
    )
    .bind(character_id)
    .fetch_all(world)
    .await?;
    let mut quests = SavedQuests {
        pushed,
        ..SavedQuests::default()
    };
    for (objective, state, run, cooldown_ends_ms) in rows {
        if let Some(ends_ms) = cooldown_ends_ms {
            quests.cooldowns.push((
                objective.clone(),
                from_column(ends_ms, "quest cooldown end")?,
            ));
        }
        match (state.as_str(), run) {
            (ACTIVE, Some(run)) => quests.active.push((objective, run)),
            _ => quests.done.push(objective),
        }
    }
    Ok(Some(quests))
}

/// Saves `quests` as the whole quest state of a character, taken at `taken_at_ms` (Unix ms),
/// when no state taken at the same time or later is stored.
///
/// # Errors
///
/// Returns [`DbError::NoSuchCharacter`] when the world has no such character, and
/// [`DbError::Database`] for a state a table constraint refuses (an active objective also in
/// `done`, or twice).
pub async fn save_character_quests(
    world: &PgPool,
    character_id: Uuid,
    quests: &SavedQuests,
    taken_at_ms: u64,
) -> Result<SaveOutcome, DbError> {
    let taken_at_seconds = taken_at_ms as f64 / MILLIS_PER_SECOND;
    let mut transaction = world.begin().await?;
    let updated = sqlx::query(
        "UPDATE player_character SET quests_saved_at = to_timestamp($2), \
         pushed_objectives = $3 \
         WHERE character_id = $1 \
         AND (quests_saved_at IS NULL OR quests_saved_at < to_timestamp($2))",
    )
    .bind(character_id)
    .bind(taken_at_seconds)
    .bind(&quests.pushed)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        let exists: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM player_character WHERE character_id = $1")
                .bind(character_id)
                .fetch_optional(&mut *transaction)
                .await?;
        return exists
            .map(|_| SaveOutcome::Older)
            .ok_or(DbError::NoSuchCharacter);
    }
    sqlx::query("DELETE FROM character_quest WHERE character_id = $1")
        .bind(character_id)
        .execute(&mut *transaction)
        .await?;
    let cooldown_of = |objective: &String| {
        quests
            .cooldowns
            .iter()
            .find(|(id, _)| id == objective)
            .map(|(_, ends_ms)| to_column(*ends_ms, "quest cooldown end"))
            .transpose()
    };
    let rows = quests
        .active
        .iter()
        .map(|(objective, run)| (objective, ACTIVE, Some(run), None))
        .chain(
            quests
                .done
                .iter()
                .map(|objective| (objective, DONE, None, Some(objective))),
        );
    for (objective, state, run, cooled) in rows {
        let cooldown_ends_ms = cooled.map(cooldown_of).transpose()?.flatten();
        sqlx::query(
            "INSERT INTO character_quest (character_id, objective_id, state, run, \
             cooldown_ends_ms) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(character_id)
        .bind(objective)
        .bind(state)
        .bind(run)
        .bind(cooldown_ends_ms)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(SaveOutcome::Saved)
}

#[cfg(all(test, feature = "infra"))]
mod tests {
    use super::*;
    use crate::migrate::WORLD_MIGRATOR;
    use crate::test_db::with_test_schema;
    use crate::{NewCharacter, insert_character};

    /// 2027-01-01, with milliseconds.
    const TAKEN_AT_MS: u64 = 1_798_761_600_123;
    const LATER_MS: u64 = 1_000;

    fn quests() -> SavedQuests {
        SavedQuests {
            // By objective id, as a load returns them.
            active: vec![
                (
                    "1225_0101_truffles".to_owned(),
                    serde_json::json!({"tasks": ["Idle"], "listed": [], "tracker_version": 4}),
                ),
                (
                    "13_Wolves".to_owned(),
                    serde_json::json!({"tasks": ["Idle"], "listed": [], "tracker_version": 4}),
                ),
            ],
            done: vec![
                "01_Tutorial".to_owned(),
                "0699_0101_Barkimedes_v2".to_owned(),
                "12_GetOffBeach".to_owned(),
            ],
            // The daily reset after the retail completion of 2026-06-13 16:49:22 UTC.
            cooldowns: vec![("0699_0101_Barkimedes_v2".to_owned(), 1_781_406_000_000)],
            pushed: vec!["Quest_18000".to_owned()],
        }
    }

    async fn new_character(pool: &PgPool) -> Uuid {
        insert_character(
            pool,
            &NewCharacter {
                id: Uuid::new_v4(),
                account_id: Uuid::new_v4(),
                name: "Ada".to_owned(),
                appearance: serde_json::json!({}),
            },
        )
        .await
        .expect("insert")
        .id
    }

    #[tokio::test]
    async fn quests_round_trip_and_an_older_state_loses() {
        let (before, after, older, cleared, missing) = with_test_schema(async |pool| {
            WORLD_MIGRATOR.run(pool).await.expect("migrate");
            let character = new_character(pool).await;
            let before = character_quests(pool, character).await.expect("load");
            save_character_quests(pool, character, &quests(), TAKEN_AT_MS)
                .await
                .expect("save");
            let after = character_quests(pool, character).await.expect("load");
            let older =
                save_character_quests(pool, character, &SavedQuests::default(), TAKEN_AT_MS)
                    .await
                    .expect("save");
            save_character_quests(
                pool,
                character,
                &SavedQuests::default(),
                TAKEN_AT_MS + LATER_MS,
            )
            .await
            .expect("save");
            let cleared = character_quests(pool, character).await.expect("load");
            let missing = character_quests(pool, Uuid::new_v4()).await;
            (before, after, older, cleared, missing)
        })
        .await;
        assert_eq!(before, None);
        assert_eq!(after, Some(quests()));
        assert_eq!(older, SaveOutcome::Older);
        assert_eq!(cleared, Some(SavedQuests::default()));
        assert!(matches!(missing, Err(DbError::NoSuchCharacter)));
    }
}
