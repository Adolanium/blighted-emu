// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mounts (mounts study, run 15: `local-data/scratch-work/run15/mounts/REPORT.md`; 20 retail
//! ledgers with mounts): the summon, the ride and the dismount, the mount stamina, the chosen
//! mount and its dye and name, and what other players see of a rider.
//!
//! The retail flow (Mount-quest capture, 13 summons and 13 dismounts):
//! - The summon key (input 26) starts a summon: the server sends 5747 with the type's
//!   `SummonTimeMs`, then the chosen mount in the own state's `m_mountId`. When the summon time
//!   is over it authorizes the summon (`m_summonAuthorization`: 1 and 8 s after the start); the
//!   client then asks to mount (6068, 13 ms later) and the server sets `m_isMounted` with the
//!   mount's stamina rates. A summon key while riding gets the player off: 5937 with the reason,
//!   `m_isMounted` 0, the authorization cleared and the summon cooldown 1 s ahead (the type's
//!   dismount cooldown). A refused or cancelled summon gets 5752 with its reason.
//! - The mount stamina drains while the rider dashes on the move (the dash key is the dodge key,
//!   held or toggled as 6268 says) and regenerates after its delay; at 0 the dash ends and the
//!   delay starts again (retail regen delay 1.0 then 0.967, 0.933 ... per tick).
//! - Deep water gets the rider off (5937 `DeepWater`); a cutscene makes the client ask (5751).
//!
//! The server's body of a rider moves at the mount's speeds ([`nw_sim_core::MountPaces`]) of the
//! `MountMovementData` row its riding rank picks.

use bevy_ecs::entity::Entity;
use nw_bus::{CarriedMount, ConnectionRef, GhostMount, MOUNT_DYE_LEN, MountMotion, PlayerMounts};
use nw_content::mounts::{MountRule, MountRules, MountStaminaRules, MountTypeRule};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::items::{FIRST_VERSION, FullList};
use nw_messages::mount::{
    LOGIN_STAMINA, LOGIN_STAMINA_RATE, NEUTRAL_MULTIPLIER, name_fits, riding_active_map,
};
use nw_messages::{
    BundleMember, DismountReason, FacetHeader, InputRecord, InteractionRequest, MOUNT_FACET,
    MemberState, MountClientMsg, MountCustomization, MountServerMsg, MountState, PaperdollPublic,
    PaperdollState, RemoteFlags, SummonAuthorization, SummonCancelReason, put_is_changing_mount,
};
use nw_sim_core::cage_body::MountFacts;
use nw_sim_core::character::{MountNow, SPRINT_SPEED_MPS};
use nw_sim_core::slayer_script::mounts::RiddenMount;
use nw_sim_core::{MountPaces, MoveLimits};

use super::attack::{Vitals, counter_is_newer};
use super::gear::{Gear, unix_ns};
use super::level_flow::AchievementRules;
use super::replica::PAPERDOLL_COMPONENT;
use super::{MESSAGE_CHANNEL, Outgoing, Player, SimWorld, gather_answer};

/// How long a summon's authorization lasts from the summon's start, ms (Observed: 8,002, 7,988
/// and 8,005 ms after the 5747 in the Mount-quest capture, with 3,000 ms summons; 7,843 and
/// 7,875 ms with 1,500 ms summons in a capture whose clock ran 150 ms behind).
const SUMMON_AUTHORIZATION_MS: u64 = 8_000;
/// Why a mount choice is refused: the mount id is not in the game data.
const NO_SUCH_MOUNT: &str = "no such mount";
/// Why a mount choice is refused: the player holds neither its achievement nor its store
/// entitlement.
const NOT_OWNED: &str = "the player does not own the mount";
/// Why a mount choice is refused: the achievement of its mount type is not set.
const TYPE_LOCKED: &str = "its mount type is not unlocked";
/// Why a store mount's choice is refused: the player has unlocked no mount type yet.
const NO_RIDING: &str = "the player has not unlocked riding";
/// The dash starts only with this much mount stamina (`playeractions_mount.actionlist`
/// `MountDash`: `IfMountStamina GreaterThanOrEqual 15`).
const DASH_MIN_STAMINA: f32 = 15.0;
/// The regen delay of a jump on a mount (`playeractions_mount.actionlist` `MountJump`:
/// `PayMountStaminaCost Cost=0 RegenDelay=1`).
const JUMP_REGEN_DELAY_S: f32 = 1.0;
/// The 5752 byte of a refusal at the summon key and of a player's own cancel, and of a cancel of
/// a running summon by the server (summon survey of 2026-10-31, 398 retail 5752: 0 in all 213
/// refusals at the key and 103 player cancels; 1 in all 47 server cancels: `Combat` 13,
/// `RestrictedArea` 21, `Midair` 13, `Interact` 2; the meaning is Unknown).
const KEY_OR_PLAYER_CANCEL_FLAG: u8 = 0;
const SERVER_CANCEL_FLAG: u8 = 1;
/// The 5752 notification (1 in all 398 retail calls).
const CANCEL_NOTIFY: bool = true;
/// The 5752 number of a refusal on cooldown, and of every other reason (1 in all 17 retail
/// `OnCooldown` refusals, 0 in the 381 others; the meaning is Unknown).
const ON_COOLDOWN_DETAIL: u32 = 1;
const CANCEL_DETAIL: u32 = 0;
/// The 5969 result of a name taken (0 in both retail answers).
const RENAME_TAKEN: u32 = 0;
/// The 3743 status of an interaction the server takes.
const INTERACTION_ACCEPTED: u8 = 1;
/// The interaction kinds of the mount screens (the client's `InteractionUIActions`):
/// `OpenSummoningSelection`, `OpenHorseShop`, `OpenWolfShop` and `OpenLionShop`. Retail answered
/// each with a 3743 accepted that names the object (3 shops in the race captures).
const MOUNT_SCREEN_KINDS: [u8; 4] = [76, 85, 86, 87];
/// Milliseconds per second.
const MS_PER_SECOND: f32 = 1_000.0;
/// The share of the max health a fall takes that gets a rider off (cvar
/// `javelin.mount-fall-damage-dismount-threshold-pct`, client default 0.1; the retail remote
/// config layers do not set it).
const FALL_DISMOUNT_SHARE: f64 = 0.1;
/// The summon cooldown end of no cooldown (retail cards before any summon: 0).
const NO_COOLDOWN_NS: u64 = 0;
/// The 5816 byte of unknown meaning (all 4 retail calls: 1).
const SCHEDULED_DISMOUNT_FLAG: u8 = 1;

/// Where a player is with its mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// On foot.
    Idle,
    /// Summoning `mount_id`: authorized from `ready_ms` to `expires_ms` (sim ms).
    Summoning {
        mount_id: u32,
        ready_ms: u64,
        expires_ms: u64,
        authorized: bool,
    },
    /// Riding `mount_id`.
    Mounted { mount_id: u32 },
}

/// What a tick of a player's mount does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    /// Nothing more.
    Nothing,
    /// The summon ends for this reason.
    Cancel(SummonCancelReason),
    /// The rider gets off for this reason.
    Dismount(DismountReason),
    /// The body gets on this mount.
    Ride(u32),
}

/// A rider's mount stamina and dash, by its keys alone: the dash key (the dodge key) holds or
/// toggles the dash, the stamina drains while it dashes on the move and regenerates after its
/// delay, and a jump sets the delay. The server runs it for each player ([`PlayerMount`]); the
/// own-movement replay of retail captures (`content-tool`) runs the same.
#[derive(Debug, Clone, PartialEq)]
pub struct MountDash {
    stamina: f32,
    stamina_max: f32,
    /// Seconds left before the stamina regenerates.
    regen_delay_s: f32,
    regen_rate: f32,
    drain_rate: f32,
    /// The stamina rules of the mount ridden last.
    stamina_rules: Option<MountStaminaRules>,
    /// The dash key toggles the dash (6268).
    dash_toggle: bool,
    /// The dash is toggled on.
    auto_dash: bool,
    /// The dash key in the newest record.
    dash_held: bool,
    /// The jump key in the newest record.
    jump_held: bool,
    dashing: bool,
    /// The body moved in the last tick.
    moving: bool,
}

impl Default for MountDash {
    /// A player's at login: the login card's stamina and rates, no dash.
    fn default() -> Self {
        Self {
            stamina: LOGIN_STAMINA,
            stamina_max: LOGIN_STAMINA,
            regen_delay_s: 0.0,
            regen_rate: LOGIN_STAMINA_RATE,
            drain_rate: LOGIN_STAMINA_RATE,
            stamina_rules: None,
            dash_toggle: false,
            auto_dash: false,
            dash_held: false,
            jump_held: false,
            dashing: false,
            moving: false,
        }
    }
}

impl MountDash {
    /// Whether the mount dashes.
    pub const fn dashing(&self) -> bool {
        self.dashing
    }

    /// The rider gets on a mount with the stamina `rules` of its movement row; the changed own
    /// children go into `change`.
    pub fn mount_up(&mut self, rules: MountStaminaRules, change: &mut MountState) {
        self.stamina_rules = Some(rules);
        let max = rules.max as f32;
        if max != self.stamina_max {
            self.stamina_max = max;
            self.stamina = self.stamina.min(max);
            change.stamina_max = Some(max);
            change.stamina = Some(self.stamina);
        }
        self.regen_rate = rules.regen_rate as f32;
        self.drain_rate = rules.drain_rate as f32;
        change.regen_rate = Some(self.regen_rate);
        change.drain_rate = Some(self.drain_rate);
    }

    /// The rider gets off: the dash ends.
    pub const fn get_off(&mut self) {
        self.dashing = false;
        self.auto_dash = false;
    }

    /// Reads the dash and jump keys of `record`: a dash press toggles the dash in toggle mode,
    /// else the key holds it; a jump press of a rider (`riding`) sets the jump's regen delay
    /// (into `change`).
    pub fn read_keys(&mut self, record: &InputRecord, riding: bool, change: &mut MountState) {
        let held = record.dodging();
        if self.dash_toggle && held && !self.dash_held {
            self.auto_dash = !self.auto_dash;
        }
        self.dash_held = held;
        let jumping = record.move_keys().jump;
        if jumping && !self.jump_held && riding {
            self.regen_delay_s = self.regen_delay_s.max(JUMP_REGEN_DELAY_S);
            change.regen_delay = Some(self.regen_delay_s);
        }
        self.jump_held = jumping;
    }

    /// The dash the rider asks for: the toggle in toggle mode, else the held key.
    const fn wants_dash(&self) -> bool {
        if self.dash_toggle {
            self.auto_dash
        } else {
            self.dash_held
        }
    }

    /// One tick of `dt_s` seconds of a body that `moving`, `grounded` and `riding` or not: the
    /// dash starts and ends (`MountDash`: from [`DASH_MIN_STAMINA`] up, until the stamina is 0
    /// or the key lets go) and drains the stamina on the move on the ground (Observed: retail
    /// flags 0x05, a dash at full stamina, for 8 s before the rider ran); without a dash the
    /// stamina regenerates after its delay. The changed own children go into `change`. Gives
    /// whether the dash changed.
    ///
    /// Off the ground the dash drains nothing: retail `MountDash` ends when `MountNav` is no
    /// longer installed, and `MountJump` and `MountFall` take the `FullBody` scope of
    /// `MountNav`'s fragments (`playeractions_mount.actionlist`, Observed); a retail rider's
    /// stamina went down again only on landing (Observed). Inferred: the dash comes back on the
    /// landing with the key still down, so the server keeps it over the jump.
    pub fn tick(
        &mut self,
        dt_s: f32,
        moving: bool,
        grounded: bool,
        riding: bool,
        change: &mut MountState,
    ) -> bool {
        self.moving = moving;
        let was_dashing = self.dashing;
        self.dashing = riding
            && self.wants_dash()
            && if self.dashing {
                self.stamina > 0.0
            } else {
                self.stamina >= DASH_MIN_STAMINA
            };
        if self.dashing {
            if moving && grounded {
                self.stamina = (self.stamina - self.drain_rate * dt_s).max(0.0);
                change.stamina = Some(self.stamina);
            }
            if self.stamina <= 0.0 {
                self.dashing = false;
                self.auto_dash = false;
                self.regen_delay_s = self.exhaustion_delay_s();
                change.regen_delay = Some(self.regen_delay_s);
            }
        } else if self.regen_delay_s > 0.0 {
            self.regen_delay_s = (self.regen_delay_s - dt_s).max(0.0);
            change.regen_delay = Some(self.regen_delay_s);
        } else if self.stamina < self.stamina_max {
            self.stamina = (self.stamina + self.regen_rate * dt_s).min(self.stamina_max);
            change.stamina = Some(self.stamina);
        }
        self.dashing != was_dashing
    }

    /// The regen delay after the stamina ran out or a hit took some: the mount's
    /// `StaminaHitRegenDelay` (Inferred: retail's delay was 1.0 s after each exhaustion and each
    /// stamina loss, the row's only delay, and the jump's `PayMountStaminaCost RegenDelay` 1).
    fn exhaustion_delay_s(&self) -> f32 {
        self.stamina_rules
            .map_or(0.0, |rules| rules.hit_regen_delay_s as f32)
    }

    /// A hit of `share` of the rider's health: its stamina cost (`StaminaLightHitCost` from
    /// `StaminaLightHitThreshold`, `StaminaHeavyHitCost` from `StaminaHeavyHitThreshold`) and
    /// the regen delay, into `change`. Gives whether the stamina ran out.
    fn hit(&mut self, share: f64, change: &mut MountState) -> bool {
        let Some(rules) = self.stamina_rules else {
            return false;
        };
        let cost = rules.hit_cost(share) as f32;
        if cost <= 0.0 {
            return false;
        }
        self.stamina = (self.stamina - cost).max(0.0);
        self.regen_delay_s = self.exhaustion_delay_s();
        change.stamina = Some(self.stamina);
        change.regen_delay = Some(self.regen_delay_s);
        self.stamina <= 0.0
    }
}

/// A player's mount state.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlayerMount {
    /// The chosen mount.
    selected: Option<u32>,
    /// The mounts with a dye or a name, in the order first customized.
    customized: Vec<MountCustomization>,
    /// The version of the newest persistent list the client has.
    list_version: u64,
    phase: Phase,
    /// When the next summon may start (sim ms), and its wire time (Unix ns; 0 for none; kept
    /// over a save and a handoff).
    cooldown_end_ms: u64,
    cooldown_end_ns: u64,
    /// The summon authorization as the client has it.
    authorization: SummonAuthorization,
    /// The mount stamina and the dash.
    dash: MountDash,
    /// The fastest speed of the mount ridden now, m/s.
    top_speed_mps: f32,
    /// The walk key gives the slow walk (6271).
    slow_walk: bool,
    /// The mount choice window is open (6066).
    changing_mount: bool,
    /// The counter of the newest input record read.
    last_counter: Option<u16>,
    /// The sim time of the last tick.
    last_tick_ms: Option<u64>,
    /// 2749 went out.
    enabled_sent: bool,
    /// The achievements changed since the unlock was last checked (the first card's count).
    unlock_due: bool,
    /// The own children that changed since the last bundle.
    change: MountState,
}

impl PlayerMount {
    /// Its facts for the mount tests of the player's action lists at `now_ms` (sim ms), the
    /// ridden mount's type from `rules` ([`MountFacts`]).
    pub(super) fn cage_facts(&self, rules: &MountRules, now_ms: u64) -> MountFacts {
        let (riding, should_ride, overdue, type_crc) = match self.phase {
            Phase::Idle => (false, false, false, None),
            Phase::Summoning {
                expires_ms,
                authorized,
                ..
            } => (false, authorized, now_ms >= expires_ms, None),
            Phase::Mounted { mount_id } => (
                true,
                true,
                false,
                rules
                    .mount(mount_id)
                    .map(|mount| lowercase_crc32(&mount.mount_type)),
            ),
        };
        MountFacts {
            riding,
            should_ride,
            summon_overdue: overdue,
            dashing: self.dash.dashing,
            dash_toggle: self.dash.dash_toggle,
            slow_walk: self.slow_walk,
            changing_mount: self.changing_mount,
            stamina: f64::from(self.dash.stamina),
            type_crc,
        }
    }

    /// Whether the player rides.
    pub(super) const fn rides(&self) -> bool {
        matches!(self.phase, Phase::Mounted { .. })
    }

    /// The mount the player rides or summons, for its script: the ridden one moves as `now`
    /// says, and `walking` when its rider holds the walk key.
    pub(super) fn script_mount(
        &self,
        rules: &MountRules,
        now: Option<MountNow>,
        walking: bool,
    ) -> Option<RiddenMount> {
        let id = match self.phase {
            Phase::Idle => return None,
            Phase::Summoning { mount_id, .. } | Phase::Mounted { mount_id } => mount_id,
        };
        Some(RiddenMount {
            id,
            kind: lowercase_crc32(&rules.mount(id)?.mount_type),
            now,
            walking,
            auto_dash: self.dash.auto_dash,
            stamina: self.dash.stamina,
        })
    }

    /// Whether the rider holds its mount to the slow walk.
    pub(super) const fn walks_slowly(&self) -> bool {
        self.slow_walk
    }

    /// Whether the player chooses another mount.
    pub(super) const fn chooses_mount(&self) -> bool {
        self.changing_mount
    }

