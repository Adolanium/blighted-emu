// SPDX-License-Identifier: AGPL-3.0-or-later
//! Login bans (global migration 0012): a refused address, email or Discord user. The login
//! server checks them at every login path before it makes a session; the admin site adds,
//! lists and removes them.

use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::DbError;

/// What a login ban refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BanKind {
    /// Every login from an address (an IPv4 address or an IPv6 /64 block).
    Address,
    /// Every account whose Discord email is this email.
    Email,
    /// The Discord user with this id.
    Discord,
}

impl BanKind {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Address, Self::Email, Self::Discord];

    /// The `login_ban.kind` value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Email => "email",
            Self::Discord => "discord",
        }
    }

    fn from_column(text: &str) -> Result<Self, DbError> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or(DbError::OutOfRange {
                field: "login_ban.kind",
            })
    }
}

/// One login ban, as staff list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginBanRow {
    /// What it refuses.
    pub kind: BanKind,
    /// The look-up key ([`login_ban_hit`]).
    pub value_key: Vec<u8>,
    /// The sealed value; the admin site opens it for staff.
    pub value_sealed: Vec<u8>,
    /// Why, as staff wrote it.
    pub reason: String,
    /// The staff account that added it; `None` in local mode.
    pub banned_by: Option<Uuid>,
    /// Unix milliseconds when it was added.
    pub banned_at_unix_ms: i64,
}

/// A value a login is checked against: its kind and its look-up key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BanKey {
    /// The kind of the value.
    pub kind: BanKind,
    /// The keyed hash of an address or an email; the user id bytes of a Discord user.
    pub key: Vec<u8>,
}

/// Adds a login ban. Returns false when the same value is banned already (the old row stays).
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn add_login_ban(
    pool: &PgPool,
    key: &BanKey,
    value_sealed: &[u8],
    reason: &str,
    banned_by: Option<Uuid>,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "INSERT INTO login_ban (kind, value_key, value_sealed, reason, banned_by) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (kind, value_key) DO NOTHING",
    )
    .bind(key.kind.as_str())
    .bind(&key.key)
    .bind(value_sealed)
    .bind(reason)
    .bind(banned_by)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Removes a login ban. Returns false when there was none.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn remove_login_ban(pool: &PgPool, key: &BanKey) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM login_ban WHERE kind = $1 AND value_key = $2")
        .bind(key.kind.as_str())
        .bind(&key.key)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Every login ban, newest first.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails, and [`DbError::OutOfRange`] for an
/// unknown kind.
pub async fn login_bans(pool: &PgPool) -> Result<Vec<LoginBanRow>, DbError> {
    type Row = (String, Vec<u8>, Vec<u8>, String, Option<Uuid>, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT kind, value_key, value_sealed, reason, banned_by, \
         CAST(EXTRACT(EPOCH FROM banned_at) * 1000 AS BIGINT) FROM login_ban \
         ORDER BY banned_at DESC, kind, value_key",
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(
            |(kind, value_key, value_sealed, reason, banned_by, banned_at_unix_ms)| {
                Ok(LoginBanRow {
                    kind: BanKind::from_column(&kind)?,
                    value_key,
                    value_sealed,
                    reason,
                    banned_by,
                    banned_at_unix_ms,
                })
            },
        )
        .collect()
}

/// The first ban that refuses a login: one of `keys` (the request's address, the email and the
/// user id a Discord login gives), or, with `account`, the account's stored Discord email and
/// Discord user id. `None` when no ban refuses it.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails, and [`DbError::OutOfRange`] for an
/// unknown kind.
pub async fn login_ban_hit(
    pool: &PgPool,
    account: Option<Uuid>,
    keys: &[BanKey],
) -> Result<Option<BanKind>, DbError> {
    let kinds: Vec<&str> = keys.iter().map(|key| key.kind.as_str()).collect();
    let values: Vec<Vec<u8>> = keys.iter().map(|key| key.key.clone()).collect();
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT login_ban.kind FROM login_ban WHERE (login_ban.kind, login_ban.value_key) IN ( \
             SELECT * FROM unnest($2::text[], $3::bytea[]) \
             UNION ALL \
             SELECT 'email', email_key FROM discord_login \
             WHERE account_id = $1 AND email_key IS NOT NULL \
             UNION ALL \
             SELECT 'discord', convert_to(discord_user_id, 'UTF8') FROM discord_login \
             WHERE account_id = $1) \
         ORDER BY login_ban.kind LIMIT 1",
    )
    .bind(account)
    .bind(&kinds)
    .bind(&values)
    .fetch_optional(pool)
    .await?;
    kind.as_deref().map(BanKind::from_column).transpose()
}

/// True when `account` may not log in: its own ban ([`crate::Account::banned`]) or a login ban
/// of `address` (a [`BanKind::Address`] key) or of the account's Discord email or user. An
/// unknown account is not refused here.
///
/// # Errors
///
/// Returns [`DbError::Database`] when a query fails.
pub async fn account_login_refused(
    pool: &PgPool,
    account: Uuid,
    address: &BanKey,
) -> Result<bool, DbError> {
    let banned = crate::account_by_id(pool, account)
        .await?
        .is_some_and(|found| found.banned);
    Ok(banned
        || login_ban_hit(pool, Some(account), std::slice::from_ref(address))
            .await?
            .is_some())
}

