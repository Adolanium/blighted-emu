// SPDX-License-Identifier: AGPL-3.0-or-later
//! In-memory stores for tests. They follow the same contract as the PostgreSQL and Valkey
//! stores; [`contract`] checks both.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nw_bus::LayerWish;
use nw_db::{
    Account, AccountConsumable, AccountEntitlement, AccountTotp, AnalyticsRecord, BanKey, BanKind,
    BoardEntry, BoardOrder, BoardPage, Character, DiscordProfile, NewCharacter, PrivacySetting,
    Sealed, StatValues, SteamIdBind, Wallet,
};
use nw_protocol::launcher_api::LauncherSession;
use uuid::Uuid;

use crate::layers::{LayerReport, LayerStore};
use crate::queue::{
    ENTRY_TICKET_SECONDS, EntryRecord, QueueAction, QueueSettings, QueueStatus, QueueStore,
    QueueTime,
};
use crate::store::{
    AccountStore, AnalyticsStore, CharacterStore, DiscordAttempt, DiscordStateStore,
    EntitlementStore, GameSessionStore, PrivacyStore, RateLimiter, StatsStore, StoreError,
};
use crate::time::MILLIS_PER_SECOND;
use nw_common::time::{unix_ms, unix_seconds};

/// The level (zero-based) of a character that was never in game.
const NEW_CHARACTER_LEVEL: u32 = 0;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The Discord login of an account: the account, the newest profile and its sealed email.
type DiscordRecord = (Uuid, DiscordProfile, Option<Sealed>);

#[derive(Default)]
struct Accounts {
    accounts: HashMap<Uuid, Account>,
    passwords: HashMap<String, (Uuid, String)>,
    discord: HashMap<String, DiscordRecord>,
    sessions: HashMap<[u8; 32], (Uuid, i64)>,
    login_bans: HashSet<BanKey>,
    addresses: HashMap<Uuid, Sealed>,
    totp: HashMap<Uuid, AccountTotp>,
    /// The keyed hashes of each account's recovery codes, with whether each was used.
    recovery_codes: HashMap<Uuid, Vec<(Vec<u8>, bool)>>,
}

impl Accounts {
    /// The ban keys of the stored Discord email and user of `account`.
    fn discord_ban_keys(&self, account: Uuid) -> Vec<BanKey> {
        self.discord
            .iter()
            .filter(|(_, (id, _, _))| *id == account)
            .flat_map(|(user_id, (_, _, email))| {
                let user = crate::contact_keys::discord_ban_key(user_id);
                let email = email.as_ref().map(|sealed| BanKey {
                    kind: BanKind::Email,
                    key: sealed.key.clone(),
                });
                std::iter::once(user).chain(email)
            })
            .collect()
    }
}

/// Accounts in memory.
#[derive(Clone, Default)]
pub(crate) struct MemoryAccounts(Arc<Mutex<Accounts>>);

impl MemoryAccounts {
    /// Sets the ban flag of an account.
    pub(crate) fn set_banned(&self, account_id: Uuid, banned: bool) {
        if let Some(account) = lock(&self.0).accounts.get_mut(&account_id) {
            account.banned = banned;
        }
    }

    /// The newest Discord profile and sealed email stored for a Discord user id.
    pub(crate) fn discord_profile(
        &self,
        discord_user_id: &str,
    ) -> Option<(DiscordProfile, Option<Sealed>)> {
        lock(&self.0)
            .discord
            .get(discord_user_id)
            .map(|(_, profile, email)| (profile.clone(), email.clone()))
    }

    /// Adds a login ban.
    pub(crate) fn ban_login(&self, key: BanKey) {
        lock(&self.0).login_bans.insert(key);
    }

    /// The sealed address of the newest login of an account.
    pub(crate) fn login_address(&self, account_id: Uuid) -> Option<Sealed> {
        lock(&self.0).addresses.get(&account_id).cloned()
    }
}

fn new_account(accounts: &mut Accounts, display_name: &str) -> Account {
    let account = Account {
        id: Uuid::new_v4(),
        display_name: display_name.to_owned(),
        created_at_unix: unix_seconds(),
        banned: false,
        steam_id: None,
    };
    accounts.accounts.insert(account.id, account.clone());
    account
}

