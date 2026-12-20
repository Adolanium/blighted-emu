// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where logins, ranks, the audit log and the issue list are kept: the global database, or
//! memory in tests.

use nw_db::{
    AdminRank, AuditEntry, AuditRow, DbError, FolderKind, IssueFields, IssueRow, PgPool,
    PickedFolder, RankRow,
};
use uuid::Uuid;

/// The login data of one username.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    /// The account.
    pub account: Uuid,
    /// True when the account is banned.
    pub banned: bool,
    /// The stored Argon2 hash.
    pub password_hash: String,
}

/// An account and its ban flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountRecord {
    /// The account.
    pub account: Uuid,
    /// True when the account is banned.
    pub banned: bool,
}

impl AccountRecord {
    fn of(account: &nw_db::Account) -> Self {
        Self {
            account: account.id,
            banned: account.banned,
        }
    }
}

/// The store of an admin site.
#[derive(Debug, Clone)]
pub enum Store {
    /// The global database.
    Postgres(PgPool),
    /// Memory, for tests.
    #[cfg(test)]
    Memory(std::sync::Arc<std::sync::Mutex<memory::MemoryStore>>),
}

impl Store {
    /// The login data of a lower-case username.
    pub async fn login(&self, username: &str) -> Result<Option<LoginRecord>, DbError> {
        match self {
            Self::Postgres(pool) => {
                Ok(nw_db::password_login(pool, username)
                    .await?
                    .map(|(account, password_hash)| LoginRecord {
                        account: account.id,
                        banned: account.banned,
                        password_hash,
                    }))
            }
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).logins.get(username).cloned()),
        }
    }

    /// The account that staff name by `name`: a password login name, a Discord user id or a
    /// Discord username.
    pub async fn account_by_name(&self, name: &str) -> Result<Option<AccountRecord>, DbError> {
        match self {
            Self::Postgres(pool) => Ok(nw_db::account_by_login_name(pool, name)
                .await?
                .as_ref()
                .map(AccountRecord::of)),
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).account_by_name(name)),
        }
    }

    /// The account of a Discord user id.
    pub async fn discord_account(
        &self,
        discord_user_id: &str,
    ) -> Result<Option<AccountRecord>, DbError> {
        match self {
            Self::Postgres(pool) => Ok(nw_db::account_by_discord(pool, discord_user_id)
                .await?
                .as_ref()
                .map(AccountRecord::of)),
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory)
                .discord
                .get(discord_user_id)
                .map(|(_, record)| *record)),
        }
    }

    /// The rank of an account.
    pub async fn rank(&self, account: Uuid) -> Result<Option<AdminRank>, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::admin_rank(pool, account).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).ranks.get(&account).copied()),
        }
    }

    /// Every account with an admin rank.
    pub async fn ranks(&self) -> Result<Vec<RankRow>, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::admin_ranks(pool).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).rank_rows()),
        }
    }

    /// Gives the account named `name` ([`Self::account_by_name`]) the rank `rank` (`None`:
    /// removes it); `false` when no account has that name.
    pub async fn set_rank(
        &self,
        name: &str,
        rank: Option<AdminRank>,
        given_by: Option<Uuid>,
    ) -> Result<bool, DbError> {
        let Some(record) = self.account_by_name(name).await? else {
            return Ok(false);
        };
        match self {
            Self::Postgres(pool) => match rank {
                Some(rank) => nw_db::set_admin_rank(pool, record.account, rank, given_by).await,
                None => nw_db::remove_admin_rank(pool, record.account)
                    .await
                    .map(drop),
            },
            #[cfg(test)]
            Self::Memory(memory) => {
                let mut memory = memory::lock(memory);
                match rank {
                    Some(rank) => memory.ranks.insert(record.account, rank),
                    None => memory.ranks.remove(&record.account),
                };
                Ok(())
            }
        }
        .map(|()| true)
    }

    /// Bans or unbans the account named `name` ([`Self::account_by_name`]); the account, or
    /// `None` when no account has that name.
    pub async fn set_banned(&self, name: &str, banned: bool) -> Result<Option<Uuid>, DbError> {
        let Some(record) = self.account_by_name(name).await? else {
            return Ok(None);
        };
        let changed = match self {
            Self::Postgres(pool) => nw_db::set_banned(pool, record.account, banned).await?,
            #[cfg(test)]
            Self::Memory(memory) => {
                memory::lock(memory).set_banned(record.account, banned);
                true
            }
        };
        Ok(changed.then_some(record.account))
    }

    /// Adds an audit row.
    pub async fn audit(&self, entry: &AuditEntry) -> Result<(), DbError> {
        match self {
            Self::Postgres(pool) => nw_db::insert_audit(pool, entry).await.map(drop),
            #[cfg(test)]
            Self::Memory(memory) => {
                memory::lock(memory).audit.push(entry.clone());
                Ok(())
            }
        }
    }

    /// The newest `limit` audit rows; only those of `account` when it is set.
    pub async fn audit_rows(
        &self,
        account: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<AuditRow>, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::audit_rows(pool, account, limit).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).rows(account, limit)),
        }
    }

    /// Every issue, the last changed first.
    pub async fn issues(&self) -> Result<Vec<IssueRow>, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::issues(pool).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).issue_rows()),
        }
    }

    /// The folders picked on the Settings page.
    pub async fn picked_folders(&self) -> Result<Vec<PickedFolder>, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::picked_folders(pool).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).folders.clone()),
        }
    }

    /// Sets the folder of `kind` to `path`, picked by `changed_by`.
    pub async fn pick_folder(
        &self,
        kind: FolderKind,
        path: &str,
        changed_by: &str,
    ) -> Result<(), DbError> {
        match self {
            Self::Postgres(pool) => nw_db::pick_folder(pool, kind, path, changed_by).await,
            #[cfg(test)]
            Self::Memory(memory) => {
                let mut memory = memory::lock(memory);
                memory.folders.retain(|folder| folder.kind != kind);
                memory.folders.push(PickedFolder {
                    kind,
                    path: path.to_owned(),
                    changed_by: changed_by.to_owned(),
                    changed_at_unix_ms: 0,
                });
                Ok(())
            }
        }
    }

    /// Adds an issue; returns its number.
    pub async fn create_issue(&self, fields: &IssueFields) -> Result<i64, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::create_issue(pool, fields).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).put_issue(None, fields.clone())),
        }
    }

    /// Replaces what issue `id` says; false when there is no such issue.
    pub async fn update_issue(&self, id: i64, fields: &IssueFields) -> Result<bool, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::update_issue(pool, id, fields).await,
            #[cfg(test)]
            Self::Memory(memory) => Ok(memory::lock(memory).update_issue(id, fields.clone())),
        }
    }

    /// Adds or refreshes the issue `source_id` of the import source `source`; returns its number.
    pub async fn import_issue(
        &self,
        source: &str,
        source_id: &str,
        fields: &IssueFields,
    ) -> Result<i64, DbError> {
        match self {
            Self::Postgres(pool) => nw_db::import_issue(pool, source, source_id, fields).await,
            #[cfg(test)]
            Self::Memory(memory) => {
                let source = nw_db::IssueSource {
                    name: source.to_owned(),
                    id: source_id.to_owned(),
                };
                Ok(memory::lock(memory).put_issue(Some(source), fields.clone()))
            }
        }
    }
}

