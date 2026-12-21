// SPDX-License-Identifier: AGPL-3.0-or-later
//! Storage interfaces of the login logic and the stats and analytics services. PostgreSQL ([`crate::pg`]) and Valkey
//! ([`crate::valkey`]) implement them for `edge-http`; the tests use in-memory versions.

use std::future::Future;

use nw_db::{
    Account, AccountConsumable, AccountEntitlement, AccountTotp, AnalyticsRecord, BanKey, BanKind,
    BoardEntry, BoardOrder, BoardPage, Character, DiscordProfile, NewCharacter, PrivacySetting,
    Sealed, StatValues, SteamIdBind, Wallet,
};
use nw_protocol::launcher_api::LauncherSession;
use uuid::Uuid;

/// A store could not answer.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// That username is already registered.
    #[error("username is already registered")]
    DuplicateUsername,
    /// That character name is used in some world.
    #[error("character name is taken")]
    DuplicateCharacterName,
    /// No world with that id is configured.
    #[error("unknown world")]
    UnknownWorld,
    /// PostgreSQL or Valkey failed.
    #[error("store is unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl StoreError {
    /// Wraps a backend error.
    pub fn unavailable(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Unavailable(Box::new(error))
    }
}

/// Accounts and launcher sessions (global database).
pub trait AccountStore: Clone + Send + Sync + 'static {
    /// Creates an account with a password login; `username` is already lower case.
    fn create_password_account(
        &self,
        username: &str,
        password_hash: &str,
    ) -> impl Future<Output = Result<Account, StoreError>> + Send;

    /// The account and stored hash of a lower-case username.
    fn password_login(
        &self,
        username: &str,
    ) -> impl Future<Output = Result<Option<(Account, String)>, StoreError>> + Send;

    /// Finds or creates the account of a Discord user and stores the user's newest Discord
    /// username and `email`, the sealed form of the profile's email.
    fn discord_account(
        &self,
        profile: &DiscordProfile,
        email: Option<&Sealed>,
    ) -> impl Future<Output = Result<Account, StoreError>> + Send;

    /// One account.
    fn account(
        &self,
        account_id: Uuid,
    ) -> impl Future<Output = Result<Option<Account>, StoreError>> + Send;

    /// The first login ban that refuses a login with `keys`, or with the stored Discord email
    /// and user of `account` ([`nw_db::login_ban_hit`]).
    fn login_ban(
        &self,
        account: Option<Uuid>,
        keys: &[BanKey],
    ) -> impl Future<Output = Result<Option<BanKind>, StoreError>> + Send;

    /// Stores the sealed address of the account's newest login.
    fn record_login_address(
        &self,
        account_id: Uuid,
        address: &Sealed,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The authenticator of an account, confirmed or not.
    fn totp(
        &self,
        account_id: Uuid,
    ) -> impl Future<Output = Result<Option<AccountTotp>, StoreError>> + Send;

    /// Stores a new unconfirmed authenticator secret; false when one is confirmed.
    fn begin_totp(
        &self,
        account_id: Uuid,
        secret_sealed: &[u8],
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Confirms the unconfirmed authenticator with the good code of `step` and stores the keyed
    /// hashes of the new recovery codes; false when there is none to confirm.
    fn confirm_totp(
        &self,
        account_id: Uuid,
        step: i64,
        recovery_code_keys: &[Vec<u8>],
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Uses `step` of the confirmed authenticator; false when it or a newer step was used.
    fn use_totp_step(
        &self,
        account_id: Uuid,
        step: i64,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Uses the recovery code with keyed hash `code_key`; false when there is none or it was
    /// used.
    fn use_recovery_code(
        &self,
        account_id: Uuid,
        code_key: &[u8],
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// The recovery codes that were not used.
    fn recovery_codes_left(
        &self,
        account_id: Uuid,
    ) -> impl Future<Output = Result<u32, StoreError>> + Send;

    /// Removes the authenticator and its recovery codes; false when there was none.
    fn clear_totp(&self, account_id: Uuid)
    -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// The Discord login of an account (user id and server roles at the last login), if it has
    /// one.
    fn discord_login(
        &self,
        account_id: Uuid,
    ) -> impl Future<Output = Result<Option<nw_db::DiscordLogin>, StoreError>> + Send;

    /// Stores a launcher session by token hash.
    fn create_launcher_session(
        &self,
        token_hash: [u8; 32],
        account_id: Uuid,
        expires_at: i64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The account of a live launcher session.
    fn launcher_session_account(
        &self,
        token_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<Account>, StoreError>> + Send;

    /// Ends a launcher session.
    fn delete_launcher_session(
        &self,
        token_hash: [u8; 32],
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Game session keys (Valkey).
pub trait GameSessionStore: Clone + Send + Sync + 'static {
    /// Stores a new key for `account_id`; it must be used within `claim_seconds`.
    fn create(
        &self,
        key: &str,
        account_id: Uuid,
        claim_seconds: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The account of a live key; extends its life to `ttl_seconds`.
    fn resolve(
        &self,
        key: &str,
        ttl_seconds: u64,
    ) -> impl Future<Output = Result<Option<Uuid>, StoreError>> + Send;

    /// Ends `key` (its account is banned).
    fn revoke(&self, key: &str) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Characters (world databases) and their names (global database).
pub trait CharacterStore: Clone + Send + Sync + 'static {
    /// The characters of an account in a world, oldest first.
    fn characters(
        &self,
        world_id: Uuid,
        account_id: Uuid,
    ) -> impl Future<Output = Result<Vec<Character>, StoreError>> + Send;

    /// One character of a world.
    fn character(
        &self,
        world_id: Uuid,
        character_id: Uuid,
    ) -> impl Future<Output = Result<Option<Character>, StoreError>> + Send;

    /// Whether a character name (compared in lower case) is used in any world.
    fn name_taken(&self, name: &str) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Whether `account` may not log in from `address` (global database): its own ban or a
    /// login ban ([`nw_db::account_login_refused`]); an unknown account is not refused.
    fn login_refused(
        &self,
        account: Uuid,
        address: &BanKey,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Gives `account` the checked Steam id `steam_id` when it has none yet; its first Steam id
    /// stays ([`nw_db::bind_steam_id`]).
    fn bind_steam_id(
        &self,
        account: Uuid,
        steam_id: u64,
    ) -> impl Future<Output = Result<SteamIdBind, StoreError>> + Send;

    /// The Steam id `account` keeps; `None` when it has none.
    fn account_steam_id(
        &self,
        account: Uuid,
    ) -> impl Future<Output = Result<Option<u64>, StoreError>> + Send;

    /// Reserves the name over all worlds, then inserts the character into its world; frees the
    /// name again when the insert fails (M2 spec section 7).
    fn create(
        &self,
        world_id: Uuid,
        new: &NewCharacter,
    ) -> impl Future<Output = Result<Character, StoreError>> + Send;

    /// Deletes the character `character_id` of `account_id` from its world and frees its name.
    /// Returns whether the account had that character there.
    fn delete(
        &self,
        world_id: Uuid,
        account_id: Uuid,
        character_id: Uuid,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
}

/// Counters for rate limits (Valkey).
pub trait RateLimiter: Clone + Send + Sync + 'static {
    /// Adds one to `key`; a new counter lives for `window_seconds`. Returns the new count.
    fn increment(
        &self,
        key: &str,
        window_seconds: u64,
    ) -> impl Future<Output = Result<u64, StoreError>> + Send;

    /// Takes one back from a live counter above 0; does nothing when `key` is absent or expired.
    fn release(&self, key: &str) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// State of one Discord login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordAttempt {
    /// No such attempt, or it expired.
    Unknown,
    /// Started; the player has not finished in the browser.
    Pending,
    /// Finished. Returned once, then removed.
    Ready(LauncherSession),
    /// Finished in Discord; the account needs its authenticator code.
    CodeNeeded,
}

/// Discord login attempts (Valkey).
pub trait DiscordStateStore: Clone + Send + Sync + 'static {
    /// Starts an attempt with its PKCE verifier.
    fn begin(
        &self,
        state: &str,
        verifier: &str,
        ttl_seconds: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The PKCE verifier of a started attempt, one time only: the attempt stays pending, and a
    /// second call returns `None`, so a repeated callback cannot finish the login again.
    fn take_verifier(
        &self,
        state: &str,
    ) -> impl Future<Output = Result<Option<String>, StoreError>> + Send;

    /// Stores the launcher session of a finished attempt.
    fn complete(
        &self,
        state: &str,
        session: &LauncherSession,
        ttl_seconds: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The attempt state; `Ready` is removed when it is returned.
    fn poll(&self, state: &str) -> impl Future<Output = Result<DiscordAttempt, StoreError>> + Send;

    /// Marks a finished attempt as waiting for the authenticator code of `account_id`.
    fn need_code(
        &self,
        state: &str,
        account_id: Uuid,
        ttl_seconds: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The account of an attempt that waits for its authenticator code.
    fn code_account(
        &self,
        state: &str,
    ) -> impl Future<Output = Result<Option<Uuid>, StoreError>> + Send;

    /// Ends an attempt that waited for its code, once the code was good.
    fn end_attempt(&self, state: &str) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// The store entitlements and wallets of accounts (global database): the store service lists them.
pub trait EntitlementStore: Clone + Send + Sync + 'static {
    /// The entitlements `account` holds, oldest first.
    fn held(
        &self,
        account: Uuid,
    ) -> impl Future<Output = Result<Vec<AccountEntitlement>, StoreError>> + Send;

    /// The Marks of Fortune of `account`.
    fn wallet(&self, account: Uuid) -> impl Future<Output = Result<Wallet, StoreError>> + Send;

    /// The consumable entitlements `account` holds, with their counts.
    fn consumables(
        &self,
        account: Uuid,
    ) -> impl Future<Output = Result<Vec<AccountConsumable>, StoreError>> + Send;
}

/// Stats and leaderboards (global database).
pub trait StatsStore: Clone + Send + Sync + 'static {
    /// Page `page_number` (from 1) of `page_size` rows of a leaderboard.
    fn leaderboard_page(
        &self,
        namespace: &str,
        board_id: &str,
        order: BoardOrder,
        page_number: u32,
        page_size: u32,
    ) -> impl Future<Output = Result<BoardPage, StoreError>> + Send;

    /// The rows of `entity_ids` on a leaderboard; an entity with no value has no row.
    fn leaderboard_entries(
        &self,
        namespace: &str,
        board_id: &str,
        order: BoardOrder,
        entity_ids: &[String],
    ) -> impl Future<Output = Result<Vec<BoardEntry>, StoreError>> + Send;

    /// The values of `stat_ids` in `scope` for `entity_ids`.
    fn stat_values(
        &self,
        namespace: &str,
        scope: &str,
        stat_ids: &[String],
        entity_ids: &[String],
    ) -> impl Future<Output = Result<StatValues, StoreError>> + Send;
}

/// The analytics stream (global database).
pub trait AnalyticsStore: Clone + Send + Sync + 'static {
    /// Stores `records` of `stream_name`; returns their ids in order.
    fn put_records(
        &self,
        stream_name: &str,
        records: &[AnalyticsRecord],
    ) -> impl Future<Output = Result<Vec<i64>, StoreError>> + Send;

    /// Deletes the records older than `retention_seconds`; returns how many went.
    fn delete_older_than(
        &self,
        retention_seconds: u64,
    ) -> impl Future<Output = Result<u64, StoreError>> + Send;
}

/// The privacy settings of accounts (global database).
pub trait PrivacyStore: Clone + Send + Sync + 'static {
    /// The settings `account` set.
    fn settings(
        &self,
        account: Uuid,
    ) -> impl Future<Output = Result<Vec<PrivacySetting>, StoreError>> + Send;

    /// Stores `settings` (alias, value) of `account` together; returns them as stored.
    fn set(
        &self,
        account: Uuid,
        settings: &[(String, String)],
    ) -> impl Future<Output = Result<Vec<PrivacySetting>, StoreError>> + Send;
}
