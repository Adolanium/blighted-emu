// SPDX-License-Identifier: AGPL-3.0-or-later
//! The folders picked on the admin site's Settings page (`admin_folder`, migration 0015).

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::error::DbError;

/// A folder the admin site reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    /// The capture recordings (`ledger.bin` files).
    Captures,
    /// The retail-bot run folders (`retail-bot run --out`).
    JudgeRuns,
}

/// Every kind with its stored name.
const KIND_NAMES: [(FolderKind, &str); 2] = [
    (FolderKind::Captures, "captures"),
    (FolderKind::JudgeRuns, "judge_runs"),
];

impl FolderKind {
    /// Every kind.
    pub const ALL: [Self; 2] = [Self::Captures, Self::JudgeRuns];

    /// The stored name.
    pub fn name(self) -> &'static str {
        KIND_NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    /// The kind of a stored name.
    pub fn from_name(name: &str) -> Option<Self> {
        KIND_NAMES
            .iter()
            .find(|(_, stored)| *stored == name)
            .map(|(kind, _)| *kind)
    }
}

/// One picked folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PickedFolder {
    /// What it is for.
    pub kind: FolderKind,
    /// The folder.
    pub path: String,
    /// Who picked it.
    pub changed_by: String,
    /// When (Unix milliseconds).
    pub changed_at_unix_ms: i64,
}

/// Every picked folder.
pub async fn picked_folders(pool: &PgPool) -> Result<Vec<PickedFolder>, DbError> {
    let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT kind, path, changed_by, CAST(EXTRACT(EPOCH FROM changed_at) * 1000 AS BIGINT) \
         FROM admin_folder ORDER BY kind",
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(kind, path, changed_by, changed_at_unix_ms)| {
            Ok(PickedFolder {
                kind: FolderKind::from_name(&kind).ok_or(DbError::OutOfRange {
                    field: "admin_folder.kind",
                })?,
                path,
                changed_by,
                changed_at_unix_ms,
            })
        })
        .collect()
}

/// Sets the folder of `kind` to `path`, picked by `changed_by`.
pub async fn pick_folder(
    pool: &PgPool,
    kind: FolderKind,
    path: &str,
    changed_by: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO admin_folder (kind, path, changed_by) VALUES ($1, $2, $3) \
         ON CONFLICT (kind) DO UPDATE SET path = EXCLUDED.path, \
         changed_by = EXCLUDED.changed_by, changed_at = now()",
    )
    .bind(kind.name())
    .bind(path)
    .bind(changed_by)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_name_that_reads_back() {
        for kind in FolderKind::ALL {
            assert_eq!(FolderKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(FolderKind::from_name("secrets"), None);
    }
}

#[cfg(all(test, feature = "infra"))]
mod infra_tests {
    use super::*;
    use crate::migrate::GLOBAL_MIGRATOR;
    use crate::test_db::with_test_schema;

    #[tokio::test]
    async fn a_second_pick_replaces_the_first() {
        let picked = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            pick_folder(pool, FolderKind::Captures, "/data/a", "gm one")
                .await
                .expect("pick");
            pick_folder(pool, FolderKind::Captures, "/data/b", "gm two")
                .await
                .expect("pick again");
            picked_folders(pool).await.expect("read")
        })
        .await;
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].kind, FolderKind::Captures);
        assert_eq!(picked[0].path, "/data/b");
        assert_eq!(picked[0].changed_by, "gm two");
    }
}