#[cfg(test)]
pub mod memory {
    //! The in-memory store of the tests.

    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::*;

    /// Logins, ranks and audit entries.
    #[derive(Debug, Default)]
    pub struct MemoryStore {
        /// By lower-case username.
        pub logins: HashMap<String, LoginRecord>,
        /// Discord logins by Discord user id: the Discord username and the account.
        pub discord: HashMap<String, (String, AccountRecord)>,
        /// By account.
        pub ranks: HashMap<Uuid, AdminRank>,
        /// In order.
        pub audit: Vec<AuditEntry>,
        /// The issues, oldest first.
        pub issues: Vec<IssueRow>,
        /// The picked folders.
        pub folders: Vec<PickedFolder>,
    }

    impl MemoryStore {
        pub(super) fn account_by_name(&self, name: &str) -> Option<AccountRecord> {
            let name = name.trim();
            self.logins
                .get(&name.to_lowercase())
                .map(|login| AccountRecord {
                    account: login.account,
                    banned: login.banned,
                })
                .or_else(|| self.discord.get(name).map(|(_, record)| *record))
                .or_else(|| {
                    self.discord
                        .values()
                        .find(|(username, _)| username.eq_ignore_ascii_case(name))
                        .map(|(_, record)| *record)
                })
        }

        pub(super) fn set_banned(&mut self, account: Uuid, banned: bool) {
            for login in self.logins.values_mut() {
                if login.account == account {
                    login.banned = banned;
                }
            }
            for (_, record) in self.discord.values_mut() {
                if record.account == account {
                    record.banned = banned;
                }
            }
        }