impl AccountStore for MemoryAccounts {
    async fn create_password_account(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<Account, StoreError> {
        let mut accounts = lock(&self.0);
        if accounts.passwords.contains_key(username) {
            return Err(StoreError::DuplicateUsername);
        }
        let account = new_account(&mut accounts, username);
        accounts
            .passwords
            .insert(username.to_owned(), (account.id, password_hash.to_owned()));
        Ok(account)
    }

    async fn password_login(
        &self,
        username: &str,
    ) -> Result<Option<(Account, String)>, StoreError> {
        let accounts = lock(&self.0);
        Ok(accounts.passwords.get(username).and_then(|(id, hash)| {
            accounts
                .accounts
                .get(id)
                .map(|account| (account.clone(), hash.clone()))
        }))
    }

    async fn discord_account(
        &self,
        profile: &DiscordProfile,
        email: Option<&Sealed>,
    ) -> Result<Account, StoreError> {
        let mut accounts = lock(&self.0);
        let known = accounts
            .discord
            .get(&profile.user_id)
            .and_then(|(id, _, _)| accounts.accounts.get(id))
            .cloned();
        let account = known.unwrap_or_else(|| new_account(&mut accounts, &profile.display_name));
        accounts.discord.insert(
            profile.user_id.clone(),
            (account.id, profile.clone(), email.cloned()),
        );
        Ok(account)
    }

    async fn account(&self, account_id: Uuid) -> Result<Option<Account>, StoreError> {
        Ok(lock(&self.0).accounts.get(&account_id).cloned())
    }

    async fn login_ban(
        &self,
        account: Option<Uuid>,
        keys: &[BanKey],
    ) -> Result<Option<BanKind>, StoreError> {
        let accounts = lock(&self.0);
        let stored = account
            .map(|account| accounts.discord_ban_keys(account))
            .unwrap_or_default();
        Ok(keys
            .iter()
            .chain(&stored)
            .filter(|key| accounts.login_bans.contains(*key))
            .map(|key| key.kind)
            .min_by_key(|kind| kind.as_str()))
    }

    async fn record_login_address(
        &self,
        account_id: Uuid,
        address: &Sealed,
    ) -> Result<(), StoreError> {
        let mut accounts = lock(&self.0);
        if accounts.accounts.contains_key(&account_id) {
            accounts.addresses.insert(account_id, address.clone());
        }
        Ok(())
    }

    async fn totp(&self, account_id: Uuid) -> Result<Option<AccountTotp>, StoreError> {
        Ok(lock(&self.0).totp.get(&account_id).cloned())
    }

    async fn begin_totp(&self, account_id: Uuid, secret_sealed: &[u8]) -> Result<bool, StoreError> {
        let mut accounts = lock(&self.0);
        if accounts
            .totp
            .get(&account_id)
            .is_some_and(|totp| totp.confirmed)
        {
            return Ok(false);
        }
        accounts.totp.insert(
            account_id,
            AccountTotp {
                secret_sealed: secret_sealed.to_vec(),
                confirmed: false,
                last_step: None,
            },
        );
        Ok(true)
    }

    async fn confirm_totp(
        &self,
        account_id: Uuid,
        step: i64,
        recovery_code_keys: &[Vec<u8>],
    ) -> Result<bool, StoreError> {
        let mut accounts = lock(&self.0);
        let Some(totp) = accounts
            .totp
            .get_mut(&account_id)
            .filter(|totp| !totp.confirmed)
        else {
            return Ok(false);
        };
        totp.confirmed = true;
        totp.last_step = Some(step);
        accounts.recovery_codes.insert(
            account_id,
            recovery_code_keys
                .iter()
                .map(|key| (key.clone(), false))
                .collect(),
        );
        Ok(true)
    }

    async fn use_totp_step(&self, account_id: Uuid, step: i64) -> Result<bool, StoreError> {
        let mut accounts = lock(&self.0);
        let Some(totp) = accounts
            .totp
            .get_mut(&account_id)
            .filter(|totp| totp.confirmed && totp.last_step.is_none_or(|last| last < step))
        else {
            return Ok(false);
        };
        totp.last_step = Some(step);
        Ok(true)
    }

    async fn use_recovery_code(
        &self,
        account_id: Uuid,
        code_key: &[u8],
    ) -> Result<bool, StoreError> {
        let mut accounts = lock(&self.0);
        let found = accounts
            .recovery_codes
            .get_mut(&account_id)
            .and_then(|codes| {
                codes
                    .iter_mut()
                    .find(|(key, used)| key == code_key && !*used)
            });
        Ok(found.map(|(_, used)| *used = true).is_some())
    }

    async fn recovery_codes_left(&self, account_id: Uuid) -> Result<u32, StoreError> {
        let left = lock(&self.0)
            .recovery_codes
            .get(&account_id)
            .map_or(0, |codes| codes.iter().filter(|(_, used)| !used).count());
        u32::try_from(left).map_err(StoreError::unavailable)
    }

    async fn clear_totp(&self, account_id: Uuid) -> Result<bool, StoreError> {
        let mut accounts = lock(&self.0);
        accounts.recovery_codes.remove(&account_id);
        Ok(accounts.totp.remove(&account_id).is_some())
    }

    async fn discord_login(
        &self,
        account_id: Uuid,
    ) -> Result<Option<nw_db::DiscordLogin>, StoreError> {
        Ok(lock(&self.0)
            .discord
            .iter()
            .find(|(_, (id, _, _))| *id == account_id)
            .map(|(user_id, (_, profile, _))| nw_db::DiscordLogin {
                user_id: user_id.clone(),
                guild_role_ids: profile.guild_role_ids.clone(),
            }))
    }

    async fn create_launcher_session(
        &self,
        token_hash: [u8; 32],
        account_id: Uuid,
        expires_at: i64,
    ) -> Result<(), StoreError> {
        lock(&self.0)
            .sessions
            .insert(token_hash, (account_id, expires_at));
        Ok(())
    }

    async fn launcher_session_account(
        &self,
        token_hash: [u8; 32],
    ) -> Result<Option<Account>, StoreError> {
        let accounts = lock(&self.0);
        Ok(accounts
            .sessions
            .get(&token_hash)
            .filter(|(_, expires_at)| *expires_at > unix_seconds())
            .and_then(|(id, _)| accounts.accounts.get(id).cloned()))
    }

    async fn delete_launcher_session(&self, token_hash: [u8; 32]) -> Result<(), StoreError> {
        lock(&self.0).sessions.remove(&token_hash);
        Ok(())
    }
}

/// A value that expires.
struct Expiring<T> {
    value: T,
    until: Instant,
}

impl<T> Expiring<T> {
    fn new(value: T, seconds: u64) -> Self {
        Self {
            value,
            until: Instant::now() + Duration::from_secs(seconds),
        }
    }

    fn live(&self) -> bool {
        Instant::now() < self.until
    }
}

/// Game session keys in memory.
#[derive(Clone, Default)]
pub(crate) struct MemoryGameSessions(Arc<Mutex<HashMap<String, Expiring<Uuid>>>>);

impl GameSessionStore for MemoryGameSessions {
    async fn create(
        &self,
        key: &str,
        account_id: Uuid,
        claim_seconds: u64,
    ) -> Result<(), StoreError> {
        lock(&self.0).insert(key.to_owned(), Expiring::new(account_id, claim_seconds));
        Ok(())
    }

    async fn resolve(&self, key: &str, ttl_seconds: u64) -> Result<Option<Uuid>, StoreError> {
        let mut sessions = lock(&self.0);
        let Some(entry) = sessions.get(key).filter(|entry| entry.live()) else {
            sessions.remove(key);
            return Ok(None);
        };
        let account_id = entry.value;
        sessions.insert(key.to_owned(), Expiring::new(account_id, ttl_seconds));
        Ok(Some(account_id))
    }

    async fn revoke(&self, key: &str) -> Result<(), StoreError> {
        lock(&self.0).remove(key);
        Ok(())
    }
}

#[derive(Default)]
struct Characters {
    worlds: HashMap<Uuid, Vec<Character>>,
    names: HashMap<String, Uuid>,
    banned: HashSet<Uuid>,
    banned_addresses: HashSet<BanKey>,
    steam_ids: HashMap<Uuid, u64>,
}

/// Characters and names in memory.
#[derive(Clone)]
pub(crate) struct MemoryCharacters(Arc<Mutex<Characters>>);

impl MemoryCharacters {
    /// A store with these worlds and no characters.
    pub(crate) fn new(world_ids: &[Uuid]) -> Self {
        let worlds = world_ids.iter().map(|id| (*id, Vec::new())).collect();
        Self(Arc::new(Mutex::new(Characters {
            worlds,
            ..Characters::default()
        })))
    }

    /// Bans `account`.
    pub(crate) fn ban(&self, account: Uuid) {
        lock(&self.0).banned.insert(account);
    }

    /// Bans the address of the ban key `address`.
    pub(crate) fn ban_address(&self, address: BanKey) {
        lock(&self.0).banned_addresses.insert(address);
    }
}

impl CharacterStore for MemoryCharacters {
    async fn characters(
        &self,
        world_id: Uuid,
        account_id: Uuid,
    ) -> Result<Vec<Character>, StoreError> {
        let characters = lock(&self.0);
        let world = characters
            .worlds
            .get(&world_id)
            .ok_or(StoreError::UnknownWorld)?;
        Ok(world
            .iter()
            .filter(|character| character.account_id == account_id)
            .cloned()
            .collect())
    }

    async fn character(
        &self,
        world_id: Uuid,
        character_id: Uuid,
    ) -> Result<Option<Character>, StoreError> {
        let characters = lock(&self.0);
        let world = characters
            .worlds
            .get(&world_id)
            .ok_or(StoreError::UnknownWorld)?;
        Ok(world
            .iter()
            .find(|character| character.id == character_id)
            .cloned())
    }

    async fn name_taken(&self, name: &str) -> Result<bool, StoreError> {
        Ok(lock(&self.0).names.contains_key(&name.to_lowercase()))
    }

    async fn login_refused(&self, account: Uuid, address: &BanKey) -> Result<bool, StoreError> {
        let characters = lock(&self.0);
        Ok(characters.banned.contains(&account) || characters.banned_addresses.contains(address))
    }

    async fn bind_steam_id(&self, account: Uuid, steam_id: u64) -> Result<SteamIdBind, StoreError> {
        Ok(match lock(&self.0).steam_ids.entry(account) {
            Entry::Vacant(vacant) => {
                vacant.insert(steam_id);
                SteamIdBind::First
            }
            Entry::Occupied(kept) if *kept.get() == steam_id => SteamIdBind::Same,
            Entry::Occupied(_) => SteamIdBind::Refused,
        })
    }

