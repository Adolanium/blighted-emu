// SPDX-License-Identifier: AGPL-3.0-or-later
//! The authenticator of an account (global migration 0012): its sealed RFC 6238 secret, the
//! newest time step used and the keyed hashes of its recovery codes. `nw-login` makes and checks
//! the codes; this module only stores what it gets.

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::DbError;

/// The authenticator of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTotp {
    /// The sealed secret.
    pub secret_sealed: Vec<u8>,
    /// True after the player gave a first good code: logins then need a code.
    pub confirmed: bool,
    /// The newest time step a code was used for.
    pub last_step: Option<i64>,
}

/// The authenticator of `account`, confirmed or not.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn account_totp(pool: &PgPool, account: Uuid) -> Result<Option<AccountTotp>, DbError> {
    let row: Option<(Vec<u8>, bool, Option<i64>)> = sqlx::query_as(
        "SELECT secret_sealed, confirmed_at IS NOT NULL, last_step FROM account_totp \
         WHERE account_id = $1",
    )
    .bind(account)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(secret_sealed, confirmed, last_step)| AccountTotp {
            secret_sealed,
            confirmed,
            last_step,
        }),
    )
}

/// Stores a new, not yet confirmed secret for `account`; it replaces an older unconfirmed one.
/// Returns false when the account has a confirmed authenticator (it stays).
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn begin_totp(
    pool: &PgPool,
    account: Uuid,
    secret_sealed: &[u8],
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "INSERT INTO account_totp (account_id, secret_sealed) VALUES ($1, $2) \
         ON CONFLICT (account_id) DO UPDATE SET secret_sealed = EXCLUDED.secret_sealed, \
         last_step = NULL WHERE account_totp.confirmed_at IS NULL",
    )
    .bind(account)
    .bind(secret_sealed)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Confirms the unconfirmed authenticator of `account` with the good code of `step`, and stores
/// the keyed hashes of its new recovery codes in place of any old ones. Returns false when the
/// account has no unconfirmed authenticator.
///
/// # Errors
///
/// Returns [`DbError::Database`] when a query fails.
pub async fn confirm_totp(
    pool: &PgPool,
    account: Uuid,
    step: i64,
    recovery_code_keys: &[Vec<u8>],
) -> Result<bool, DbError> {
    let mut transaction = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE account_totp SET confirmed_at = now(), last_step = $2 \
         WHERE account_id = $1 AND confirmed_at IS NULL",
    )
    .bind(account)
    .bind(step)
    .execute(&mut *transaction)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM account_recovery_code WHERE account_id = $1")
        .bind(account)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO account_recovery_code (account_id, code_key) \
         SELECT $1, unnest($2::bytea[])",
    )
    .bind(account)
    .bind(recovery_code_keys)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(true)
}

/// Marks `step` as used by the confirmed authenticator of `account`. Returns false when the
/// account has none, or when this step or a newer one was used before (a code works once).
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn use_totp_step(pool: &PgPool, account: Uuid, step: i64) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE account_totp SET last_step = $2 WHERE account_id = $1 \
         AND confirmed_at IS NOT NULL AND (last_step IS NULL OR last_step < $2)",
    )
    .bind(account)
    .bind(step)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Uses the recovery code with keyed hash `code_key` of `account`. Returns false when the
/// account has no such code or it was used before.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn use_recovery_code(
    pool: &PgPool,
    account: Uuid,
    code_key: &[u8],
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE account_recovery_code SET used_at = now() \
         WHERE account_id = $1 AND code_key = $2 AND used_at IS NULL",
    )
    .bind(account)
    .bind(code_key)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// The recovery codes of `account` that were not used.
///
/// # Errors
///
/// Returns [`DbError::Database`] when the query fails.
pub async fn recovery_codes_left(pool: &PgPool, account: Uuid) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM account_recovery_code WHERE account_id = $1 AND used_at IS NULL",
    )
    .bind(account)
    .fetch_one(pool)
    .await?)
}