    /// The mount phase in one word: `foot`, `summoning` or `riding`.
    pub(super) const fn phase_word(&self) -> &'static str {
        match self.phase {
            Phase::Idle => "foot",
            Phase::Summoning { .. } => "summoning",
            Phase::Mounted { .. } => "riding",
        }
    }

    /// The mounts a join or a handoff carries, at `now_ms` (sim ms) and server time `server_ms`:
    /// on foot, unless the handoff carries a ride; a summon cooldown that runs goes on, and one
    /// that is over is 0 ([`Self::clear_ended_cooldown`]).
    pub(super) fn of(carried: &PlayerMounts, now_ms: u64, server_ms: u64) -> Self {
        let left_ms = carried
            .summon_cooldown_end_ns
            .saturating_sub(unix_ns(server_ms))
            / nw_messages::NS_PER_MS;
        let cooldown_end_ns = if left_ms == 0 {
            NO_COOLDOWN_NS
        } else {
            carried.summon_cooldown_end_ns
        };
        Self {
            selected: carried.selected,
            customized: carried
                .customized
                .iter()
                .map(|mount| MountCustomization {
                    mount_id: mount.mount_id,
                    dye: mount.dye,
                    name: mount.name.clone(),
                })
                .collect(),
            list_version: FIRST_VERSION,
            phase: carried
                .riding
                .map_or(Phase::Idle, |mount_id| Phase::Mounted { mount_id }),
            cooldown_end_ms: now_ms.saturating_add(left_ms),
            cooldown_end_ns,
            authorization: SummonAuthorization::default(),
            dash: MountDash::default(),
            top_speed_mps: 0.0,
            slow_walk: false,
            changing_mount: false,
            last_counter: None,
            last_tick_ms: None,
            enabled_sent: false,
            unlock_due: true,
            change: MountState::default(),
        }
    }

    /// The player's achievements changed (its own bundle sent them): the next tick checks
    /// whether a mount type is unlocked, until 2749 went out.
    pub(super) const fn achievements_changed(&mut self) {
        self.unlock_due = !self.enabled_sent;
    }

    /// The mounts a save or a handoff carries.
    pub(super) fn carried(&self) -> PlayerMounts {
        PlayerMounts {
            selected: self.selected,
            customized: self
                .customized
                .iter()
                .map(|mount| CarriedMount {
                    mount_id: mount.mount_id,
                    dye: mount.dye,
                    name: mount.name.clone(),
                })
                .collect(),
            riding: self.riding(),
            summon_cooldown_end_ns: self.cooldown_end_ns,
        }
    }

    /// The mount it rides.
    pub(super) const fn riding(&self) -> Option<u32> {
        match self.phase {
            Phase::Mounted { mount_id } => Some(mount_id),
            Phase::Idle | Phase::Summoning { .. } => None,
        }
    }

    /// What other players see: the chosen mount on foot too (else the one it rides, 0 for
    /// none), the dash and stamina flags and that mount's dye (retail: every card names a mount,
    /// expedition cards too; 37 `m_mountId` changes against 66,910 flag changes in all ledgers,
    /// so a mount-up does not change it).
    pub(super) fn remote(&self) -> GhostMount {
        let mount_id = self.selected.or(self.riding()).unwrap_or_default();
        GhostMount {
            mount_id,
            flags: RemoteFlags::of(
                self.dash.dashing,
                self.dash.dashing && self.dash.moving,
                self.dash.stamina,
                self.dash.stamina_max,
            )
            .0,
            dye: self.dye_of(mount_id),
        }
    }

    fn dye_of(&self, mount_id: u32) -> [u8; MOUNT_DYE_LEN] {
        self.customized
            .iter()
            .find(|mount| mount.mount_id == mount_id)
            .map_or([0; MOUNT_DYE_LEN], |mount| mount.dye)
    }

    /// The version of the newest persistent list the client has.
    pub(super) const fn list_version(&self) -> u64 {
        self.list_version
    }

    /// The mount of a player whose client has the persistent list of version `client_version`
    /// (a handoff's; 0 for a join): the card's list goes on above it.
    pub(super) fn above(mut self, client_version: u64) -> Self {
        self.list_version = self.list_version.max(client_version.saturating_add(1));
        self
    }

    /// The persistent list with its version.
    fn persistent(&self) -> FullList<MountCustomization> {
        FullList {
            version: Some(self.list_version),
            elements: self.customized.clone(),
        }
    }

    /// The whole own state, as the card carries it (retail: the persistent list only when a
    /// mount has a dye or a name).
    fn card(&self) -> MountState {
        MountState {
            mounted: Some(self.riding().is_some()),
            summon_cooldown_end_ns: Some(self.cooldown_end_ns),
            server_forcing_walk: Some(false),
            in_exclusion_volume: Some(false),
            summon_authorization: Some(self.authorization),
            persistent: (!self.customized.is_empty()).then(|| self.persistent()),
            stamina: Some(self.dash.stamina),
            stamina_max: Some(self.dash.stamina_max),
            regen_delay: Some(self.dash.regen_delay_s),
            regen_rate: Some(self.dash.regen_rate),
            drain_rate: Some(self.dash.drain_rate),
            max_multiplier: Some(NEUTRAL_MULTIPLIER),
            regen_multiplier: Some(NEUTRAL_MULTIPLIER),
            mount_id: Some(self.selected.unwrap_or_default()),
            remote_flags: None,
            remote_dye: None,
        }
    }

    /// The own mount member of the next bundle: the whole state with the `first` card, else the
    /// children that changed, if any.
    pub(super) fn take_own_member(&mut self, first: bool) -> Option<BundleMember> {
        let change = std::mem::take(&mut self.change);
        let state = if first { self.card() } else { change };
        (!state.is_empty()).then(|| state.member())
    }

    /// The mount `mount_id` gets a new dye or name from `customize`; the client gets the whole
    /// list again.
    fn customize(&mut self, mount_id: u32, customize: impl FnOnce(&mut MountCustomization)) {
        let index = match self
            .customized
            .iter()
            .position(|mount| mount.mount_id == mount_id)
        {
            Some(index) => index,
            None => {
                self.customized.push(MountCustomization {
                    mount_id,
                    ..MountCustomization::default()
                });
                self.customized.len() - 1
            }
        };
        customize(&mut self.customized[index]);
        self.list_version += 1;
        self.change.persistent = Some(self.persistent());
    }

    /// The chosen mount is `mount_id`.
    fn select(&mut self, mount_id: u32) {
        if self.selected != Some(mount_id) {
            self.selected = Some(mount_id);
            self.change.mount_id = Some(mount_id);
        }
    }

    /// The next summon waits until `end_ms` (sim ms), `end_ns` on the wire.
    fn cool_down(&mut self, end_ms: u64, end_ns: u64) {
        self.cooldown_end_ms = end_ms;
        self.cooldown_end_ns = end_ns;
        self.change.summon_cooldown_end_ns = Some(end_ns);
    }

    /// A summon cooldown that is over at `now_ms` goes to the client as 0. The client refuses a
    /// summon while its clock is before `m_summonCooldownEndTime` (`FUN_1438e2270`: reason 14,
    /// "Summon ready in"), and live (2026-11-03) it refused every summon after the first
    /// cooldown, minutes after its end; a 0 always passes its check. Retail kept an ended time
    /// (its clients summoned after it), so the 0 is Inferred, for a client clock that is behind.
    fn clear_ended_cooldown(&mut self, now_ms: u64) {
        if self.cooldown_end_ns != NO_COOLDOWN_NS && now_ms >= self.cooldown_end_ms {
            self.cool_down(self.cooldown_end_ms, NO_COOLDOWN_NS);
        }
    }

    /// The authorization changes to `authorization`.
    fn authorize(&mut self, authorization: SummonAuthorization) {
        self.authorization = authorization;
        self.change.summon_authorization = Some(authorization);
    }

    /// Its stamina and dash, with the mount settings its client sent, as a handoff carries them
    /// to the next sim ([`Self::go_on_from`]).
    pub(super) const fn carried_motion(&self) -> MountMotion {
        let dash = &self.dash;
        MountMotion {
            stamina: dash.stamina,
            regen_delay_s: dash.regen_delay_s,
            dash_toggle: dash.dash_toggle,
            auto_dash: dash.auto_dash,
            dash_held: dash.dash_held,
            jump_held: dash.jump_held,
            dashing: dash.dashing,
            moving: dash.moving,
            slow_walk: self.slow_walk,
            counter: self.last_counter,
        }
    }

    /// It goes on with the stamina, dash and settings of `motion`, which a handoff carried from
    /// the sim before: after that sim's newest record, its keys read there are not read again.
    pub(super) const fn go_on_from(&mut self, motion: MountMotion) {
        let dash = &mut self.dash;
        dash.stamina = motion.stamina;
        dash.regen_delay_s = motion.regen_delay_s;
        dash.dash_toggle = motion.dash_toggle;
        dash.auto_dash = motion.auto_dash;
        dash.dash_held = motion.dash_held;
        dash.jump_held = motion.jump_held;
        dash.dashing = motion.dashing;
        dash.moving = motion.moving;
        self.slow_walk = motion.slow_walk;
        self.last_counter = motion.counter;
    }

    /// It gets on the mount of the summon with the stamina `rules` of its movement row, whose
    /// fastest speed is `top_speed_mps`.
    fn mount_up(&mut self, mount_id: u32, rules: MountStaminaRules, top_speed_mps: f32) {
        self.phase = Phase::Mounted { mount_id };
        self.top_speed_mps = top_speed_mps;
        self.dash.mount_up(rules, &mut self.change);
        self.change.mounted = Some(true);
    }

    /// It gets off its mount; the next summon waits until `end_ms`, `end_ns` on the wire.
    fn get_off(&mut self, end_ms: u64, end_ns: u64) {
        self.phase = Phase::Idle;
        self.dash.get_off();
        self.change.mounted = Some(false);
        self.cool_down(end_ms, end_ns);
        self.authorize(SummonAuthorization::default());
    }

    /// Reads the dash and jump keys of `record` when it is newer than the records read before: a
    /// dash press toggles the dash in toggle mode, else the key holds it; a jump press on the
    /// mount sets the jump's regen delay. Gives the phase the record finds; `None` for a record
    /// read before.
    fn read_keys(&mut self, record: &InputRecord) -> Option<Phase> {
        let counter = record.u16_after_mask;
        if self
            .last_counter
            .is_some_and(|last| !counter_is_newer(counter, last))
        {
            return None;
        }
        self.last_counter = Some(counter);
        let riding = self.riding().is_some();
        self.dash.read_keys(record, riding, &mut self.change);
        Some(self.phase)
    }

    /// One tick of `dt_s` seconds for a body that `moving` and `grounded` or not
    /// ([`MountDash::tick`]). Gives whether the dash changed.
    fn tick(&mut self, dt_s: f32, moving: bool, grounded: bool) -> bool {
        let riding = self.riding().is_some();
        self.dash
            .tick(dt_s, moving, grounded, riding, &mut self.change)
    }

    /// A hit of `share` of the rider's health ([`MountDash::hit`]). Gives whether the stamina
    /// ran out.
    fn hit(&mut self, share: f64) -> bool {
        self.dash.hit(share, &mut self.change)
    }
}

/// Puts the change of `player`'s active map at a mount-up or a dismount into its next own
/// bundle: the map with the mount's slots while it is `riding` ([`riding_active_map`]).
fn riding_paperdoll(player: &mut Player, riding: bool) {
    let Some(hands) = player.gear.as_ref().map(Gear::hands) else {
        return;
    };
    player.extra_members.push(BundleMember {
        component: PAPERDOLL_COMPONENT,
        state: MemberState::Paperdoll(Box::new(PaperdollState {
            owner: None,
            public: Some(PaperdollPublic {
                active: Some(riding_active_map(hands, riding)),
                ..PaperdollPublic::default()
            }),
        })),
    });
}

/// The other players' state of a rider whose last seen mount was `seen` (none for a card) and
/// is now `now`: slots 2 and 3 for a card or a new mount, slot 3 alone for new flags or a new dye;
/// `None` for no change.
pub(super) fn remote_member(seen: Option<GhostMount>, now: GhostMount) -> Option<BundleMember> {
    if seen == Some(now) {
        return None;
    }
    let new_mount = seen.is_none_or(|seen| seen.mount_id != now.mount_id);
    Some(
        MountState {
            mount_id: new_mount.then_some(now.mount_id),
            remote_flags: Some(RemoteFlags(now.flags)),
            remote_dye: Some(now.dye),
            ..MountState::default()
        }
        .member(),
    )
}