    async fn account_steam_id(&self, account: Uuid) -> Result<Option<u64>, StoreError> {
        Ok(lock(&self.0).steam_ids.get(&account).copied())
    }

    async fn create(&self, world_id: Uuid, new: &NewCharacter) -> Result<Character, StoreError> {
        let mut characters = lock(&self.0);
        if !characters.worlds.contains_key(&world_id) {
            return Err(StoreError::UnknownWorld);
        }
        let name_key = new.name.to_lowercase();
        if characters.names.contains_key(&name_key) {
            return Err(StoreError::DuplicateCharacterName);
        }
        let character = Character {
            id: new.id,
            account_id: new.account_id,
            name: new.name.clone(),
            appearance: new.appearance.clone(),
            created_at_unix: unix_seconds(),
            level: NEW_CHARACTER_LEVEL,
            published_look: None,
            last_played_unix: unix_seconds(),
        };
        characters.names.insert(name_key, new.id);
        characters
            .worlds
            .entry(world_id)
            .or_default()
            .push(character.clone());
        Ok(character)
    }

    async fn delete(
        &self,
        world_id: Uuid,
        account_id: Uuid,
        character_id: Uuid,
    ) -> Result<bool, StoreError> {
        let mut characters = lock(&self.0);
        let world = characters
            .worlds
            .get_mut(&world_id)
            .ok_or(StoreError::UnknownWorld)?;
        let Some(at) = world.iter().position(|character| {
            character.id == character_id && character.account_id == account_id
        }) else {
            return Ok(false);
        };
        let character = world.remove(at);
        characters.names.remove(&character.name.to_lowercase());
        Ok(true)
    }
}

/// Rate-limit counters in memory.
#[derive(Clone, Default)]
pub(crate) struct MemoryRateLimiter(Arc<Mutex<HashMap<String, Expiring<u64>>>>);

impl RateLimiter for MemoryRateLimiter {
    async fn increment(&self, key: &str, window_seconds: u64) -> Result<u64, StoreError> {
        let mut counters = lock(&self.0);
        match counters.get_mut(key).filter(|entry| entry.live()) {
            Some(entry) => {
                entry.value += 1;
                Ok(entry.value)
            }
            None => {
                counters.insert(key.to_owned(), Expiring::new(1, window_seconds));
                Ok(1)
            }
        }
    }

    async fn release(&self, key: &str) -> Result<(), StoreError> {
        if let Some(entry) = lock(&self.0).get_mut(key).filter(|entry| entry.live()) {
            entry.value = entry.value.saturating_sub(1);
        }
        Ok(())
    }
}

#[derive(Default)]
struct DiscordStates {
    verifiers: HashMap<String, Expiring<String>>,
    results: HashMap<String, Expiring<LauncherSession>>,
    codes: HashMap<String, Expiring<Uuid>>,
}

/// Discord login attempts in memory.
#[derive(Clone, Default)]
pub(crate) struct MemoryDiscordStates(Arc<Mutex<DiscordStates>>);

impl DiscordStateStore for MemoryDiscordStates {
    async fn begin(&self, state: &str, verifier: &str, ttl_seconds: u64) -> Result<(), StoreError> {
        lock(&self.0).verifiers.insert(
            state.to_owned(),
            Expiring::new(verifier.to_owned(), ttl_seconds),
        );
        Ok(())
    }

    async fn take_verifier(&self, state: &str) -> Result<Option<String>, StoreError> {
        Ok(lock(&self.0)
            .verifiers
            .get_mut(state)
            .filter(|entry| entry.live() && !entry.value.is_empty())
            .map(|entry| std::mem::take(&mut entry.value)))
    }

    async fn complete(
        &self,
        state: &str,
        session: &LauncherSession,
        ttl_seconds: u64,
    ) -> Result<(), StoreError> {
        lock(&self.0).results.insert(
            state.to_owned(),
            Expiring::new(session.clone(), ttl_seconds),
        );
        Ok(())
    }

    async fn poll(&self, state: &str) -> Result<DiscordAttempt, StoreError> {
        let mut states = lock(&self.0);
        if let Some(result) = states.results.remove(state).filter(|entry| entry.live()) {
            states.verifiers.remove(state);
            return Ok(DiscordAttempt::Ready(result.value));
        }
        if states.codes.get(state).is_some_and(|entry| entry.live()) {
            return Ok(DiscordAttempt::CodeNeeded);
        }
        if states
            .verifiers
            .get(state)
            .is_some_and(|entry| entry.live())
        {
            Ok(DiscordAttempt::Pending)
        } else {
            Ok(DiscordAttempt::Unknown)
        }
    }

    async fn need_code(
        &self,
        state: &str,
        account_id: Uuid,
        ttl_seconds: u64,
    ) -> Result<(), StoreError> {
        lock(&self.0)
            .codes
            .insert(state.to_owned(), Expiring::new(account_id, ttl_seconds));
        Ok(())
    }

    async fn code_account(&self, state: &str) -> Result<Option<Uuid>, StoreError> {
        Ok(lock(&self.0)
            .codes
            .get(state)
            .filter(|entry| entry.live())
            .map(|entry| entry.value))
    }