        pub(super) fn issue_rows(&self) -> Vec<IssueRow> {
            let mut rows = self.issues.clone();
            rows.sort_by_key(|row| std::cmp::Reverse((row.updated_at_unix_ms, row.id)));
            rows
        }

        /// The next change time: one later than any before, so the order is the change order.
        fn next_change(&self) -> i64 {
            self.issues
                .iter()
                .map(|row| row.updated_at_unix_ms)
                .max()
                .unwrap_or(0)
                + 1
        }

        /// Adds an issue, or refreshes the one of the same import source (who took it stays).
        pub(super) fn put_issue(
            &mut self,
            source: Option<nw_db::IssueSource>,
            mut fields: IssueFields,
        ) -> i64 {
            let updated_at_unix_ms = self.next_change();
            if let Some(row) = self
                .issues
                .iter_mut()
                .find(|row| source.is_some() && row.source == source)
            {
                fields.taken_by = row.fields.taken_by.take();
                row.fields = fields;
                row.updated_at_unix_ms = updated_at_unix_ms;
                return row.id;
            }
            let id = i64::try_from(self.issues.len()).unwrap_or(i64::MAX) + 1;
            self.issues.push(IssueRow {
                id,
                fields,
                source,
                updated_at_unix_ms,
            });
            id
        }

        pub(super) fn update_issue(&mut self, id: i64, fields: IssueFields) -> bool {
            let updated_at_unix_ms = self.next_change();
            match self.issues.iter_mut().find(|row| row.id == id) {
                Some(row) => {
                    row.fields = fields;
                    row.updated_at_unix_ms = updated_at_unix_ms;
                    true
                }
                None => false,
            }
        }

        fn username_of(&self, account: Uuid) -> Option<String> {
            self.logins
                .iter()
                .find(|(_, login)| login.account == account)
                .map(|(name, _)| name.clone())
                .or_else(|| {
                    self.discord
                        .values()
                        .find(|(_, record)| record.account == account)
                        .map(|(username, _)| username.clone())
                })
        }

        pub(super) fn rows(&self, account: Option<Uuid>, limit: i64) -> Vec<AuditRow> {
            let limit = usize::try_from(limit).unwrap_or(0);
            self.audit
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, entry)| account.is_none() || entry.account == account)
                .take(limit)
                .map(|(index, entry)| AuditRow {
                    id: i64::try_from(index).unwrap_or(i64::MAX),
                    at_unix_ms: 0,
                    entry: entry.clone(),
                })
                .collect()
        }
    }

    impl MemoryStore {
        pub(super) fn rank_rows(&self) -> Vec<RankRow> {
            let mut rows: Vec<RankRow> = self
                .ranks
                .iter()
                .map(|(account, rank)| RankRow {
                    account: *account,
                    username: self.username_of(*account),
                    rank: *rank,
                    given_by: None,
                    given_at_unix_ms: 0,
                })
                .collect();
            rows.sort_by(|left, right| {
                right
                    .rank
                    .cmp(&left.rank)
                    .then_with(|| left.username.cmp(&right.username))
            });
            rows
        }
    }

    /// The store, also after a panicked test thread.
    pub fn lock(memory: &Arc<Mutex<MemoryStore>>) -> MutexGuard<'_, MemoryStore> {
        memory.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