impl SimWorld {
    /// Carries out the mount call `call` of the client of `connection` at `now_ms`.
    pub fn mount_call(&mut self, connection: &ConnectionRef, call: MountClientMsg, now_ms: u64) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        tracing::debug!(?call, "mount call");
        match call {
            MountClientMsg::CompleteSummon { .. } => self.complete_summon(entity, now_ms),
            MountClientMsg::DashToggle { toggle, .. } => {
                self.with_mount(entity, |mount| mount.dash.dash_toggle = toggle);
            }
            MountClientMsg::SlowWalk { slow_walk, .. } => {
                if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                    player.mount.slow_walk = slow_walk;
                    player.tracked.set_mount_slow_walk(slow_walk);
                }
            }
            // The change mount screen follows the echoed `isChangingMount`; a call that repeats
            // the value gets none (Observed: every retail 6066 that changed it, 34 to 100 ms
            // later; none for a repeat, `Hivemountdyes`).
            MountClientMsg::ChangingMount { changing, .. } => {
                if let Some(mut player) = self.world.get_mut::<Player>(entity)
                    && player.mount.changing_mount != changing
                {
                    player.mount.changing_mount = changing;
                    put_is_changing_mount(&mut player.extra_members, changing);
                }
            }
            // The mount attachment view changes nothing on the server (Observed: no server
            // message within 1 s of the 238 retail calls).
            MountClientMsg::AttachmentMode { .. } => {}
            MountClientMsg::ChangeMount { mount_id, .. } => {
                self.change_mount(entity, mount_id, now_ms);
            }
            MountClientMsg::DismissMount { reason, .. } => {
                // Retail answered the client's own dismount with the state alone (6 of 6).
                self.dismount(entity, reason, false, now_ms);
            }
            MountClientMsg::RenameMount { mount_id, name, .. } => {
                self.rename_mount(entity, mount_id, name);
            }
            MountClientMsg::MountDye { mount_id, dye, .. } => self.dye_mount(entity, mount_id, dye),
        }
    }

    /// Reads the mount keys of the new records of `records` (newest first, as the client sends
    /// them) of the client of `connection` at `now_ms`: the summon key summons or gets off, the
    /// dash key dashes, and an attack or a posture change cancels a summon
    /// (`playeractions_mount.actionlist` `MountSummoning`: `AttackAction`, `Crouch_Desired`,
    /// `Prone_Desired`).
    pub fn mount_input(
        &mut self,
        connection: &ConnectionRef,
        records: &[InputRecord],
        now_ms: u64,
    ) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        for record in records.iter().rev() {
            let Some(phase) = self
                .world
                .get_mut::<Player>(entity)
                .and_then(|mut player| player.mount.read_keys(record))
            else {
                continue;
            };
            let cancels = record.attack_pressed()
                || record.crouch_toggle_pressed()
                || record.prone_toggle_pressed();
            match phase {
                Phase::Mounted { .. } if record.summon_mount_pressed() => {
                    self.dismount(entity, DismountReason::Voluntary, true, now_ms);
                }
                Phase::Idle if record.summon_mount_pressed() => self.summon(entity, now_ms),
                Phase::Summoning { .. } if cancels => {
                    self.cancel_summon(entity, SummonCancelReason::PlayerCancelled, now_ms);
                }
                Phase::Idle | Phase::Summoning { .. } | Phase::Mounted { .. } => {}
            }
        }
    }

    /// Runs the mounts of every player one tick at `now_ms`: a summon's authorization and its
    /// end, the stamina and the dash, the ride in deep water, a handed-off rider's body, and
    /// 2749 once a mount type is unlocked (Inferred: retail sent it 650 ms after the mount
    /// quest's unlock and after each own card of a player with mounts).
    pub(super) fn tick_mounts(&mut self, now_ms: u64) {
        let entities: Vec<Entity> = self.by_connection.values().copied().collect();
        for entity in entities {
            self.tick_mount(entity, now_ms);
        }
    }

    fn tick_mount(&mut self, entity: Entity, now_ms: u64) {
        let mut enabled = None;
        let due = {
            let rules = &self.achievement_rules;
            let mounts = &self.content.mounts;
            let server_ms = self.server_ms;
            let Some(mut player) = self.world.get_mut::<Player>(entity) else {
                return;
            };
            let player = &mut *player;
            if player.own_card_sent
                && std::mem::take(&mut player.mount.unlock_due)
                && Self::rides(mounts, rules, player)
            {
                player.mount.enabled_sent = true;
                enabled = Some((player.connection.clone(), player.number));
            }
            let dt_s = player.mount.last_tick_ms.map_or(0.0, |last| {
                now_ms.saturating_sub(last) as f32 / MS_PER_SECOND
            });
            player.mount.last_tick_ms = Some(now_ms);
            player.mount.clear_ended_cooldown(now_ms);
            let [vx, vy] = player.tracked.velocity();
            let grounded = player.tracked.is_grounded();
            if player.mount.tick(dt_s, vx.hypot(vy) > 0.0, grounded) {
                player.tracked.set_mount_dash(player.mount.dash.dashing);
            }
            let swimming = player.tracked.is_swimming();
            match player.mount.phase {
                Phase::Summoning {
                    expires_ms,
                    authorized: true,
                    ..
                } if now_ms > expires_ms => Due::Cancel(SummonCancelReason::PlayerCancelled),
                // Retail: 5752 `Midair` 3.0 s after the 5747 (13 of 13), at the summon's end.
                Phase::Summoning {
                    authorized: false,
                    ready_ms,
                    ..
                } if now_ms >= ready_ms && !player.tracked.is_grounded() => {
                    Due::Cancel(SummonCancelReason::Midair)
                }
                Phase::Summoning {
                    mount_id,
                    ready_ms,
                    expires_ms,
                    authorized: false,
                } if now_ms >= ready_ms => {
                    player.mount.phase = Phase::Summoning {
                        mount_id,
                        ready_ms,
                        expires_ms,
                        authorized: true,
                    };
                    player.mount.authorize(SummonAuthorization {
                        authorized: true,
                        expires_ns: unix_ns(
                            server_ms.saturating_add(expires_ms.saturating_sub(now_ms)),
                        ),
                    });
                    Due::Nothing
                }
                Phase::Summoning { .. } if swimming => Due::Cancel(SummonCancelReason::DeepWater),
                Phase::Mounted { .. } if swimming => Due::Dismount(DismountReason::DeepWater),
                // A rider handed over from another sim gets its body's mount here.
                Phase::Mounted { mount_id } if !player.tracked.is_mounted() => Due::Ride(mount_id),
                Phase::Idle | Phase::Summoning { .. } | Phase::Mounted { .. } => Due::Nothing,
            }
        };
        // The players that see it get its 2749 too, with its header (Observed, 1,267 retail
        // ledgers: 260 calls with another player's mount facet in 99 ledgers, the last byte 1 in
        // every one).
        if let Some((owner, number)) = enabled {
            let enable = MountServerMsg::EnableMounts {
                header: FacetHeader::of(MOUNT_FACET, number),
                enabled: true,
            };
            for connection in std::iter::once(owner).chain(self.seers_of(entity)) {
                push_mount_message(&mut self.combat_messages, connection, &enable);
            }
        }
        match due {
            Due::Cancel(reason) => self.cancel_summon(entity, reason, now_ms),
            Due::Dismount(reason) => self.dismount(entity, reason, true, now_ms),
            Due::Ride(mount_id) => self.ride_or_get_off(entity, mount_id, now_ms),
            Due::Nothing => {}
        }
    }

    /// Player `entity`, handed over from another sim, rides on at once when it rode there: its
    /// body takes the mount before its first record here, so that record moves it at the
    /// mount's speeds ([`Self::tick_mount`] gives the mount at the next tick otherwise).
    pub(super) fn ride_on_after_handoff(&mut self, entity: Entity, now_ms: u64) {
        let riding = self
            .world
            .get::<Player>(entity)
            .and_then(|player| match player.mount.phase {
                Phase::Mounted { mount_id } if !player.tracked.is_mounted() => Some(mount_id),
                Phase::Idle | Phase::Summoning { .. } | Phase::Mounted { .. } => None,
            });
        if let Some(mount_id) = riding {
            self.ride_or_get_off(entity, mount_id, now_ms);
        }
    }

    /// Player `entity` rides `mount_id` ([`Self::ride`]), or gets off when the content has no
    /// movement for it.
    fn ride_or_get_off(&mut self, entity: Entity, mount_id: u32, now_ms: u64) {
        if !self.ride(entity, mount_id) {
            self.dismount(entity, DismountReason::Disabled, true, now_ms);
        }
    }

    /// A hit of `amount` of `max_health` on player `entity`, which `killed` it: a death ends the
    /// summon or the ride; a hit while summoning cancels it (retail 5752 `Combat`, 1 of 8); a
    /// hit on a rider takes mount stamina, and at 0 the rider gets off (`Combat`).
    pub(super) fn mount_hit(
        &mut self,
        entity: Entity,
        amount: f32,
        max_health: f32,
        killed: bool,
        now_ms: u64,
    ) {
        let Some(phase) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.mount.phase)
        else {
            return;
        };
        match phase {
            Phase::Summoning { .. } => {
                let reason = if killed {
                    SummonCancelReason::Death
                } else {
                    SummonCancelReason::Combat
                };
                self.cancel_summon(entity, reason, now_ms);
            }
            Phase::Mounted { .. } if killed => {
                self.dismount(entity, DismountReason::Death, true, now_ms);
            }
            Phase::Mounted { .. } => {
                let share = if max_health > 0.0 {
                    f64::from(amount / max_health)
                } else {
                    0.0
                };
                let ran_out = self
                    .world
                    .get_mut::<Player>(entity)
                    .is_some_and(|mut player| player.mount.hit(share));
                if ran_out {
                    self.dismount(entity, DismountReason::Combat, true, now_ms);
                }
            }
            Phase::Idle => {}
        }
    }

    /// Player `entity` starts an interaction: a summon ends and a rider gets off (retail 5937
    /// `Interact`; `MountSummoning`: `Interaction`).
    pub(super) fn mount_interaction(&mut self, entity: Entity, now_ms: u64) {
        self.end_mount_for(
            entity,
            SummonCancelReason::Interact,
            DismountReason::Interact,
            true,
            now_ms,
        );
    }

    /// Player `entity` lost `share` of its max health in a fall at `now_ms`: a rider whose fall
    /// took [`FALL_DISMOUNT_SHARE`] or more gets off at once (run-15 fall study: 14 of 14 retail
    /// mounted falls from 0.111 got 5816 `ScheduleDismount` `FallingDamage` flag 1 in the ms of
    /// the 3601, then 5937 with reason 0; 37 of 37 up to 0.0988 stayed mounted). `true` when it
    /// got off: [`SimWorld::fall_dismount_notification`] then tells its client.
    pub(super) fn mount_fall(&mut self, entity: Entity, share: f64, now_ms: u64) -> bool {
        let Some((number, connection)) = self.world.get::<Player>(entity).and_then(|player| {
            matches!(player.mount.phase, Phase::Mounted { .. })
                .then(|| (player.number, player.connection.clone()))
        }) else {
            return false;
        };
        if share < FALL_DISMOUNT_SHARE {
            return false;
        }
        let message = MountServerMsg::ScheduleDismount {
            header: FacetHeader::of(MOUNT_FACET, number),
            at_ns: unix_ns(self.server_ms),
            reason: DismountReason::FallingDamage,
            flag: SCHEDULED_DISMOUNT_FLAG,
        };
        push_mount_message(&mut self.combat_messages, connection, &message);
        self.dismount(entity, DismountReason::FallingDamage, false, now_ms);
        true
    }

    /// Tells the client of player `entity` that a fall got it off its mount (retail 5937 with
    /// reason 0 after the fall's 2071).
    pub(super) fn fall_dismount_notification(&mut self, entity: Entity) {
        let Some((number, connection)) = self
            .world
            .get::<Player>(entity)
            .map(|player| (player.number, player.connection.clone()))
        else {
            return;
        };
        let message = MountServerMsg::DismountNotification {
            header: FacetHeader::of(MOUNT_FACET, number),
            reason: DismountReason::Voluntary,
        };
        push_mount_message(&mut self.combat_messages, connection, &message);
    }

    /// The server moves player `entity` far (a fast travel, an unstuck): a summon ends, and a
    /// rider gets off with the state alone (`MountActive` ends on the client by itself:
    /// `IfFastTravelTeleporting`, `IfUnstuckTeleporting`).
    pub(super) fn mount_teleported(&mut self, entity: Entity, now_ms: u64) {
        self.end_mount_for(
            entity,
            SummonCancelReason::Teleport,
            DismountReason::Teleport,
            false,
            now_ms,
        );
    }

    /// Player `entity` starts a fast travel's channel at `now_ms`: a rider gets off at once with
    /// 5937 reason 0 (2026-11-07: after all 23 retail 3713 of a rider, in the ms of the channel's
    /// start). `true` when it got off.
    pub(super) fn mount_fast_travel(&mut self, entity: Entity, now_ms: u64) -> bool {
        let riding = self
            .world
            .get::<Player>(entity)
            .is_some_and(|player| matches!(player.mount.phase, Phase::Mounted { .. }));
        if riding {
            self.dismount(entity, DismountReason::Voluntary, true, now_ms);
        }
        riding
    }

    /// Player `entity` opened its inventory: a summon ends (`MountSummoning`:
    /// `toggleInventoryWindow` while the mount choice window is closed).
    pub(super) fn mount_inventory_opened(&mut self, entity: Entity, now_ms: u64) {
        let summoning = self.world.get::<Player>(entity).is_some_and(|player| {
            matches!(player.mount.phase, Phase::Summoning { .. }) && !player.mount.changing_mount
        });
        if summoning {
            self.cancel_summon(entity, SummonCancelReason::PlayerCancelled, now_ms);
        }
    }

    /// Opens a mount screen of interaction `request` (`name`, the object's name its client sent)
    /// for player `number` (`entity`); `false` for an interaction of another kind.
    pub(super) fn open_mount_screen(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
        name: &[u8],
    ) -> bool {
        if !MOUNT_SCREEN_KINDS.contains(&request.kind) {
            return false;
        }
        if let Some(player) = self.world.get::<Player>(entity) {
            let answer = gather_answer(number, request, INTERACTION_ACCEPTED, name);
            super::send_now(&mut self.combat_messages, &player.connection, &[answer]);
        }
        true
    }

    /// The movement limits of player `entity`: a rider's run at most the fastest speed of its
    /// mount as many times as the limits allow the sprint (`SPRINT_SPEED_MPS`).
    pub(super) fn move_limits_of(&self, entity: Entity) -> MoveLimits {
        let limits = self.settings.limits;
        let top_speed_mps = self
            .world
            .get::<Player>(entity)
            .filter(|player| player.mount.riding().is_some())
            .map_or(0.0, |player| player.mount.top_speed_mps);
        MoveLimits {
            max_speed_mps: limits
                .max_speed_mps
                .max(limits.max_speed_mps * top_speed_mps / SPRINT_SPEED_MPS),
            ..limits
        }
    }

    fn with_mount(&mut self, entity: Entity, change: impl FnOnce(&mut PlayerMount)) {
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            change(&mut player.mount);
        }
    }

    /// A summon of player `entity` ends for `cancel`, or the rider gets off for `dismount`,
    /// with 5937 when `notify`.
    fn end_mount_for(
        &mut self,
        entity: Entity,
        cancel: SummonCancelReason,
        dismount: DismountReason,
        notify: bool,
        now_ms: u64,
    ) {
        match self
            .world
            .get::<Player>(entity)
            .map(|player| player.mount.phase)
        {
            Some(Phase::Summoning { .. }) => self.cancel_summon(entity, cancel, now_ms),
            Some(Phase::Mounted { .. }) => self.dismount(entity, dismount, notify, now_ms),
            Some(Phase::Idle) | None => {}
        }
    }

    /// Whether `player` has unlocked riding: the achievement of a mount type is set (the first
    /// mount quest gives the horse's).
    fn rides(mounts: &MountRules, rules: &AchievementRules, player: &Player) -> bool {
        mounts.types().any(|mount_type| {
            player
                .flow
                .has_achievement(rules, &mount_type.required_achievement)
        })
    }

    /// The mount `mount` with its type, when `player` may use it ([`Self::mount_use`]).
    fn usable<'a>(
        &'a self,
        player: &Player,
        mount: &'a MountRule,
    ) -> Option<(&'a MountRule, &'a MountTypeRule)> {
        self.mount_use(player, mount).ok()
    }

    /// The mount `mount` with its type, or why `player` cannot use it. A mount with a
    /// `RequiredAchievementId` needs that achievement ([`NOT_OWNED`]) and its type's
    /// ([`TYPE_LOCKED`]: the lion's `MountType_Unlock_Sabretooth`, which a quest, a season
    /// reward or a backstory gives). A store mount (`IsEntitlement`) needs its store
    /// entitlement on the account ([`NOT_OWNED`]) and riding unlocked ([`NO_RIDING`]), not its
    /// own type: the project owner's account of retail, 2026-11-26 (a bought lion is ridden
    /// from the first mount quest on, whatever the level and the quests done). No capture
    /// shows a store mount of a locked type chosen.
    fn mount_use<'a>(
        &'a self,
        player: &Player,
        mount: &'a MountRule,
    ) -> Result<(&'a MountRule, &'a MountTypeRule), &'static str> {
        let rules = &self.achievement_rules;
        let by_achievement = mount
            .required_achievement
            .as_deref()
            .is_some_and(|id| player.flow.has_achievement(rules, id));
        let bought = mount.entitlement
            && self
                .content
                .store
                .unlock_of(&mount.id)
                .is_some_and(|store| player.entitlements.contains(&store.unlock.entitlement));
        if !(by_achievement || bought) {
            return Err(NOT_OWNED);
        }
        let mount_type = self.content.mounts.mount_type(mount).ok_or(TYPE_LOCKED)?;
        let type_unlocked = player
            .flow
            .has_achievement(rules, &mount_type.required_achievement);
        match (type_unlocked, bought) {
            (true, _) => Ok((mount, mount_type)),
            (false, true) if Self::rides(&self.content.mounts, rules, player) => {
                Ok((mount, mount_type))
            }
            (false, true) => Err(NO_RIDING),
            (false, false) => Err(TYPE_LOCKED),
        }
    }

    /// The summon key of player `entity` at `now_ms` (retail Mount-quest capture: 5747 40 ms
    /// after the press, then the mount id): refused on cooldown, in combat (5752 6 without a
    /// 5747: 173 retail refusals, one in `general-other-01` at 687.5 s after a fight), before any
    /// mount type is unlocked (5752 21, the cooldown set to now), without a usable mount (22),
    /// while swimming (25) or while the mount choice window is open (no answer: `SummonMount`
    /// needs it closed).
    fn summon(&mut self, entity: Entity, now_ms: u64) {
        let rules = &self.achievement_rules;
        let mounts = &self.content.mounts;
        let server_ms = self.server_ms;
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        if player.mount.changing_mount
            || self
                .world
                .get::<Vitals>(entity)
                .is_some_and(|vitals| vitals.health.is_dead())
        {
            return;
        }
        let refusal = if now_ms < player.mount.cooldown_end_ms {
            Err(SummonCancelReason::OnCooldown)
        } else if player.combat.in_combat() {
            Err(SummonCancelReason::Combat)
        } else if player.tracked.is_swimming() {
            Err(SummonCancelReason::Swimming)
        } else if !Self::rides(mounts, rules, player) {
            Err(SummonCancelReason::RequirementsNotMet)
        } else {
            let chosen = player
                .mount
                .selected
                .and_then(|selected| mounts.mount(selected))
                .and_then(|mount| self.usable(player, mount));
            chosen
                .or_else(|| {
                    mounts
                        .mounts()
                        .into_iter()
                        .find_map(|mount| self.usable(player, mount))
                })
                .map(|(mount, mount_type)| (mount.crc, mount_type.summon_ms))
                .ok_or(SummonCancelReason::NoMountEquipped)
        };
        let connection = player.connection.clone();
        let header = FacetHeader::of(MOUNT_FACET, player.number);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let message = match refusal {
            Ok((mount_id, summon_ms)) => {
                player.mount.select(mount_id);
                player.mount.phase = Phase::Summoning {
                    mount_id,
                    ready_ms: now_ms.saturating_add(u64::from(summon_ms)),
                    expires_ms: now_ms.saturating_add(SUMMON_AUTHORIZATION_MS),
                    authorized: false,
                };
                MountServerMsg::SummonPending { header, summon_ms }
            }
            Err(reason) => {
                if reason == SummonCancelReason::RequirementsNotMet {
                    player.mount.cool_down(now_ms, unix_ns(server_ms));
                }
                MountServerMsg::SummonCancelled {
                    header,
                    reason,
                    flag: KEY_OR_PLAYER_CANCEL_FLAG,
                    notify: CANCEL_NOTIFY,
                    detail: if reason == SummonCancelReason::OnCooldown {
                        ON_COOLDOWN_DETAIL
                    } else {
                        CANCEL_DETAIL
                    },
                }
            }
        };
        tracing::debug!(?message, "summon");
        push_mount_message(&mut self.combat_messages, connection, &message);
    }

    /// The summon of player `entity` ends without a mount for `reason` at `now_ms`: 5752 (its
    /// flag 0 for the player's own cancel, 1 for the server's), the authorization cleared and
    /// the summon cooldown its type's voluntary dismount cooldown ahead (retail: 1,000 ms after
    /// each of 5 player cancels).
    fn cancel_summon(&mut self, entity: Entity, reason: SummonCancelReason, now_ms: u64) {
        let Some(Phase::Summoning { mount_id, .. }) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.mount.phase)
        else {
            return;
        };
        let cooldown_ms = self.dismount_cooldown_ms(mount_id, true);
        let end_ms = now_ms.saturating_add(cooldown_ms);
        let end_ns = unix_ns(self.server_ms.saturating_add(cooldown_ms));
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        player.mount.phase = Phase::Idle;
        player.mount.cool_down(end_ms, end_ns);
        if player.mount.authorization != SummonAuthorization::default() {
            player.mount.authorize(SummonAuthorization::default());
        }
        let message = MountServerMsg::SummonCancelled {
            header: FacetHeader::of(MOUNT_FACET, player.number),
            reason,
            flag: if reason == SummonCancelReason::PlayerCancelled {
                KEY_OR_PLAYER_CANCEL_FLAG
            } else {
                SERVER_CANCEL_FLAG
            },
            notify: CANCEL_NOTIFY,
            detail: CANCEL_DETAIL,
        };
        let connection = player.connection.clone();
        tracing::debug!(?reason, "summon cancelled");
        push_mount_message(&mut self.combat_messages, connection, &message);
    }

    /// The client of player `entity` asks to mount (6068) at `now_ms`: within its
    /// authorization it gets on.
    fn complete_summon(&mut self, entity: Entity, now_ms: u64) {
        let Some(Phase::Summoning {
            mount_id,
            expires_ms,
            authorized: true,
            ..
        }) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.mount.phase)
        else {
            tracing::debug!("mount request without an authorized summon");
            return;
        };
        if now_ms > expires_ms {
            self.cancel_summon(entity, SummonCancelReason::PlayerCancelled, now_ms);
            return;
        }
        if !self.ride(entity, mount_id) {
            self.cancel_summon(entity, SummonCancelReason::MountDisabled, now_ms);
        }
    }

    /// Player `entity` rides `mount_id`: its stamina rates go to its client and its body moves
    /// at the mount's speeds of the movement row of its riding rank. `false` when the content
    /// has no movement for the mount.
    fn ride(&mut self, entity: Entity, mount_id: u32) -> bool {
        let mounts = &self.content.mounts;
        let progression = &self.content.progression;
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return false;
        };
        let movement = mounts
            .mount(mount_id)
            .and_then(|mount| mounts.mount_type(mount))
            .and_then(|mount_type| {
                let rank = progression
                    .tradeskill(&mount_type.tradeskill)
                    .map_or(0, |mastery| {
                        mastery.rank_of(player.masteries.experience(mastery)).0
                    });
                mounts.movement(mount_type, rank)
            });
        let Some(movement) = movement else {
            tracing::warn!(mount_id, "no movement row for the mount");
            return false;
        };
        player
            .mount
            .mount_up(mount_id, movement.stamina, movement.top_speed() as f32);
        player.tracked.mount(MountPaces::of(movement));
        let slow_walk = player.mount.slow_walk;
        player.tracked.set_mount_slow_walk(slow_walk);
        riding_paperdoll(&mut player, true);
        tracing::debug!(mount_id, "mounted");
        true
    }

    /// Player `entity` gets off its mount for `reason` at `now_ms`, with 5937 when `notify`:
    /// the summon cooldown is its type's voluntary or forced dismount cooldown ahead.
    fn dismount(&mut self, entity: Entity, reason: DismountReason, notify: bool, now_ms: u64) {
        let Some(Phase::Mounted { mount_id }) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.mount.phase)
        else {
            return;
        };
        let cooldown_ms = self.dismount_cooldown_ms(mount_id, reason.is_voluntary());
        let end_ns = unix_ns(self.server_ms.saturating_add(cooldown_ms));
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        player
            .mount
            .get_off(now_ms.saturating_add(cooldown_ms), end_ns);
        player.tracked.dismount();
        riding_paperdoll(&mut player, false);
        tracing::debug!(?reason, "dismounted");
        if notify {
            let message = MountServerMsg::DismountNotification {
                header: FacetHeader::of(MOUNT_FACET, player.number),
                reason,
            };
            let connection = player.connection.clone();
            push_mount_message(&mut self.combat_messages, connection, &message);
        }
    }

    /// The dismount cooldown of `mount_id`'s type, ms: voluntary or forced.
    fn dismount_cooldown_ms(&self, mount_id: u32, voluntary: bool) -> u64 {
        let mounts = &self.content.mounts;
        mounts
            .mount(mount_id)
            .and_then(|mount| mounts.mount_type(mount))
            .map_or(0, |mount_type| {
                if voluntary {
                    mount_type.voluntary_dismount_cooldown_ms
                } else {
                    mount_type.forced_dismount_cooldown_ms
                }
            })
    }

    /// Player `entity` chooses `mount_id` (5619) at `now_ms`, when it can use it: a summon ends
    /// and a rider gets off (`MountChanged`).
    fn change_mount(&mut self, entity: Entity, mount_id: u32, now_ms: u64) {
        let refused = self.world.get::<Player>(entity).map(|player| {
            let choice = self
                .content
                .mounts
                .mount(mount_id)
                .ok_or(NO_SUCH_MOUNT)
                .and_then(|mount| self.mount_use(player, mount));
            (player.number, choice.err())
        });
        let Some((player, None)) = refused else {
            // A choice with no effect shows nothing in the game: the log says why (a player's
            // report of 2026-11-25: a bought lion did not equip).
            if let Some((player, Some(reason))) = refused {
                tracing::info!(player, mount_id, reason, "mount choice refused");
            }
            return;
        };
        tracing::debug!(player, mount_id, "mount chosen");
        self.end_mount_for(
            entity,
            SummonCancelReason::PlayerCancelled,
            DismountReason::MountChanged,
            true,
            now_ms,
        );
        self.with_mount(entity, |mount| mount.select(mount_id));
    }

    /// Player `entity` names `mount_id` `name` (5972): the persistent list changes and the
    /// client gets 5969.
    fn rename_mount(&mut self, entity: Entity, mount_id: u32, name: Vec<u8>) {
        let owned = self.world.get::<Player>(entity).is_some_and(|player| {
            self.content
                .mounts
                .mount(mount_id)
                .and_then(|mount| self.usable(player, mount))
                .is_some()
        });
        if !owned || !name_fits(&name) {
            tracing::debug!(mount_id, "rename refused");
            return;
        }
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let named = name.clone();
        player.mount.customize(mount_id, |mount| mount.name = named);
        let message = MountServerMsg::RenameNotification {
            header: FacetHeader::of(MOUNT_FACET, player.number),
            result: RENAME_TAKEN,
            mount_id,
            name,
        };
        let connection = player.connection.clone();
        push_mount_message(&mut self.combat_messages, connection, &message);
    }

    /// Player `entity` dyes `mount_id` with `dye` (6026): every color must be a mount dye's and
    /// stay off the channels the mount turns off; the persistent list changes (retail: the list
    /// with the new dye 68 ms after the call).
    fn dye_mount(&mut self, entity: Entity, mount_id: u32, dye: [u8; MOUNT_DYE_LEN]) {
        let mounts = &self.content.mounts;
        let fits = self.world.get::<Player>(entity).is_some_and(|player| {
            mounts
                .mount(mount_id)
                .and_then(|mount| self.usable(player, mount))
                .is_some_and(|(mount, _)| mount.takes_dye(dye) && mounts.is_dye(dye))
        });
        if !fits {
            tracing::debug!(mount_id, ?dye, "dye refused");
            return;
        }
        self.with_mount(entity, |mount| {
            mount.customize(mount_id, |customized| customized.dye = dye);
        });
    }
}

