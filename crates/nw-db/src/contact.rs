// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sealed contact data of accounts (global migrations 0012 and 0013): the Discord email and the
//! address of the last login. `nw-login` seals and opens the values with the machine's contact
//! key; this module stores and reads the sealed bytes and their look-up keys only.

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::DbError;
use crate::migrate::GLOBAL_MIGRATOR;

/// The global migration that adds the sealed columns. `migrate_global` seals the plain emails
/// after it and before the next one, which drops the plain column.
pub const SEALED_CONTACTS_MIGRATION: i64 = 12;

/// A sealed value and the keyed hash that finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The sealed bytes; only the contact key opens them.
    pub sealed: Vec<u8>,
    /// The keyed hash of the value's normal form.
    pub key: Vec<u8>,
}

/// What the global database keeps about how to reach the player of an account, sealed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountContact {
    /// The Discord user id, for an account with a Discord login.
    pub discord_user_id: Option<String>,
    /// The Discord username of the last login.
    pub discord_username: Option<String>,
    /// The sealed Discord email of the last login.
    pub email_sealed: Option<Vec<u8>>,
    /// Discord has verified the email.
    pub email_verified: bool,
    /// The sealed address of the last launcher login or Play.
    pub last_address_sealed: Option<Vec<u8>>,
    /// Unix milliseconds of that login.
    pub last_address_at_unix_ms: Option<i64>,
}

/// Applies the global migrations. Between migration [`SEALED_CONTACTS_MIGRATION`] and the one
/// that drops `discord_login.email`, every plain email is sealed with `seal_email`. Returns the
/// count of emails sealed now.
///
/// # Errors
///
/// Returns [`DbError::Migrate`] when a migration fails, the error of `seal_email`, and
/// [`DbError::Database`] when a query fails.
pub async fn migrate_global(
    pool: &PgPool,
    seal_email: impl Fn(&str) -> Result<Sealed, DbError>,
) -> Result<u64, DbError> {
    GLOBAL_MIGRATOR
        .run_to(SEALED_CONTACTS_MIGRATION, pool)
        .await?;
    let sealed = if plain_email_column_exists(pool).await? {
        seal_plain_emails(pool, seal_email).await?
    } else {
        0
    };
    GLOBAL_MIGRATOR.run(pool).await?;
    Ok(sealed)
}

/// True while `discord_login` still has its plain `email` column.
async fn plain_email_column_exists(pool: &PgPool) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'discord_login' \
         AND column_name = 'email')",
    )
    .fetch_one(pool)
    .await?)
}

/// Seals the plain emails that have no sealed copy, in one transaction, and clears the plain
/// text of each.
async fn seal_plain_emails(
    pool: &PgPool,
    seal_email: impl Fn(&str) -> Result<Sealed, DbError>,
) -> Result<u64, DbError> {
    let mut transaction = pool.begin().await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT discord_user_id, email FROM discord_login \
         WHERE email IS NOT NULL AND email_sealed IS NULL FOR UPDATE",
    )
    .fetch_all(&mut *transaction)
    .await?;
    let mut count = 0;
    for (user_id, email) in rows {
        let sealed = seal_email(&email)?;
        sqlx::query(
            "UPDATE discord_login SET email_sealed = $2, email_key = $3, email = NULL \
             WHERE discord_user_id = $1",
        )
        .bind(&user_id)
        .bind(&sealed.sealed)
        .bind(&sealed.key)
        .execute(&mut *transaction)
        .await?;
        count += 1;
    }
    transaction.commit().await?;
    Ok(count)
}

/// Stores `address` as the address of the last login of `account`.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn record_login_address(
    pool: &PgPool,
    account: Uuid,
    address: &Sealed,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE account SET last_address_sealed = $2, last_address_key = $3, \
         last_address_at = now() WHERE account_id = $1",
    )
    .bind(account)
    .bind(&address.sealed)
    .bind(&address.key)
    .execute(pool)
    .await?;
    Ok(())
}

/// The sealed contact data of `account`; `None` for an unknown account.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn account_contact(
    pool: &PgPool,
    account: Uuid,
) -> Result<Option<AccountContact>, DbError> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<Vec<u8>>,
        Option<bool>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT discord_login.discord_user_id, discord_login.discord_username, \
         discord_login.email_sealed, discord_login.email_verified, account.last_address_sealed, \
         CAST(EXTRACT(EPOCH FROM account.last_address_at) * 1000 AS BIGINT) \
         FROM account LEFT JOIN discord_login ON discord_login.account_id = account.account_id \
         WHERE account.account_id = $1",
    )
    .bind(account)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(discord_user_id, discord_username, email_sealed, verified, address, address_at)| {
            AccountContact {
                discord_user_id,
                discord_username,
                email_sealed,
                email_verified: verified.unwrap_or(false),
                last_address_sealed: address,
                last_address_at_unix_ms: address_at,
            }
        },
    ))
}

#[cfg(all(test, feature = "infra"))]
mod tests {
    use super::*;
    use crate::account::{create_password_account, discord_account};
    use crate::test_db::with_test_schema;
    use crate::{DiscordProfile, check_schema};