    async fn end_attempt(&self, state: &str) -> Result<(), StoreError> {
        let mut states = lock(&self.0);
        states.codes.remove(state);
        states.verifiers.remove(state);
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct MemoryEntry {
    account_id: Uuid,
    character_id: Uuid,
    joined_ms: u64,
    refreshed_ms: u64,
}

#[derive(Default)]
struct WorldQueue {
    waiting: HashMap<String, MemoryEntry>,
    admitted: HashMap<String, (EntryRecord, u64)>,
    accounts: HashMap<Uuid, String>,
    /// Free player slots and their end, Unix ms of the real clock (like the Valkey key expiry).
    free_slots: Option<(u32, u64)>,
    /// The live layers and the end of the report, like [`Self::free_slots`].
    layers: Option<(Vec<LayerReport>, u64)>,
    /// The layer wishes by account.
    wishes: HashMap<Uuid, LayerWish>,
}

/// Login queues in memory, with the rules of the Valkey script.
#[derive(Clone, Default)]
pub(crate) struct MemoryQueue(Arc<Mutex<HashMap<Uuid, WorldQueue>>>);

impl WorldQueue {
    fn forget(&mut self, ticket: &str) {
        self.waiting.remove(ticket);
        self.admitted.remove(ticket);
        self.accounts.retain(|_, owned| owned != ticket);
    }

    fn order(&self) -> Vec<String> {
        let mut tickets: Vec<(&String, u64)> = self
            .waiting
            .iter()
            .map(|(ticket, entry)| (ticket, entry.joined_ms))
            .collect();
        tickets.sort_by(|left, right| left.1.cmp(&right.1).then(left.0.cmp(right.0)));
        tickets
            .into_iter()
            .map(|(ticket, _)| ticket.clone())
            .collect()
    }
}

impl LayerStore for MemoryQueue {
    async fn set_layers(
        &self,
        world: Uuid,
        layers: &[LayerReport],
        ttl_ms: u64,
    ) -> Result<(), StoreError> {
        lock(&self.0).entry(world).or_default().layers =
            Some((layers.to_vec(), unix_ms().saturating_add(ttl_ms)));
        Ok(())
    }

    async fn layers(&self, world: Uuid) -> Result<Vec<LayerReport>, StoreError> {
        Ok(lock(&self.0)
            .get(&world)
            .and_then(|queue| queue.layers.as_ref())
            .filter(|(_, ends_ms)| *ends_ms > unix_ms())
            .map(|(layers, _)| layers.clone())
            .unwrap_or_default())
    }

    async fn set_wish(
        &self,
        world: Uuid,
        account: Uuid,
        wish: &LayerWish,
    ) -> Result<(), StoreError> {
        lock(&self.0)
            .entry(world)
            .or_default()
            .wishes
            .insert(account, wish.clone());
        Ok(())
    }

    async fn wish(&self, world: Uuid, account: Uuid) -> Result<LayerWish, StoreError> {
        Ok(lock(&self.0)
            .get(&world)
            .and_then(|queue| queue.wishes.get(&account))
            .cloned()
            .unwrap_or_default())
    }

    async fn take_wish(&self, world: Uuid, account: Uuid) -> Result<LayerWish, StoreError> {
        let wish = self.wish(world, account).await?;
        if let Some(kept) = lock(&self.0)
            .get_mut(&world)
            .and_then(|queue| queue.wishes.get_mut(&account))
        {
            kept.layer = None;
        }
        Ok(wish)
    }
}

impl QueueStore for MemoryQueue {
    async fn update(
        &self,
        settings: &QueueSettings,
        account_id: Uuid,
        action: QueueAction,
        time: QueueTime,
    ) -> Result<Option<QueueStatus>, StoreError> {
        let now_ms = match time {
            QueueTime::StoreClock => unix_ms(),
            QueueTime::At(ms) => ms,
        };
        let mut worlds = lock(&self.0);
        let queue = worlds.entry(settings.world_id).or_default();
        let stale_before = now_ms.saturating_sub(settings.stale_after_ms);
        let stale: Vec<String> = queue
            .waiting
            .iter()
            .filter(|(_, entry)| entry.refreshed_ms < stale_before)
            .map(|(ticket, _)| ticket.clone())
            .collect();
        for ticket in stale {
            queue.forget(&ticket);
        }
        queue
            .admitted
            .retain(|_, (_, expires_ms)| *expires_ms > now_ms);
        let ticket = match action {
            QueueAction::Join {
                character_id,
                new_ticket_id,
            } => {
                let existing = queue.accounts.get(&account_id).cloned();
                let reuse = existing.as_ref().filter(|ticket| {
                    queue
                        .waiting
                        .get(*ticket)
                        .map(|entry| entry.character_id)
                        .or_else(|| {
                            queue
                                .admitted
                                .get(*ticket)
                                .map(|(record, _)| record.character_id)
                        })
                        == Some(character_id)
                });
                match reuse {
                    Some(ticket) => ticket.clone(),
                    None => {
                        if let Some(old) = existing {
                            queue.forget(&old);
                        }
                        queue.waiting.insert(
                            new_ticket_id.clone(),
                            MemoryEntry {
                                account_id,
                                character_id,
                                joined_ms: now_ms,
                                refreshed_ms: now_ms,
                            },
                        );
                        queue.accounts.insert(account_id, new_ticket_id.clone());
                        new_ticket_id
                    }
                }
            }
            QueueAction::Refresh { ticket_id } => {
                let owner = queue
                    .waiting
                    .get(&ticket_id)
                    .map(|entry| entry.account_id)
                    .or_else(|| {
                        queue
                            .admitted
                            .get(&ticket_id)
                            .map(|(record, _)| record.account_id)
                    });
                if owner != Some(account_id) {
                    return Ok(None);
                }
                ticket_id
            }
        };
        if let Some(entry) = queue.waiting.get_mut(&ticket) {
            entry.refreshed_ms = now_ms;
        }
        let free_slots = queue
            .free_slots
            .filter(|(_, ends_ms)| *ends_ms > unix_ms())
            .map_or(0, |(slots, _)| slots);
        let limit = settings.capacity.min(free_slots) as usize;
        for head in queue.order() {
            if queue.admitted.len() >= limit {
                break;
            }
            if let Some(entry) = queue.waiting.remove(&head) {
                let expires_ms = now_ms + ENTRY_TICKET_SECONDS * MILLIS_PER_SECOND;
                let record = EntryRecord {
                    ticket_id: head.clone(),
                    account_id: entry.account_id,
                    world_id: settings.world_id,
                    character_id: entry.character_id,
                    expires_at: i64::try_from(expires_ms / MILLIS_PER_SECOND).unwrap_or(i64::MAX),
                };
                queue.admitted.insert(head, (record, expires_ms));
            }
        }
        if let Some((record, _)) = queue.admitted.get(&ticket) {
            return Ok(Some(QueueStatus::Admitted(record.clone())));
        }
        let position = queue.order().iter().position(|waiting| *waiting == ticket);
        Ok(position.map(|index| QueueStatus::Waiting {
            ticket_id: ticket,
            position: index as u64 + 1,
        }))
    }

    async fn set_free_slots(
        &self,
        world_id: Uuid,
        slots: u32,
        ttl_ms: u64,
    ) -> Result<(), StoreError> {
        lock(&self.0).entry(world_id).or_default().free_slots =
            Some((slots, unix_ms().saturating_add(ttl_ms)));
        Ok(())
    }

    async fn free_slots(&self, world_id: Uuid) -> Result<u32, StoreError> {
        Ok(lock(&self.0)
            .get(&world_id)
            .and_then(|queue| queue.free_slots)
            .filter(|(_, ends_ms)| *ends_ms > unix_ms())
            .map_or(0, |(slots, _)| slots))
    }

    async fn take_entry(&self, ticket_id: &str) -> Result<Option<EntryRecord>, StoreError> {
        let mut worlds = lock(&self.0);
        for queue in worlds.values_mut() {
            if let Some((record, _)) = queue.admitted.remove(ticket_id) {
                queue.accounts.retain(|_, owned| owned != ticket_id);
                return Ok(Some(record));
            }
        }
        Ok(None)
    }
}

/// A page request: namespace, board, order, page number, page size.
pub(crate) type PageRequest = (String, String, BoardOrder, u32, u32);
/// A stat values request: scope, stat ids, entity ids.
pub(crate) type ValuesRequest = (String, Vec<String>, Vec<String>);

#[derive(Default)]
struct Stats {
    boards: HashMap<String, BoardPage>,
    values: StatValues,
    last_page: Option<PageRequest>,
    last_values: Option<ValuesRequest>,
}

/// The store of each account in memory: its entitlements, its wallet and its consumables.
#[derive(Default)]
struct AccountStores {
    held: HashMap<Uuid, Vec<AccountEntitlement>>,
    wallets: HashMap<Uuid, Wallet>,
    consumables: HashMap<Uuid, Vec<AccountConsumable>>,
}

/// Store entitlements and wallets in memory, by account.
#[derive(Clone, Default)]
pub(crate) struct MemoryEntitlements(Arc<Mutex<AccountStores>>);

impl MemoryEntitlements {
    /// `account` holds `held`.
    pub(crate) fn hold(&self, account: Uuid, held: AccountEntitlement) {
        lock(&self.0).held.entry(account).or_default().push(held);
    }

    /// The wallet of `account` is `wallet`.
    pub(crate) fn set_wallet(&self, account: Uuid, wallet: Wallet) {
        lock(&self.0).wallets.insert(account, wallet);
    }

    /// `account` holds the consumable `held`.
    pub(crate) fn hold_consumable(&self, account: Uuid, held: AccountConsumable) {
        lock(&self.0)
            .consumables
            .entry(account)
            .or_default()
            .push(held);
    }
}

impl EntitlementStore for MemoryEntitlements {
    async fn held(&self, account: Uuid) -> Result<Vec<AccountEntitlement>, StoreError> {
        Ok(lock(&self.0)
            .held
            .get(&account)
            .cloned()
            .unwrap_or_default())
    }

    async fn wallet(&self, account: Uuid) -> Result<Wallet, StoreError> {
        Ok(lock(&self.0)
            .wallets
            .get(&account)
            .copied()
            .unwrap_or_default())
    }

    async fn consumables(&self, account: Uuid) -> Result<Vec<AccountConsumable>, StoreError> {
        Ok(lock(&self.0)
            .consumables
            .get(&account)
            .cloned()
            .unwrap_or_default())
    }
}

/// Stats in memory: set boards and values answer every request, and the last requests are kept.
#[derive(Clone, Default)]
pub(crate) struct MemoryStats(Arc<Mutex<Stats>>);

impl MemoryStats {
    /// Board `board_id` answers every page request with `page`.
    pub(crate) fn set_board(&self, board_id: &str, page: BoardPage) {
        lock(&self.0).boards.insert(board_id.to_owned(), page);
    }

    /// Every stat values request gets `values`.
    pub(crate) fn set_values(&self, values: StatValues) {
        lock(&self.0).values = values;
    }

    /// The last page request.
    pub(crate) fn last_page(&self) -> Option<PageRequest> {
        lock(&self.0).last_page.clone()
    }

    /// The last stat values request.
    pub(crate) fn last_values_query(&self) -> Option<ValuesRequest> {
        lock(&self.0).last_values.clone()
    }
}

impl StatsStore for MemoryStats {
    async fn leaderboard_page(
        &self,
        namespace: &str,
        board_id: &str,
        order: BoardOrder,
        page_number: u32,
        page_size: u32,
    ) -> Result<BoardPage, StoreError> {
        let mut stats = lock(&self.0);
        stats.last_page = Some((
            namespace.to_owned(),
            board_id.to_owned(),
            order,
            page_number,
            page_size,
        ));
        Ok(stats.boards.get(board_id).cloned().unwrap_or(BoardPage {
            entries: Vec::new(),
            size: 0,
        }))
    }

    async fn leaderboard_entries(
        &self,
        _namespace: &str,
        board_id: &str,
        _order: BoardOrder,
        entity_ids: &[String],
    ) -> Result<Vec<BoardEntry>, StoreError> {
        Ok(lock(&self.0)
            .boards
            .get(board_id)
            .map(|page| {
                page.entries
                    .iter()
                    .filter(|entry| entity_ids.contains(&entry.entity_id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn stat_values(
        &self,
        _namespace: &str,
        scope: &str,
        stat_ids: &[String],
        entity_ids: &[String],
    ) -> Result<StatValues, StoreError> {
        let mut stats = lock(&self.0);
        stats.last_values = Some((scope.to_owned(), stat_ids.to_vec(), entity_ids.to_vec()));
        Ok(stats.values.clone())
    }
}

/// The analytics stream in memory.
#[derive(Clone, Default)]
pub(crate) struct MemoryAnalytics(Arc<Mutex<Vec<(String, AnalyticsRecord)>>>);

impl MemoryAnalytics {
    /// Every stored record with its stream.
    pub(crate) fn records(&self) -> Vec<(String, AnalyticsRecord)> {
        lock(&self.0).clone()
    }
}

impl AnalyticsStore for MemoryAnalytics {
    async fn put_records(
        &self,
        stream_name: &str,
        records: &[AnalyticsRecord],
    ) -> Result<Vec<i64>, StoreError> {
        let mut stored = lock(&self.0);
        let first = i64::try_from(stored.len()).unwrap_or(i64::MAX);
        stored.extend(
            records
                .iter()
                .map(|record| (stream_name.to_owned(), record.clone())),
        );
        Ok((first..).take(records.len()).collect())
    }

    async fn delete_older_than(&self, _retention_seconds: u64) -> Result<u64, StoreError> {
        // The memory stream keeps no receive times: every record is new.
        Ok(0)
    }
}

/// Privacy settings in memory, by account.
#[derive(Clone, Default)]
pub(crate) struct MemoryPrivacy(Arc<Mutex<HashMap<Uuid, Vec<PrivacySetting>>>>);

impl PrivacyStore for MemoryPrivacy {
    async fn settings(&self, account: Uuid) -> Result<Vec<PrivacySetting>, StoreError> {
        Ok(lock(&self.0).get(&account).cloned().unwrap_or_default())
    }

    async fn set(
        &self,
        account: Uuid,
        settings: &[(String, String)],
    ) -> Result<Vec<PrivacySetting>, StoreError> {
        let now_ms = unix_ms();
        let mut accounts = lock(&self.0);
        let stored = accounts.entry(account).or_default();
        let mut changed = Vec::with_capacity(settings.len());
        for (alias, value) in settings {
            let setting = PrivacySetting {
                alias: alias.clone(),
                value: value.clone(),
                updated_at_ms: now_ms,
            };
            stored.retain(|known| known.alias != *alias);
            stored.push(setting.clone());
            changed.push(setting);
        }
        Ok(changed)
    }
}

/// Contract checks shared by the in-memory and the real stores.
pub(crate) mod contract {
    use nw_bus::{LayerId, LayerPing};

    use super::*;

    const HASH: &str = "$argon2id$stored";
    const FAR_FUTURE: i64 = 4_102_444_800;
    const PAST: i64 = 1_000_000_000;
    const SHORT_SECONDS: u64 = 60;
    const LONG_SECONDS: u64 = 600;
    const LIMIT_WINDOW: u64 = 60;
    const SESSION_EXPIRES_AT: i64 = 1_760_400_000;

    /// A name no other test run uses.
    pub(crate) fn unique(prefix: &str) -> String {
        format!("{prefix}{}", Uuid::new_v4().simple())
    }

    /// Checks the login bans and the stored address of an [`AccountStore`]: `account` logged in
    /// with Discord `profile` and the sealed `email`. Each ban is added through `nw_db` for
    /// PostgreSQL and through [`MemoryAccounts::ban_login`] in memory, by [`BanLogin`].
    async fn login_bans<S: AccountStore + BanLogin>(
        store: &S,
        account: &Account,
        profile: &DiscordProfile,
        email: &Sealed,
    ) {
        let address = BanKey {
            kind: BanKind::Address,
            key: unique("a").into_bytes(),
        };
        let email_key = BanKey {
            kind: BanKind::Email,
            key: email.key.clone(),
        };
        let user = crate::contact_keys::discord_ban_key(&profile.user_id);
        assert_eq!(
            store
                .login_ban(Some(account.id), std::slice::from_ref(&address))
                .await
                .expect("clean"),
            None
        );
        store
            .record_login_address(account.id, email)
            .await
            .expect("address");
        for key in [address.clone(), email_key.clone(), user.clone()] {
            let ban = unique("b");
            store.ban(&key, &ban).await;
            let by_key = store
                .login_ban(None, std::slice::from_ref(&key))
                .await
                .expect("by key");
            assert_eq!(by_key, Some(key.kind), "a login that gives the {ban}");
            let by_account = store
                .login_ban(Some(account.id), &[])
                .await
                .expect("by account");
            let stored = key.kind != BanKind::Address;
            assert_eq!(
                by_account,
                stored.then_some(key.kind),
                "the stored email and user of the account"
            );
            store.unban(&key).await;
        }
    }

    /// Checks the authenticator rows of an [`AccountStore`] for `account`.
    async fn authenticator<S: AccountStore>(store: &S, account: Uuid) {
        const STEP: i64 = 58_000_000;
        let codes = vec![unique("c").into_bytes(), unique("c").into_bytes()];
        assert_eq!(store.totp(account).await.expect("none"), None);
        assert!(store.begin_totp(account, b"first").await.expect("begin"));
        assert!(store.begin_totp(account, b"second").await.expect("again"));
        assert!(!store.use_totp_step(account, STEP).await.expect("early"));
        assert!(
            store
                .confirm_totp(account, STEP, &codes)
                .await
                .expect("confirm")
        );
        assert!(
            !store
                .confirm_totp(account, STEP, &codes)
                .await
                .expect("again")
        );
        assert_eq!(
            store.totp(account).await.expect("row"),
            Some(AccountTotp {
                secret_sealed: b"second".to_vec(),
                confirmed: true,
                last_step: Some(STEP),
            })
        );
        assert!(!store.begin_totp(account, b"third").await.expect("kept"));
        assert!(!store.use_totp_step(account, STEP).await.expect("used"));
        assert!(store.use_totp_step(account, STEP + 1).await.expect("next"));
        assert_eq!(store.recovery_codes_left(account).await.expect("left"), 2);
        assert!(
            store
                .use_recovery_code(account, &codes[0])
                .await
                .expect("code")
        );
        assert!(
            !store
                .use_recovery_code(account, &codes[0])
                .await
                .expect("used")
        );
        assert_eq!(store.recovery_codes_left(account).await.expect("left"), 1);
        assert!(store.clear_totp(account).await.expect("clear"));
        assert!(!store.clear_totp(account).await.expect("again"));
        assert_eq!(store.recovery_codes_left(account).await.expect("left"), 0);
    }

    /// Adds and removes a login ban in the store under test.
    pub(crate) trait BanLogin {
        /// Adds a ban of `key` with `reason`.
        async fn ban(&self, key: &BanKey, reason: &str);
        /// Removes the ban of `key`.
        async fn unban(&self, key: &BanKey);
    }

    /// Checks an [`AccountStore`].
    pub(crate) async fn accounts(store: impl AccountStore + BanLogin) {
        let username = unique("u");
        let account = store
            .create_password_account(&username, HASH)
            .await
            .expect("create");
        assert!(matches!(
            store.create_password_account(&username, HASH).await,
            Err(StoreError::DuplicateUsername)
        ));
        assert_eq!(
            store.password_login(&username).await.expect("login"),
            Some((account.clone(), HASH.to_owned()))
        );
        assert_eq!(
            store.password_login(&unique("u")).await.expect("none"),
            None
        );

        let profile = DiscordProfile {
            user_id: unique("d"),
            username: "nelly".to_owned(),
            display_name: "Nelly".to_owned(),
            email: Some("nelly@example.org".to_owned()),
            email_verified: true,
            guild_role_ids: Vec::new(),
        };
        let email = Sealed {
            sealed: b"sealed email".to_vec(),
            key: unique("e").into_bytes(),
        };
        let first = store
            .discord_account(&profile, Some(&email))
            .await
            .expect("discord");
        let renamed = DiscordProfile {
            display_name: "Renamed".to_owned(),
            ..profile.clone()
        };
        let again = store
            .discord_account(&renamed, Some(&email))
            .await
            .expect("again");
        assert_eq!(first, again);
        assert_eq!(
            store.account(first.id).await.expect("account"),
            Some(first.clone())
        );
        assert_eq!(store.account(Uuid::new_v4()).await.expect("none"), None);
        login_bans(&store, &first, &profile, &email).await;
        authenticator(&store, account.id).await;

        let live = crate::keys::token_hash(&unique("t"));
        let old = crate::keys::token_hash(&unique("t"));
        store
            .create_launcher_session(live, account.id, FAR_FUTURE)
            .await
            .expect("live");
        store
            .create_launcher_session(old, account.id, PAST)
            .await
            .expect("old");
        assert_eq!(
            store.launcher_session_account(live).await.expect("live"),
            Some(account)
        );
        assert_eq!(
            store.launcher_session_account(old).await.expect("old"),
            None
        );
        store.delete_launcher_session(live).await.expect("delete");
        assert_eq!(
            store.launcher_session_account(live).await.expect("gone"),
            None
        );
    }

    /// Checks a [`CharacterStore`] that knows the worlds `first` and `second`.
    pub(crate) async fn characters(store: impl CharacterStore, first: Uuid, second: Uuid) {
        let account = Uuid::new_v4();
        let name = unique("N");
        let new = |name: &str| NewCharacter {
            id: Uuid::new_v4(),
            account_id: account,
            name: name.to_owned(),
            appearance: serde_json::json!({"Name": name}),
        };
        assert!(
            store
                .characters(first, account)
                .await
                .expect("none")
                .is_empty()
        );
        assert!(!store.name_taken(&name).await.expect("free"));
        let created = store.create(first, &new(&name)).await.expect("create");
        assert_eq!(created.name, name);
        assert_eq!(
            store.characters(first, account).await.expect("list"),
            vec![created.clone()]
        );
        assert!(
            store
                .characters(second, account)
                .await
                .expect("other")
                .is_empty()
        );
        assert_eq!(
            store.character(first, created.id).await.expect("load"),
            Some(created.clone())
        );
        assert_eq!(
            store.character(second, created.id).await.expect("other"),
            None
        );
        assert!(store.name_taken(&name.to_uppercase()).await.expect("taken"));
        assert!(matches!(
            store.create(second, &new(&name.to_lowercase())).await,
            Err(StoreError::DuplicateCharacterName)
        ));
        assert!(matches!(
            store.create(Uuid::new_v4(), &new(&unique("N"))).await,
            Err(StoreError::UnknownWorld)
        ));
        assert!(matches!(
            store.characters(Uuid::new_v4(), account).await,
            Err(StoreError::UnknownWorld)
        ));
        assert!(
            !store
                .delete(first, Uuid::new_v4(), created.id)
                .await
                .expect("other account"),
            "another account cannot delete it"
        );
        assert!(
            store
                .delete(first, account, created.id)
                .await
                .expect("delete")
        );
        assert_eq!(
            store.character(first, created.id).await.expect("gone"),
            None
        );
        assert!(!store.name_taken(&name).await.expect("freed"));
        assert!(
            !store
                .delete(first, account, created.id)
                .await
                .expect("again")
        );
    }

    /// Checks a [`GameSessionStore`].
    pub(crate) async fn game_sessions(store: impl GameSessionStore) {
        let key = unique("k");
        let account = Uuid::new_v4();
        assert_eq!(store.resolve(&key, LONG_SECONDS).await.expect("none"), None);
        store
            .create(&key, account, SHORT_SECONDS)
            .await
            .expect("create");
        assert_eq!(
            store.resolve(&key, LONG_SECONDS).await.expect("resolve"),
            Some(account)
        );
        assert_eq!(
            store.resolve(&key, LONG_SECONDS).await.expect("again"),
            Some(account)
        );
        store.revoke(&key).await.expect("revoke");
        assert_eq!(store.resolve(&key, LONG_SECONDS).await.expect("gone"), None);
    }

    /// Checks a [`RateLimiter`].
    pub(crate) async fn rate_limiter(store: impl RateLimiter) {
        let key = unique("r");
        assert_eq!(store.increment(&key, LIMIT_WINDOW).await.expect("one"), 1);
        assert_eq!(store.increment(&key, LIMIT_WINDOW).await.expect("two"), 2);
        store.release(&key).await.expect("release");
        assert_eq!(store.increment(&key, LIMIT_WINDOW).await.expect("again"), 2);
        let absent = unique("r");
        store.release(&absent).await.expect("release absent");
        assert_eq!(
            store.increment(&absent, LIMIT_WINDOW).await.expect("first"),
            1
        );
    }

    /// Checks that a [`QueueStore`] can use its own clock: an admitted entry expires one entry
    /// lifetime after the current time.
    pub(crate) async fn queue_store_clock(store: impl QueueStore) {
        let settings = QueueSettings {
            world_id: Uuid::new_v4(),
            capacity: ONE_SLOT,
            stale_after_ms: STALE_AFTER_MS,
        };
        open_slots(&store, &settings).await;
        let before = unix_seconds();
        let status = store
            .update(
                &settings,
                Uuid::new_v4(),
                join(Uuid::new_v4()),
                QueueTime::StoreClock,
            )
            .await
            .expect("join");
        let Some(QueueStatus::Admitted(record)) = status else {
            panic!("expected an admitted entry, got {status:?}");
        };
        let lifetime = i64::try_from(ENTRY_TICKET_SECONDS).expect("small");
        assert!(
            (before + lifetime - CLOCK_SLACK_SECONDS
                ..=unix_seconds() + lifetime + CLOCK_SLACK_SECONDS)
                .contains(&record.expires_at),
            "expiry {} is not one entry lifetime after now",
            record.expires_at
        );
    }

    /// Free player slots of the queue checks that are not about free slots.
    const MANY_SLOTS: u32 = 1_000;
    /// Lifetime of the free-slot count in the checks.
    pub(crate) const SLOTS_TTL_MS: u64 = 60_000;
    const TWO_SLOTS: u32 = 2;
    const FIVE_SLOTS: u32 = 5;

    async fn open_slots(store: &impl QueueStore, settings: &QueueSettings) {
        store
            .set_free_slots(settings.world_id, MANY_SLOTS, SLOTS_TTL_MS)
            .await
            .expect("free slots");
    }

    /// Checks that a [`QueueStore`] admits only while the director reports free player slots,
    /// and never more than the entry ticket limit.
    pub(crate) async fn free_slots(store: impl QueueStore) {
        let settings = QueueSettings {
            world_id: Uuid::new_v4(),
            capacity: TWO_SLOTS,
            stale_after_ms: STALE_AFTER_MS,
        };
        let at = |seconds: u64| QueueTime::At(START_MS + seconds * SECOND_MS);
        let (first_ticket, _) = waiting(
            store
                .update(&settings, Uuid::new_v4(), join(Uuid::new_v4()), at(0))
                .await
                .expect("no slots"),
        );
        let slots = |count| store.set_free_slots(settings.world_id, count, SLOTS_TTL_MS);
        assert_eq!(
            store.free_slots(settings.world_id).await.expect("none"),
            0,
            "no report: no slot"
        );
        slots(ONE_SLOT).await.expect("one slot");
        assert_eq!(
            store.free_slots(settings.world_id).await.expect("read"),
            ONE_SLOT
        );
        let first = store
            .update(&settings, Uuid::new_v4(), refresh(&first_ticket), at(1))
            .await
            .expect("refresh");
        assert_eq!(first, None, "only the owner refreshes");
        let second = Uuid::new_v4();
        let (second_ticket, position) = waiting(
            store
                .update(&settings, second, join(Uuid::new_v4()), at(1))
                .await
                .expect("second"),
        );
        assert_eq!(position, 1, "the first entry took the one slot");
        slots(FIVE_SLOTS).await.expect("five slots");
        admitted(
            store
                .update(&settings, second, refresh(&second_ticket), at(2))
                .await
                .expect("second admitted"),
        );
        waiting(
            store
                .update(&settings, Uuid::new_v4(), join(Uuid::new_v4()), at(2))
                .await
                .expect("third"),
        );
    }

    /// Checks that a [`LayerStore`] gives the layers and the wish of a world back, and that the
    /// layer asked for by hand counts for one login.
    pub(crate) async fn layers(store: impl LayerStore) {
        const PING_MS: u32 = 40;
        let (world, account) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(store.layers(world).await.expect("no report"), []);
        let reports = [LayerReport {
            layer: LayerId::FIRST,
            players: ONE_SLOT,
            full: false,
        }];
        store
            .set_layers(world, &reports, SLOTS_TTL_MS)
            .await
            .expect("report");
        assert_eq!(store.layers(world).await.expect("layers"), reports);
        let empty = LayerWish::default();
        assert_eq!(store.wish(world, account).await.expect("no wish"), empty);
        let wish = LayerWish {
            layer: Some(LayerId::FIRST),
            pings: vec![LayerPing {
                layer: LayerId::FIRST,
                ping_ms: PING_MS,
            }],
        };
        store.set_wish(world, account, &wish).await.expect("wish");
        assert_eq!(store.wish(world, account).await.expect("read"), wish);
        assert_eq!(store.take_wish(world, account).await.expect("taken"), wish);
        let times = LayerWish {
            layer: None,
            ..wish.clone()
        };
        assert_eq!(store.take_wish(world, account).await.expect("again"), times);
        store.set_wish(world, account, &wish).await.expect("wish");
        store.set_wish(world, account, &empty).await.expect("none");
        assert_eq!(store.wish(world, account).await.expect("cleared"), empty);
        let other = store.wish(Uuid::new_v4(), account).await;
        assert_eq!(other.expect("another world"), empty);
    }

    /// Start time of the queue checks, ms.
    pub(crate) const START_MS: u64 = 1_760_400_000_000;
    /// Stale limit of the queue checks.
    pub(crate) const STALE_AFTER_MS: u64 = 40_000;
    /// Allowed difference between the test clock and the store clock.
    const CLOCK_SLACK_SECONDS: i64 = 2;
    const SECOND_MS: u64 = 1_000;
    const ONE_SLOT: u32 = 1;

    fn join(character_id: Uuid) -> QueueAction {
        QueueAction::Join {
            character_id,
            new_ticket_id: unique("t"),
        }
    }

    fn refresh(ticket_id: &str) -> QueueAction {
        QueueAction::Refresh {
            ticket_id: ticket_id.to_owned(),
        }
    }

    fn waiting(status: Option<QueueStatus>) -> (String, u64) {
        match status {
            Some(QueueStatus::Waiting {
                ticket_id,
                position,
            }) => (ticket_id, position),
            other => panic!("expected waiting, got {other:?}"),
        }
    }

    fn admitted(status: Option<QueueStatus>) -> EntryRecord {
        match status {
            Some(QueueStatus::Admitted(record)) => record,
            other => panic!("expected admitted, got {other:?}"),
        }
    }

    /// Checks a [`QueueStore`] with one slot of capacity. Times are seconds after [`START_MS`].
    pub(crate) async fn queue(store: impl QueueStore) {
        let settings = QueueSettings {
            world_id: Uuid::new_v4(),
            capacity: ONE_SLOT,
            stale_after_ms: STALE_AFTER_MS,
        };
        open_slots(&store, &settings).await;
        let at = |seconds: u64| QueueTime::At(START_MS + seconds * SECOND_MS);
        let (first, second, third) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let first_character = Uuid::new_v4();

        // 0 s: the first account takes the only slot.
        let record = admitted(
            store
                .update(&settings, first, join(first_character), at(0))
                .await
                .expect("first"),
        );
        assert_eq!(
            (record.account_id, record.character_id),
            (first, first_character)
        );
        assert_eq!(record.world_id, settings.world_id);

        // 1 s: the second account waits; joining again with the same character keeps the entry.
        let second_character = Uuid::new_v4();
        let (second_ticket, position) = waiting(
            store
                .update(&settings, second, join(second_character), at(1))
                .await
                .expect("second"),
        );
        assert_eq!(position, 1);
        let (again, _) = waiting(
            store
                .update(&settings, second, join(second_character), at(1))
                .await
                .expect("again"),
        );
        assert_eq!(again, second_ticket);

        // 2 s: the third account waits behind it; it cannot refresh the second ticket.
        let (third_ticket, position) = waiting(
            store
                .update(&settings, third, join(Uuid::new_v4()), at(2))
                .await
                .expect("third"),
        );
        assert_eq!(position, 2);
        assert_eq!(
            store
                .update(&settings, third, refresh(&second_ticket), at(2))
                .await
                .expect("stolen"),
            None
        );

        // 3 s: a new character replaces the second entry and goes to the back.
        let (replaced, position) = waiting(
            store
                .update(&settings, second, join(Uuid::new_v4()), at(3))
                .await
                .expect("replace"),
        );
        assert_ne!(replaced, second_ticket);
        assert_eq!(position, 2);
        assert_eq!(
            store
                .update(&settings, second, refresh(&second_ticket), at(3))
                .await
                .expect("old"),
            None
        );

        // 30 s: the third account refreshes and is first in line.
        let (_, position) = waiting(
            store
                .update(&settings, third, refresh(&third_ticket), at(30))
                .await
                .expect("refresh"),
        );
        assert_eq!(position, 1);

        // 61 s: the first record has expired, so the third account is admitted. The second
        // account stopped refreshing at 3 s and is removed as stale.
        let record = admitted(
            store
                .update(&settings, third, refresh(&third_ticket), at(61))
                .await
                .expect("admitted"),
        );
        assert_eq!(record.ticket_id, third_ticket);
        assert_eq!(
            store
                .update(&settings, second, refresh(&replaced), at(61))
                .await
                .expect("stale"),
            None
        );
    }

    /// Checks [`QueueStore::take_entry`]: a record is returned one time, and taking it frees
    /// its admission slot.
    pub(crate) async fn take_entry(store: impl QueueStore) {
        let settings = QueueSettings {
            world_id: Uuid::new_v4(),
            capacity: ONE_SLOT,
            stale_after_ms: STALE_AFTER_MS,
        };
        open_slots(&store, &settings).await;
        let at = |seconds: u64| QueueTime::At(START_MS + seconds * SECOND_MS);
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let record = admitted(
            store
                .update(&settings, first, join(Uuid::new_v4()), at(0))
                .await
                .expect("first"),
        );
        let (second_ticket, _) = waiting(
            store
                .update(&settings, second, join(Uuid::new_v4()), at(1))
                .await
                .expect("second"),
        );
        assert_eq!(
            store.take_entry(&record.ticket_id).await.expect("take"),
            Some(record.clone())
        );
        assert_eq!(
            store.take_entry(&record.ticket_id).await.expect("again"),
            None
        );
        assert_eq!(store.take_entry(&unique("t")).await.expect("unknown"), None);
        let next = admitted(
            store
                .update(&settings, second, refresh(&second_ticket), at(2))
                .await
                .expect("slot freed"),
        );
        assert_eq!(next.ticket_id, second_ticket);
        assert_eq!(
            store
                .update(&settings, first, refresh(&record.ticket_id), at(2))
                .await
                .expect("taken ticket"),
            None
        );
    }

    /// Checks a [`DiscordStateStore`].
    pub(crate) async fn discord_states(store: impl DiscordStateStore) {
        let state = unique("s");
        assert_eq!(
            store.poll(&state).await.expect("unknown"),
            DiscordAttempt::Unknown
        );
        store
            .begin(&state, "verifier", LONG_SECONDS)
            .await
            .expect("begin");
        assert_eq!(
            store
                .take_verifier(&state)
                .await
                .expect("verifier")
                .as_deref(),
            Some("verifier")
        );
        assert_eq!(store.take_verifier(&state).await.expect("used"), None);
        assert_eq!(
            store.poll(&state).await.expect("pending"),
            DiscordAttempt::Pending
        );
        let session = LauncherSession {
            launcher_token: "token".to_owned(),
            expires_at: SESSION_EXPIRES_AT,
        };
        store
            .complete(&state, &session, LONG_SECONDS)
            .await
            .expect("complete");
        assert_eq!(
            store.poll(&state).await.expect("ready"),
            DiscordAttempt::Ready(session)
        );
        assert_eq!(
            store.poll(&state).await.expect("taken"),
            DiscordAttempt::Unknown
        );

        let coded = unique("s");
        let account = Uuid::new_v4();
        store
            .begin(&coded, "verifier", LONG_SECONDS)
            .await
            .expect("begin");
        store.take_verifier(&coded).await.expect("verifier");
        assert_eq!(store.code_account(&coded).await.expect("none"), None);
        store
            .need_code(&coded, account, LONG_SECONDS)
            .await
            .expect("need code");
        for _ in 0..2 {
            assert_eq!(
                store.poll(&coded).await.expect("code needed"),
                DiscordAttempt::CodeNeeded,
                "a poll does not take the wait for the code"
            );
        }
        assert_eq!(
            store.code_account(&coded).await.expect("account"),
            Some(account)
        );
        store.end_attempt(&coded).await.expect("end");
        assert_eq!(store.code_account(&coded).await.expect("ended"), None);
        assert_eq!(
            store.poll(&coded).await.expect("ended"),
            DiscordAttempt::Unknown
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl contract::BanLogin for MemoryAccounts {
        async fn ban(&self, key: &BanKey, _reason: &str) {
            self.ban_login(key.clone());
        }

        async fn unban(&self, key: &BanKey) {
            lock(&self.0).login_bans.remove(key);
        }
    }

    #[tokio::test]
    async fn memory_accounts_follow_the_contract() {
        contract::accounts(MemoryAccounts::default()).await;
    }

    #[tokio::test]
    async fn memory_characters_follow_the_contract() {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        contract::characters(MemoryCharacters::new(&[first, second]), first, second).await;
    }

    #[tokio::test]
    async fn memory_game_sessions_follow_the_contract() {
        contract::game_sessions(MemoryGameSessions::default()).await;
    }

    #[tokio::test]
    async fn memory_rate_limiter_follows_the_contract() {
        contract::rate_limiter(MemoryRateLimiter::default()).await;
    }

    #[tokio::test]
    async fn memory_discord_states_follow_the_contract() {
        contract::discord_states(MemoryDiscordStates::default()).await;
    }

    #[tokio::test]
    async fn memory_queue_follows_the_contract() {
        contract::queue(MemoryQueue::default()).await;
        contract::queue_store_clock(MemoryQueue::default()).await;
        contract::take_entry(MemoryQueue::default()).await;
        contract::free_slots(MemoryQueue::default()).await;
        contract::layers(MemoryQueue::default()).await;
    }

    const ALREADY_EXPIRED: u64 = 0;
    const TTL_SECONDS: u64 = 60;

    #[tokio::test]
    async fn expired_game_session_is_gone() {
        let store = MemoryGameSessions::default();
        store
            .create("k", Uuid::new_v4(), ALREADY_EXPIRED)
            .await
            .expect("create");
        assert_eq!(
            store.resolve("k", TTL_SECONDS).await.expect("resolve"),
            None
        );
    }
}