/// Queues the reliable mount message `message` to `connection` in `outgoing`.
pub(super) fn push_mount_message(
    outgoing: &mut Vec<Outgoing>,
    connection: ConnectionRef,
    message: &MountServerMsg,
) {
    match message.envelope() {
        Ok(envelope) => outgoing.push(Outgoing {
            connection,
            channel: MESSAGE_CHANNEL,
            reliable: true,
            envelopes: vec![envelope],
        }),
        Err(error) => tracing::warn!(%error, "mount message not encoded"),
    }
}

#[cfg(test)]
mod tests {
    use nw_content::mounts::{MountMovement, SurfaceSpeeds};
    use nw_messages::{ClientControls, ClientKey, InputDevice};

    use super::*;
    use crate::world::gear::ItemReason;

    /// `Mount_MTX_5_lion_basic`.
    const LION_BASIC: u32 = 0x0c13_84ae;
    /// The `ConfigMountRiding_0` stamina.
    fn riding_stamina() -> MountStaminaRules {
        MountStaminaRules {
            max: 100.0,
            regen_rate: 10.0,
            drain_rate: 20.0,
            light_hit_threshold: 0.01,
            light_hit_cost: 25.0,
            heavy_hit_threshold: 0.15,
            heavy_hit_cost: 50.0,
            hit_regen_delay_s: 1.0,
        }
    }
    /// One tick at 30 Hz.
    const TICK_S: f32 = 1.0 / 30.0;
    /// The ticks of a mounted jump: retail `MountJump` is 700 ms long.
    const JUMP_TICKS: usize = 21;
    const CLOSE: f32 = 1e-3;

    fn rider() -> PlayerMount {
        let mut mount = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        mount.mount_up(LION_BASIC, riding_stamina(), 10.0);
        mount.change = MountState::default();
        mount
    }

    /// The script reads the mount under the player, and none on foot.
    #[test]
    fn the_script_reads_the_ridden_mount_and_none_on_foot() {
        const MOUNT: &str = "TestLion";
        const TYPE: &str = "Lion";
        let rules = MountRules::build(
            [MountRule {
                id: MOUNT.to_owned(),
                crc: LION_BASIC,
                mount_type: TYPE.to_owned(),
                required_achievement: None,
                entitlement: false,
                sorted_order: 1,
                disabled_dye_channels: [false; MOUNT_DYE_LEN],
            }],
            [],
            [],
            std::collections::HashMap::new(),
            [],
        );
        let foot = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        assert!(!foot.rides());
        assert_eq!(foot.script_mount(&rules, None, true), None);
        let mut mount = rider();
        assert!(mount.rides());
        mount.dash.auto_dash = true;
        let ridden = mount.script_mount(&rules, None, true).expect("the mount");
        assert_eq!(ridden.id, LION_BASIC);
        assert_eq!(ridden.kind, lowercase_crc32(TYPE));
        assert!(ridden.walking && ridden.auto_dash);
        assert_eq!(ridden.stamina, mount.dash.stamina);
    }

    fn state_of(member: &BundleMember) -> MountState {
        assert_eq!(member.component, nw_messages::MOUNT_COMPONENT);
        let MemberState::Mount(state) = &member.state else {
            panic!("a mount state: {member:?}");
        };
        state.clone()
    }