/// Removes the authenticator and the recovery codes of `account`. Returns false when it had no
/// authenticator.
///
/// # Errors
///
/// Returns [`DbError::Database`] when a query fails.
pub async fn clear_totp(pool: &PgPool, account: Uuid) -> Result<bool, DbError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM account_recovery_code WHERE account_id = $1")
        .bind(account)
        .execute(&mut *transaction)
        .await?;
    let done = sqlx::query("DELETE FROM account_totp WHERE account_id = $1")
        .bind(account)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(done.rows_affected() > 0)
}

#[cfg(all(test, feature = "infra"))]
mod tests {
    use super::*;
    use crate::account::create_password_account;
    use crate::migrate::GLOBAL_MIGRATOR;
    use crate::test_db::with_test_schema;

    const SECRET: &[u8] = b"sealed secret";
    const NEW_SECRET: &[u8] = b"new sealed secret";
    const STEP: i64 = 58_000_000;

    #[tokio::test]
    async fn an_authenticator_is_confirmed_once_and_each_step_and_code_works_once() {
        let codes = vec![b"code one".to_vec(), b"code two".to_vec()];
        let results = with_test_schema(async |pool| {
            GLOBAL_MIGRATOR.run(pool).await.expect("migrate");
            let account = create_password_account(pool, "ada", "hash")
                .await
                .expect("account")
                .id;
            let none = account_totp(pool, account).await.expect("none");
            let early_step = use_totp_step(pool, account, STEP).await.expect("early");
            begin_totp(pool, account, SECRET).await.expect("begin");
            let replaced = begin_totp(pool, account, NEW_SECRET).await.expect("again");
            let pending = account_totp(pool, account).await.expect("pending");
            let confirmed = confirm_totp(pool, account, STEP, &codes)
                .await
                .expect("confirm");
            let confirmed_again = confirm_totp(pool, account, STEP, &codes)
                .await
                .expect("again");
            let kept = begin_totp(pool, account, SECRET).await.expect("kept");
            let same_step = use_totp_step(pool, account, STEP).await.expect("same");
            let next_step = use_totp_step(pool, account, STEP + 1).await.expect("next");
            let code = use_recovery_code(pool, account, &codes[0])
                .await
                .expect("code");
            let code_again = use_recovery_code(pool, account, &codes[0])
                .await
                .expect("again");
            let left = recovery_codes_left(pool, account).await.expect("left");
            let cleared = clear_totp(pool, account).await.expect("clear");
            let cleared_again = clear_totp(pool, account).await.expect("again");
            let after = account_totp(pool, account).await.expect("after");
            let left_after = recovery_codes_left(pool, account).await.expect("left");
            (
                none,
                early_step,
                replaced,
                pending,
                confirmed,
                confirmed_again,
                kept,
                same_step,
                next_step,
                code,
                code_again,
                left,
                cleared,
                cleared_again,
                after,
                left_after,
            )
        })
        .await;
        let (
            none,
            early_step,
            replaced,
            pending,
            confirmed,
            confirmed_again,
            kept,
            same_step,
            next_step,
            code,
            code_again,
            left,
            cleared,
            cleared_again,
            after,
            left_after,
        ) = results;
        assert_eq!(none, None);
        assert!(!early_step, "no step is used before the confirm");
        assert!(replaced, "an unconfirmed secret is replaced");
        assert_eq!(
            pending,
            Some(AccountTotp {
                secret_sealed: NEW_SECRET.to_vec(),
                confirmed: false,
                last_step: None,
            })
        );
        assert!(confirmed);
        assert!(!confirmed_again);
        assert!(!kept, "a confirmed secret is not replaced");
        assert!(!same_step, "the confirm code's step is used");
        assert!(next_step);
        assert!(code);
        assert!(!code_again, "a recovery code works once");
        assert_eq!(left, 1);
        assert!(cleared);
        assert!(!cleared_again);
        assert_eq!(after, None);
        assert_eq!(left_after, 0);
    }
}
