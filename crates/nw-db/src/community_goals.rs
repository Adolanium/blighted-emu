// SPDX-License-Identifier: AGPL-3.0-or-later
//! The town board state of a character per territory (world migration 0090). It is part of the
//! progression ([`crate::SavedProgression`]): it loads and saves with it, in the same
//! transaction.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::progression::from_column;

/// The town board state of one territory: the client's `MissionOptionData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCommunityGoal {
    /// The territory id.
    pub territory: u16,
    /// `m_missionSeed`: the seed of the refresh period of the list.
    pub mission_seed: u32,
    /// `m_unavailableMissions`: CRC-32 of the lowercase `MissionID` of each town project mission
    /// taken in that period, in the order taken.
    pub unavailable_missions: Vec<u32>,
}

type CommunityGoalRow = (i32, i64, Vec<i64>);

/// The town board state of a character, in the order its territories came.
pub(crate) async fn character_community_goals(
    world: &PgPool,
    character_id: Uuid,
) -> Result<Vec<SavedCommunityGoal>, DbError> {
    let rows: Vec<CommunityGoalRow> = sqlx::query_as(
        "SELECT territory, mission_seed, unavailable_missions FROM character_community_goal \
         WHERE character_id = $1 ORDER BY position",
    )
    .bind(character_id)
    .fetch_all(world)
    .await?;
    rows.into_iter()
        .map(|(territory, mission_seed, missions)| {
            Ok(SavedCommunityGoal {
                territory: from_column(i64::from(territory), "community goal territory")?,
                mission_seed: from_column(mission_seed, "community goal seed")?,
                unavailable_missions: missions
                    .into_iter()
                    .map(|mission| from_column(mission, "community goal mission"))
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect()
}

/// Saves `goals` as the town board state of a character whose progression row the transaction
/// already updated: the stored rows become exactly these, in this order.
pub(crate) async fn save_character_community_goals(
    transaction: &mut Transaction<'_, Postgres>,
    character_id: Uuid,
    goals: &[SavedCommunityGoal],
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM character_community_goal WHERE character_id = $1")
        .bind(character_id)
        .execute(&mut **transaction)
        .await?;
    for (position, goal) in goals.iter().enumerate() {
        let missions: Vec<i64> = goal
            .unavailable_missions
            .iter()
            .map(|mission| i64::from(*mission))
            .collect();
        sqlx::query(
            "INSERT INTO character_community_goal \
             (character_id, territory, position, mission_seed, unavailable_missions) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(character_id)
        .bind(i32::from(goal.territory))
        .bind(i16::try_from(position).map_err(|_| DbError::OutOfRange {
            field: "community goal position",
        })?)
        .bind(i64::from(goal.mission_seed))
        .bind(missions)
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}