    #[test]
    fn a_new_player_s_card_is_retail_s_login_card() {
        // The first 5620 of both retail new characters.
        let retail = [
            0x06, 0xdf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x42, 0xc8, 0x00, 0x00, 0x3f, 0x42,
            0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x80, 0x00, 0x00, 0x3f, 0x80, 0x00,
            0x00, 0x3f, 0x80, 0x00, 0x00, 0x3f, 0x80, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut mount = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        assert_eq!(mount.card(), MountState::login_card());
        assert_eq!(mount.card().encode().expect("encode"), retail);
        assert!(mount.take_own_member(true).is_some());
        assert!(mount.take_own_member(false).is_none(), "no change");
    }

    #[test]
    fn the_mount_up_sends_the_rates_and_the_ride_drains_and_regenerates() {
        let mut mount = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        mount.mount_up(LION_BASIC, riding_stamina(), 10.0);
        let up = state_of(&mount.take_own_member(false).expect("change"));
        assert_eq!(
            (up.mounted, up.regen_rate, up.drain_rate),
            (Some(true), Some(10.0), Some(20.0))
        );
        // Held dash on the move: 20 per second.
        mount.dash.dash_held = true;
        assert!(mount.tick(TICK_S, true, true), "the dash starts");
        assert!((mount.dash.stamina - (100.0 - 20.0 * TICK_S)).abs() < CLOSE);
        assert_eq!(
            RemoteFlags(mount.remote().flags),
            RemoteFlags(RemoteFlags::DASHING | RemoteFlags::DASH_VFX)
        );
        // Dashing in place drains nothing.
        let before = mount.dash.stamina;
        assert!(!mount.tick(TICK_S, false, true));
        assert_eq!(mount.dash.stamina, before);
        // Until empty: the dash ends with the regen delay.
        while mount.dash.stamina > 0.0 {
            mount.tick(TICK_S, true, true);
        }
        assert!(!mount.dash.dashing);
        assert!((mount.dash.regen_delay_s - 1.0).abs() < CLOSE);
        assert_eq!(mount.remote().flags, RemoteFlags::STAMINA_EMPTY);
        let empty = state_of(&mount.take_own_member(false).expect("change"));
        assert_eq!((empty.stamina, empty.regen_delay), (Some(0.0), Some(1.0)));
        // The held key does not start the dash again below 15.
        assert!(!mount.tick(TICK_S, true, true));
        assert!(!mount.dash.dashing);
        // One second of delay, then 10 per second.
        mount.dash.dash_held = false;
        for _ in 0..31 {
            mount.tick(TICK_S, true, true);
        }
        assert_eq!(mount.dash.regen_delay_s, 0.0);
        let before = mount.dash.stamina;
        mount.tick(TICK_S, true, true);
        assert!((mount.dash.stamina - before - 10.0 * TICK_S).abs() < CLOSE);
    }

    #[test]
    fn a_dash_drains_nothing_in_the_air_and_drains_again_on_landing() {
        let mut mount = rider();
        mount.dash.dash_held = true;
        assert!(mount.tick(TICK_S, true, true), "the dash starts");
        let lifted = mount.dash.stamina;
        for _ in 0..JUMP_TICKS {
            assert!(
                !mount.tick(TICK_S, true, false),
                "the dash holds over the jump"
            );
        }
        assert_eq!(mount.dash.stamina, lifted, "nothing drained in the air");
        mount.tick(TICK_S, true, true);
        assert!(mount.dash.stamina < lifted, "it drains again on landing");
    }

    #[test]
    fn the_toggle_mode_keeps_the_dash_on_without_the_key() {
        let mut mount = rider();
        mount.dash.dash_toggle = true;
        mount.dash.auto_dash = true;
        assert!(mount.tick(TICK_S, true, true));
        assert!(mount.dash.dashing);
        mount.dash.auto_dash = false;
        assert!(mount.tick(TICK_S, true, true));
        assert!(!mount.dash.dashing);
    }

    #[test]
    fn hits_take_stamina_by_their_share_and_empty_it() {
        let mut mount = rider();
        assert!(!mount.hit(0.005), "below the light threshold");
        assert_eq!(mount.dash.stamina, 100.0);
        assert!(!mount.hit(0.05));
        assert_eq!(mount.dash.stamina, 75.0);
        assert!((mount.dash.regen_delay_s - 1.0).abs() < CLOSE);
        assert!(!mount.hit(0.2));
        assert_eq!(mount.dash.stamina, 25.0);
        assert!(mount.hit(0.2), "a heavy hit empties it");
    }

    #[test]
    fn a_dismount_clears_the_authorization_and_sets_the_cooldown() {
        const END_MS: u64 = 5_000;
        const END_NS: u64 = 1_789_833_431_303_000_000;
        let mut mount = rider();
        mount.authorize(SummonAuthorization {
            authorized: true,
            expires_ns: END_NS,
        });
        mount.change = MountState::default();
        mount.get_off(END_MS, END_NS);
        let down = state_of(&mount.take_own_member(false).expect("change"));
        assert_eq!(down.mounted, Some(false));
        assert_eq!(down.summon_cooldown_end_ns, Some(END_NS));
        assert_eq!(
            down.summon_authorization,
            Some(SummonAuthorization::default())
        );
        assert_eq!(mount.remote().mount_id, 0);
    }

    #[test]
    fn a_summon_cooldown_is_carried_and_goes_on_at_the_next_spawn() {
        const SERVER_MS: u64 = 1_000_000;
        const LEFT_MS: u64 = 7_500;
        const NOW_MS: u64 = 40_000;
        let mut mount = rider();
        let end_ns = unix_ns(SERVER_MS + LEFT_MS);
        mount.get_off(LEFT_MS, end_ns);
        let carried = mount.carried();
        assert_eq!(carried.summon_cooldown_end_ns, end_ns, "a save keeps it");
        let again = PlayerMount::of(&carried, NOW_MS, SERVER_MS);
        assert_eq!(
            again.cooldown_end_ms,
            NOW_MS + LEFT_MS,
            "the time left goes on"
        );
        assert_eq!(
            again.cooldown_end_ns, end_ns,
            "the client gets the same end"
        );
        let later = PlayerMount::of(&carried, NOW_MS, SERVER_MS + 2 * LEFT_MS);
        assert_eq!(later.cooldown_end_ms, NOW_MS, "an ended cooldown is over");
        assert_eq!(
            later.card().summon_cooldown_end_ns,
            Some(NO_COOLDOWN_NS),
            "the client gets no ended time"
        );
    }

    #[test]
    fn an_ended_summon_cooldown_goes_to_the_client_as_0_once() {
        const END_MS: u64 = 1_000;
        let mut mount = rider();
        mount.get_off(END_MS, unix_ns(END_MS));
        let _ = mount.take_own_member(false);
        mount.clear_ended_cooldown(END_MS - 1);
        assert!(mount.take_own_member(false).is_none(), "not yet over");
        mount.clear_ended_cooldown(END_MS);
        let member = mount.take_own_member(false).expect("the change");
        assert_eq!(
            state_of(&member).summon_cooldown_end_ns,
            Some(NO_COOLDOWN_NS)
        );
        mount.clear_ended_cooldown(END_MS + 1);
        assert!(mount.take_own_member(false).is_none(), "sent once");
    }

    #[test]
    fn dyes_and_names_go_in_the_persistent_list_and_are_carried() {
        let mut mount = rider();
        mount.customize(LION_BASIC, |customized| customized.dye = [0, 0, 0x33, 0]);
        let changed = state_of(&mount.take_own_member(false).expect("change"));
        let list = changed.persistent.expect("list");
        assert_eq!(list.version, Some(FIRST_VERSION + 1));
        assert_eq!(list.elements[0].dye, [0, 0, 0x33, 0]);
        mount.customize(LION_BASIC, |customized| customized.name = b"Rex".to_vec());
        assert_eq!(mount.customized.len(), 1, "one entry per mount");
        assert_eq!(mount.remote().dye, [0, 0, 0x33, 0]);
        mount.select(LION_BASIC);
        let carried = mount.carried();
        assert_eq!(carried.selected, Some(LION_BASIC));
        assert_eq!(carried.riding, Some(LION_BASIC));
        let again = PlayerMount::of(&carried, 0, 0);
        assert_eq!(again.customized, mount.customized);
        assert_eq!(again.riding(), Some(LION_BASIC), "a handoff keeps the ride");
        assert!(again.card().persistent.is_some());
    }

    #[test]
    fn others_get_the_chosen_mount_on_a_card_of_a_player_on_foot() {
        const DYE: [u8; MOUNT_DYE_LEN] = [0x18; MOUNT_DYE_LEN];
        let mut mount = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        mount.select(LION_BASIC);
        mount.customize(LION_BASIC, |customized| customized.dye = DYE);
        let on_foot = mount.remote();
        assert_eq!(on_foot.mount_id, LION_BASIC);
        assert_eq!(on_foot.dye, DYE);
        let card = state_of(&remote_member(None, on_foot).expect("card"));
        assert_eq!(card.mount_id, Some(LION_BASIC));
        assert_eq!(card.remote_dye, Some(DYE));
    }

    #[test]
    fn a_mount_up_sends_no_new_mount() {
        let mut mount = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        mount.select(LION_BASIC);
        let on_foot = mount.remote();
        mount.mount_up(LION_BASIC, riding_stamina(), 10.0);
        assert!(
            remote_member(Some(on_foot), mount.remote())
                .is_none_or(|up| state_of(&up).mount_id.is_none()),
            "the chosen mount did not change"
        );
    }

    #[test]
    fn other_players_get_slots_2_and_3_for_a_new_mount_and_slot_3_for_new_flags() {
        let riding = GhostMount {
            mount_id: LION_BASIC,
            flags: RemoteFlags::STAMINA_FULL,
            dye: [0; MOUNT_DYE_LEN],
        };
        let card = state_of(&remote_member(None, riding).expect("card"));
        assert_eq!(card.mount_id, Some(LION_BASIC));
        assert_eq!(
            card.remote_flags,
            Some(RemoteFlags(RemoteFlags::STAMINA_FULL))
        );
        assert_eq!(card.mounted, None, "the owner's slot stays the owner's");
        let dashing = GhostMount {
            flags: RemoteFlags::DASHING | RemoteFlags::STAMINA_FULL,
            ..riding
        };
        let flags = state_of(&remote_member(Some(riding), dashing).expect("flags"));
        assert_eq!(flags.mount_id, None);
        assert_eq!(flags.remote_flags, Some(RemoteFlags(0x05)));
        assert!(remote_member(Some(dashing), dashing).is_none());
    }

    /// The jump key down.
    const JUMP: &[ClientKey] = &[ClientKey::Jump];
    /// The dodge key down: the mount's dash.
    const DASH: &[ClientKey] = &[ClientKey::Dodge];
    /// No key down.
    const UP: &[ClientKey] = &[];

    /// Record `counter` of a keyboard player whose keys `keys` are down in it after the keys
    /// `before`.
    fn record(counter: u16, keys: &[ClientKey], before: &[ClientKey]) -> InputRecord {
        let rest = ClientControls::new(InputDevice::Keys);
        InputRecord::of_controls(
            counter,
            &rest.clone().with_keys(keys),
            &rest.with_keys(before),
        )
    }

    #[test]
    fn a_jump_on_the_mount_sets_the_regen_delay_once_per_press() {
        let mut mount = rider();
        mount.dash.regen_delay_s = 0.0;
        mount.read_keys(&record(1, JUMP, UP));
        assert_eq!(mount.dash.regen_delay_s, JUMP_REGEN_DELAY_S);
        assert_eq!(mount.change.regen_delay, Some(JUMP_REGEN_DELAY_S));
        mount.tick(0.5, true, true);
        let waited = mount.dash.regen_delay_s;
        mount.read_keys(&record(2, JUMP, JUMP));
        assert_eq!(mount.dash.regen_delay_s, waited, "a held key is one jump");
        mount.read_keys(&record(3, UP, JUMP));
        mount.read_keys(&record(4, JUMP, UP));
        assert_eq!(mount.dash.regen_delay_s, JUMP_REGEN_DELAY_S, "a new press");
        let mut walker = PlayerMount::of(&PlayerMounts::default(), 0, 0);
        walker.read_keys(&record(1, JUMP, UP));
        assert_eq!(walker.dash.regen_delay_s, 0.0, "only a rider");
    }

    #[test]
    fn a_record_is_read_once_and_the_dash_key_toggles_in_toggle_mode() {
        let mut mount = rider();
        let riding = Some(Phase::Mounted {
            mount_id: LION_BASIC,
        });
        assert_eq!(mount.read_keys(&record(5, DASH, UP)), riding);
        assert!(mount.dash.wants_dash(), "the held key dashes");
        assert_eq!(
            mount.read_keys(&record(5, DASH, UP)),
            None,
            "a record read before"
        );
        mount.dash.dash_toggle = true;
        mount.read_keys(&record(6, UP, DASH));
        mount.read_keys(&record(7, DASH, UP));
        assert!(mount.dash.wants_dash(), "a press toggles the dash on");
        mount.read_keys(&record(8, DASH, DASH));
        assert!(mount.dash.wants_dash(), "holding it changes nothing");
        mount.read_keys(&record(9, UP, DASH));
        mount.read_keys(&record(10, DASH, UP));
        assert!(!mount.dash.wants_dash(), "the next press toggles it off");
    }

    /// A sim with one horse that the achievements unlock, and its player.
    mod flow {
        use std::collections::HashMap;
        use std::sync::Arc;

        use nw_content::achievements::AchievementIndexes;
        use nw_content::mounts::{MountRules, MountTypeRule};
        use nw_formats::objectstream::lowercase_crc32;
        use nw_reflect::Envelope;

        use super::super::super::Outgoing;
        use super::super::super::tests::{
            NOW, SERVER_TIME, admit_at, connection, world_with_spawns,
        };
        use super::*;
        use crate::player_content::PlayerContent;
        use nw_db::{AccountEntitlement, Purchase, Wallet};
        use nw_login::config::ShopConfig;
        use nw_messages::store::StorePurchase;
        use nw_messages::store::WALLET_ENTITLEMENT_KIND;
        use nw_messages::{RAW_ID_LEN, ServerMessage};
        use nw_protocol::store_api::{STORE_CURRENCY, StoreEntitlement, StoreMount, StoreTable};
        use uuid::Uuid;

        const PLAYER: u64 = 1;
        const HORSE: &str = "Mount_Horse_1";
        /// A store mount of the store table, and the entitlement that unlocks it.
        const STORE_BEAR: &str = "Mount_MTX_7_bear_Ronin";
        const BEAR_ENTITLEMENT: &str = "Ent_Mount_MTX_7_bear_Ronin";
        const HORSE_UNLOCK: &str = "MountType_Unlock_Horse";
        const HORSE_GIFT: &str = "AwardAchievement_Mount_Horse_1";
        const UNLOCK_BIT: u32 = 1_000;
        const GIFT_BIT: u32 = 1_001;
        /// A store mount of the lion type, its entitlement, and the lion type's unlock.
        const STORE_LION: &str = "Mount_MTX_4_lion_basic";
        const LION_ENTITLEMENT: &str = "Ent_Mount_MTX_4_lion_basic";
        const LION_UNLOCK: &str = "MountType_Unlock_Sabretooth";
        const LION_UNLOCK_BIT: u32 = 1_002;
        /// The retail summon time and dismount cooldowns.
        const SUMMON_MS: u32 = 3_000;
        const COOLDOWN_MS: u64 = 1_000;
        /// The `ConfigMountRiding_0` road run and dash.
        const RUN_MPS: f64 = 9.25;
        const DASH_SCALE: f64 = 1.12;
        const TICK_MS: u64 = 33;

        fn movement() -> MountMovement {
            let speeds = SurfaceSpeeds {
                max_speed: RUN_MPS,
                walk_speed: 6.3,
                slow_walk_speed: 2.0,
                acceleration: 15.0,
                deceleration: 9.0,
                walk_acceleration: 15.0,
                walk_deceleration: 12.0,
                ..SurfaceSpeeds::default()
            };
            MountMovement {
                surfaces: [speeds; 5],
                dash_speed_scale: DASH_SCALE,
                dash_acceleration_scale: 1.15,
                stamina: riding_stamina(),
                ..MountMovement::default()
            }
        }

        /// Whether the player of `world` may use the mount `id`.
        fn may_use(world: &mut SimWorld, id: &str) -> bool {
            let entity = world.player_by_number(PLAYER).expect("player");
            let player = world.world.get::<Player>(entity).expect("player");
            let rule = world
                .content
                .mounts
                .mount(lowercase_crc32(id))
                .expect("mount rule");
            world.usable(player, rule).is_some()
        }

        /// A free store purchase of offer `offer`, as retail's client sends it.
        fn purchase(offer: &str) -> StorePurchase {
            StorePurchase {
                language: b"en-US".to_vec(),
                currency: b"USD".to_vec(),
                country: b"US".to_vec(),
                word_a: 1,
                transaction: [7; RAW_ID_LEN],
                offer: offer.as_bytes().to_vec(),
                offer_again: offer.as_bytes().to_vec(),
                byte_b: 0,
                product: b"Marks of Fortune".to_vec(),
                price: 0,
                byte_c: 1,
            }
        }

        fn store_answers(world: &mut SimWorld) -> Vec<ServerMessage> {
            std::mem::take(&mut world.combat_messages)
                .into_iter()
                .filter(|out| out.connection == connection(PLAYER))
                .flat_map(|out| out.envelopes)
                .filter_map(|bytes| {
                    let envelope = Envelope::decode(&bytes).ok()?;
                    ServerMessage::decode(envelope.type_index()?, &envelope.body)?.ok()
                })
                .filter(|message| {
                    matches!(
                        message,
                        ServerMessage::RequestInitialized(_) | ServerMessage::RequestSuccess(_)
                    )
                })
                .collect()
        }

        #[test]
        fn a_store_mount_is_free_and_usable_once_its_account_holds_it() {
            /// When the account got it: 2026-11-04 12:32:26.050 UTC.
            const GRANTED_MS: i64 = 1_793_795_546_050;
            /// The account's Marks of Fortune.
            const BALANCE: i64 = 13_000;
            let mut world = world_with_shop(ShopConfig {
                free: true,
                ..ShopConfig::default()
            });
            let entity = world.player_by_number(PLAYER).expect("player");
            // Any facet header: the answers carry the call's own.
            let header = FacetHeader::of(MOUNT_FACET, PLAYER);
            assert!(!may_use(&mut world, STORE_BEAR), "not bought yet");
            world.store_purchase(entity, header, &purchase("Ent_Unknown"));
            assert!(store_answers(&mut world).is_empty(), "no such offer");
            assert!(world.take_store_grants().is_empty());
            world.store_purchase(entity, header, &purchase(BEAR_ENTITLEMENT));
            let [ServerMessage::RequestInitialized(started)] = &store_answers(&mut world)[..]
            else {
                panic!("5936 at once");
            };
            assert_eq!(started.0.header, header);
            assert_eq!(started.0.request, [7; RAW_ID_LEN]);
            assert!(started.0.entitlements.is_empty());
            let grants = world.take_store_grants();
            let [grant] = &grants[..] else {
                panic!("one grant");
            };
            assert_eq!(
                (grant.entitlement.as_str(), grant.price),
                (BEAR_ENTITLEMENT, 0)
            );
            assert!(!may_use(&mut world, STORE_BEAR), "not saved yet");
            world.store_granted(
                grant,
                Ok(Purchase::Bought {
                    held: AccountEntitlement {
                        entitlement: BEAR_ENTITLEMENT.to_owned(),
                        instance: Uuid::from_u128(7),
                        granted_at_ms: GRANTED_MS,
                    },
                    wallet: Wallet {
                        marks: BALANCE,
                        updated_at_ms: GRANTED_MS,
                    },
                }),
            );
            let [ServerMessage::RequestSuccess(done)] = &store_answers(&mut world)[..] else {
                panic!("1285 after the save");
            };
            assert_eq!(done.0.transaction, started.0.transaction);
            let [bought, wallet] = &done.0.entitlements[..] else {
                panic!("the bought entitlement and the wallet");
            };
            assert_eq!(wallet.alias, STORE_CURRENCY.as_bytes());
            assert_eq!(
                (wallet.kind, wallet.total),
                (WALLET_ENTITLEMENT_KIND, 13_000)
            );
            assert_eq!(wallet.amounts, [13_000, 0, 0]);
            assert_eq!(bought.alias, BEAR_ENTITLEMENT.as_bytes());
            assert_eq!(bought.name, b"Ronin Bear Mount");
            assert_eq!(
                bought.instances,
                [Uuid::from_u128(7).to_string().into_bytes()]
            );
            assert_eq!(bought.updated, b"2026-11-04T12:32:26.050Z");
            assert!(may_use(&mut world, STORE_BEAR));
            world.change_mount(entity, lowercase_crc32(STORE_BEAR), NOW);
            assert_eq!(
                mount_of(&mut world).selected,
                Some(lowercase_crc32(STORE_BEAR))
            );
        }

        /// The sim of [`world_with`] whose player's account holds the store lion.
        fn world_with_the_store_lion(achievements: Vec<u32>) -> SimWorld {
            let mut world = world_with(achievements);
            let entity = world.player_by_number(PLAYER).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .entitlements
                .insert(LION_ENTITLEMENT.to_owned());
            world
        }

        #[test]
        fn a_bought_lion_is_ridden_once_riding_is_unlocked_without_the_lion_type() {
            // A player's report of 2026-11-25: a bought white lion did not equip. The character
            // had the horse type of the first mount quest, not the lion type of the lion quest.
            let mut world = world_with_the_store_lion(vec![UNLOCK_BIT]);
            let entity = world.player_by_number(PLAYER).expect("player");
            assert!(may_use(&mut world, STORE_LION));
            world.change_mount(entity, lowercase_crc32(STORE_LION), NOW);
            assert_eq!(
                mount_of(&mut world).selected,
                Some(lowercase_crc32(STORE_LION))
            );
            // Before the first mount quest no mount is ridden, a bought one too.
            let mut world = world_with_the_store_lion(Vec::new());
            assert!(!may_use(&mut world, STORE_LION));
            // The lion type alone unlocks riding too.
            let mut world = world_with_the_store_lion(vec![LION_UNLOCK_BIT]);
            assert!(may_use(&mut world, STORE_LION));
            assert!(!may_use(&mut world, STORE_BEAR), "the bear is not bought");
        }

        /// The sim of [`world_with`] whose store has the settings `shop`.
        fn world_with_shop(shop: ShopConfig) -> SimWorld {
            let mut world = world_with(vec![UNLOCK_BIT]);
            Arc::make_mut(&mut world.content).shop = shop;
            world
        }

        #[test]
        fn a_closed_store_sells_nothing() {
            let mut world = world_with_shop(ShopConfig {
                enabled: false,
                ..ShopConfig::default()
            });
            let entity = world.player_by_number(PLAYER).expect("player");
            let header = FacetHeader::of(MOUNT_FACET, PLAYER);
            world.store_purchase(entity, header, &purchase(BEAR_ENTITLEMENT));
            assert!(store_answers(&mut world).is_empty());
            assert!(world.take_store_grants().is_empty());
        }

        #[test]
        fn a_store_mount_costs_its_price_and_a_short_wallet_gets_no_success() {
            const PRICE: u32 = 15_000;
            let mut world = world_with_shop(ShopConfig {
                free: false,
                mount_price: PRICE,
                ..ShopConfig::default()
            });
            let entity = world.player_by_number(PLAYER).expect("player");
            let header = FacetHeader::of(MOUNT_FACET, PLAYER);
            world.store_purchase(entity, header, &purchase(BEAR_ENTITLEMENT));
            assert_eq!(store_answers(&mut world).len(), 1, "5936");
            let grants = world.take_store_grants();
            let [grant] = &grants[..] else {
                panic!("one grant");
            };
            assert_eq!(grant.price, PRICE);
            world.store_granted(
                grant,
                Ok(Purchase::TooPoor {
                    wallet: Wallet::default(),
                }),
            );
            assert!(store_answers(&mut world).is_empty(), "no 1285");
            assert!(!may_use(&mut world, STORE_BEAR));
        }

        #[test]
        fn the_change_mount_screen_s_flag_is_echoed_once_per_change() {
            use nw_messages::player_components::PLAYER_COMPONENT_COMPONENT;
            let mut world = world_with(Vec::new());
            let entity = world.player_by_number(PLAYER).expect("player");
            let echoes = |world: &SimWorld| -> Vec<Option<bool>> {
                world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .extra_members
                    .iter()
                    .filter(|member| member.component == PLAYER_COMPONENT_COMPONENT)
                    .filter_map(|member| match &member.state {
                        MemberState::PlayerComponent(state) => Some(state.is_changing_mount),
                        _ => None,
                    })
                    .collect()
            };
            // Open, open again (no echo: the value did not change), close.
            for (changing, expected) in [
                (true, vec![Some(true)]),
                (true, Vec::new()),
                (false, vec![Some(false)]),
            ] {
                world
                    .world
                    .get_mut::<Player>(entity)
                    .expect("player")
                    .extra_members
                    .clear();
                world.mount_call(
                    &connection(PLAYER),
                    MountClientMsg::ChangingMount {
                        header: FacetHeader::of(PLAYER_COMPONENT_COMPONENT, PLAYER),
                        changing,
                    },
                    NOW,
                );
                assert_eq!(echoes(&world), expected, "changing {changing}");
            }
        }

        #[test]
        fn a_mount_food_of_quick_slot_3_feeds_the_horse_up_to_the_daily_limit() {
            use nw_content::item_rules::{ConsumableRow, ItemRuleRow, ItemRuleSource, ItemRules};
            use nw_content::loot_limits::{LimitRow, LootLimitRules, LootLimits};
            use nw_content::progression::{Progression, ProgressionSource};
            use nw_content::resets::{ResetClock, ServerRegion};
            use nw_content::rewards::{EventGrant, EventGrants};
            use nw_content::status_effects::{
                EffectSourceRow, StatusEffectRules, StatusEffectSource,
            };
            use nw_messages::ServerMessage;
            use nw_messages::paperdoll::slot;

            use super::super::super::attack::MOUNT_FOOD_USE_MS;
            use super::super::super::tests::messages_to;

            use crate::objectives::{TaskBook, TaskRow};
            use crate::player_content::{ObjectiveRow, QuestBook};
            use crate::world::gear::{Gear, tests as gear_tests};
            // Retail rows (content bundle 25810808): `MountConsum_GruelT1` adds the effect, whose
            // game event gives `Riding` 2,500 and counts on the daily limit of 3; the quest step
            // `9401_TutorialFood` counts the event.
            const GRUEL: &str = "MountConsum_GruelT1";
            const FOOD_EFFECT: &str = "Status_Mount_GrantRidingXP_Small";
            const FOOD_EVENT: &str = "Mount_GrantRidingXP_Small";
            const FOOD_LIMIT: &str = "Mount_FoodDailyXP_Limit";
            const DAILY_USES: i64 = 3;
            const DAILY_EXPIRE_S: i64 = 86_400;
            const RIDING_REWARD: f64 = 2_500.0;
            const RATIONS: u32 = 5;
            /// Quick slot key 3 down (`Use_Quickslot_3`, 140).
            const QUICK_SLOT_3: &[ClientKey] = &[ClientKey::QuickSlot3];
            const FOOD_QUEST: &str = "q_feed";
            let task = |id: &str, kind: &str, children: &[&str]| TaskRow {
                task_id: id.to_owned(),
                kind: kind.to_owned(),
                sub_tasks: children.iter().map(|child| (*child).to_owned()).collect(),
                ..TaskRow::default()
            };
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            let content = Arc::make_mut(&mut world.content);
            content.item_rules = ItemRules::build(ItemRuleSource {
                items: vec![ItemRuleRow {
                    item_id: GRUEL.to_owned(),
                    stats_ref: None,
                    consume_on_use: true,
                    not_droppable: false,
                    nonremovable: false,
                }],
                consumables: vec![ConsumableRow {
                    id: GRUEL.to_owned(),
                    add_status_effects: Some(FOOD_EFFECT.to_owned()),
                    potency: Some(1.0),
                    duration_override_s: None,
                    cooldown_id: None,
                    cooldown_s: Some(15),
                    disabled_in_combat: false,
                    use_tag: Some("MountItem".to_owned()),
                    mount_only: true,
                    required_inactive_limit: Some(FOOD_LIMIT.to_owned()),
                    remove_categories: Some("MountFoodUtility".to_owned()),
                }],
                effects: Vec::new(),
            });
            content.status_effects = StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: FOOD_EFFECT.to_owned(),
                    categories: Some("MountFoodUtility+Food".to_owned()),
                    game_event: Some(FOOD_EVENT.to_owned()),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
            content.event_grants = EventGrants::build([(
                FOOD_EVENT.to_owned(),
                EventGrant {
                    progression: Some(("Riding".to_owned(), RIDING_REWARD)),
                    loot_limit: Some(FOOD_LIMIT.to_owned()),
                    limit_reached: Some("Mount_FoodDailyXP_LimitReached".to_owned()),
                    ..EventGrant::default()
                },
            )]);
            content.loot_limits = Some(LootLimitRules {
                limits: LootLimits::build([LimitRow {
                    id: FOOD_LIMIT,
                    count_limit: DAILY_USES,
                    expire_seconds: DAILY_EXPIRE_S,
                    max_limit_mult: 64_800,
                    replicated: true,
                }]),
                clock: ResetClock {
                    region: ServerRegion::EuCentral,
                },
            });
            content.progression = Progression::default().with_progressions([ProgressionSource {
                id: "Riding".to_owned(),
                max_level: 200,
                auto_rank_up: true,
                ranks: vec![(0, 1_000_000)],
            }]);
            content.quests = QuestBook::build(
                [ObjectiveRow {
                    id: FOOD_QUEST.to_owned(),
                    root: "t_root".to_owned(),
                    ..ObjectiveRow::default()
                }],
                TaskBook::new(vec![
                    task("t_root", "ConsecutiveTaskContainer", &["t_feed", "t_wait"]),
                    TaskRow {
                        kill_enemy_type: Some(FOOD_EVENT.to_owned()),
                        target_qty: Some(1),
                        ..task("t_feed", "TaskGameEvent", &[])
                    },
                    TaskRow {
                        kill_enemy_type: Some("Never".to_owned()),
                        target_qty: Some(1),
                        ..task("t_wait", "TaskGameEvent", &[])
                    },
                ]),
            );
            let entity = world.player_by_number(PLAYER).expect("player");
            let kits = gear_tests::kits_with(&[(GRUEL, "Consumable+MountConsumable")]);
            let mut gear = Gear::starter(&kits, gear_tests::CHARACTER, Some(gear_tests::BACKSTORY))
                .expect("gear");
            gear.renew(
                kits.item(GRUEL).expect("gruel"),
                (RATIONS, slot::QUICK_SLOTS[2]),
                0,
                ItemReason::GmGive,
            );
            world.world.get_mut::<Player>(entity).expect("player").gear = Some(gear);
            world.start_quest(PLAYER, FOOD_QUEST, NOW).expect("start");
            let left = |world: &SimWorld| -> u32 {
                world
                    .world
                    .get::<Player>(entity)
                    .and_then(|player| player.gear.as_ref())
                    .map(Gear::carried)
                    .unwrap_or_default()
                    .iter()
                    .filter(|stack| stack.item_id == GRUEL)
                    .map(|stack| stack.quantity)
                    .sum()
            };
            let riding = |world: &SimWorld| -> u32 {
                let mastery = world
                    .content
                    .progression
                    .categorical("Riding")
                    .expect("riding");
                world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .masteries
                    .experience(mastery)
            };
            let played = |world: &SimWorld| -> bool {
                messages_to(&world.combat_messages, PLAYER)
                    .iter()
                    .any(|message| {
                        matches!(message, ServerMessage::AdjustFxScripts(script)
                            if script.script == lowercase_crc32(FOOD_EFFECT))
                    })
            };
            // A press of quick slot key 3 and its release; the food is used at its use time.
            let feed = |world: &mut SimWorld, counter: u16, at_ms: u64| {
                world.combat_messages.clear();
                world.attack_input(
                    &connection(PLAYER),
                    &[record(counter, QUICK_SLOT_3, UP)],
                    at_ms,
                );
                world.attack_input(
                    &connection(PLAYER),
                    &[record(counter + 1, UP, QUICK_SLOT_3)],
                    at_ms,
                );
                let before = left(world);
                world.drink_due(at_ms + MOUNT_FOOD_USE_MS - 1, SERVER_TIME);
                assert_eq!(left(world), before, "nothing before the use time");
                world.drink_due(at_ms + MOUNT_FOOD_USE_MS, SERVER_TIME);
                world.run_applied_effects(at_ms + MOUNT_FOOD_USE_MS);
            };
            feed(&mut world, 1, NOW);
            assert_eq!(
                left(&world),
                RATIONS,
                "a mount food off the mount is not used"
            );
            assert!(world.ride(entity, lowercase_crc32(HORSE)));
            for day_use in 1..=DAILY_USES as u32 {
                feed(
                    &mut world,
                    (day_use * 2 + 1) as u16,
                    NOW + u64::from(day_use) * 1_000,
                );
                assert_eq!(left(&world), RATIONS - day_use, "use {day_use}");
                assert_eq!(
                    riding(&world),
                    RIDING_REWARD as u32 * day_use,
                    "use {day_use}"
                );
                assert!(played(&world), "the effect's visual script, use {day_use}");
            }
            assert!(
                world.quests_of_player(PLAYER)[0].run.is_done("t_feed"),
                "the quest step counts the food's event"
            );
            feed(&mut world, 9, NOW + 9_000);
            assert_eq!(
                left(&world),
                RATIONS - DAILY_USES as u32,
                "the daily limit of 3 is reached"
            );
            assert_eq!(riding(&world), RIDING_REWARD as u32 * DAILY_USES as u32);
        }

        fn world_with(achievements: Vec<u32>) -> SimWorld {
            world_admitted(achievements, false)
        }

        /// The sim of [`world_with`], with a player admitted at a login (`login`): a login's
        /// level flow holds the achievement bits, so achievements set later reach it.
        fn world_admitted(achievements: Vec<u32>, login: bool) -> SimWorld {
            let mounts = MountRules::build(
                [
                    MountRule {
                        id: HORSE.to_owned(),
                        crc: lowercase_crc32(HORSE),
                        mount_type: "Horse".to_owned(),
                        required_achievement: Some(HORSE_GIFT.to_owned()),
                        entitlement: false,
                        sorted_order: 1,
                        disabled_dye_channels: [false; MOUNT_DYE_LEN],
                    },
                    MountRule {
                        id: STORE_BEAR.to_owned(),
                        crc: lowercase_crc32(STORE_BEAR),
                        mount_type: "Horse".to_owned(),
                        required_achievement: None,
                        entitlement: true,
                        sorted_order: 2,
                        disabled_dye_channels: [false; MOUNT_DYE_LEN],
                    },
                    MountRule {
                        id: STORE_LION.to_owned(),
                        crc: lowercase_crc32(STORE_LION),
                        mount_type: "Sabretooth".to_owned(),
                        required_achievement: None,
                        entitlement: true,
                        sorted_order: 3,
                        disabled_dye_channels: [false; MOUNT_DYE_LEN],
                    },
                ],
                [("Horse", HORSE_UNLOCK), ("Sabretooth", LION_UNLOCK)].map(|(id, unlock)| {
                    MountTypeRule {
                        id: id.to_owned(),
                        summon_ms: SUMMON_MS,
                        voluntary_dismount_cooldown_ms: COOLDOWN_MS,
                        forced_dismount_cooldown_ms: COOLDOWN_MS,
                        required_achievement: unlock.to_owned(),
                        tradeskill: "Riding".to_owned(),
                    }
                }),
                [("ConfigMountRiding_0".to_owned(), movement())],
                HashMap::from([(
                    "riding".to_owned(),
                    vec![(0, "ConfigMountRiding_0".to_owned())],
                )]),
                [25],
            );
            let indexes = AchievementIndexes::build([
                (HORSE_UNLOCK.to_owned(), UNLOCK_BIT),
                (HORSE_GIFT.to_owned(), GIFT_BIT),
                (LION_UNLOCK.to_owned(), LION_UNLOCK_BIT),
            ]);
            let mut world = world_with_spawns(Vec::new());
            world.achievement_rules = crate::world::level_flow::AchievementRules::of(&indexes, &[]);
            world.content = Arc::new(PlayerContent {
                mounts,
                achievements: indexes,
                store: StoreTable {
                    mounts: vec![
                        StoreMount {
                            unlock: StoreEntitlement {
                                entitlement: BEAR_ENTITLEMENT.to_owned(),
                                name: "Ronin Bear Mount".to_owned(),
                            },
                            mount: STORE_BEAR.to_owned(),
                            product: "Mount_Bear_MTX7_Ronin".to_owned(),
                        },
                        StoreMount {
                            unlock: StoreEntitlement {
                                entitlement: LION_ENTITLEMENT.to_owned(),
                                name: "White Lion Mount".to_owned(),
                            },
                            mount: STORE_LION.to_owned(),
                            product: "Mount_Lion_MTX4_Basic".to_owned(),
                        },
                    ],
                    tokens: Vec::new(),
                    held_by_all: Vec::new(),
                },
                ..PlayerContent::default()
            });
            let mut admit = admit_at(PLAYER, 0.0, login);
            admit.progression.achievements = achievements;
            world.admit(&admit, NOW, SERVER_TIME).expect("admit");
            world
        }

        fn mount_messages(outgoing: &[Outgoing]) -> Vec<MountServerMsg> {
            outgoing
                .iter()
                .filter(|out| out.connection == connection(PLAYER) && out.reliable)
                .flat_map(|out| &out.envelopes)
                .filter_map(|bytes| {
                    let envelope = Envelope::decode(bytes).ok()?;
                    MountServerMsg::decode(envelope.type_index()?, &envelope.body)?.ok()
                })
                .collect()
        }

        fn ticked(world: &mut SimWorld, now_ms: u64) -> Vec<MountServerMsg> {
            mount_messages(&world.tick(now_ms, SERVER_TIME).expect("tick").messages)
        }

        fn mount_of(world: &mut SimWorld) -> PlayerMount {
            let entity = world.player_by_number(PLAYER).expect("player");
            world
                .world
                .get::<Player>(entity)
                .expect("player")
                .mount
                .clone()
        }

        fn press(world: &mut SimWorld, counter: u16, now_ms: u64) -> Vec<MountServerMsg> {
            world.mount_input(
                &connection(PLAYER),
                &[record(counter, &[ClientKey::SummonMount], UP)],
                now_ms,
            );
            ticked(world, now_ms)
        }

        /// Retail (1,267 ledgers): 260 2749 calls with another player's mount facet in 99
        /// ledgers. The players that see a player with mounts get its 2749 with its header when
        /// its own client does; ours sent it to the owner only.
        #[test]
        fn the_players_that_see_it_get_its_enable_mounts() {
            const SEER: u64 = PLAYER + 1;
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            world
                .admit(&admit_at(SEER, 1.0, false), NOW, SERVER_TIME)
                .expect("admit");
            let mut seen = Vec::new();
            for tick in 0..2 {
                let messages = world
                    .tick(NOW + tick * TICK_MS, SERVER_TIME)
                    .expect("tick")
                    .messages;
                seen.extend(
                    messages
                        .iter()
                        .filter(|out| out.connection == connection(SEER))
                        .flat_map(|out| &out.envelopes)
                        .filter_map(|bytes| {
                            let envelope = Envelope::decode(bytes).ok()?;
                            MountServerMsg::decode(envelope.type_index()?, &envelope.body)?.ok()
                        })
                        .filter_map(|message| match message {
                            MountServerMsg::EnableMounts { header, enabled } => {
                                Some((header, enabled))
                            }
                            _ => None,
                        }),
                );
            }
            assert_eq!(seen, [(FacetHeader::of(MOUNT_FACET, PLAYER), true)]);
        }

        #[test]
        fn a_player_summons_rides_and_gets_off_as_retail() {
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            assert!(ticked(&mut world, NOW).is_empty(), "the card goes first");
            let enable = ticked(&mut world, NOW + TICK_MS);
            assert!(
                matches!(
                    enable[..],
                    [MountServerMsg::EnableMounts { enabled: true, .. }]
                ),
                "{enable:?}"
            );
            let start = NOW + 2 * TICK_MS;
            let pending = press(&mut world, 1, start);
            assert!(
                matches!(
                    pending[..],
                    [MountServerMsg::SummonPending {
                        summon_ms: SUMMON_MS,
                        ..
                    }]
                ),
                "{pending:?}"
            );
            let mount = mount_of(&mut world);
            assert_eq!(mount.selected, Some(lowercase_crc32(HORSE)));
            ticked(&mut world, start + u64::from(SUMMON_MS));
            assert!(mount_of(&mut world).authorization.authorized);
            world.mount_call(
                &connection(PLAYER),
                MountClientMsg::CompleteSummon {
                    header: FacetHeader::of(MOUNT_FACET, PLAYER),
                },
                start + u64::from(SUMMON_MS) + TICK_MS,
            );
            let entity = world.player_by_number(PLAYER).expect("player");
            assert!(
                world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .tracked
                    .is_mounted()
            );
            assert_eq!(mount_of(&mut world).dash.regen_rate, 10.0);
            let limit = world.move_limits_of(entity).max_speed_mps;
            assert!(
                limit > world.settings.limits.max_speed_mps,
                "a rider may go faster than a runner"
            );
            let off_ms = start + u64::from(SUMMON_MS) + 2 * TICK_MS;
            let off = press(&mut world, 2, off_ms);
            assert!(
                matches!(
                    off[..],
                    [MountServerMsg::DismountNotification {
                        reason: DismountReason::Voluntary,
                        ..
                    }]
                ),
                "{off:?}"
            );
            assert!(
                !world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .tracked
                    .is_mounted()
            );
            let early = press(&mut world, 3, off_ms + TICK_MS);
            assert!(
                matches!(
                    early[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::OnCooldown,
                        ..
                    }]
                ),
                "the dismount cooldown: {early:?}"
            );
            let again = press(&mut world, 4, off_ms + COOLDOWN_MS + TICK_MS);
            assert!(matches!(again[..], [MountServerMsg::SummonPending { .. }]));
        }

        #[test]
        fn a_fast_travel_gets_a_rider_off_with_reason_0_and_a_walker_stays() {
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            ticked(&mut world, NOW);
            ticked(&mut world, NOW + TICK_MS);
            let entity = world.player_by_number(PLAYER).expect("player");
            assert!(!world.mount_fast_travel(entity, NOW + TICK_MS), "on foot");
            let start = NOW + 2 * TICK_MS;
            press(&mut world, 1, start);
            ticked(&mut world, start + u64::from(SUMMON_MS));
            let mounted_ms = start + u64::from(SUMMON_MS) + TICK_MS;
            world.mount_call(
                &connection(PLAYER),
                MountClientMsg::CompleteSummon {
                    header: FacetHeader::of(MOUNT_FACET, PLAYER),
                },
                mounted_ms,
            );
            assert!(world.mount_fast_travel(entity, mounted_ms + TICK_MS));
            let off = ticked(&mut world, mounted_ms + TICK_MS);
            assert!(
                matches!(
                    off[..],
                    [MountServerMsg::DismountNotification {
                        reason: DismountReason::Voluntary,
                        ..
                    }]
                ),
                "{off:?}"
            );
            assert!(
                !world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .tracked
                    .is_mounted()
            );
        }

        #[test]
        fn the_mount_quest_s_reward_box_gives_the_horse_it_summons() {
            // Content bundle 25810808: salvaging `MountItem_MountReward_Box_1` fires
            // `Reward_MountReward_Box_1`, whose `AchievementId` owns the horse. Retail (mount
            // quest capture, 283.210 s): the box opened (1733), then the first summon (5747).
            const BOX_EVENT: &str = "Reward_MountReward_Box_1";
            let mut world = world_admitted(vec![UNLOCK_BIT], true);
            let mut content = (*world.content).clone();
            content.event_grants = nw_content::rewards::EventGrants::build([(
                BOX_EVENT.to_owned(),
                nw_content::rewards::EventGrant {
                    achievement: Some(HORSE_GIFT.to_owned()),
                    ..nw_content::rewards::EventGrant::default()
                },
            )]);
            world.content = Arc::new(content);
            ticked(&mut world, NOW);
            ticked(&mut world, NOW + TICK_MS);
            let before = press(&mut world, 1, NOW + 2 * TICK_MS);
            assert!(
                before.iter().any(|message| matches!(
                    message,
                    MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::NoMountEquipped,
                        ..
                    }
                )),
                "no horse before the box: {before:?}"
            );
            let opened = NOW + 3 * TICK_MS;
            world.grant_event(PLAYER, BOX_EVENT, 1, opened);
            ticked(&mut world, opened);
            let summoned = press(&mut world, 2, opened + TICK_MS);
            assert!(
                summoned
                    .iter()
                    .any(|message| matches!(message, MountServerMsg::SummonPending { .. })),
                "{summoned:?}"
            );
            assert_eq!(mount_of(&mut world).selected, Some(lowercase_crc32(HORSE)));
        }

