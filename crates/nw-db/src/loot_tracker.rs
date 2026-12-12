// SPDX-License-Identifier: AGPL-3.0-or-later
//! The loot tracker entries of a character (world migration 0060). They are part of the
//! progression ([`crate::SavedProgression`]): they load and save with it, in the same
//! transaction.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::progression::{from_column, to_column};
use crate::travel::{POSITION_LEN, bits_array, bits_column, bits_list, bits_value};

/// Bytes of a bag's entity id.
const BAG_ID_LEN: usize = 16;

/// One entry of the loot tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedTrackedLoot {
    /// The entity id of the bag or object.
    pub bag: [u8; BAG_ID_LEN],
    /// `m_lootState`.
    pub state: u32,
    /// `m_lootType`.
    pub kind: u32,
    /// `m_resetTime`, Unix ns.
    pub reset_ns: u64,
    /// `m_lootedTime`, Unix ns.
    pub looted_ns: u64,
    /// `m_requiresPrivilegedLooters`.
    pub privileged: bool,
    /// `m_position`, the bit patterns of its metres.
    pub position: [u32; POSITION_LEN],
    /// `m_interactTag`.
    pub interact_tag: u32,
    /// The best rarity of the bag's items.
    pub rarity: u8,
    /// It is off the replicated list: its looter was beyond its range.
    pub away: bool,
    /// The bit pattern of the range by which it follows its looter, in metres, and whether it
    /// ends at the daily reset; `None` for an entry with no range.
    pub range: Option<(u32, bool)>,
}

type TrackedLootRow = (
    Vec<u8>,
    i64,
    i64,
    i64,
    i64,
    bool,
    Vec<i32>,
    i64,
    i16,
    bool,
    Option<i32>,
    Option<bool>,
);

/// The loot tracker entries of a character, in their order.
pub(crate) async fn character_loot_tracker(
    world: &PgPool,
    character_id: Uuid,
) -> Result<Vec<SavedTrackedLoot>, DbError> {
    let rows: Vec<TrackedLootRow> = sqlx::query_as(
        "SELECT bag, state, kind, reset_ns, looted_ns, privileged, position_bits, interact_tag, \
         rarity, away, range_bits, daily_reset FROM character_loot_tracker \
         WHERE character_id = $1 ORDER BY position",
    )
    .bind(character_id)
    .fetch_all(world)
    .await?;
    rows.into_iter()
        .map(
            |(
                bag,
                state,
                kind,
                reset_ns,
                looted_ns,
                privileged,
                position,
                interact_tag,
                rarity,
                away,
                range_bits,
                daily_reset,
            )| {
                Ok(SavedTrackedLoot {
                    bag: bag.try_into().map_err(|_| DbError::OutOfRange {
                        field: "loot tracker bag",
                    })?,
                    state: from_column(state, "loot tracker state")?,
                    kind: from_column(kind, "loot tracker kind")?,
                    reset_ns: from_column(reset_ns, "loot tracker reset")?,
                    looted_ns: from_column(looted_ns, "loot tracker looted time")?,
                    privileged,
                    position: bits_array(&position, "loot tracker position")?,
                    interact_tag: from_column(interact_tag, "loot tracker interact tag")?,
                    rarity: from_column(i64::from(rarity), "loot tracker rarity")?,
                    away,
                    range: range_bits.map(bits_value).zip(daily_reset),
                })
            },
        )
        .collect()
}

/// Saves `entries` as the loot tracker of a character whose progression row the transaction
/// already updated: the stored rows become exactly these, in this order.
pub(crate) async fn save_character_loot_tracker(
    transaction: &mut Transaction<'_, Postgres>,
    character_id: Uuid,
    entries: &[SavedTrackedLoot],
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM character_loot_tracker WHERE character_id = $1")
        .bind(character_id)
        .execute(&mut **transaction)
        .await?;
    for (position, entry) in entries.iter().enumerate() {
        sqlx::query(
            "INSERT INTO character_loot_tracker (character_id, position, bag, state, kind, \
             reset_ns, looted_ns, privileged, position_bits, interact_tag, rarity, away, \
             range_bits, daily_reset) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(character_id)
        .bind(i32::try_from(position).map_err(|_| DbError::OutOfRange {
            field: "loot tracker position",
        })?)
        .bind(entry.bag.as_slice())
        .bind(i64::from(entry.state))
        .bind(i64::from(entry.kind))
        .bind(to_column(entry.reset_ns, "loot tracker reset")?)
        .bind(to_column(entry.looted_ns, "loot tracker looted time")?)
        .bind(entry.privileged)
        .bind(bits_list(&entry.position))
        .bind(i64::from(entry.interact_tag))
        .bind(i16::from(entry.rarity))
        .bind(entry.away)
        .bind(entry.range.map(|(radius, _)| bits_column(radius)))
        .bind(entry.range.map(|(_, daily_reset)| daily_reset))
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}