#[cfg(all(test, feature = "infra"))]
mod tests {
    use super::*;
    use crate::DiscordProfile;
    use crate::account::{create_password_account, discord_account, set_banned};
    use crate::contact::Sealed;
    use crate::migrate::GLOBAL_MIGRATOR;
    use crate::test_db::with_test_schema;

    const DISCORD_ID: &str = "80351110224678912";
    const ADDRESS_KEY: &[u8] = b"address key";
    const OTHER_ADDRESS_KEY: &[u8] = b"other address key";
    const EMAIL_KEY: &[u8] = b"email key";
    const REASON: &str = "spam bots";

    fn key(kind: BanKind, key: &[u8]) -> BanKey {
        BanKey {
            kind,
            key: key.to_vec(),
        }
    }

    #[tokio::test]
    async fn bans_are_added_once_listed_and_removed() {
        let staff = Uuid::new_v4();
        let (first, second, listed, removed, again, empty) = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            let address = key(BanKind::Address, ADDRESS_KEY);
            let first = add_login_ban(pool, &address, b"sealed", REASON, Some(staff))
                .await
                .expect("add");
            let second = add_login_ban(pool, &address, b"other", "again", None)
                .await
                .expect("add again");
            let listed = login_bans(pool).await.expect("list");
            let removed = remove_login_ban(pool, &address).await.expect("remove");
            let again = remove_login_ban(pool, &address)
                .await
                .expect("remove again");
            let empty = login_bans(pool).await.expect("list");
            (first, second, listed, removed, again, empty)
        })
        .await;
        assert!(first);
        assert!(!second, "the same address is banned once");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, BanKind::Address);
        assert_eq!(listed[0].value_sealed, b"sealed");
        assert_eq!(listed[0].reason, REASON);
        assert_eq!(listed[0].banned_by, Some(staff));
        assert!(listed[0].banned_at_unix_ms > 0);
        assert!(removed);
        assert!(!again);
        assert!(empty.is_empty());
    }

    #[tokio::test]
    async fn a_ban_refuses_the_request_address_the_stored_email_and_the_discord_user() {
        let profile = DiscordProfile {
            user_id: DISCORD_ID.to_owned(),
            username: "nelly".to_owned(),
            display_name: "Nelly".to_owned(),
            email: None,
            email_verified: false,
            guild_role_ids: Vec::new(),
        };
        let email = Sealed {
            sealed: b"sealed email".to_vec(),
            key: EMAIL_KEY.to_vec(),
        };
        let results = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            let account = discord_account(pool, &profile, Some(&email))
                .await
                .expect("account");
            let other = create_password_account(pool, "ada", "hash")
                .await
                .expect("other");
            let address = key(BanKind::Address, ADDRESS_KEY);
            let clean = account_login_refused(pool, account.id, &address)
                .await
                .expect("clean");
            let ban = async |kind, value: &[u8]| {
                add_login_ban(pool, &key(kind, value), b"sealed", REASON, None)
                    .await
                    .expect("ban");
            };
            ban(BanKind::Address, ADDRESS_KEY).await;
            let by_address = account_login_refused(pool, other.id, &address)
                .await
                .expect("address");
            let other_address =
                account_login_refused(pool, other.id, &key(BanKind::Address, OTHER_ADDRESS_KEY))
                    .await
                    .expect("other address");
            remove_login_ban(pool, &address).await.expect("lift");
            ban(BanKind::Email, EMAIL_KEY).await;
            let by_email = login_ban_hit(pool, Some(account.id), &[])
                .await
                .expect("email");
            let new_login_email = login_ban_hit(pool, None, &[key(BanKind::Email, EMAIL_KEY)])
                .await
                .expect("new email");
            remove_login_ban(pool, &key(BanKind::Email, EMAIL_KEY))
                .await
                .expect("lift");
            ban(BanKind::Discord, DISCORD_ID.as_bytes()).await;
            let by_discord = login_ban_hit(pool, Some(account.id), &[])
                .await
                .expect("discord");
            let password_account = login_ban_hit(pool, Some(other.id), &[])
                .await
                .expect("password");
            remove_login_ban(pool, &key(BanKind::Discord, DISCORD_ID.as_bytes()))
                .await
                .expect("lift");
            set_banned(pool, other.id, true).await.expect("ban account");
            let account_ban =
                account_login_refused(pool, other.id, &key(BanKind::Address, OTHER_ADDRESS_KEY))
                    .await
                    .expect("account ban");
            (
                clean,
                by_address,
                other_address,
                by_email,
                new_login_email,
                by_discord,
                password_account,
                account_ban,
            )
        })
        .await;
        let (
            clean,
            by_address,
            other_address,
            by_email,
            new_login_email,
            by_discord,
            password_account,
            account_ban,
        ) = results;
        assert!(!clean);
        assert!(by_address, "a banned address refuses every account");
        assert!(!other_address);
        assert_eq!(by_email, Some(BanKind::Email), "the stored email is banned");
        assert_eq!(new_login_email, Some(BanKind::Email), "a new login's email");
        assert_eq!(by_discord, Some(BanKind::Discord));
        assert_eq!(password_account, None, "an account without Discord login");
        assert!(account_ban, "the account's own ban still refuses");
    }
}