    const DISCORD_ID: &str = "80351110224678912";
    const OTHER_DISCORD_ID: &str = "175928847299117063";
    const PLAIN_EMAIL: &str = "Nelly@Example.org";
    /// The migration before [`SEALED_CONTACTS_MIGRATION`]: the plain email column of 0004.
    const BEFORE_SEALED_CONTACTS: i64 = SEALED_CONTACTS_MIGRATION - 1;

    /// A test seal: the bytes reversed, and the lower-case text as the key.
    fn test_seal(text: &str) -> Result<Sealed, DbError> {
        Ok(Sealed {
            sealed: text.bytes().rev().collect(),
            key: text.to_lowercase().into_bytes(),
        })
    }

    #[tokio::test]
    async fn the_migration_seals_old_plain_emails_and_drops_the_plain_column() {
        let (count, rows, column, schema, again) = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR
                .run_to(BEFORE_SEALED_CONTACTS, pool)
                .await
                .expect("old schema");
            for (user_id, email) in [(DISCORD_ID, Some(PLAIN_EMAIL)), (OTHER_DISCORD_ID, None)] {
                let account = create_password_account(pool, &user_id[..4], "hash")
                    .await
                    .expect("account");
                sqlx::query(
                    "INSERT INTO discord_login (discord_user_id, account_id, email) \
                     VALUES ($1, $2, $3)",
                )
                .bind(user_id)
                .bind(account.id)
                .bind(email)
                .execute(pool)
                .await
                .expect("old row");
            }
            let count = migrate_global(pool, test_seal).await.expect("migrate");
            type SealedRow = (String, Option<Vec<u8>>, Option<Vec<u8>>);
            let rows: Vec<SealedRow> = sqlx::query_as(
                "SELECT discord_user_id, email_sealed, email_key FROM discord_login \
                 ORDER BY discord_user_id",
            )
            .fetch_all(pool)
            .await
            .expect("rows");
            let column = plain_email_column_exists(pool).await.expect("column");
            let schema = check_schema(pool, &GLOBAL_MIGRATOR).await;
            let again = migrate_global(pool, test_seal).await.expect("again");
            (count, rows, column, schema, again)
        })
        .await;
        assert_eq!(count, 1, "the one plain email is sealed");
        let sealed = test_seal(PLAIN_EMAIL).expect("seal");
        assert_eq!(
            rows,
            vec![
                (OTHER_DISCORD_ID.to_owned(), None, None),
                (DISCORD_ID.to_owned(), Some(sealed.sealed), Some(sealed.key)),
            ]
        );
        assert!(!column, "the plain column is gone");
        assert!(schema.is_ok(), "every migration ran");
        assert_eq!(again, 0, "a second run has nothing to seal");
    }

    #[tokio::test]
    async fn a_plain_email_that_is_not_sealed_stops_the_drop() {
        let refused = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR
                .run_to(BEFORE_SEALED_CONTACTS, pool)
                .await
                .expect("old schema");
            let account = create_password_account(pool, "ada", "hash")
                .await
                .expect("account");
            sqlx::query(
                "INSERT INTO discord_login (discord_user_id, account_id, email) \
                 VALUES ($1, $2, $3)",
            )
            .bind(DISCORD_ID)
            .bind(account.id)
            .bind(PLAIN_EMAIL)
            .execute(pool)
            .await
            .expect("old row");
            GLOBAL_MIGRATOR.run(pool).await.is_err()
        })
        .await;
        assert!(refused, "a plain migration run must not drop an email");
    }

    #[tokio::test]
    async fn the_contact_of_an_account_holds_its_sealed_email_and_last_address() {
        let profile = DiscordProfile {
            user_id: DISCORD_ID.to_owned(),
            username: "nelly".to_owned(),
            display_name: "Nelly".to_owned(),
            email: Some(PLAIN_EMAIL.to_owned()),
            email_verified: true,
            guild_role_ids: Vec::new(),
        };
        let email = test_seal(PLAIN_EMAIL).expect("seal");
        let address = test_seal("192.0.2.7").expect("seal");
        let (contact, unknown) = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            let account = discord_account(pool, &profile, Some(&email))
                .await
                .expect("account");
            record_login_address(pool, account.id, &address)
                .await
                .expect("address");
            let contact = account_contact(pool, account.id).await.expect("contact");
            let unknown = account_contact(pool, Uuid::new_v4())
                .await
                .expect("unknown");
            (contact.expect("row"), unknown)
        })
        .await;
        assert_eq!(contact.discord_user_id.as_deref(), Some(DISCORD_ID));
        assert_eq!(contact.discord_username.as_deref(), Some("nelly"));
        assert_eq!(contact.email_sealed, Some(email.sealed));
        assert!(contact.email_verified);
        assert_eq!(contact.last_address_sealed, Some(address.sealed));
        assert!(contact.last_address_at_unix_ms.is_some());
        assert_eq!(unknown, None);
    }
}