        #[test]
        fn a_summon_before_the_unlock_is_refused_as_retail() {
            let mut world = world_with(Vec::new());
            ticked(&mut world, NOW);
            assert!(ticked(&mut world, NOW + TICK_MS).is_empty(), "no 2749");
            let refused = press(&mut world, 1, NOW + 2 * TICK_MS);
            assert!(
                matches!(
                    refused[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::RequirementsNotMet,
                        notify: true,
                        ..
                    }]
                ),
                "{refused:?}"
            );
        }

        #[test]
        fn a_summon_in_combat_is_refused_and_a_hit_ends_a_running_one_as_retail() {
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            ticked(&mut world, NOW);
            ticked(&mut world, NOW + TICK_MS);
            let entity = world.player_by_number(PLAYER).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .combat
                .hit(NOW, false);
            let refused = press(&mut world, 1, NOW + 2 * TICK_MS);
            assert!(
                matches!(
                    refused[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::Combat,
                        flag: KEY_OR_PLAYER_CANCEL_FLAG,
                        detail: CANCEL_DETAIL,
                        ..
                    }]
                ),
                "no 5747 in combat: {refused:?}"
            );
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            ticked(&mut world, NOW);
            ticked(&mut world, NOW + TICK_MS);
            let entity = world.player_by_number(PLAYER).expect("player");
            press(&mut world, 1, NOW + 2 * TICK_MS);
            world.mount_hit(entity, 10.0, 100.0, false, NOW + 3 * TICK_MS);
            let ended = ticked(&mut world, NOW + 3 * TICK_MS);
            assert!(
                matches!(
                    ended[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::Combat,
                        flag: SERVER_CANCEL_FLAG,
                        ..
                    }]
                ),
                "{ended:?}"
            );
            let early = press(&mut world, 2, NOW + 4 * TICK_MS);
            assert!(
                matches!(
                    early[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::OnCooldown,
                        flag: KEY_OR_PLAYER_CANCEL_FLAG,
                        detail: ON_COOLDOWN_DETAIL,
                        ..
                    }]
                ),
                "{early:?}"
            );
        }

        #[test]
        fn a_summon_that_ends_in_the_air_is_cancelled_midair() {
            const HEIGHT_M: f32 = 20.0;
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            ticked(&mut world, NOW);
            let start = NOW + TICK_MS;
            press(&mut world, 1, start);
            let entity = world.player_by_number(PLAYER).expect("player");
            {
                let mut player = world.world.get_mut::<Player>(entity).expect("player");
                let at = player.tracked.position();
                player.tracked.drop_at(nw_sim_core::Position {
                    z: at.z + HEIGHT_M,
                    ..at
                });
            }
            let ended = ticked(&mut world, start + u64::from(SUMMON_MS));
            assert!(
                matches!(
                    ended[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::Midair,
                        flag: SERVER_CANCEL_FLAG,
                        ..
                    }]
                ),
                "{ended:?}"
            );
            assert!(!mount_of(&mut world).authorization.authorized);
        }

        #[test]
        fn a_crouch_cancels_the_summon_and_a_hit_on_a_rider_takes_stamina() {
            let mut world = world_with(vec![UNLOCK_BIT, GIFT_BIT]);
            ticked(&mut world, NOW);
            press(&mut world, 1, NOW + TICK_MS);
            world.mount_input(
                &connection(PLAYER),
                &[record(2, &[ClientKey::Crouch], UP)],
                NOW + 2 * TICK_MS,
            );
            let cancelled = ticked(&mut world, NOW + 2 * TICK_MS);
            assert!(
                matches!(
                    cancelled[..],
                    [MountServerMsg::SummonCancelled {
                        reason: SummonCancelReason::PlayerCancelled,
                        ..
                    }]
                ),
                "{cancelled:?}"
            );
            let start = NOW + 2 * TICK_MS + COOLDOWN_MS;
            press(&mut world, 3, start);
            ticked(&mut world, start + u64::from(SUMMON_MS));
            world.mount_call(
                &connection(PLAYER),
                MountClientMsg::CompleteSummon {
                    header: FacetHeader::of(MOUNT_FACET, PLAYER),
                },
                start + u64::from(SUMMON_MS),
            );
            let entity = world.player_by_number(PLAYER).expect("player");
            // A heavy hit, then a second one: the stamina is gone and the rider gets off.
            world.mount_hit(entity, 30.0, 100.0, false, start + u64::from(SUMMON_MS));
            assert_eq!(mount_of(&mut world).dash.stamina, 50.0);
            world.mount_hit(entity, 30.0, 100.0, false, start + u64::from(SUMMON_MS));
            let off = ticked(&mut world, start + u64::from(SUMMON_MS) + TICK_MS);
            assert!(
                matches!(
                    off[..],
                    [MountServerMsg::DismountNotification {
                        reason: DismountReason::Combat,
                        ..
                    }]
                ),
                "{off:?}"
            );
        }
    }

    /// The mount through the player script runner of the installed tables, with the game's mount
    /// tables (build 25810808): a rider at rest plays the mount-up and then the mount's idle, and
    /// its own state carries them, on each summon. Live 2026-12-10 (local stack, 14:37:54 and
    /// 14:48:18 UTC, records 5618 and 13986): a rider who summoned at rest kept the foot `Idle`
    /// (1080) for the whole ride; `MountMountUp` and `MountIdle` never ran, the client drew the
    /// rider under the horse and the horse still. A rider who mounted moving (14:43:42, record
    /// 5711) played `MountNavWalk`.
    #[cfg(feature = "local-data")]
    mod runner_flow {
        use std::sync::Arc;

        use nw_content::achievements::AchievementIndexes;
        use nw_content::mounts::MountRules;
        use nw_content::progression::Progression;
        use nw_formats::objectstream::lowercase_crc32;
        use nw_messages::alc::LookDir;

        use super::super::super::tests::{
            NOW, SERVER_TIME, admit_at, alc_children, camera_record, connection, runner_world,
            states_of, tick,
        };
        use super::super::super::{Body, SimWorld};
        use super::*;
        use crate::player_content::PlayerContent;
        use crate::world::level_flow::AchievementRules;
        use nw_bus::HandoffOffer;

        const PLAYER: u64 = 1;
        const HORSE: &str = "Mount_Horse_1";
        /// The first slot's sequence child (slayer note).
        const SEQUENCE_CHILD: usize = 15;
        const FRAME_MS: u64 = 33;
        /// The horse rider's retail sequences at rest (`player-sequences-25810808.json`
        /// `riders`, `Horse`): the mount-up (`MountMountUp`), the idle (`MountIdle`) and the
        /// dismount (`MountDisMount`).
        const HORSE_MOUNT_UP: u64 = 2_374;
        const HORSE_IDLE: u64 = 953;
        const HORSE_DISMOUNT: u64 = 2_888;
        /// The mount actions of `playeractions_mount.actionlist` that the ride at rest runs.
        const MOUNT_UP_ACTION: &str = "MountMountUp";
        const MOUNT_IDLE_ACTION: &str = "MountIdle";
        const MOUNT_ACTIVE_ACTION: &str = "MountActive";
        /// Records at rest before each summon, after the mount-up and after the dismount (the
        /// dismount's row and the summon cooldown end within them).
        const STAND_RECORDS: usize = 10;
        const RIDE_RECORDS: usize = 90;
        const OFF_RECORDS: usize = 120;
        /// The most records a summon waits for its authorization.
        const SUMMON_WAIT_RECORDS: usize = 200;
        const SUMMONS: usize = 3;
        const VIEW: LookDir = LookDir {
            yaw: 0.0,
            pitch: 0.3,
        };

        /// A rider's records, one per frame, through the sim.
        struct Rider {
            world: SimWorld,
            entity: Entity,
            device: InputDevice,
            counter: u16,
            now_ms: u64,
            /// The camera's look in the next records.
            view: LookDir,
            before: ClientControls,
            /// The sequences of the rider's own states, in order.
            sent: Vec<u64>,
            /// The slot-0 children of the rider's own state after each record.
            states: Vec<Vec<(usize, Vec<u8>)>>,
            /// The mount actions the runner ran after each record.
            ran: Vec<&'static str>,
        }

        impl Rider {
            /// A sim over the game's mount, achievement and progression tables and the
            /// installed runner tables, with a player who owns the horse; `riding` is the ride
            /// a handoff carries.
            fn new(device: InputDevice, riding: Option<u32>) -> Self {
                let (mut world, bits) = Self::sim();
                let mut admit = admit_at(PLAYER, 0.0, riding.is_none());
                admit.progression.achievements = bits;
                admit.progression.mounts.riding = riding;
                world.admit(&admit, NOW, SERVER_TIME).expect("admit");
                let entity = world.player_by_number(PLAYER).expect("player");
                world
                    .world
                    .get_mut::<Vitals>(entity)
                    .expect("vitals")
                    .spawned = true;
                Self {
                    world,
                    entity,
                    device,
                    counter: 1,
                    now_ms: NOW,
                    view: VIEW,
                    before: ClientControls::new(device),
                    sent: Vec::new(),
                    states: Vec::new(),
                    ran: Vec::new(),
                }
            }

            /// The offer `giver`'s handoff sends now.
            fn offer(giver: &Self) -> HandoffOffer {
                let player = giver
                    .world
                    .world
                    .get::<Player>(giver.entity)
                    .expect("player");
                super::super::super::handoff_offer(
                    player,
                    giver.world.world.get::<Body>(giver.entity).expect("body"),
                    giver
                        .world
                        .world
                        .get::<Vitals>(giver.entity)
                        .expect("vitals"),
                    giver.now_ms,
                    None,
                    nw_bus::PlayerQuests::default(),
                    false,
                )
            }

            /// The rider of `giver` handed over to a new sim of the same tables by `offer`, which
            /// the new sim takes; its client's records go on.
            fn handed_over(giver: &Self, offer: &HandoffOffer) -> Self {
                let (mut world, _) = Self::sim();
                world.take(offer, giver.now_ms, SERVER_TIME).expect("take");
                let entity = world.player_by_number(PLAYER).expect("player");
                Self {
                    world,
                    entity,
                    device: giver.device,
                    counter: giver.counter,
                    now_ms: giver.now_ms,
                    view: giver.view,
                    before: giver.before.clone(),
                    sent: Vec::new(),
                    states: Vec::new(),
                    ran: Vec::new(),
                }
            }

            /// A sim over the game's mount, achievement and progression tables and the
            /// installed runner tables, and the achievements that give the horse.
            fn sim() -> (SimWorld, Vec<u32>) {
                let bundle = nw_content::ContentBundle::load(&nw_content::layout::repo_layout())
                    .expect("bundle");
                let tables = &bundle.tables;
                let mounts = MountRules::from_tables(tables);
                let achievements = AchievementIndexes::from_tables(tables);
                let horse = mounts.mount(lowercase_crc32(HORSE)).expect("the horse");
                let horse_type = mounts.mount_type(horse).expect("the horse's type");
                let bits = [
                    horse
                        .required_achievement
                        .as_deref()
                        .expect("the horse's achievement"),
                    horse_type.required_achievement.as_str(),
                ]
                .map(|id| achievements.index(id).expect("an achievement index"));
                let mut world = runner_world();
                world.achievement_rules = AchievementRules::of(&achievements, &[]);
                world.content = Arc::new(PlayerContent {
                    mounts,
                    achievements,
                    progression: Progression::of_tables(tables),
                    ..PlayerContent::default()
                });
                (world, bits.to_vec())
            }

            /// One record of `controls`, then the sim's tick.
            fn record(&mut self, controls: ClientControls) {
                let a = connection(PLAYER);
                let at = self
                    .world
                    .world
                    .get::<Body>(self.entity)
                    .expect("body")
                    .motion
                    .position();
                let record = camera_record(
                    self.counter,
                    at,
                    self.view,
                    [0.0; 2],
                    &controls,
                    &self.before,
                );
                self.before = controls;
                // In the order of the client's input ([`SimWorld::client_input`]).
                let records = [record];
                self.world.mount_input(&a, &records, self.now_ms);
                let _ = self.world.move_from_input(&a, &records, self.now_ms);
                self.counter += 1;
                self.now_ms += FRAME_MS;
                let out = tick(&mut self.world, self.now_ms);
                let children = alc_children(&states_of(&self.world, &out.messages, &a, PLAYER));
                self.sent.extend(
                    children
                        .iter()
                        .filter(|(child, _)| *child == SEQUENCE_CHILD)
                        .filter_map(|(_, value)| {
                            nw_messages::wire::Reader::new(value).prefixed().ok()
                        }),
                );
                self.states.push(children);
                let player = self.world.world.get::<Player>(self.entity).expect("player");
                let state = player.slayer.cage_state();
                self.ran.extend(
                    [MOUNT_UP_ACTION, MOUNT_IDLE_ACTION]
                        .into_iter()
                        .filter(|action| self.world.cage_runner.runs(state, action)),
                );
            }

            fn rest(&mut self, records: usize) {
                for _ in 0..records {
                    self.record(ClientControls::new(self.device));
                }
            }

            /// The mount key: the keyboard's goes on as it goes down, the pad's as a short
            /// press is let go.
            fn press_mount_key(&mut self) {
                let down = ClientControls::new(self.device).with_keys(&[ClientKey::SummonMount]);
                self.record(down);
                self.rest(1);
            }

            fn mount(&self) -> PlayerMount {
                self.world
                    .world
                    .get::<Player>(self.entity)
                    .expect("player")
                    .mount
                    .clone()
            }

            fn rides(&self) -> bool {
                let player = self.world.world.get::<Player>(self.entity).expect("player");
                player.tracked.is_mounted()
                    && self
                        .world
                        .cage_runner
                        .runs(player.slayer.cage_state(), MOUNT_ACTIVE_ACTION)
            }

            /// The summon key, the records of the summon, and the client's mount request as
            /// its summon ends.
            fn summon(&mut self, what: &str) {
                self.press_mount_key();
                for _ in 0..SUMMON_WAIT_RECORDS {
                    if self.mount().authorization.authorized {
                        break;
                    }
                    self.rest(1);
                }
                assert!(
                    self.mount().authorization.authorized,
                    "{what}: the summon is authorized, the rider is {}",
                    self.mount().phase_word()
                );
                self.world.mount_call(
                    &connection(PLAYER),
                    MountClientMsg::CompleteSummon {
                        header: FacetHeader::of(MOUNT_FACET, PLAYER),
                    },
                    self.now_ms,
                );
            }

            /// The ride at rest from the record after `from` on: the runner ran the mount-up
            /// and then the mount's idle, and the own states carried the horse's mount-up and
            /// then its idle.
            fn assert_rides_at_rest(&self, what: &str, from: (usize, usize)) {
                let sent = &self.sent[from.0..];
                let ran = &self.ran[from.1..];
                let mount_up = sent.iter().position(|sequence| *sequence == HORSE_MOUNT_UP);
                let idle = mount_up.and_then(|at| {
                    sent[at..]
                        .iter()
                        .position(|sequence| *sequence == HORSE_IDLE)
                });
                assert!(
                    idle.is_some(),
                    "{what}: the own states carry the mount-up, then the idle: {sent:?}"
                );
                let up = ran.iter().position(|action| *action == MOUNT_UP_ACTION);
                let rested = up.and_then(|at| {
                    ran[at..]
                        .iter()
                        .position(|action| *action == MOUNT_IDLE_ACTION)
                });
                assert!(
                    rested.is_some(),
                    "{what}: the runner runs the mount-up, then the idle: {ran:?}"
                );
                assert!(self.rides(), "{what}: the rider is on the horse");
            }

            const fn marks(&self) -> (usize, usize) {
                (self.sent.len(), self.ran.len())
            }
        }

        /// Three summons at rest, each ended by the mount key, with the keyboard and with the
        /// pad.
        #[test]
        fn each_summon_at_rest_plays_the_mount_up_and_the_mount_s_idle() {
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let mut rider = Rider::new(device, None);
                rider.rest(STAND_RECORDS);
                for summon in 1..=SUMMONS {
                    let what = format!("{device:?} summon {summon}");
                    let from = rider.marks();
                    rider.summon(&what);
                    rider.rest(RIDE_RECORDS);
                    rider.assert_rides_at_rest(&what, from);
                    let off = rider.marks();
                    rider.press_mount_key();
                    rider.rest(OFF_RECORDS);
                    assert!(
                        rider.sent[off.0..].contains(&HORSE_DISMOUNT),
                        "{what}: the dismount: {:?}",
                        &rider.sent[off.0..]
                    );
                    assert!(!rider.rides(), "{what}: the rider is off");
                    assert_eq!(rider.mount().phase_word(), "foot", "{what}");
                }
            }
        }

        /// A jump from a horse at rest, with the keyboard and with the pad: the game's
        /// `MountJump` moves the body by the root of its blend space's level clip
        /// (`ride_horse_forward_jump_up`, 0.2 m forward per 33 ms record), as the client does.
        /// Live 2026-12-11 (sim-3, client trace `ownaction-body-20261211a`, 12:35:37.5 to
        /// 12:35:38.0 local): the client's horse went 2.3 m forward in the jump while the
        /// server's stood, and the corrections pulled the client back.
        #[test]
        fn a_horse_jump_at_rest_moves_forward_by_its_clip_s_root() {
            /// The jump records before the client's horse left `MountJump` (467 ms).
            const JUMP_RECORDS: usize = 14;
            /// The root's move in those records: 14 records of 0.2 m.
            const JUMP_M: f32 = 2.8;
            /// One record of the root.
            const CLOSE_M: f32 = 0.25;
            const MOUNT_JUMP_ACTION: &str = "MountJump";
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let what = format!("{device:?}");
                let mut rider = Rider::new(device, None);
                rider.rest(STAND_RECORDS);
                rider.summon(&what);
                rider.rest(RIDE_RECORDS);
                assert!(rider.rides(), "{what}: the rider is on the horse");
                let place = |rider: &Rider| {
                    rider
                        .world
                        .world
                        .get::<Body>(rider.entity)
                        .expect("body")
                        .motion
                        .position()
                };
                let start = place(&rider);
                rider.record(ClientControls::new(device).with_keys(&[ClientKey::Jump]));
                let player = rider
                    .world
                    .world
                    .get::<Player>(rider.entity)
                    .expect("player");
                assert!(
                    rider
                        .world
                        .cage_runner
                        .runs(player.slayer.cage_state(), MOUNT_JUMP_ACTION),
                    "{what}: the jump key starts the horse's jump"
                );
                rider.rest(JUMP_RECORDS - 1);
                let end = place(&rider);
                let moved = (end.x - start.x).hypot(end.y - start.y);
                assert!(
                    (moved - JUMP_M).abs() < CLOSE_M,
                    "{what}: the horse jumped {moved} m forward, the clip's root {JUMP_M} m"
                );
            }
        }

        /// The horse's run with the move key or the stick held forward, then the camera turned
        /// a right angle to the west: the game's `MountNav` turns the rider at the horse's turn
        /// rate of the game's table for its speed (the keys' rates with the keyboard, the game
        /// pad's with the pad), as the client does, and the body runs where it faces. Live
        /// 2026-12-11 (sim-2, client trace `ownaction-body-20261211a`, 12:34:00.7 to 12:34:01.4
        /// UTC, records 29376 to 29396): the client's horse turned toward the camera by the
        /// table's share each record while the server's body took the camera's way at once,
        /// and its corrections pulled the client back up to 1.0 m.
        #[test]
        fn a_rider_turns_toward_the_camera_at_the_horse_s_turn_rate() {
            const RUN_RECORDS: usize = 60;
            const TURN_RECORDS: usize = 20;
            const TURN_RAD: f32 = std::f32::consts::FRAC_PI_2;
            /// The heading follows the body's yaw by the body's velocity blend.
            const CLOSE_RAD: f32 = 0.02;
            const MOUNT_NAV_ACTION: &str = "MountNav";
            /// The exponential turn rates count in 1/30 s (`_DAT_14808c56c`).
            const TURN_FRAME_RATE: f32 = 30.000_028;
            let bundle = nw_content::ContentBundle::load(&nw_content::layout::repo_layout())
                .expect("bundle");
            let mounts = MountRules::from_tables(&bundle.tables);
            let horse = mounts.mount(lowercase_crc32(HORSE)).expect("the horse");
            let movement = mounts
                .movement(mounts.mount_type(horse).expect("the type"), 0)
                .expect("the rank 0 movement");
            let road = movement.on(nw_content::mounts::MountSurface::OnRoad);
            let off_road = movement.on(nw_content::mounts::MountSurface::OffRoad);
            assert_eq!(
                road.turn, off_road.turn,
                "one turn table on and off the road"
            );
            assert_eq!(road.turn_gamepad, off_road.turn_gamepad);
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let what = format!("{device:?}");
                let (ahead, turns) = match device {
                    InputDevice::Keys => (
                        ClientControls::new(device).with_keys(&[ClientKey::Forward]),
                        road.turn,
                    ),
                    InputDevice::Pad => (
                        ClientControls::new(device).with_stick([0.0, 1.0]),
                        road.turn_gamepad,
                    ),
                };
                // The table's rate at `speed`, linear between its speeds.
                let rate_at = |speed: f32| {
                    let speed = f64::from(speed);
                    let [min, mid, max] = turns.speeds;
                    let [at_min, at_mid, at_max] = turns.rates;
                    let rate = if speed >= max {
                        at_max
                    } else if speed >= mid {
                        at_mid + (at_max - at_mid) * (speed - mid) / (max - mid)
                    } else {
                        at_min + (at_mid - at_min) * (speed - min) / (mid - min)
                    };
                    rate as f32
                };
                let heading = |rider: &Rider| {
                    let player = rider
                        .world
                        .world
                        .get::<Player>(rider.entity)
                        .expect("player");
                    let [x, y] = player.tracked.velocity();
                    ((-x).atan2(y), x.hypot(y))
                };
                let mut rider = Rider::new(device, None);
                rider.rest(STAND_RECORDS);
                rider.summon(&what);
                rider.rest(RIDE_RECORDS);
                for _ in 0..RUN_RECORDS {
                    rider.record(ahead.clone());
                }
                let (mut yaw, _) = heading(&rider);
                rider.view = LookDir {
                    yaw: VIEW.yaw + TURN_RAD,
                    pitch: VIEW.pitch,
                };
                for record in 0..TURN_RECORDS {
                    let (_, speed) = heading(&rider);
                    let share = 1.0
                        - (1.0 - rate_at(speed)).powf(FRAME_MS as f32 / 1_000.0 * TURN_FRAME_RATE);
                    yaw += share * (VIEW.yaw + TURN_RAD - yaw);
                    rider.record(ahead.clone());
                    let player = rider
                        .world
                        .world
                        .get::<Player>(rider.entity)
                        .expect("player");
                    assert!(
                        rider
                            .world
                            .cage_runner
                            .runs(player.slayer.cage_state(), MOUNT_NAV_ACTION),
                        "{what}: the runner runs `MountNav`"
                    );
                    let (moved, _) = heading(&rider);
                    assert!(
                        (moved - yaw).abs() < CLOSE_RAD,
                        "{what} record {record}: runs at {moved}, the horse's turn {yaw}"
                    );
                }
            }
        }

        /// Live 2026-12-12 19:44:23 UTC: a rider ran the horse forward and opened the inventory
        /// for 0.43 s. Ours stood the horse in each record of the open screen, for the running
        /// inventory's `AnimationDrivenMotion` entry on the upper-body clip's layer
        /// ([`nw_sim_core::cage_runner::CageRunner::body_motion`]), while the client ran on, and
        /// the client was pulled back after the close. The horse runs on at its pace through
        /// the open screen, with keyboard and controller.
        #[test]
        fn a_rider_runs_on_at_its_pace_with_the_inventory_open() {
            const RUN_RECORDS: usize = 60;
            /// The screen is open 0.43 s (live: 13 records).
            const OPEN_RECORDS: usize = 13;
            /// How much slower than its pace the horse may step, as a share of it.
            const PACE_SHARE: f32 = 0.1;
            const INVENTORY_TURN: &str = "Inventory_UpperBody";
            use crate::world::tests::{INVENTORY_KEY_INPUTS, INVENTORY_OPEN_INPUTS, input_numbers};
            let feet = |rider: &Rider| {
                rider
                    .world
                    .world
                    .get::<Body>(rider.entity)
                    .expect("body")
                    .motion
                    .position()
            };
            let ground_m = |from: nw_sim_core::Position, to: nw_sim_core::Position| {
                (to.x - from.x).hypot(to.y - from.y)
            };
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let what = format!("{device:?}");
                let ahead = match device {
                    InputDevice::Keys => {
                        ClientControls::new(device).with_keys(&[ClientKey::Forward])
                    }
                    InputDevice::Pad => ClientControls::new(device).with_stick([0.0, 1.0]),
                };
                let mut rider = Rider::new(device, None);
                rider.rest(STAND_RECORDS);
                rider.summon(&what);
                rider.rest(RIDE_RECORDS);
                for _ in 0..RUN_RECORDS {
                    rider.record(ahead.clone());
                }
                let before = feet(&rider);
                rider.record(ahead.clone());
                let pace_m = ground_m(before, feet(&rider));
                assert!(pace_m > 0.0, "{what}: the horse runs");
                let mut steps = Vec::new();
                for inputs in std::iter::once(&INVENTORY_KEY_INPUTS[..])
                    .chain([&INVENTORY_OPEN_INPUTS[..]; OPEN_RECORDS])
                {
                    let from = feet(&rider);
                    rider.record(ahead.clone().with_recorded(&input_numbers(inputs)));
                    steps.push(ground_m(from, feet(&rider)));
                }
                let player = rider
                    .world
                    .world
                    .get::<Player>(rider.entity)
                    .expect("player");
                assert!(
                    rider
                        .world
                        .cage_runner
                        .runs(player.slayer.cage_state(), INVENTORY_TURN),
                    "{what}: the runner runs the inventory"
                );
                assert!(
                    steps
                        .iter()
                        .all(|step| *step >= pace_m * (1.0 - PACE_SHARE)),
                    "{what}: the horse runs on at its pace {pace_m}: {steps:?}"
                );
            }
        }

        /// A rider a handoff brings in on the horse gets on as the sim's first tick runs its
        /// mounts, and plays the mount-up and the idle at rest.
        #[test]
        fn a_rider_a_handoff_brings_plays_the_mount_up_and_the_mount_s_idle() {
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let mut rider = Rider::new(device, Some(lowercase_crc32(HORSE)));
                rider.rest(RIDE_RECORDS);
                rider.assert_rides_at_rest(&format!("{device:?} handoff"), (0, 0));
            }
        }

        /// Records the giver ran before the handoff, and records the taker reads after it.
        const RUN_RECORDS: usize = 60;
        const ON_RECORDS: usize = 10;
        /// The least share of the giver's speed the taker's first records keep: a body that
        /// started standing there was at 0 m/s.
        const KEPT_SPEED_SHARE: f32 = 0.9;
        const MOUNT_NAV_ACTION: &str = "MountNav";

        /// The move key or the stick held forward.
        fn ahead(device: InputDevice) -> ClientControls {
            match device {
                InputDevice::Keys => ClientControls::new(device).with_keys(&[ClientKey::Forward]),
                InputDevice::Pad => ClientControls::new(device).with_stick([0.0, 1.0]),
            }
        }

        /// The move key or the stick held forward with the dash key (the dodge key on a
        /// mount).
        fn dash_ahead(device: InputDevice) -> ClientControls {
            match device {
                InputDevice::Keys => {
                    ClientControls::new(device).with_keys(&[ClientKey::Forward, ClientKey::Dodge])
                }
                InputDevice::Pad => ClientControls::new(device)
                    .with_stick([0.0, 1.0])
                    .with_keys(&[ClientKey::Dodge]),
            }
        }

        /// The body's velocity on the ground plane, m/s.
        fn velocity(rider: &Rider) -> [f32; 2] {
            rider
                .world
                .world
                .get::<Player>(rider.entity)
                .expect("player")
                .tracked
                .velocity()
        }

        /// The taker of `giver`'s player goes on as the giver left it: the same input record,
        /// script runner state, velocity and mount stamina and dash. Then `ahead` goes on for
        /// [`ON_RECORDS`]: each record after the giver's newest moves the body, which keeps its
        /// speed, and the runner starts no mount-up.
        fn assert_goes_on(giver: &Rider, ahead: &ClientControls, what: &str) -> Rider {
            let offer = Rider::offer(giver);
            assert_carries_the_own_stream(giver, &offer, what);
            let mut taker = Rider::handed_over(giver, &offer);
            let given = giver
                .world
                .world
                .get::<Player>(giver.entity)
                .expect("player");
            let taken = taker
                .world
                .world
                .get::<Player>(taker.entity)
                .expect("player");
            assert_eq!(taken.input_counter, given.input_counter, "{what}: counter");
            assert_eq!(
                taken.slayer.cage_state(),
                given.slayer.cage_state(),
                "{what}: the runner goes on"
            );
            assert_eq!(
                velocity(&taker),
                velocity(giver),
                "{what}: speed and facing"
            );
            assert_eq!(
                taken.mount.carried_motion(),
                given.mount.carried_motion(),
                "{what}: stamina and dash"
            );
            assert_eq!(
                taken.tracked.is_mounted(),
                given.tracked.is_mounted(),
                "{what}"
            );
            let [vx, vy] = velocity(giver);
            let speed = vx.hypot(vy);
            for record in 0..ON_RECORDS {
                taker.record(ahead.clone());
                let player = taker
                    .world
                    .world
                    .get::<Player>(taker.entity)
                    .expect("player");
                assert_eq!(
                    player.input_counter,
                    Some(taker.counter - 1),
                    "{what} record {record}: the record after the giver's newest moves the body"
                );
                let [vx, vy] = velocity(&taker);
                assert!(
                    vx.hypot(vy) >= speed * KEPT_SPEED_SHARE,
                    "{what} record {record}: {} m/s after {speed} m/s",
                    vx.hypot(vy)
                );
            }
            assert!(
                !taker.ran.contains(&MOUNT_UP_ACTION) && !taker.sent.contains(&HORSE_MOUNT_UP),
                "{what}: no mount-up: {:?} {:?}",
                taker.ran,
                taker.sent
            );
            assert_migrates(giver, &taker, what);
            taker
        }

        /// ALC children of the own state (slayer, rotation and replication notes).
        const ID_REL_CHILD: usize = 0;
        const ID_ABS_CHILD: usize = 25;
        const POS_REL_CHILD: usize = 10;
        const ROTATION_CHILD: usize = 11;
        const LOOK_DIR_CHILD: usize = 12;
        const STATE_CHILD: usize = 13;
        const STARTED_CHILD: usize = 14;
        const TELEPORT_CHILD: usize = 31;
        const POSTURE_CHILD: usize = 43;
        /// The sequence time and slayer slot children: none in the state of a sim change.
        const SLAYER_CHILDREN: [std::ops::RangeInclusive<usize>; 2] = [2..=9, 13..=24];
        /// The relative place of an own state that sends a new `pos10`: at it.
        const AT_ANCHOR: [u8; 3] = [0xff; 3];

        /// Child `number` of the own state `state`.
        fn own_child(state: &[(usize, Vec<u8>)], number: usize) -> Option<&[u8]> {
            state
                .iter()
                .find(|(child, _)| *child == number)
                .map(|(_, value)| value.as_slice())
        }

        /// The number of the own state `state` (children 25 and 0).
        fn number_of(state: &[(usize, Vec<u8>)]) -> u16 {
            let byte = |child| own_child(state, child).and_then(|value| value.first().copied());
            u16::from_be_bytes([
                byte(ID_ABS_CHILD).expect("the number's high byte"),
                byte(ID_REL_CHILD).expect("the number's low byte"),
            ])
        }

        /// The giver's offer carries its client's own state stream: the own clock's start, the
        /// newest state number, the teleport and sim change counts and the view.
        fn assert_carries_the_own_stream(giver: &Rider, offer: &HandoffOffer, what: &str) {
            let player = giver
                .world
                .world
                .get::<Player>(giver.entity)
                .expect("player");
            let own = offer
                .motion
                .as_ref()
                .and_then(|motion| motion.own)
                .expect("the own stream");
            assert_eq!(
                Some(own.spawn_ms),
                player.own_spawned_ms,
                "{what}: the clock"
            );
            assert_eq!(
                own.number,
                player
                    .state_number
                    .map(|state| (state.number, state.since_ms)),
                "{what}: the newest state number"
            );
            assert_eq!(
                (own.teleports, own.migrations),
                (player.teleports, player.migrations),
                "{what}: the counts"
            );
            assert_eq!(
                own.view,
                Some([giver.view.yaw, giver.view.pitch]),
                "{what}: the view"
            );
        }

        /// The taker's first own state is the state of a sim change on the giver's own clock:
        /// the next state number, the migration number one on with the teleport number kept,
        /// the giver's facing and look, a new `pos10`, the rider's posture, and no slayer slot.
        /// Its next state sends the first slot again with the record it started in on the giver.
        /// Live 2026-12-11 (sim-2 to sim-3 at 21:36:40.54): a full spawn state with the spawn's
        /// facing, teleport number 1 and the runner's `MountNavWalk` turned the client and pulled it
        /// back.
        fn assert_migrates(giver: &Rider, taker: &Rider, what: &str) {
            let given = giver
                .world
                .world
                .get::<Player>(giver.entity)
                .expect("player");
            let taken = taker
                .world
                .world
                .get::<Player>(taker.entity)
                .expect("player");
            assert_eq!(
                taken.own_spawned_ms, given.own_spawned_ms,
                "{what}: the own clock"
            );
            let newest = giver.states.last().expect("the giver's newest own state");
            let first = taker.states.first().expect("the taker's first own state");
            assert_eq!(
                number_of(first),
                number_of(newest).wrapping_add(1),
                "{what}: the next state number"
            );
            assert_eq!(
                own_child(first, TELEPORT_CHILD),
                Some(
                    &[nw_messages::teleport_and_migration_id(
                        given.teleports,
                        given.migrations.wrapping_add(1),
                    )][..]
                ),
                "{what}: the migration number one on, the teleport number kept"
            );
            assert_eq!(
                own_child(first, ROTATION_CHILD),
                Some(nw_messages::alc::rotation_bytes(giver.view.yaw).as_slice()),
                "{what}: the giver's facing"
            );
            assert_eq!(
                own_child(first, LOOK_DIR_CHILD),
                Some(giver.view.bytes().as_slice()),
                "{what}: the giver's look"
            );
            assert_eq!(
                own_child(first, POS_REL_CHILD),
                Some(&AT_ANCHOR[..]),
                "{what}: a new pos10"
            );
            let posture = if giver.rides() {
                nw_messages::AlcPosture::Riding
            } else {
                nw_messages::AlcPosture::Stand
            };
            assert_eq!(
                own_child(first, POSTURE_CHILD),
                Some(&[posture.byte()][..]),
                "{what}: the posture"
            );
            assert!(
                first
                    .iter()
                    .all(|(child, _)| SLAYER_CHILDREN.iter().all(|range| !range.contains(child))),
                "{what}: no slayer slot: {first:?}"
            );
            let started = given.slayer.carried().started[0];
            let again = &taker.states[1];
            assert!(
                own_child(again, STATE_CHILD).is_some(),
                "{what}: the next state names the first slot's state: {again:?}"
            );
            assert_eq!(
                own_child(again, STARTED_CHILD),
                Some(&started.to_be_bytes()[..]),
                "{what}: the first slot's start record on the giver"
            );
        }

        /// A rider handed over to the next sim on the horse's run, with the keyboard and with
        /// the pad, rides on there at its speed and facing in `MountNav`. Live 2026-12-11 (sim
        /// log and client trace, each mounted crossing): the taker read the giver's last two
        /// records again, played `MountMountUp` (2374) from them and held the horse still for
        /// 0.7 s.
        #[test]
        fn a_rider_handed_over_mid_ride_rides_on_at_its_speed_and_facing() {
            let rides = [InputDevice::Keys, InputDevice::Pad]
                .into_iter()
                .flat_map(|device| [(device, false), (device, true)]);
            for (device, dash) in rides {
                let what = format!("{device:?} ride, dash {dash}");
                let ahead = if dash {
                    dash_ahead(device)
                } else {
                    ahead(device)
                };
                let mut giver = Rider::new(device, None);
                giver.rest(STAND_RECORDS);
                giver.summon(&what);
                giver.rest(RIDE_RECORDS);
                for _ in 0..RUN_RECORDS {
                    giver.record(ahead.clone());
                }
                assert!(giver.rides(), "{what}: the giver's rider rides");
                let taker = assert_goes_on(&giver, &ahead, &what);
                let player = taker
                    .world
                    .world
                    .get::<Player>(taker.entity)
                    .expect("player");
                assert!(taker.rides(), "{what}: the taker's rider rides");
                assert!(
                    taker
                        .world
                        .cage_runner
                        .runs(player.slayer.cage_state(), MOUNT_NAV_ACTION),
                    "{what}: the runner runs `MountNav`"
                );
            }
        }

        /// A player handed over to the next sim on its run on foot, with the keyboard and with
        /// the pad, runs on there at its speed and facing with the same actions.
        #[test]
        fn a_runner_handed_over_mid_run_runs_on_at_its_speed_and_facing() {
            for device in [InputDevice::Keys, InputDevice::Pad] {
                let what = format!("{device:?} run");
                let ahead = ahead(device);
                let mut giver = Rider::new(device, None);
                giver.rest(STAND_RECORDS);
                for _ in 0..RUN_RECORDS {
                    giver.record(ahead.clone());
                }
                let [vx, vy] = velocity(&giver);
                assert!(vx.hypot(vy) > 0.0, "{what}: the giver's body runs");
                let taker = assert_goes_on(&giver, &ahead, &what);
                assert!(!taker.rides(), "{what}: on foot");
            }
        }
    }
}
