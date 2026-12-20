// SPDX-License-Identifier: AGPL-3.0-or-later
//! The issue list of the admin site in the global database (`issue`, migration 0014).

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::error::DbError;

/// Where an issue stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    /// Reported, not looked at yet.
    New,
    /// Seen again by the team.
    Confirmed,
    /// Someone works on it.
    Fixing,
    /// Fixed.
    Fixed,
    /// Not a bug, or not to be changed.
    WontFix,
}

/// Every status with its stored name.
const STATUS_NAMES: [(IssueStatus, &str); 5] = [
    (IssueStatus::New, "new"),
    (IssueStatus::Confirmed, "confirmed"),
    (IssueStatus::Fixing, "fixing"),
    (IssueStatus::Fixed, "fixed"),
    (IssueStatus::WontFix, "wont_fix"),
];

impl IssueStatus {
    /// The stored name.
    pub fn name(self) -> &'static str {
        STATUS_NAMES
            .iter()
            .find(|(status, _)| *status == self)
            .map_or("", |(_, name)| name)
    }

    /// The status of a stored name.
    pub fn from_name(name: &str) -> Option<Self> {
        STATUS_NAMES
            .iter()
            .find(|(_, stored)| *stored == name)
            .map(|(status, _)| *status)
    }
}

/// What a person writes of an issue; a change replaces all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueFields {
    /// One line.
    pub title: String,
    /// A short text.
    pub body: String,
    /// Where it stands.
    pub status: IssueStatus,
    /// Who took it (an admin username), if anyone.
    pub taken_by: Option<String>,
    /// Web addresses: a commit, a Discord thread, a GitHub issue.
    pub links: Vec<String>,
}

/// One stored issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueRow {
    /// Its number.
    pub id: i64,
    /// What it says.
    #[serde(flatten)]
    pub fields: IssueFields,
    /// The import source of an imported issue, and its id there.
    pub source: Option<IssueSource>,
    /// The last change (Unix milliseconds).
    pub updated_at_unix_ms: i64,
}

/// Where an imported issue came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueSource {
    /// The source's name.
    pub name: String,
    /// The issue's id in that source.
    pub id: String,
}

type IssueRecord = (
    i64,
    String,
    String,
    String,
    Option<String>,
    Vec<String>,
    Option<String>,
    Option<String>,
    i64,
);

fn issue_row(record: IssueRecord) -> Result<IssueRow, DbError> {
    let (id, title, body, status, taken_by, links, source, source_id, updated_at_unix_ms) = record;
    let status = IssueStatus::from_name(&status).ok_or(DbError::OutOfRange {
        field: "issue.status",
    })?;
    Ok(IssueRow {
        id,
        fields: IssueFields {
            title,
            body,
            status,
            taken_by,
            links,
        },
        source: source
            .zip(source_id)
            .map(|(name, id)| IssueSource { name, id }),
        updated_at_unix_ms,
    })
}

/// Every issue, the last changed first.
pub async fn issues(pool: &PgPool) -> Result<Vec<IssueRow>, DbError> {
    let records: Vec<IssueRecord> = sqlx::query_as(
        "SELECT id, title, body, status, taken_by, links, source, source_id, \
         CAST(EXTRACT(EPOCH FROM updated_at) * 1000 AS BIGINT) FROM issue \
         ORDER BY updated_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await?;
    records.into_iter().map(issue_row).collect()
}

/// Adds an issue; returns its number.
pub async fn create_issue(pool: &PgPool, fields: &IssueFields) -> Result<i64, DbError> {
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO issue (title, body, status, taken_by, links) VALUES ($1, $2, $3, $4, $5) \
         RETURNING id",
    )
    .bind(&fields.title)
    .bind(&fields.body)
    .bind(fields.status.name())
    .bind(&fields.taken_by)
    .bind(&fields.links)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Replaces what issue `id` says; false when there is no such issue.
pub async fn update_issue(pool: &PgPool, id: i64, fields: &IssueFields) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE issue SET title = $2, body = $3, status = $4, taken_by = $5, links = $6, \
         updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(&fields.title)
    .bind(&fields.body)
    .bind(fields.status.name())
    .bind(&fields.taken_by)
    .bind(&fields.links)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Adds or refreshes the issue `source_id` of the import source `source`: a second import of it
/// takes the source's title, text, status and links, and keeps who took it. Returns its number.
pub async fn import_issue(
    pool: &PgPool,
    source: &str,
    source_id: &str,
    fields: &IssueFields,
) -> Result<i64, DbError> {
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO issue (title, body, status, taken_by, links, source, source_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (source, source_id) DO UPDATE SET title = EXCLUDED.title, \
         body = EXCLUDED.body, status = EXCLUDED.status, links = EXCLUDED.links, \
         updated_at = now() RETURNING id",
    )
    .bind(&fields.title)
    .bind(&fields.body)
    .bind(fields.status.name())
    .bind(&fields.taken_by)
    .bind(&fields.links)
    .bind(source)
    .bind(source_id)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_named_both_ways() {
        for (status, name) in STATUS_NAMES {
            assert_eq!(IssueStatus::from_name(name), Some(status));
            assert_eq!(status.name(), name);
        }
        assert_eq!(IssueStatus::from_name("closed"), None);
    }
}

#[cfg(all(test, feature = "infra"))]
mod infra_tests {
    use super::*;
    use crate::migrate::GLOBAL_MIGRATOR;
    use crate::test_db::with_test_schema;

    fn fields(title: &str, status: IssueStatus) -> IssueFields {
        IssueFields {
            title: title.to_owned(),
            body: "a short text".to_owned(),
            status,
            taken_by: None,
            links: vec!["https://example.test/1".to_owned()],
        }
    }

    #[tokio::test]
    async fn issues_are_added_changed_and_imported_once() {
        let (rows, missing) = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            let own = create_issue(pool, &fields("doors stick", IssueStatus::New))
                .await
                .expect("create");
            let mut taken = fields("doors stick", IssueStatus::Fixing);
            taken.taken_by = Some("gm one".to_owned());
            assert!(update_issue(pool, own, &taken).await.expect("update"));
            let missing = update_issue(pool, own + 100, &taken).await.expect("update");
            let first = import_issue(
                pool,
                "triage",
                "t-7",
                &fields("fall damage", IssueStatus::New),
            )
            .await
            .expect("import");
            let again = import_issue(
                pool,
                "triage",
                "t-7",
                &fields("fall damage", IssueStatus::Fixed),
            )
            .await
            .expect("import again");
            assert_eq!(first, again);
            (issues(pool).await.expect("issues"), missing)
        })
        .await;
        assert!(!missing);
        assert_eq!(rows.len(), 2);
        let imported = rows
            .iter()
            .find(|row| row.source.is_some())
            .expect("imported");
        assert_eq!(imported.fields.status, IssueStatus::Fixed);
        assert_eq!(
            imported.source.as_ref().map(|source| source.id.as_str()),
            Some("t-7")
        );
        let own = rows.iter().find(|row| row.source.is_none()).expect("own");
        assert_eq!(own.fields.taken_by.as_deref(), Some("gm one"));
        assert_eq!(own.fields.status, IssueStatus::Fixing);
    }
}
