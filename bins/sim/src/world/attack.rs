// SPDX-License-Identifier: AGPL-3.0-or-later
//! Attacks, hits and player health (M6-A spec sections 7 and 8).
//!
//! [`SimWorld::attack`] is the one attack of a player: it checks the attack (parent spec section
//! 9: range and attack rate), rolls the hit, and applies it with [`SimWorld::apply_hit`], which
//! mob attacks and hits from other sims use too. A player at 0 health is dead: it cannot move or
//! attack, a mob keeps it as its target only while there is nobody else
//! ([`crate::mob_ai::TreeMind::set_dead_target`]), its character is saved at once, and it lives again
//! with full health where it died when its client asks (M6-B spec section 8).
//!
//! Hits and deaths send messages (M6-B spec section 7): a hit made sends the attacker a 2071, a
//! hit applied on a player sends it a 3601, and a death a 4299. A mob's melee hit on a player
//! sends it a 2218; while the player holds block, the hit does no damage and the 2218 says so
//! (live-tutorial note, section 7). They wait in the world until
//! [`SimWorld::take_messages`] or the tick takes them.
//!
//! A player's attacks are its script's ([`super::script_step`]): the script picks the sequence
//! and says when it hits, shoots or casts, and [`SimWorld::player_swings_due`] lands that with the
//! damage row, the shapes and the shot of the weapon tables
//! ([`nw_content::script_hits`]). [`SimWorld::attack_input`] only notes the target lock and the
//! guard of a player.

use bevy_ecs::component::Component;
use bevy_ecs::entity::Entity;
use nw_bus::{BusId, ConnectionRef, GhostName, Hit, KillerFacts};
use nw_common::logging::PLAY_TARGET;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use nw_content::character_points::ATTRIBUTE_COUNT;
use nw_content::combat::{
    AffixDamage, AttackRow, CombatData, DamageCategory, IncomingHit, LevelRow, MobGuard,
    RangedBlock, TauntRow, WeaponRow,
};
use nw_content::passive_abilities::{Effect, HitTraits, Side, Trigger};
use nw_content::player_attacks::{AttackHit, AttackKind, BasicAttack, Stance};
use nw_content::shot_entities::ShotSource;
use nw_content::status_effects::RowKey;
use nw_formats::mannequin::{CageWorld, StatusTest};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::appearance::PlayerIconData;
use nw_messages::paperdoll::slot;
use nw_messages::{
    AdjustFxScriptsMsg, CombatEffectMsg, DamageDealtMsg, DamageItem, DeathRecapMsg, FacetHeader,
    HIT_TAG, InputRecord, MeleeDamage, MeleeHitMsg, OnDamageMsg, PlayerLook, ServerMessage,
    Shields, SpreadshotProcessedMsg, SpreadshotRequestMsg, facet_entity,
};
use nw_sim_core::tick::nearest_ms;
use nw_sim_core::{
    CharacterBody, Damage, Ground, Health, PlayerAttack, TUTORIAL_START, armor_rating, armor_share,
    mob_hit, mob_hit_armor_share, player_hit, weapon_damage_scale,
};
use uuid::Uuid;

use super::abilities::{HeldAbility, PLAIN_ABILITY};
use super::anti_cheat::Suspect;
use super::encounter::Tutorial;
use super::encounter_roots::EncounterObjects;
use super::gear::{ItemReason, killing_descriptor, unix_ns};
use super::hit_reaction::{Grit, ReactionCount};
use super::hit_shape::{
    MOB_SWING_HALF_ARC_RAD, MetVolume, PLAYER_CAPSULE, PlacedVolume, SweptShape, SwingMoment,
    Wedge, body_frame, nearest_volume, swung, turn,
};
use super::mob_timeline::{HitSide, yaw_toward};
use super::passives::{EventCause, Fired, HitAim, HitMods, fired, space_between};
use super::projectile::{AimLine, HALF, Shot, ShotHit, muzzle_of};
use super::script_step::ScriptTags;
use super::spell_areas::NO_ARMOR_SHARE;
use super::stamina::Guard;
use super::status_effects::{Application, VitalsTick};
use super::turrets::{HeldHit, point_on};
use super::{Body, MESSAGE_CHANNEL, Outgoing, Placement, Player, Position, SimWorld};
use crate::combat::{AttackOutcome, AttackRefusal, RemoteHit, RespawnRefusal};
use crate::mob_ai::GuardHit;
use crate::mobs::{
    Capsule, DEFAULT_BLOCK_STAMINA, DEFAULT_HIT_TAG, MobAttackIntent, Mobs, MoveHit, spawn_index,
};
use crate::objectives::Event;
use crate::player_content::PlayerContent;

/// The game event a player's kill of another player fires for the killer.
pub(super) const PLAYER_KILL_EVENT: &str = "PlayerKill";
/// How far from its death place an open-world player may come back at a public respawn point (a
/// shrine, a settlement or outpost, a permanent camp, a war camp), across the ground. Observed
/// (probe `respawnstore` of the tools repository, 2026-11-28): 108 retail requests (1938) of 137
/// ledgers that named a capital of the open world moved the player 1.2 to 1,420.8 m from its
/// death place (the farthest: `NH-MSQ-3` 579.012 s, the eighth-nearest shrine; `MSQ20-lv65`
/// 856.202 s, 1,218.0 m), so retail offers more than the nearest point. The one longer move,
/// 6,802.8 m (`soultrialhealervg` 411.772 s), left a soul trial for the open world. Inferred: a
/// margin over the farthest; a point farther away is a client that names a point it was not
/// offered, and it comes back at the known point nearest its death.
const RESPAWN_REACH_M: f32 = 2_000.0;
/// How long a player that left can still be named as a killer (our choice: the harmful effects that
/// players give last 60 s at most).
const GONE_KILLER_MS: u64 = 300_000;
/// The place a hit names for an attacker without one: a beam's, or one that is gone.
const NO_PLACE: [f32; 3] = [0.0; 3];

/// The slots whose items rate a player's armor (`ArmorItemDefinitions`, and the shield's
/// armor columns of `WeaponItemDefinitions`): the shield in the off hand rates in the hand
/// and on the back alike (Inferred: no column turns its armor off when it is sheathed).
const ARMOR_SLOTS: [u32; 6] = [
    slot::HEAD,
    slot::CHEST,
    slot::HANDS,
    slot::LEGS,
    slot::FEET,
    slot::OFF_HAND_OPTION_1,
];

/// The armor rating of a mob of level row `level` against a hit of `category`.
fn mob_armor(level: &LevelRow, category: DamageCategory) -> f64 {
    if category == DamageCategory::Elemental {
        level.elemental_armor_rating
    } else {
        level.physical_armor_rating
    }
}

/// The share of a hit that armor taking off `share` takes off once the armor is `scale` times
/// as much (a rend effect: `PhysicalArmor` -0.1 is 0.9): `armor / (armor + k)` with the armor
/// scaled, from the share alone. A hit of the `True` category takes no armor.
fn rent_share(share: f64, scale: f64, category: DamageCategory) -> f64 {
    if category == DamageCategory::True || share <= 0.0 {
        return 0.0;
    }
    if share >= 1.0 {
        return share;
    }
    let armor = share / (1.0 - share) * scale;
    armor / (armor + 1.0)
}

/// Microseconds per millisecond.
const US_PER_MS: u64 = 1000;
const MS_PER_SECOND: u64 = 1000;
/// the armor of a fort structure (`PhysicalArmorRatingOverride` and `ElementalArmorRatingOverride`
/// of every `SiegeWeapon` row of `VitalsData`)
const STRUCTURE_ARMOR: f64 = 1_162.0;
/// A blocked hit that breaks the guard takes half its health (newchar-retail 422387: 17.025 of
/// the same attack's 34.05 unblocked).
const BROKEN_GUARD_DAMAGE_DIVISOR: u32 = 2;
/// The `BlockStability` of a mob's guard in the blocked hit's stamina (`AttackRow::block_stamina`):
/// none: its guard takes its own share of the hit's block stamina
/// ([`nw_content::combat::MOB_GUARD_STAMINA_SHARE`]; Observed: the share was the same for
/// guards whose main hands have a `BlockStability` of 15, such as `Undead_Navigator_Pistol`,
/// `1hSwordT1Damned` and `Lost_Knight_Axe`).
const NO_BLOCK_STABILITY: f64 = 0.0;
/// a block pays the whole price
const FULL_BLOCK_SCALE: f32 = 1.0;
/// what a block costs less for each level the mob is below the player. Observed (retail: 858 of
/// 1,075 blocks fit): a measure, in no game table. one player lost 3.366 with a gap of 3 (269.23 s)
/// and 3.168 with a gap of 4 (271.98 s). a player's hit on a player was not measured
const BLOCK_SCALE_PER_LEVEL: f32 = 0.05;
/// the least of the price a block pays for a mob's low level. Observed, a measure as
/// [`BLOCK_SCALE_PER_LEVEL`]
const LEAST_BLOCK_SCALE: f32 = 0.5;

/// what a block of a player of shown level `player` pays of the price of a mob of level `mob`; a
/// mob above the player costs no more (retail: 10 blocks only, 4 fit the plain price, none a rise)
fn block_level_scale(mob: u32, player: u32) -> f32 {
    // a gap of at most the highest level
    let below = player.saturating_sub(mob) as f32;
    (FULL_BLOCK_SCALE - BLOCK_SCALE_PER_LEVEL * below).max(LEAST_BLOCK_SCALE)
}

/// the effects of a block whose equipped abilities make a second blocked hit cheaper. the block's
/// script holds the tracker while the block is up; its ability puts the reduction on, whose ability
/// takes the share off. only these two: other held effects equip block abilities too
/// (`GM_CTF_Flag`), and no retail hit shows theirs
const REPEATED_BLOCK_EFFECTS: [&str; 2] = ["Block_Spam_Reduction_Tracker", "Block_Spam_Reduction"];

/// How far from a player's body the mobs whose capsules stop it are looked for, m (Inferred: an
/// input message moves the body by at most eight records, under 2 m at a sprint, and the widest
/// mob capsules are a few metres; our choice with room to spare).
const CHARACTER_SEARCH_M: f32 = 10.0;
// The search reads the mobs' place grid, which gives every mob within its reach.
const _: () = assert!(CHARACTER_SEARCH_M <= crate::mobs::NEAR_REACH_M);

/// A player's health and attack times.
#[derive(Component, Debug, Clone, Copy)]
pub(super) struct Vitals {
    pub(super) health: Health,
    pub(super) dead_since_ms: Option<u64>,
    /// Spawn protection: `false` until the player's client is in the world. A fresh login starts
    /// `false`; the first movement the client sends ([`SimWorld::move_to`]) sets it `true`. While
    /// it is `false`, mobs cannot hit the player ([`SimWorld::mob_hits`]), so an idle character
    /// waiting at the loading screen is not killed before it spawns. A handed-off player keeps
    /// `true`.
    pub(super) spawned: bool,
    pub(super) last_attack_ms: Option<u64>,
    /// The mob the player locked on in its newest input.
    lock_target: Option<u64>,
    /// The newest input record holds the compiled target lock ([`record_target_lock`]): the
    /// player's primary shots fire their target-lock clips ([`PrimaryShotFacts`]).
    target_locked: bool,
    /// The input record (the request's frame) of the player's last primary spread shot (not an
    /// Azoth Shrapnel Blast's) since its newest ability strike; `None` after one: the next primary
    /// shot is the ability's follow-up ([`SimWorld::start_ability_strike`]).
    last_shot_frame: Option<u16>,
    /// The player's Azoth Shrapnel Blast whose fragment started
    /// ([`SimWorld::start_ability_strike`]), while it was not cut and did not fire: the player's
    /// next spread shot is the blast's, the shot of the clip its strike picked.
    shrapnel_blast: Option<ShrapnelBlast>,
    /// The player's script has its guard up after the newest input record.
    pub(super) guards: bool,
    /// A blocked hit took the last stamina: the block stays down until the script ends it.
    guard_broken: bool,
    /// It went down to death's door then ([`nw_content::deaths_door`]): at 0 health, not dead
    /// yet.
    pub(super) deaths_door_since_ms: Option<u64>,
    /// How long its last death's door lasted, for its dead block.
    pub(super) deaths_door_ms: Option<u64>,
    /// Who put it down at death's door, while it is there.
    downed_by: Option<Killer>,
    /// Its grit ([`super::hit_reaction::Grit`]).
    pub(super) grit: Grit,
    /// Its hits in a row ([`super::hit_reaction::ReactionCount`]).
    pub(super) reaction_count: ReactionCount,
}

/// Who killed a player, or put it down at death's door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Killer {
    pub(super) number: u64,
    /// What the recap shows of a player.
    player: Option<PlayerKiller>,
}

/// What a death recap shows of the player who killed, taken at the hit: it can be on another sim,
/// or gone, when the player that it put down dies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PlayerKiller {
    name: GhostName,
    /// `None` for one that was handed on and is not seen.
    character: Option<Uuid>,
    icon: PlayerIconData,
    facts: KillerFacts,
}

/// The players that left this sim lately: damage over time or a ground of one can still kill.
#[derive(Debug, Default)]
pub(super) struct GoneKillers(HashMap<u64, (u64, PlayerKiller)>);

impl GoneKillers {
    /// Player `number` leaves at `now_ms`.
    fn note(&mut self, number: u64, killer: PlayerKiller, now_ms: u64) {
        self.0
            .retain(|_, (left_ms, _)| now_ms.saturating_sub(*left_ms) < GONE_KILLER_MS);
        self.0.insert(number, (now_ms, killer));
    }

    fn of(&self, number: u64) -> Option<PlayerKiller> {
        self.0.get(&number).map(|(_, killer)| *killer)
    }
}

/// A player's life: at death's door it has no health but is not dead yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Life {
    #[default]
    Alive,
    DeathsDoor,
    Dead,
}

impl Vitals {
    /// Whether the player's block is up: its script guards it and its guard did not break since
    /// the block went up.
    pub(super) const fn blocking(&self) -> bool {
        self.guards && !self.guard_broken
    }

    /// The entity the player locks on or homes to in its newest input.
    pub(super) const fn lock_target(&self) -> Option<u64> {
        self.lock_target
    }

    /// Stores the lock from the newest input record. `None` clears it: retail omits row 3 when
    /// the player is not locked on.
    pub(super) const fn set_lock_target(&mut self, target: Option<u64>) {
        self.lock_target = target;
    }

    pub(super) const fn new(health: Health, spawned: bool) -> Self {
        Self {
            health,
            dead_since_ms: None,
            spawned,
            last_attack_ms: None,
            lock_target: None,
            target_locked: false,
            last_shot_frame: None,
            shrapnel_blast: None,
            guards: false,
            guard_broken: false,
            deaths_door_since_ms: None,
            deaths_door_ms: None,
            downed_by: None,
            grit: Grit::FULL,
            reaction_count: ReactionCount::NONE,
        }
    }

    /// It is down at death's door.
    pub(super) const fn downed(&self) -> bool {
        self.deaths_door_since_ms.is_some()
    }

    /// Its life now.
    pub(super) const fn life(&self) -> Life {
        if self.downed() {
            Life::DeathsDoor
        } else if self.health.is_dead() {
            Life::Dead
        } else {
            Life::Alive
        }
    }

    /// Dead, not only down at death's door.
    pub(super) const fn is_dead(&self) -> bool {
        matches!(self.life(), Life::Dead)
    }

    /// whether a hit at `now_ms` does nothing to it: a dead player takes none, a downed one takes
    /// none in the first `delay_ms` of the door, after it only one that does not spare the downed
    pub(super) fn passes_hit(&self, spares_downed: bool, delay_ms: u64, now_ms: u64) -> bool {
        self.is_dead()
            || self
                .deaths_door_since_ms
                .is_some_and(|since| spares_downed || now_ms < since.saturating_add(delay_ms))
    }

    /// It goes down to death's door at `now_ms` by `killer`.
    pub(super) const fn open_deaths_door(&mut self, killer: Option<Killer>, now_ms: u64) {
        self.deaths_door_since_ms = Some(now_ms);
        self.downed_by = killer;
    }

    /// Its death's door ends in life: nobody killed it.
    pub(super) const fn leave_deaths_door(&mut self) {
        self.deaths_door_since_ms = None;
        self.downed_by = None;
    }

    /// Its death's door ends in death at `now_ms`, after `door_ms` there. Returns who put it down.
    pub(super) const fn close_deaths_door(&mut self, door_ms: u64, now_ms: u64) -> Option<Killer> {
        let downed_by = self.downed_by;
        self.leave_deaths_door();
        self.deaths_door_ms = Some(door_ms);
        self.dead_since_ms = Some(now_ms);
        downed_by
    }
}

/// A health amount as the `f32` of the wire (hit messages, the vitals block).
#[allow(clippy::cast_precision_loss, reason = "health stays far below 2^24")]
pub(super) const fn amount_of(amount: u32) -> f32 {
    amount as f32
}

/// The gap a mob's lunge leaves between its body and the player's (Inferred: every retail mob hit
/// landed 0.79 to 1.65 m from the player, middle to middle; a lunge until the bodies touched put
/// mobs in the player on screen, live 2026-09-18; this gap lands a sailor at 1.2 m and Thorpe at
/// 1.5 m, inside every creature's reach).
const LUNGE_GAP_M: f32 = 0.4;

/// The record flags of the compiled target lock (Observed: the character method `FUN_1448969f0`
/// tests `(flags & 0x800000100) == 0x800000100`): the camera lock (bit 8, `IfCameraLockActive`,
/// `FUN_142bf58d0`) and the lock target flag (bit 35).
const TARGET_LOCK_FLAGS: u64 = 0x8_0000_0100;
/// The record flag the target lock needs off (Observed: `FUN_1448969f0` gives false while
/// `flags & 0x400000000` is set).
const LOCK_COMPONENT_FLAG: u64 = 0x4_0000_0000;

/// Whether the input record flags `record_flags` hold the compiled target lock
/// ([`TARGET_LOCK_FLAGS`], [`LOCK_COMPONENT_FLAG`]).
const fn record_target_lock(record_flags: u64) -> bool {
    record_flags & TARGET_LOCK_FLAGS == TARGET_LOCK_FLAGS && record_flags & LOCK_COMPONENT_FLAG == 0
}

/// The fewest input records between two spread shots of the shot attack `attack` for a client
/// whose frames are `frame_s` long: its next attack's start
/// ([`BasicAttack::next_attack_from_ms`]: the blunderbuss hip fire's `CanTransition` marker at
/// 0.76666665 s; the aimed fire's `Firearm_Shoot_Primary_UpperBody` entry leaves for
/// `Firearm_Aim_UpperBody` at the same time) in frames of `frame_s` as the script runner counts
/// them ([`frame_us`], [`clock_ms`]), each at least a 30 Hz record ([`INPUT_RECORD_MS`]): 23
/// records at 30 Hz, 15 at the 50 ms frames of a client whose input the server throttles to
/// 20 Hz ([`super::MAX_INPUT_FRAME_S`], the longest frame the runner takes). The request's frame
/// is the client's input record counter, so jitter does not count. Retail (2026-09-18 capture,
/// 56 gaps between 57 shots): the shortest gap was 23 records, on 5 shots, none shorter; the
/// ammo (two loads, then a reload) makes the longer ones. Retail (the own primary shots of 27
/// ledgers): 3 answered shots of 50 ms frames came 16, 16 and 18 records (800 to 900 ms) after
/// an answered primary shot; at 30 Hz none came under 23 records with no ability between. A
/// shot after an ability strike is the ability's follow-up, which the gap does not hold
/// ([`SimWorld::start_ability_strike`]). The frame time is the client's word, as the runner
/// takes it; a client whose frames run ahead of the server's clock counts for the anti-cheat
/// score ([`super::InputTime`], [`super::anti_cheat::Suspect::ClockAhead`]).
fn shot_records(attack: &BasicAttack, frame_s: f32) -> u64 {
    attack.next_attack_from_ms() / nearest_ms(f64::from(frame_s)).max(u64::from(INPUT_RECORD_MS))
}

/// How long a shot of the script and the request of its client wait for each other, ms (Inferred:
/// the records and the requests of a client come on two channels, and records come in batches).
const SPREAD_WAIT_MS: u64 = 1_000;
/// The most shots or requests that wait.
const SPREAD_WAITING: usize = 4;
/// How far a primary shot spreads per metre (Inferred: twice the disc of
/// `BlunderbussPrimaryFire_Spread`, 0.53 m at 10 m, for the discs of its other clips).
const PRIMARY_SPREAD_PER_M: f32 = 0.106;
/// How far a blast spreads per metre (Inferred: its custom shots fan out about 30 degrees to
/// each side).
const BLAST_SPREAD_PER_M: f32 = 0.577;
/// How far a target may stand off the line of the shot besides (Inferred: the client shows a
/// character where it stood 100 to 200 ms ago, and aims from its camera, a metre off the body).
const SPREAD_SLACK_M: f32 = 2.0;

/// The spread shots of a player: the script fires each, and the request of its client names what
/// the pellets met. Neither lands alone.
#[derive(Debug, Clone, Default)]
pub(super) struct SpreadShots {
    /// When the script fired each shot that has no request yet.
    fired_ms: Vec<u64>,
    /// The requests whose shot the script did not fire yet, with when they came.
    early: Vec<(SpreadshotRequestMsg, u64)>,
}

impl SpreadShots {
    /// Drops what waited too long at `now_ms`.
    fn drop_old(&mut self, now_ms: u64) {
        let waits = |since_ms: u64| since_ms + SPREAD_WAIT_MS > now_ms;
        self.fired_ms.retain(|fired_ms| waits(*fired_ms));
        self.early.retain(|(_, came_ms)| waits(*came_ms));
    }

    /// The script fires a shot at `now_ms`: the request that waited for it.
    fn fired(&mut self, now_ms: u64) -> Option<SpreadshotRequestMsg> {
        self.drop_old(now_ms);
        if self.fired_ms.len() < SPREAD_WAITING {
            self.fired_ms.push(now_ms);
        }
        (!self.early.is_empty()).then(|| self.early.remove(0).0)
    }

    /// Whether the script fired the shot of `request` by `now_ms`; else the request waits for it.
    fn take(&mut self, request: &SpreadshotRequestMsg, now_ms: u64) -> bool {
        self.drop_old(now_ms);
        if self.fired_ms.is_empty() {
            if self.early.len() < SPREAD_WAITING {
                self.early.push((request.clone(), now_ms));
            }
            return false;
        }
        self.fired_ms.remove(0);
        true
    }
}

/// Where the pellets of a spread shot can go, from the server's own body and the look of its
/// player: the client names its targets, and one outside is refused.
pub(super) struct SpreadReach {
    /// The place the shooter stands at.
    from: Position,
    line: AimLine,
    range_m: f32,
    spread_per_m: f32,
}

impl SpreadReach {
    /// Whether a pellet can meet a body `body` that stands at `at`: in range, near enough to the
    /// line of the shot, with no solid of `ground` between.
    pub(super) fn meets(&self, ground: &dyn Ground, at: Position, body: Capsule) -> bool {
        if at.horizontal_distance(self.from) > self.range_m {
            return false;
        }
        let upright = |foot: Position, share: f32, height_m: f32| Position {
            z: foot.z + height_m * share,
            ..foot
        };
        let muzzle = muzzle_of(self.from);
        let middle = upright(at, HALF, body.height_m);
        let ahead = point_on(muzzle, self.line, 1.0);
        let along_m = ((middle.x - muzzle.x) * (ahead.x - muzzle.x)
            + (middle.y - muzzle.y) * (ahead.y - muzzle.y)
            + (middle.z - muzzle.z) * (ahead.z - muzzle.z))
            .max(0.0);
        let off_m = space_between(point_on(muzzle, self.line, along_m), middle);
        let body_m = body.radius_m.max(body.height_m * HALF);
        if off_m > body_m + SPREAD_SLACK_M + self.spread_per_m * along_m {
            return false;
        }
        // Over a low wall the heads still see each other.
        [HALF, 1.0].into_iter().any(|share| {
            let end = upright(at, share, body.height_m);
            ground
                .first_solid(upright(self.from, share, PLAYER_CAPSULE.height_m), end)
                .is_none_or(|(solid, _)| space_between(solid, end) <= body_m + SPREAD_SLACK_M)
        })
    }
}

/// The pellets of a shot with the Nine effect (`Blunderbuss_Nine`): its radb shots have 2
/// rings of 4 sectors, the others 2 rings of 3 (`rangedattackdatabase.radb`, Observed). Retail
/// answered every eight-pellet primary shot with a Nine shot (231, 234 or 232) and every
/// six-pellet one with a shot without it (230, 233 or 239).
const EIGHT_PELLETS: usize = 8;
/// The status effect whose blunderbuss shots fire [`EIGHT_PELLETS`]: the Nine effect, which the
/// primary shot clips test ([`PrimaryShotFacts`]).
const NINE_EFFECT: &str = "Blunderbuss_Nine";

/// The facts that the conditions of a spread-shot weapon's primary shot clips test, as a shot
/// request shows them ([`SimWorld::spreadshot`]): the client fires the clip whose condition holds
/// (Observed, client build 25810808), and the answer names that clip's radb shot
/// ([`BasicAttack::ranged_attack`]). The hip fire (`Firearm_Shoot_HipFire`) and the aimed fire
/// (`Firearm_Shoot_Primary_UpperBody`, tag `Aim`) of `player_blunderbuss.adb` each hold four
/// `CAGE-RangedAttack` clips with the damage row `Blunderbuss_Primary_Attack`
/// (`Blunderbuss_Basic_Hipfire` `FUN_14183df70`, `Blunderbuss_TargetLock_Hipfire` `FUN_14183e740`,
/// `Blunderbuss_Unload_Hipfire` `FUN_14183f560`, `Blunderbuss_Unload_TargetLock_Hipfire`
/// `FUN_14183f890`, `Blunderbuss_Basic_ADS` `FUN_14183dbe0`, `Blunderbuss_TargetLock_ADS`
/// `FUN_14183e3d0`, `Blunderbuss_Unload_ADS` `FUN_14183edb0`,
/// `Blunderbuss_Unload_TargetLock_ADS` `FUN_14183f200`). Each condition tests the Nine effect,
/// the aim tag and the target lock. The eight shots differ in their disc radius and sectors only:
/// all have a 14 m range. Retail captures: the shooter's answers named 230, 233, 231 and 234;
/// other players' locked shots 239 and 232.
struct PrimaryShotFacts {
    /// The tags of the player's script (the compiled shot conditions read `AimDownSights` as
    /// tag 3, Observed).
    tags: ScriptTags,
    /// The shot has [`EIGHT_PELLETS`]: the Nine effect.
    nine: bool,
    /// The newest input record holds the compiled target lock ([`record_target_lock`]).
    lock: bool,
}

impl CageWorld for PrimaryShotFacts {
    fn tag(&self, tag: &str) -> bool {
        self.tags.holds(tag)
    }

    fn marker(&self, _marker: &str) -> bool {
        false
    }

    fn input(&self, _input: &str) -> bool {
        false
    }

    fn status_effect(&self, test: &StatusTest) -> bool {
        self.nine
            && test
                .effect
                .as_deref()
                .is_some_and(|effect| effect.eq_ignore_ascii_case(NINE_EFFECT))
    }

    fn target_lock(&self) -> bool {
        self.lock
    }
}

impl PrimaryShotFacts {
    /// The primary shot of `stance` that these facts fire: the hip fire ([`AttackKind::Light`])
    /// or the aimed fire ([`Stance::aimed_attack`]), with the row, the hit and the shot of its
    /// first clip whose condition holds ([`BasicAttack::pick_case`]); `None` when no clip of
    /// either holds.
    fn fired(&self, stance: &Stance) -> Option<BasicAttack> {
        [
            stance.attack(AttackKind::Light),
            stance.aimed_attack(AttackKind::Light),
        ]
        .into_iter()
        .flatten()
        .find_map(|shot| {
            let mut fired = shot.clone();
            fired
                .pick_case(|condition| condition.holds_in(self))
                .then_some(fired)
        })
    }
}

/// The action of Azoth Shrapnel Blast (`playeractions_ability_blunderbuss.actionlist`): the
/// strike of its fragment makes the player's next spread shot the blast's
/// ([`Vitals::shrapnel_blast`]).
const SHRAPNEL_BLAST_ACTION: &str = "Ability_Blunderbuss_AzothShrapnelBlast";
/// The damage row of the blast's three shot clips (`player_blunderbuss.adb`, Observed).
const SHRAPNEL_DAMAGE_ROW: &str = "Blunderbuss_Azoth_Shrapnel";

/// A player's Azoth Shrapnel Blast whose strike started and did not fire yet
/// ([`Vitals::shrapnel_blast`]): the shot of the blast clip its strike picked
/// ([`BasicAttack::pick_case`]). Observed (`player_blunderbuss.adb`, client build 25810808): the
/// blast's fragment holds three `CAGE-RangedAttack` clips with the damage row
/// [`SHRAPNEL_DAMAGE_ROW`]. `NoMods` (`FUN_141812210`: not `Blunderbuss_AzothShrapnelBlast_Mod1`)
/// fires `BlunderbussASB_Spreadshot` (radb 224, 12 m) at 0.1667 s, `ASB_Mod1` (`FUN_14183b9b0`:
/// `Blunderbuss_AzothShrapnelBlast_Mod1`, not `_Mod2`) fires `BlunderbussASB_Spreadshot_mod1`
/// (225, 16 m) at 0.2 s, and `Discord` (`FUN_141832ed0`: `Blunderbuss_AzothShrapnelBlast_Mod2`)
/// fires `BlunderbussASB_Spreadshot_mod2v2` (226, 16 m) at 0.2 s. The compiled bodies test
/// `IfAbilityActive` as `playeractions_ability_blunderbuss.actionlist` does. The weapon's ability
/// table gives the second upgrade only after the first (`BlunderbussAbilityTable`), so one clip
/// holds. Retail captures: the blasts of 9 pellets answered 226 (the shooter's 732, other
/// players' 427) and of 5 pellets 224 (5), each with the damage row [`SHRAPNEL_DAMAGE_ROW`]; no
/// answer named 225.
#[derive(Debug, Clone, Copy)]
struct ShrapnelBlast {
    /// How far its shot reaches (the radb shot's `m_maxRange`), m.
    range_m: f32,
    /// Its radb shot: the answer's config.
    config: u64,
}

/// The most affixes a mob's hit carries (retail's hits showed two: Thorpe's fire row under his
/// corruption buff).
const MAX_HIT_AFFIXES: usize = 4;

/// The first [`MAX_HIT_AFFIXES`] of `affixes`, for a [`MobHitStyle`].
fn hit_affixes(
    affixes: impl IntoIterator<Item = AffixDamage>,
) -> [Option<AffixDamage>; MAX_HIT_AFFIXES] {
    let mut affixes = affixes.into_iter();
    std::array::from_fn(|_| affixes.next())
}

/// The part of one damage type of a mob's hit.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HitPart {
    /// The 3601 item tag: its damage type.
    tag: u8,
    /// Which armor takes it off.
    category: DamageCategory,
    /// The share of the row's hit it has before armor.
    share: f64,
}

/// A part of a hit as it lands on a player.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LandedPart {
    /// The 3601 item tag.
    tag: u8,
    /// Its share of the hit that lands.
    share: f64,
    /// The share of it that the worn armor, the ward gems and the held effects let through
    /// (Observed, retail 3601: the scales of two parts of one category differ by them).
    kept: f64,
}

/// The shares of a hit that armor takes off, by damage category.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ArmorShares {
    physical: f64,
    elemental: f64,
}

impl ArmorShares {
    /// No armor.
    const NONE: Self = Self {
        physical: NO_ARMOR_SHARE,
        elemental: NO_ARMOR_SHARE,
    };

    /// The share against a hit of `category`; a hit of the `True` category takes no armor.
    const fn against(&self, category: DamageCategory) -> f64 {
        match category {
            DamageCategory::True => NO_ARMOR_SHARE,
            DamageCategory::Physical => self.physical,
            DamageCategory::Elemental => self.elemental,
        }
    }
}

/// How a mob's hit on a player lands ([`SimWorld::mob_hit_style`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobHitStyle {
    /// The 3601 item tag: its row's damage type.
    tag: u8,
    /// The affixes that give it parts of other types: its row's, then those of the effects the
    /// mob holds ([`SimWorld::held_affixes`]).
    affixes: [Option<AffixDamage>; MAX_HIT_AFFIXES],
    /// The multiple of the pace's hit.
    damage_scale: f64,
    /// Its ammo's factor, on the part of the row's own type only ([`MobHitStyle::parts`]).
    ammo: f64,
    /// The stamina a block takes.
    block_stamina: f32,
    /// what its attacker's effects add to the share of it a block pays
    /// ([`SimWorld::mob_block_stamina_raise`])
    block_stamina_raise: f32,
    /// Its row, for the status effects it puts on the player ([`SimWorld::player_hit_effects_taken`]).
    row: Option<RowKey>,
    /// A projectile's hit, or one of a row that is ranged ([`AttackRow::ranged`],
    /// [`SimWorld::defend`]).
    ranged: bool,
    /// A block stops it ([`AttackRow::blockable`]).
    pub(super) blockable: bool,
    /// [`Blow::spares_downed`]
    pub(super) spares_downed: bool,
    /// Its row's damage category: which armor takes it off.
    category: DamageCategory,
    /// Its row's power level: which hit reaction it starts ([`super::hit_reaction`]).
    power_level: u32,
    /// Its row's `HitStun`, frames: how long its reaction stuns.
    hit_stun: u32,
    /// The grit it takes from a player whose grit is on ([`AttackRow::stagger`]).
    stagger: f32,
    /// What it adds to the reaction count of a player it shakes ([`AttackRow::stun_breakout`]).
    breakout: f32,
    /// It is forced ([`AttackRow::forced`]).
    forced: bool,
    /// A beam's hit: it names no place of its attacker ([`super::mob_beams`]).
    beam: bool,
    /// the effect whose damage over time it is
    effect: Option<TickEffect>,
    /// the thing of the mob that it names as its attacker, in place of the mob
    pub(super) thing: Option<u64>,
}

/// the effect whose damage over time kills a player
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TickEffect {
    /// the CRC-32 of its lowercase id, which the death recap names
    pub(super) crc: u32,
    /// it kills at once ([`StatusEffectRule::skips_deaths_door`])
    ///
    /// [`StatusEffectRule::skips_deaths_door`]: nw_content::status_effects::StatusEffectRule::skips_deaths_door
    pub(super) skips_deaths_door: bool,
    /// it hurts one that takes no damage else ([`StatusEffectRule::ignores_shields`])
    ///
    /// [`StatusEffectRule::ignores_shields`]: nw_content::status_effects::StatusEffectRule::ignores_shields
    pub(super) ignores_shields: bool,
}

/// how damage over time of a mob lands on a player ([`SimWorld::tick_landing`])
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TickLanding {
    /// its type and its armor
    pub(super) style: MobHitStyle,
    /// the share of it that the armor leaves
    pub(super) dealt: f64,
    /// the share of that which the effects and gems of the player let through
    pub(super) through: f64,
    /// the scale of its 3601 item
    pub(super) scale: f32,
}

/// What a block does with a mob's hit on a player ([`SimWorld::defend`]), and how it shakes the
/// player ([`super::hit_reaction`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blow {
    /// Its damage row, which says how it moves the player ([`nw_content::combat::ImpactRow`]).
    pub row: Option<RowKey>,
    /// The stamina its block takes.
    pub stamina: f32,
    /// what the attacker's effects add to the share of it the block pays: one sum with the
    /// player's own reductions
    pub stamina_raise: f32,
    /// A projectile's hit: only a weapon with `CanBlockRanged` blocks it.
    pub ranged: bool,
    /// A block stops it at all.
    pub blockable: bool,
    /// it does nothing to a player at death's door ([`crate::mob_ai::Strike::spares_downed`])
    pub spares_downed: bool,
    /// Its power level ([`MobHitStyle::power_level`]).
    pub power_level: u32,
    /// Its stun ([`MobHitStyle::hit_stun`]).
    pub hit_stun: u32,
    /// The grit it takes ([`MobHitStyle::stagger`]).
    pub stagger: f32,
    /// What it adds to the reaction count ([`MobHitStyle::breakout`]).
    pub breakout: f32,
    /// It is forced ([`AttackRow::forced`]).
    pub forced: bool,
    /// It was a critical hit: a player's hit that rolled a crit (a mob's hit never rolls one).
    pub critical: bool,
}

impl MobHitStyle {
    /// The hit of a mob without rows the tables have: [`DEFAULT_HIT_TAG`], physical, and
    /// [`DEFAULT_BLOCK_STAMINA`] for a block.
    const PLAIN: Self = Self {
        tag: DEFAULT_HIT_TAG,
        affixes: [None; MAX_HIT_AFFIXES],
        damage_scale: 1.0,
        ammo: PLAIN_DAMAGE_FACTOR,
        block_stamina: DEFAULT_BLOCK_STAMINA,
        block_stamina_raise: 0.0,
        row: None,
        ranged: false,
        blockable: true,
        spares_downed: false,
        category: DamageCategory::Physical,
        power_level: 0,
        hit_stun: 0,
        stagger: 0.0,
        breakout: 0.0,
        forced: false,
        beam: false,
        effect: None,
        thing: None,
    };

    /// the last damage of `effect`, over time, that lands as `landing` says
    pub(super) fn of_tick(landing: Option<TickLanding>, effect: TickEffect) -> Self {
        Self {
            effect: Some(effect),
            ..landing.map_or(Self::PLAIN, |lands| lands.style)
        }
    }

    /// The hit of a siege area of row `row` (a barrel's `FireBarrelDropper_DoT`): its row's
    /// damage type, affix, category and coefficient (Observed: `invasion-71657c7d8159622a`
    /// 862.680 s to 864.187 s, four 3601 on the own player 0.5 s apart with item tag 9, `Fire`,
    /// the row's type).
    pub(super) fn of_area(row: &AttackRow) -> Self {
        Self {
            tag: row.damage_type.unwrap_or(DEFAULT_HIT_TAG),
            affixes: hit_affixes(row.affix),
            damage_scale: row.coefficient,
            row: Some(RowKey::of(&row.table, &row.damage_id)),
            blockable: row.blockable,
            category: row.category,
            ..Self::PLAIN
        }
    }

    /// Its parts, its row's own type first. Each affix takes its share from what the affixes
    /// before it left of the own part; an additive one adds its share of that and takes nothing.
    /// The ammo's factor is on the own part only. Observed (retail 3601, amount over scale):
    /// Thorpe's fire row under corruption 3:2:3, a legionnaire's additive tenth 10:1, a
    /// musketeer's 0.4 row with 1.2 ammo under a half fire buff 0.24 and 0.2.
    fn parts(&self) -> Vec<HitPart> {
        let mut own = 1.0;
        let mut parts = vec![HitPart {
            tag: self.tag,
            category: self.category,
            share: own,
        }];
        for affix in self.affixes.iter().flatten() {
            let share = own * affix.share;
            if !affix.additive {
                own -= share;
            }
            parts.push(HitPart {
                tag: affix.damage_type,
                category: affix.category,
                share,
            });
        }
        parts[0].share = own * self.ammo;
        parts.retain(|part| part.share > 0.0);
        parts
    }

    /// The damage over time of type `tag` that armor of `category` takes off.
    const fn of_typed_tick(tag: u8, category: DamageCategory) -> Self {
        Self {
            tag,
            category,
            ..Self::PLAIN
        }
    }

    /// What a block does with the hit.
    pub(super) const fn blow(self) -> Blow {
        Blow {
            row: self.row,
            stamina: self.block_stamina,
            stamina_raise: self.block_stamina_raise,
            ranged: self.ranged,
            blockable: self.blockable,
            spares_downed: self.spares_downed,
            power_level: self.power_level,
            hit_stun: self.hit_stun,
            stagger: self.stagger,
            breakout: self.breakout,
            forced: self.forced,
            critical: false,
        }
    }

    /// The style of the same hit by a projectile.
    pub(super) const fn fired(self) -> Self {
        Self {
            ranged: true,
            ..self
        }
    }

    /// Its row does no damage: a coefficient of 0 (the grenadier bomb's own
    /// `Drowned_Miner_Bomb`, whose explosion hurts instead, [`super::mob_shot`]).
    pub(super) fn is_harmless(&self) -> bool {
        self.damage_scale <= 0.0
    }
}

/// A mob swing that has not hit yet.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PendingMobSwing {
    /// When it hits.
    lands_ms: u64,
    /// The server time it started.
    started_ms: u64,
    swing: MobAttackIntent,
    /// The hit of its move, when the mob has moves.
    hit: Option<MoveHit>,
}

/// A mob swing whose damage window is open: it is judged again each tick until the window closes
/// ([`crate::mob_ai::Strike::open_until_ms`]), for each player it did not hit yet.
#[derive(Debug, Clone)]
pub(super) struct OpenMobSwing {
    swing: MobAttackIntent,
    /// The hit of its move, when the mob has moves.
    hit: Option<MoveHit>,
    /// The server time of its first look: a reel of the mob after it ends the swing.
    since_ms: u64,
    /// The moment it was judged last: the next look casts its shape from there.
    judged: SwingMoment,
}

/// Where a player aims an attack.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Aim {
    /// The camera yaw of the input that attacked.
    pub facing: Option<f32>,
    /// The camera pitch of that input (positive looks down).
    pub pitch: Option<f32>,
    /// The mob the player locked on (the input's target row).
    pub lock_target: Option<u64>,
    /// The point under the crosshair (the input's aim point), when one came with the attack.
    pub point: Option<Position>,
    /// The camera point of that input: a shot flies to what its look meets
    /// ([`SimWorld::crosshair_point`]).
    pub camera: Option<Position>,
}

/// A shot of a player's script.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlayerSwing {
    /// Who fires.
    pub(super) attacker: ConnectionRef,
    /// Its aim.
    pub(super) aim: Aim,
    /// The shot.
    pub(super) attack: BasicAttack,
}

/// What a hit for another sim carries besides its amount and threat.
#[derive(Debug, Clone, Copy)]
enum RemoteBlow {
    /// A mob's hit on a player: its block stamina, reaction and grit.
    Mob(Blow),
    /// A player's hit on a mob: the stagger its grit takes there.
    Player {
        /// The hit's stagger (weapon `BaseStaggerDamage` x row `StaggerDmgModifier`).
        stagger: f32,
    },
}

/// Milliseconds per client input record (retail: 34 ms apart, median; input note).
pub const INPUT_RECORD_MS: u16 = 33;

/// How far behind the last record a record may come and still be an older copy; a record
/// further behind is the client's new count. The client starts its record counter again at 1
/// when it loads a level (live 2026-09-18, our run-9 capture: 11336, then 1 at the open-world
/// load), while older copies in one input trail by a few records (Inferred: 512 records, about
/// 17 s, is far beyond both).
const COUNTER_RESTART_GAP: i16 = 512;

/// Whether input counter `counter` comes after `last`: later, wrapping at `u16::MAX`, or so far
/// behind that the client counts again from the start (a level load). A record seen before a
/// restart must not hide every record after it (live 2026-09-18: no attack on the beach counted).
pub(super) const fn counter_is_newer(counter: u16, last: u16) -> bool {
    let ahead = counter.wrapping_sub(last) as i16;
    ahead > 0 || ahead < -COUNTER_RESTART_GAP
}

/// One attack of a player on another player.
struct PvpStrike<'a> {
    /// The attacker's entity and number.
    entity: Entity,
    number: u64,
    /// The attacker's connection.
    attacker: &'a ConnectionRef,
    /// Where the attacker stands.
    from: Position,
    /// The target's number.
    target: u64,
    /// The attack's row.
    row: &'a AttackRow,
    /// The most distance the hit may reach (`None`: the attack's homing or shot checked it).
    reach_m: Option<f32>,
    /// It counts in the damage rate check ([`Pace::input`]).
    rated: bool,
    /// its own base damage ([`Pace::base_damage`])
    base_damage: Option<u32>,
}

/// The factor of a hit that no balance or style changes.
const PLAIN_DAMAGE_FACTOR: f64 = 1.0;

/// One hit a player lands: who, on what, with which weapon and attack row.
struct Strike<'a> {
    entity: Entity,
    number: u64,
    attacker: &'a ConnectionRef,
    target: u64,
    view: &'a TargetView,
    /// The weapon in the hand and its gear score; `None`: the config's weapon.
    held: Option<(WeaponRow, u32)>,
    row: &'a AttackRow,
    /// It is a ranged shot that met the target's head.
    headshot: bool,
    /// The hit volume it met ([`Pace::volume`]).
    volume: Option<MetVolume>,
    /// Where a hit that met no volume comes from ([`Pace::struck_from`]).
    struck_from: Option<Position>,
    /// It counts in the damage rate check ([`Pace::input`]).
    rated: bool,
    /// its own base damage ([`Pace::base_damage`])
    base_damage: Option<u32>,
    /// Where its pull takes a mob ([`Pace::pull_to`]).
    pull_to: Option<Position>,
    /// the share of its damage that the distance leaves ([`Pace::distance_scale`])
    distance_scale: f64,
}

/// `attack` with the base damage `own` in place of the weapon's
fn with_own_base(attack: PlayerAttack, own: Option<u32>) -> PlayerAttack {
    PlayerAttack {
        base_damage: own.map_or(attack.base_damage, f64::from),
        ..attack
    }
}

/// The status effect of a taunted mob (Observed: `TauntAI` of the category `Taunt`, 4 s where the
/// damage row names no time, shown in its nameplate).
const TAUNT_EFFECT: &str = "TauntAI";

/// How [`SimWorld::hit_paced`] counts a hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pace {
    /// The attack interval applies (a second target of one swing is not a second attack).
    pub(super) paced: bool,
    /// It is a ranged shot that met the target's head ([`SimWorld::met_part`]).
    pub(super) headshot: bool,
    /// It comes from the player's own attack input (a swing, a shot and its splash), and the
    /// damage rate check counts it ([`SimWorld::checked_hit`]). The server's own area hits (an
    /// ability's spell area, a placed trap) do not count: a flail Slam's strike and its spell
    /// area hit the same mob in the same millisecond, and the rate check took the two for one
    /// attack's rate (VM 2026-12-10 12:45:54.770, `above_rate` at the Slam).
    pub(super) input: bool,
    /// The hit volume of the target its shape or line met ([`SimWorld::met_volume`]); `None`
    /// for a target without volumes, a pellet and an area hit. Observed: the retail hits on the
    /// damned name the lowercase CRC-32 of the volume names of their slice (`Torso` 1,935 hits,
    /// `Head` 910, `Leg_L_Thigh` 476, `Leg_L_Shin` 347, ... in the 2071 ledgers), and a melee
    /// hit names `Head` without the head shot flag.
    pub(super) volume: Option<MetVolume>,
    /// The centre of the spell area or trap that hits; `None`: the hit comes from the attacker.
    /// A hit with no [`Pace::volume`] names the volume of its target nearest this point
    /// ([`SimWorld::named_hit`]).
    pub(super) struck_from: Option<Position>,
    /// Where a pull of the hit's row takes a mob: the centre of the spell area that hit it
    /// ([`nw_content::player_abilities::SpellBlast`]); `None`: toward the attacker.
    pub(super) pull_to: Option<Position>,
    /// the share of its damage a shot keeps over its distance
    /// ([`nw_content::player_attacks::DamageFalloff`]). on a mob only: every retail pair that
    /// proves it has a mob as its target, so a shot at a player keeps all
    pub(super) distance_scale: f64,
    /// the base damage of the volume that hits, in place of the weapon's
    /// ([`nw_content::player_abilities::PulseBase`])
    pub(super) base_damage: Option<u32>,
}

impl Pace {
    /// A hit of the player's own attack input that is no head shot.
    pub(super) const fn of(paced: bool) -> Self {
        Self {
            paced,
            headshot: false,
            input: true,
            volume: None,
            struck_from: None,
            pull_to: None,
            distance_scale: PLAIN_DAMAGE_FACTOR,
            base_damage: None,
        }
    }

    /// The same hit on the hit volume `volume`.
    pub(super) const fn on(self, volume: Option<MetVolume>) -> Self {
        Self { volume, ..self }
    }

    /// A hit of the server's own area (an ability's spell area, a placed trap) with its
    /// centre at `centre`: no attack interval, no head shot, no count in the damage rate check.
    pub(super) const fn area(centre: Position) -> Self {
        Self {
            paced: false,
            headshot: false,
            input: false,
            volume: None,
            struck_from: Some(centre),
            pull_to: None,
            distance_scale: PLAIN_DAMAGE_FACTOR,
            base_damage: None,
        }
    }

    /// the same hit, with the base damage `base_damage` in place of the weapon's
    pub(super) const fn with_base(self, base_damage: Option<u32>) -> Self {
        Self {
            base_damage,
            ..self
        }
    }

    /// The same hit, with its pull toward `centre`.
    pub(super) const fn toward(self, centre: Position) -> Self {
        Self {
            pull_to: Some(centre),
            ..self
        }
    }
}

/// The crit chance of a hit from behind and of a head shot: a hit from behind is a crit
/// (Observed: 510 of 560 retail melee hits that could crit from behind a mob were crits); a head
/// shot does a crit's damage, marked `Headshot` and not `Crit` (Observed: no retail head shot of
/// 346 carries `Crit`; Inferred: its damage, 1.07 to 1.55 times a body shot in 6 ledgers, as a
/// crit's 1.17 to 1.62).
const CERTAIN_CRIT: f64 = 1.0;

/// What an attack sees of its target.
struct TargetView {
    position: Position,
    dead: bool,
    returning: bool,
    /// Its level, for its armor.
    level: u32,
    /// The crc32 of its vitals id, for the share of each damage type its row takes.
    vitals: Option<u32>,
    /// The sim of a ghost target; `None` when the target is here.
    owner: Option<BusId>,
}

impl SimWorld {
    /// The player of `attacker` attacks `target` with its weapon's attack `damage_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AttackRefusal`] when a check refuses the attack; nothing changes then.
    pub fn attack(
        &mut self,
        attacker: &ConnectionRef,
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Result<AttackOutcome, AttackRefusal> {
        let reach_m = self.combat.attack_reach_m + self.combat.reach_margin_m;
        self.hit(attacker, target, damage_id, Some(reach_m), now_ms)
    }

    /// The player of `attacker` hits `target` with its weapon's attack `damage_id`: `reach_m`
    /// caps the distance (`None`: the attack's homing or shot checked it); the attack interval
    /// since its last hit applies.
    pub(super) fn hit(
        &mut self,
        attacker: &ConnectionRef,
        target: u64,
        damage_id: &str,
        reach_m: Option<f32>,
        now_ms: u64,
    ) -> Result<AttackOutcome, AttackRefusal> {
        self.hit_paced(attacker, target, damage_id, reach_m, Pace::of(true), now_ms)
    }

    /// Whether player `other` is a foe of player `entity`: the two fight each other in a duel
    /// ([`super::duel`]), or they are foes in open-world PvP: both hold the PvP flag (`PvP_Flag`
    /// toggles 2525), they are of two different factions, and they are not in one group; or
    /// both hold the free-for-all flag ([`super::faction::FfaWatch`]) and are not in one group,
    /// whatever their factions.
    /// Inferred from the game's rule: the flag opens a player to the two other factions only,
    /// the free-for-all zone opens it to every player, and a group's members never hurt each
    /// other; no retail capture holds a refused hit to read the rule from. In an arena match only
    /// the match's rule holds ([`super::arena_match`]: two teams, in a round; Inferred).
    pub(super) fn pvp_foes(&self, entity: Entity, other: Entity) -> bool {
        let number = |entity: Entity| self.world.get::<Player>(entity).map(|player| player.number);
        let pair = number(entity).zip(number(other));
        if pair.is_some_and(|(first, second)| first != second && self.duels.fighting(first, second))
        {
            return true;
        }
        if pair.is_some_and(|(first, second)| self.duels.counting_down(first, second)) {
            return false;
        }
        if self.in_arena_match() {
            return number(entity)
                .zip(number(other))
                .is_some_and(|(first, second)| self.arena_foes(first, second));
        }
        // In a war's instance only the war's rule holds ([`super::war_fight`]: two sides).
        if let Some(foes) = self.war_foes(entity, other) {
            return foes;
        }
        // In an Outpost Rush match only its rule holds ([`super::outpost_rush`]: two teams).
        if let Some(foes) = self.outpost_rush_foes(entity, other) {
            return foes;
        }
        let side = |entity: Entity| {
            self.world.get::<Player>(entity).map(|player| {
                (
                    player.pvp_flagged.then_some(player.faction.faction),
                    player.ffa.flagged(),
                    player.social.group_entity_number(),
                )
            })
        };
        let (
            Some((faction, free_for_all, group)),
            Some((other_faction, other_free_for_all, other_group)),
        ) = (side(entity), side(other))
        else {
            return false;
        };
        let flagged_foes = faction
            .zip(other_faction)
            .is_some_and(|(faction, other_faction)| faction != other_faction);
        entity != other
            && (flagged_foes || (free_for_all && other_free_for_all))
            && (group.is_none() || group != other_group)
    }

    /// The PvP foes of player `entity` ([`SimWorld::pvp_foes`]) that an attack can meet, alive or
    /// on death's door, by their numbers, with their bodies.
    pub(super) fn foe_places(&mut self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        let mut query = self.world.query::<(Entity, &Player, &Body, &Vitals)>();
        query
            .iter(&self.world)
            .filter(|(_, _, _, vitals)| !vitals.is_dead())
            .filter(|(other, _, _, _)| self.pvp_foes(entity, *other))
            .map(|(_, player, body, _)| (player.number, body.motion.position(), PLAYER_CAPSULE))
            .collect()
    }

    /// Everything an attack of player `entity` can meet: the mobs ([`SimWorld::target_places`])
    /// and its PvP foes ([`SimWorld::foe_places`]), in a war the siege structures of the
    /// other side ([`SimWorld::structure_places`]), and the PvP camps
    /// ([`SimWorld::camp_places`]) and pylons ([`SimWorld::pylon_places`]) of its PvP foes, the
    /// things of its foes' spells that it can break ([`SimWorld::thing_places`]), and
    /// what an instance's level script lets it hit ([`SimWorld::gate_places`]). A mob with a hit box (a damageable
    /// structure, [`crate::mobs::HitBox`]) stands as the point of its box nearest the player
    /// ([`crate::mobs::HitBox::stand_in`]), so a homing turns and a lunge goes to its face; a
    /// swing and a shot then test the box itself ([`SimWorld::sweep`], [`SimWorld::shot_places`]).
    pub(super) fn attack_places(&mut self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        let mobs = self.target_places();
        self.places_met_by(entity, mobs)
    }

    /// `places` of the mobs with everything else that an attack of player `entity` can meet
    /// ([`SimWorld::attack_places`]).
    pub(super) fn places_met_by(
        &mut self,
        entity: Entity,
        mut places: Vec<(u64, Position, Capsule)>,
    ) -> Vec<(u64, Position, Capsule)> {
        if let Some(from) = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position())
        {
            for (mob, at, body) in &mut places {
                if let Some(hit_box) = self.mobs.hit_box(*mob) {
                    (*at, *body) = hit_box.stand_in(from);
                }
            }
            places.extend(self.gate_places(from));
        }
        places.extend(self.foe_places(entity));
        places.extend(self.structure_places(entity));
        places.extend(self.object_places());
        places.extend(self.quest_object_places(entity));
        places.extend(self.camp_places(entity));
        places.extend(self.pylon_places(entity));
        places.extend(self.thing_places(entity));
        places
    }

    /// Where the target `target` of an attack is: a mob (here or a ghost) or a player.
    pub(super) fn target_at(&mut self, target: u64) -> Option<Position> {
        if spawn_index(target).is_some() {
            return self
                .mob_states()
                .find(|(mob, _, _)| *mob == target)
                .map(|(_, at, _)| at);
        }
        let entity = self.player_by_number(target)?;
        Some(self.world.get::<Body>(entity)?.motion.position())
    }

    /// A hit on another player, a PvP foe of the attacker ([`SimWorld::pvp_foes`]; any other
    /// player is no target). The damage rolls as a hit on a mob does ([`player_hit`]: the
    /// weapon's base damage, the row's coefficient and the crit), times the open-world PvP
    /// balance of the weapon's class ([`nw_content::combat::CombatData::pvp_damage_factor`]) and
    /// the attacker's status effects; the target's worn armor takes its share against the
    /// attacker's weapon ([`SimWorld::worn_armor_share`]), its status effects their share.
    /// The target's block and dodge meet it as they meet a creature's hit ([`SimWorld::defend`]:
    /// a dodged or wholly blocked hit is a miss), then it lands as any hit on a player does
    /// ([`SimWorld::apply_hit_with`]: 3601 to the target, its death and recap), shakes the
    /// target ([`super::hit_reaction`]), and the attacker gets its 2071.
    fn pvp_hit(&mut self, pvp: PvpStrike<'_>, now_ms: u64) -> Result<AttackOutcome, AttackRefusal> {
        let PvpStrike {
            entity,
            number,
            attacker,
            from,
            target,
            row,
            reach_m,
            rated,
            base_damage,
        } = pvp;
        let target_entity = self
            .player_by_number(target)
            .ok_or(AttackRefusal::UnknownTarget)?;
        if !self.pvp_foes(entity, target_entity) {
            return Err(AttackRefusal::UnknownTarget);
        }
        let at = self
            .world
            .get::<Body>(target_entity)
            .ok_or(AttackRefusal::UnknownTarget)?
            .motion
            .position();
        if reach_m.is_some_and(|reach_m| at.horizontal_distance(from) > reach_m) {
            return Err(self.out_of_reach(entity, now_ms));
        }
        if self
            .world
            .get::<Vitals>(target_entity)
            .is_none_or(|vitals| vitals.is_dead())
        {
            return Err(AttackRefusal::TargetDead);
        }
        let (weapon, pvp_factor, gear_score) = self
            .world
            .get::<Player>(entity)
            .and_then(|player| {
                player
                    .gear
                    .as_ref()?
                    .main_weapon()
                    .map(|(item, gear_score)| (item.to_owned(), gear_score))
            })
            .and_then(|(item, gear_score)| {
                let data = &self.combat.data;
                Some((
                    *data.weapon_of_item(&item)?,
                    data.pvp_damage_factor(&item),
                    Some(gear_score),
                ))
            })
            .unwrap_or((self.bare_hands(entity), PLAIN_DAMAGE_FACTOR, None));
        let (crit_chance, crit_multiplier) = self.player_crit(entity, &weapon);
        let crit = (crit_chance, crit_multiplier);
        let attack = self.weapon_attack(entity, (&weapon, gear_score), row, crit);
        let attack = with_own_base(attack, base_damage);
        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
            vitals.last_attack_ms = Some(now_ms);
        }
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        // The attacker's passives the hit fires add to the sum of its modifiers (a crit fires
        // its own); the target's passives that a hit taken fires lower it.
        let row_key = RowKey::of(&row.table, &row.damage_id);
        // A backstab from behind the foe's body crits and fires its passives, as on a mob.
        let facing = self
            .world
            .get::<Player>(target_entity)
            .and_then(Player::body_facing);
        let aim = HitAim {
            behind: row.backstab && self.stands_behind(entity, facing, at),
            ..HitAim::default()
        };
        let hit_triggers: Vec<Trigger> = std::iter::once(Trigger::Hit)
            .chain(aim.triggers())
            .collect();
        let mods = self.passive_hit_mods(entity, target, &hit_triggers, Some(row_key), now_ms);
        let armor_share = rent_share(
            self.worn_armor_share(target, number, row.category),
            self.player_armor_scale(target_entity, row.category) * mods.armor_scale(aim),
            row.category,
        );
        let attack = PlayerAttack {
            crit_chance: if aim.behind {
                CERTAIN_CRIT
            } else {
                (attack.crit_chance + mods.crit_chance).clamp(0.0, 1.0)
            },
            crit_multiplier: attack.crit_multiplier + mods.crit_damage,
            ..attack
        };
        let crit = attack.rolls_crit(&mut self.dice);
        let crit_mods = if crit {
            self.passive_hit_mods(entity, target, &[Trigger::Crit], Some(row_key), now_ms)
        } else {
            HitMods::default()
        };
        let modifier = self.equip_load_damage(entity)
            + mods.dealt_share_for(aim)
            + crit_mods.dealt_share_for(aim);
        let taken_triggers: Vec<Trigger> = std::iter::once(Trigger::HitTaken)
            .chain(crit.then_some(Trigger::CritTaken))
            .collect();
        let taken = self.passive_hit_mods(
            target_entity,
            number,
            &taken_triggers,
            Some(row_key),
            now_ms,
        );
        let attack = PlayerAttack {
            crit_multiplier: taken.crit_multiplier_taken(attack.crit_multiplier),
            ..attack
        };
        let mut hit = player_hit(&attack, crit, modifier, armor_share);
        let scale = pvp_factor * taken.taken_scale() * self.player_hit_scale(entity, target, tag);
        // A hit of a few thousand points.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a scaled hit stays a few thousand points"
        )]
        {
            hit.amount = (f64::from(hit.amount) * scale).round() as u32;
        }
        // The ceiling and the damage rate of a hit on a mob hold for a hit on a player too: a
        // weapon's and an ability's ([`SimWorld::checked_hit`]).
        hit.amount = self.checked_hit(
            entity,
            target,
            (&attack, self.combat.min_attack_interval_ms),
            (hit.amount, rated),
            now_ms,
        );
        let stability = self.block_stability(target_entity);
        // A player's hit on a player shakes it by the row's base `PowerLevel` and `HitStun`
        // (Inferred: the client reads the base column for a target that is no creature, as it
        // does for a creature's hit on a player; no PvP reaction was captured), and its block
        // takes the attacker weapon's block stamina as a creature's hit does.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a block stamina of a few dozen points and a stagger of a few hundred"
        )]
        let style = MobHitStyle {
            tag,
            affixes: hit_affixes(row.affix),
            damage_scale: PLAIN_DAMAGE_FACTOR,
            ammo: PLAIN_DAMAGE_FACTOR,
            block_stamina: (row.block_stamina(&weapon, stability) * mods.block_stamina_scale())
                as f32,
            block_stamina_raise: 0.0,
            row: Some(row_key),
            ranged: false,
            beam: false,
            effect: None,
            thing: None,
            blockable: row.blockable,
            spares_downed: false,
            category: row.category,
            power_level: mods.power_level.unwrap_or(row.power_level),
            hit_stun: row.hit_stun,
            stagger: row.stagger(&weapon) as f32,
            breakout: row.stun_breakout as f32,
            forced: row.forced,
        };
        let Some((amount, guard)) = self.defend(
            target_entity,
            (target, number),
            (hit.amount, Some(row_key)),
            style.blow(),
            now_ms,
        ) else {
            return Ok(AttackOutcome::Missed);
        };
        hit.amount = amount;
        let outcome = self
            .apply_hit_with(target, number, hit.amount, 0, now_ms, Some(&style))
            .ok_or(AttackRefusal::TargetDead)?;
        self.player_hit_effects_taken(
            target_entity,
            number,
            (Some(row_key), mods.effects.as_deref()),
            hit.amount,
        );
        self.shake(
            target_entity,
            number,
            (
                Blow {
                    critical: crit,
                    ..style.blow()
                },
                guard,
            ),
            Some(&outcome),
            now_ms,
        );
        let killed = matches!(outcome, AttackOutcome::Killed { .. });
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.combat.hit(now_ms, killed);
        }
        self.duel_hit(number, target);
        let triggers: Vec<Trigger> = [
            Some(Trigger::Hit),
            hit.crit.then_some(Trigger::Crit),
            killed.then_some(Trigger::Kill),
            killed.then_some(Trigger::Executed),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.run_passives(
            (entity, target),
            &triggers,
            (Some(row_key), hit.amount),
            now_ms,
        );
        self.run_passives(
            (target_entity, number),
            &taken_triggers,
            (Some(row_key), hit.amount),
            now_ms,
        );
        let item = DamageItem {
            tag,
            amount: amount_of(hit.amount),
            scale: (1.0 - armor_share) as f32,
        };
        self.send_reliable(
            attacker.clone(),
            &ServerMessage::DamageDealt(DamageDealtMsg::melee(
                number, target, item, hit.crit, killed,
            )),
        );
        Ok(outcome)
    }

    /// As [`SimWorld::hit`]; the attack interval applies only when `pace` is paced (a second
    /// target of one swing is not a second attack), and a head shot does a crit's damage.
    pub(super) fn hit_paced(
        &mut self,
        attacker: &ConnectionRef,
        target: u64,
        damage_id: &str,
        reach_m: Option<f32>,
        pace: Pace,
        now_ms: u64,
    ) -> Result<AttackOutcome, AttackRefusal> {
        let paced = pace.paced;
        let entity = *self
            .by_connection
            .get(attacker)
            .ok_or(AttackRefusal::NotInWorld)?;
        let number = self
            .world
            .get::<Player>(entity)
            .ok_or(AttackRefusal::NotInWorld)?
            .number;
        let position = self
            .world
            .get::<Body>(entity)
            .ok_or(AttackRefusal::NotInWorld)?
            .motion
            .position();
        let vitals = *self
            .world
            .get::<Vitals>(entity)
            .ok_or(AttackRefusal::NotInWorld)?;
        if vitals.health.is_dead() {
            return Err(AttackRefusal::Dead);
        }
        if let Some(outcome) = self.structure_hit((entity, number), target, damage_id, now_ms) {
            return outcome;
        }
        if let Some(outcome) = self.object_hit(attacker, number, target, damage_id, now_ms) {
            return outcome;
        }
        if let Some(outcome) = self.gate_hit(attacker, number, target, damage_id, now_ms) {
            return outcome;
        }
        if let Some(outcome) = self.quest_object_hit(entity, number, target, now_ms) {
            return outcome;
        }
        if let Some(outcome) = self.camp_hit((entity, number, attacker), target, damage_id, now_ms)
        {
            return outcome;
        }
        if let Some(outcome) = self.pylon_hit((entity, number, attacker), target, damage_id, now_ms)
        {
            return outcome;
        }
        if let Some(outcome) = self.thing_hit((entity, number, attacker), target, damage_id, now_ms)
        {
            return outcome;
        }
        if self
            .mobs
            .tree(target)
            .is_some_and(|mind| mind.spares(number))
        {
            return Err(AttackRefusal::OwnSide);
        }
        if spawn_index(target).is_none() {
            let row = self
                .hit_row(entity, target, damage_id, now_ms)
                .ok_or(AttackRefusal::NotWeaponAttack)?;
            if paced {
                self.check_pace(entity, &vitals, now_ms)?;
            }
            let pvp = PvpStrike {
                entity,
                number,
                attacker,
                from: position,
                target,
                row: &row,
                reach_m,
                rated: pace.input,
                base_damage: pace.base_damage,
            };
            return self.pvp_hit(pvp, now_ms);
        }
        let view = self
            .target_view(target)
            .ok_or(AttackRefusal::UnknownTarget)?;
        if view.dead {
            return Err(AttackRefusal::TargetDead);
        }
        if view.returning {
            return Err(AttackRefusal::Returning);
        }
        let row = self
            .hit_row(entity, target, damage_id, now_ms)
            .ok_or(AttackRefusal::NotWeaponAttack)?;
        if reach_m.is_some_and(|reach_m| view.position.horizontal_distance(position) > reach_m) {
            return Err(self.out_of_reach(entity, now_ms));
        }
        if paced {
            self.check_pace(entity, &vitals, now_ms)?;
        }
        // The weapon in the hand, else the config's; its gear score sets the armor share.
        let held = self.held_weapon(entity);
        let outcome = self.strike(
            Strike {
                entity,
                number,
                attacker,
                target,
                view: &view,
                held,
                row: &row,
                headshot: pace.headshot,
                volume: pace.volume,
                struck_from: pace.struck_from,
                rated: pace.input,
                base_damage: pace.base_damage,
                pull_to: pace.pull_to,
                distance_scale: pace.distance_scale,
            },
            now_ms,
            |amount, crit, killed, scale| {
                let item = DamageItem {
                    tag: row.damage_type.unwrap_or(HIT_TAG),
                    amount,
                    scale,
                };
                DamageDealtMsg::melee(number, target, item, crit, killed)
            },
        )?;
        Ok(outcome)
    }

    /// The row of a hit of player `entity` with damage row `damage_id` on `target` at `now_ms`,
    /// or the row one of its abilities puts in its place (`DamageTableRowOverride`).
    fn hit_row(
        &self,
        entity: Entity,
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<AttackRow> {
        let data = &self.combat.data;
        let row = data.attack(damage_id)?;
        let key = RowKey::of(&row.table, &row.damage_id);
        let instead = self
            .passive_hit_mods(entity, target, &[Trigger::Hit], Some(key), now_ms)
            .row;
        let row = instead.and_then(|id| data.attack(&id)).unwrap_or(row);
        Some(row.clone())
    }

    /// The refusal of an attack of player `entity` at `now_ms` on a target out of reach, counted
    /// for its flag score.
    fn out_of_reach(&mut self, entity: Entity, now_ms: u64) -> AttackRefusal {
        self.note_suspect(
            entity,
            Suspect::AttackOutOfReach,
            || serde_json::Value::Null,
            now_ms,
        );
        AttackRefusal::OutOfReach
    }

    /// Refuses an attack of player `entity` at `now_ms` that comes sooner than the attack
    /// interval after the last one of `vitals`, and counts the refusal for its flag score.
    fn check_pace(
        &mut self,
        entity: Entity,
        vitals: &Vitals,
        now_ms: u64,
    ) -> Result<(), AttackRefusal> {
        let too_fast = vitals
            .last_attack_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < self.combat.min_attack_interval_ms);
        if !too_fast {
            return Ok(());
        }
        self.note_suspect(
            entity,
            Suspect::AttackTooFast,
            || serde_json::Value::Null,
            now_ms,
        );
        Err(AttackRefusal::TooFast)
    }

    /// the ammo's damage factor on a hit of `row` with `weapon`, on a mob or a player (the
    /// latter Inferred)
    fn shot_damage(&self, weapon: &WeaponRow, row: &AttackRow) -> f64 {
        let shot = self
            .content
            .passive_abilities
            .hit(RowKey::of(&row.table, &row.damage_id))
            .is_some_and(HitTraits::takes_ammo);
        if shot {
            weapon.shot_damage
        } else {
            PLAIN_DAMAGE_FACTOR
        }
    }

    /// the attack of `row` with `weapon` at its gear score, with the crit chance and multiplier `crit`
    pub(super) fn weapon_attack(
        &self,
        entity: Entity,
        (weapon, gear_score): (&WeaponRow, Option<u32>),
        row: &AttackRow,
        (crit_chance, crit_multiplier): (f64, f64),
    ) -> PlayerAttack {
        PlayerAttack {
            base_damage: weapon.base_damage * gear_score.map_or(1.0, weapon_damage_scale),
            coefficient: row.coefficient * self.shot_damage(weapon, row),
            scaling: self.damage_scaling(entity, weapon),
            can_crit: row.can_crit,
            crit_chance,
            crit_multiplier,
        }
    }

    /// the share of a hit of `category` with `held` that the armor of a creature of `level` takes
    pub(super) fn level_armor_share(
        &self,
        held: Option<(WeaponRow, u32)>,
        level: u32,
        category: DamageCategory,
    ) -> f64 {
        held.zip(self.combat.data.level(level))
            .map_or(self.combat.armor_share, |((_, gear_score), level)| {
                armor_share(mob_armor(level, category), gear_score)
            })
    }

    /// Lands one hit of `strike` at `now_ms`: rolls the damage of its weapon (else the config's)
    /// and row against the target's level, applies it here or sends it to the target's sim, and
    /// tells the attacker with the message `dealt` makes of the amount, the crit, the kill and the
    /// share of the damage the armor let through. A mob that absorbs hits (Thorpe in his
    /// intermission) takes none. A mob of this sim whose block is up stops a blockable hit from
    /// its front ([`SimWorld::mob_blocks`]): its `BlockDamageMitigation` share of the hit goes
    /// (all of it in every retail row), the hit takes stamina from its guard, and the attacker
    /// gets the hit marked `Resisted` (retail: 3,315 of 4,586 such hits, 0 damage).
    fn strike(
        &mut self,
        strike: Strike<'_>,
        now_ms: u64,
        dealt: impl Fn(f32, bool, bool, f32) -> DamageDealtMsg,
    ) -> Result<AttackOutcome, AttackRefusal> {
        let Strike {
            entity,
            number,
            attacker,
            target,
            view,
            held,
            row,
            headshot,
            volume,
            struck_from,
            rated,
            base_damage,
            pull_to,
            distance_scale,
        } = strike;
        let weapon = held.map_or_else(|| self.bare_hands(entity), |(weapon, _)| weapon);
        let plain_share = self.level_armor_share(held, view.level, row.category);
        // The mob's rend effects lower its armor (`PhysicalArmor`, `ElementalArmor`).
        let rend = self.mob_effects.get(&target).map_or(1.0, |effects| {
            effects.armor_scale(
                &self.content.status_effects,
                row.category != DamageCategory::Elemental,
            )
        });
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        // The mob's vitals row takes more or less of the damage type (`WKN*`, `ABS*`).
        let vitals_share = view
            .vitals
            .and_then(|vitals| self.combat.data.mob_type(vitals))
            .map_or(1.0, |kind| kind.taken_share(tag));
        let row_key = RowKey::of(&row.table, &row.damage_id);
        let aim = HitAim {
            headshot: headshot && row.headshot,
            behind: row.backstab
                && self.stands_behind(entity, self.mobs.facing(target), view.position),
            legshot: volume.is_some_and(|volume| volume.legshot)
                && self
                    .content
                    .passive_abilities
                    .hit(row_key)
                    .is_some_and(|hit| hit.ranged),
        };
        // The passives that the hit fires change its crit before the roll.
        let hit_triggers: Vec<Trigger> = std::iter::once(Trigger::Hit)
            .chain(aim.triggers())
            .collect();
        let mods = self.passive_hit_mods(entity, target, &hit_triggers, Some(row_key), now_ms);
        let armor_share = rent_share(plain_share, rend * mods.armor_scale(aim), row.category);
        let (crit_chance, crit_multiplier) = self.player_crit(entity, &weapon);
        let (crit_chance, crit_multiplier) = (
            if aim.headshot || aim.behind {
                CERTAIN_CRIT
            } else {
                crit_chance + mods.crit_chance
            },
            crit_multiplier + mods.crit_damage,
        );
        let gear_score = held.map(|(_, gear_score)| gear_score);
        let crit = (crit_chance, crit_multiplier);
        let attack = self.weapon_attack(entity, (&weapon, gear_score), row, crit);
        let attack = with_own_base(attack, base_damage);
        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
            vitals.last_attack_ms = Some(now_ms);
        }
        if view.owner.is_none() && self.mobs.absorbing(target, now_ms) {
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.combat.hit(now_ms, false);
            }
            let absorbed = DamageDealtMsg::absorbed(number, target);
            let absorbed = self.named_hit(absorbed, (entity, target), (volume, struck_from));
            self.send_reliable(attacker.clone(), &ServerMessage::DamageDealt(absorbed));
            self.show_immune(number, target);
            return Ok(AttackOutcome::Hit { target, amount: 0 });
        }
        let rolled_crit = attack.rolls_crit(&mut self.dice);
        // A head shot does a crit's damage without being a crit.
        let crit = rolled_crit && !aim.headshot;
        // The passives the hit fires add to the sum of its modifiers (a crit fires its own),
        // with the share of the attacker's equip load.
        let crit_mods = if crit {
            self.passive_hit_mods(entity, target, &[Trigger::Crit], Some(row_key), now_ms)
        } else {
            HitMods::default()
        };
        let modifier = self.equip_load_damage(entity)
            + mods.dealt_share_for(aim)
            + crit_mods.dealt_share_for(aim);
        let mut hit = player_hit(&attack, rolled_crit, modifier, armor_share);
        hit.crit = crit;
        let block = (view.owner.is_none() && row.blockable)
            .then(|| self.mob_blocks(entity, target))
            .flatten();
        let guard = block.and_then(|_| {
            // A few dozen stamina points.
            let loss = (row.block_stamina(&weapon, NO_BLOCK_STABILITY) * mods.block_stamina_scale())
                as f32;
            self.mobs.guard_hit(target, loss, now_ms)
        });
        if let Some(blocked) = block {
            tracing::debug!(
                mob = target,
                attacker = number,
                mitigation = blocked.mitigation,
                guard = ?guard,
                "mob block takes the hit"
            );
        }
        // A hit the block did not take lowers the stamina of a mob whose grit is on; a mob of
        // another sim takes it there ([`Hit::stagger_milli`]).
        // Stagger of about a hundred points.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "stagger of about a hundred"
        )]
        let stagger = row.stagger(&weapon) as f32;
        if block.is_none() && view.owner.is_none() {
            self.grit_hit(target, number, stagger, now_ms);
        }
        // The status effects of the player and of the mob scale the hit (`Dmg*`, `Abs*`), and so
        // do the abilities the mob's effects equip.
        let mob_taken = if view.owner.is_none() {
            self.mob_taken_scale((target, entity), Some(row_key), now_ms)
        } else {
            1.0
        };
        let effects_scale = self.player_hit_scale(entity, target, tag) * mob_taken;
        let through = block.map_or(1.0, |guard| f64::from(1.0 - guard.mitigation));
        // A hit of a few thousand points.
        hit.amount =
            (f64::from(hit.amount) * vitals_share * effects_scale * through * distance_scale)
                .round() as u32;
        hit.amount = self.checked_hit(
            entity,
            target,
            (&attack, self.combat.min_attack_interval_ms),
            (hit.amount, rated),
            now_ms,
        );
        // Threat of a few thousand points.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a scaled threat stays a few thousand points"
        )]
        let threat = (row.threat.saturating_add(u64::from(hit.amount)) as f64
            * row.threat_multiplier
            * mods.threat_scale())
        .round() as u64;
        let outcome = match &view.owner {
            None => {
                let style = MobHitStyle {
                    row: Some(row_key),
                    ..MobHitStyle::PLAIN
                };
                self.apply_hit_with(target, number, hit.amount, threat, now_ms, Some(&style))
                    .ok_or_else(|| self.refused_hit(target, number))?
            }
            Some(owner) => AttackOutcome::Remote(self.remote_hit(
                owner.clone(),
                (target, number),
                (hit.amount, threat),
                RemoteBlow::Player { stagger },
            )),
        };
        let killed = matches!(outcome, AttackOutcome::Killed { .. });
        // The hit fills the attacker's heart rune: the row's `AttackRuneCharge`, or
        // `AttackBlockedRuneCharge` when the mob's block takes it.
        let points = if block.is_some() {
            row.rune_charge.attack_blocked
        } else {
            row.rune_charge.attack
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            // A charge of some points.
            #[allow(clippy::cast_possible_truncation, reason = "charge points up to 100")]
            player.abilities.charge.gain(points as f32);
        }
        if matches!(
            outcome,
            AttackOutcome::Hit { .. } | AttackOutcome::Killed { .. }
        ) && let Some(from) = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position())
        {
            let blow = self.mob_hit((target, from), row, (block.is_some(), hit.crit), now_ms);
            self.mob_timelines.hurt(target, blow);
        }
        if matches!(outcome, AttackOutcome::Hit { .. }) {
            if view.owner.is_none() && block.is_none() {
                self.run_mob_hit_taken((target, entity), (Some(row_key), hit.amount), now_ms);
                self.player_hit_effects(
                    target,
                    number,
                    (row_key, mods.effects.as_deref()),
                    hit.amount,
                );
            }
            if view.owner.is_none() {
                if let Some(taunt) = row.taunt {
                    self.taunt_mob(target, (entity, number), taunt, now_ms);
                }
                let pull_m = row.impact.of_hit(block.is_some(), hit.crit).pull_m();
                self.pull_mob(entity, target, pull_m, pull_to);
            }
        }
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.combat.hit(now_ms, killed);
        }
        let triggers: Vec<Trigger> = [
            Some(Trigger::Hit),
            hit.crit.then_some(Trigger::Crit),
            killed.then_some(Trigger::Kill),
            killed.then_some(Trigger::Executed),
            block.map(|_| Trigger::BlockedHit),
            (guard == Some(GuardHit::Broken)).then_some(Trigger::TargetBlockBreak),
        ]
        .into_iter()
        .flatten()
        .chain(aim.triggers())
        .collect();
        self.run_passives(
            (entity, target),
            &triggers,
            (Some(row_key), hit.amount),
            now_ms,
        );
        let message = dealt(
            amount_of(hit.amount),
            hit.crit,
            killed,
            ((1.0 - armor_share) * vitals_share) as f32,
        );
        let message = if block.is_some() {
            message.resisted()
        } else {
            message
        };
        let message = if aim.headshot {
            message.headshot()
        } else {
            message
        };
        // A head shot names the volume it met only when that volume is a head shot one.
        let message = if aim.headshot && !volume.is_some_and(|volume| volume.headshot) {
            message
        } else {
            self.named_hit(message, (entity, target), (volume, struck_from))
        };
        self.send_reliable(attacker.clone(), &ServerMessage::DamageDealt(message));
        Ok(outcome)
    }

    /// `message` of a hit of player `entity` on `target`, on the hit volume it met. A hit that
    /// met none (an area hit, a pellet) names the volume of the target nearest the point it
    /// comes from, `struck_from` or else where the player stands: the client draws the damage
    /// number of a mob at the volume the hit names, so the torso of a beast without one shows
    /// none (VM 2026-12-27 20:24:51 and 20:24:53, client trace pid 20087: hammer Q and R on a
    /// jungle lion named the torso, no number; retail area hits on beasts name their volumes,
    /// capture `fc9392be8a1b1b73`). Which of them retail names is Unknown; the nearest is ours.
    fn named_hit(
        &self,
        message: DamageDealtMsg,
        (entity, target): (Entity, u64),
        (volume, struck_from): (Option<MetVolume>, Option<Position>),
    ) -> DamageDealtMsg {
        let volume = volume.or_else(|| {
            let from = struck_from.or_else(|| {
                let body = self.world.get::<Body>(entity)?;
                Some(body.motion.position())
            })?;
            self.volume_at(target, from)
        });
        match volume {
            Some(volume) => message.on_volume(volume.name_crc),
            None => message,
        }
    }

    /// A hit of the taunt row `taunt` of player `entity` (`number`), whose taunts are active, on mob
    /// `mob` of this sim at `now_ms`: the mob holds [`TAUNT_EFFECT`] for the row's time and goes for
    /// the player that long. A mob whose effects take that time away (`AI_Taunt_Immunity`:
    /// `Taunt=-1.0`) is not taunted.
    fn taunt_mob(
        &mut self,
        mob: u64,
        (entity, number): (Entity, u64),
        taunt: TauntRow,
        now_ms: u64,
    ) {
        let active = self
            .world
            .get::<Player>(entity)
            .is_some_and(|player| player.standing.taunts);
        if !active {
            return;
        }
        let effect = lowercase_crc32(TAUNT_EFFECT);
        let application = Application {
            duration_ms: Some(taunt.duration_ms),
            ..self.given_by(number, effect)
        };
        let content = Arc::clone(&self.content);
        let server_ms = self.server_ms;
        let effects = self.mob_effects.entry(mob).or_default();
        effects.add(&content.status_effects, effect, application, server_ms);
        let left_ms = effects
            .ends_ms(effect)
            .map_or(0, |ends_ms| ends_ms.saturating_sub(server_ms));
        if left_ms > 0 {
            let threat = (taunt.least_threat, taunt.boost);
            self.mobs
                .taunt(mob, number, threat, now_ms.saturating_add(left_ms));
        }
    }

    /// Mob `mob` of this sim goes up to `metres` over the floor toward `centre`, the centre of
    /// the spell area that pulled it, and stops there; with no `centre`, toward player `entity`
    /// that pulled it, and stops where its body meets the player's
    /// ([`nw_content::combat::ImpactRow`]). Inferred: a pull does not carry a mob through its
    /// puller (Reap's pulls end a metre or less in front of the player from the far end of its
    /// pull capsule), and an area's pull gathers its mobs at its centre (the Gravity Well
    /// vortex's `GreatAxe_GravityWell_Vortex`, 7 m in a 4 m area).
    fn pull_mob(&mut self, entity: Entity, mob: u64, metres: f64, centre: Option<Position>) {
        if metres <= 0.0 {
            return;
        }
        let Some(at) = self.mobs.get(mob).map(|state| state.position) else {
            return;
        };
        let (to, room_m) = match centre {
            Some(centre) => (centre, at.horizontal_distance(centre)),
            None => {
                let Some(to) = self
                    .world
                    .get::<Body>(entity)
                    .map(|body| body.motion.position())
                else {
                    return;
                };
                let capsule = self.mobs.capsule(mob);
                let touch_m = PLAYER_CAPSULE.radius_m + capsule.radius_m;
                let near = capsule.nearest(self.mobs.body_centre(mob, at), to);
                (to, near.horizontal_distance(to) - touch_m)
            }
        };
        // A pull of a few metres.
        #[allow(clippy::cast_possible_truncation, reason = "a pull of a few metres")]
        let pull_m = (metres as f32).min(room_m);
        if pull_m <= 0.0 {
            return;
        }
        let landed = self.mobs.pull(mob, to, pull_m, &*self.mob_ground);
        tracing::debug!(mob, metres = pull_m, ?landed, "mob pulled");
    }

    /// Whether player `entity` stands behind a body at `at` facing `facing` ([`HitSide::of`];
    /// an Unknown facing, as of a mob of another sim: not from behind).
    fn stands_behind(&self, entity: Entity, facing: Option<f32>, at: Position) -> bool {
        self.world
            .get::<Body>(entity)
            .is_some_and(|body| HitSide::of(at, facing, body.motion.position()) == HitSide::Back)
    }

    /// The guard stamina of mob `mob` of this sim in whole segments of its guard's max
    /// ([`nw_messages::stamina_segments`]), when it has a guard: its card and its states carry
    /// it as ALC child 44, from which the client draws the guard bar.
    pub(super) fn guard_segments(&self, mob: u64) -> Option<u8> {
        let guard = self.mobs.guard(mob)?;
        let stamina = self.mobs.guard_stamina(mob)?;
        Some(nw_messages::stamina_segments(stamina, guard.stamina_max))
    }

    /// The guard of mob `mob` of this sim when its block is up and stops some of a hit
    /// ([`MobGuard::blocks`]), and player `entity` stands in front of it (Inferred: the half in
    /// front of its facing; retail let 1,243 hits through raised mob blocks, and which side
    /// they came from is Unknown).
    fn mob_blocks(&self, entity: Entity, mob: u64) -> Option<MobGuard> {
        if !self.mobs.blocking(mob) {
            return None;
        }
        let guard = self.mobs.guard(mob).filter(MobGuard::blocks)?;
        let from = self.world.get::<Body>(entity)?.motion.position();
        let at = self.mobs.get(mob)?.position;
        let yaw = self.mobs.facing(mob)?;
        let (forward_x, forward_y) = (-yaw.sin(), yaw.cos());
        let in_front = forward_x * (from.x - at.x) + forward_y * (from.y - at.y) >= 0.0;
        in_front.then_some(guard)
    }

    /// The player of `shooter` fires the spread shot `request` at `now_ms` with the spread-shot
    /// weapon it wears (ranged note): the answer goes to the shooter at once, then each pellet that
    /// hit a living mob or a PvP foe lands as one hit. The client only names the targets: the
    /// script of the player on this server must fire the shot too ([`SpreadShots`]; a request
    /// that comes first waits for it), and each target must be where the shot can go from the
    /// player's own body and look ([`SpreadReach`]). The script's own step takes the shell
    /// (`ConsumeLoadedAmmo`), the request takes none. The
    /// answer names the radb shot of the clip the client fired ([`BasicAttack::ranged_attack`]):
    /// an Azoth Shrapnel Blast's while its strike plays, as its strike picked it by the upgrades
    /// the player holds ([`Vitals::shrapnel_blast`]); else the primary shot clip's whose
    /// condition holds ([`PrimaryShotFacts`]: the Nine effect by the pellets, the aim by the
    /// script runner's tags, the target lock by the newest input). The pellets reach as far as
    /// that clip's shot.
    pub fn spreadshot(
        &mut self,
        shooter: &ConnectionRef,
        request: &SpreadshotRequestMsg,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let refused = |refusal| vec![Err(refusal)];
        let Some(entity) = self.by_connection.get(shooter).copied() else {
            return refused(AttackRefusal::NotInWorld);
        };
        let (Some(player), Some(body), Some(vitals)) = (
            self.world.get::<Player>(entity),
            self.world.get::<Body>(entity),
            self.world.get::<Vitals>(entity),
        ) else {
            return refused(AttackRefusal::NotInWorld);
        };
        if vitals.health.is_dead() {
            return refused(AttackRefusal::Dead);
        }
        let last_shot_frame = vitals.last_shot_frame;
        let target_locked = vitals.target_locked;
        let shrapnel_blast = vitals.shrapnel_blast;
        let number = player.number;
        let position = body.motion.position();
        let Some(look) = player.view else {
            return refused(AttackRefusal::NoAim);
        };
        let data = Arc::clone(&self.combat.data);
        let held = player.gear.as_ref().and_then(|gear| {
            let (item, gear_score) = gear.main_weapon()?;
            let weapon = *data.weapon_of_item(item)?;
            weapon.spread_shot.then_some((weapon, gear_score))
        });
        // The client's frame time as the script runner took it: the gap counts its frames.
        let frame_s = player.slayer.newest_frame_s();
        let Some(held) = held else {
            return refused(AttackRefusal::NotWeaponAttack);
        };
        // The fired clip's damage row, range and radb shot (the answer's config), and the fewest
        // records from the primary shot before. A blast: its clips' row and the shot of the clip
        // its strike picked ([`Vitals::shrapnel_blast`]); its ability's cooldown spaces the
        // blasts, and the primary shot's gap does not hold it (retail: 291 of 700 blasts came
        // less than 23 records after a primary shot, the soonest 5). A primary shot: the clip
        // whose condition holds for the request's facts ([`PrimaryShotFacts`]; the plain hip
        // clip fires `BlunderbussPrimaryFire_Spread`, 14 m, with `Blunderbuss_Primary_Attack`),
        // and the hip fire's next attack's start in the client's frames ([`shot_records`]).
        let shot = match shrapnel_blast {
            Some(blast) => data
                .attack(SHRAPNEL_DAMAGE_ROW)
                .map(|row| (row, blast.range_m, blast.config, None)),
            None => data.stance(held.0.stance).and_then(|stance| {
                let facts = PrimaryShotFacts {
                    tags: player.slayer.script_tags(),
                    nine: request.pellets.len() == EIGHT_PELLETS,
                    lock: target_locked,
                };
                let fired = facts.fired(stance)?;
                let AttackHit::HitScan { range_m, .. } = fired.hit else {
                    return None;
                };
                Some((
                    data.attack(&fired.damage_row)?,
                    range_m,
                    fired.ranged_attack?,
                    Some(shot_records(stance.attack(AttackKind::Light)?, frame_s)),
                ))
            }),
        };
        let Some((row, range_m, config, fewest_records)) = shot else {
            return refused(AttackRefusal::NotWeaponAttack);
        };
        if let Some(fewest) = fewest_records
            && last_shot_frame
                .is_some_and(|last| u64::from(request.frame.wrapping_sub(last)) < fewest)
        {
            self.note_suspect(
                entity,
                Suspect::AttackTooFast,
                || serde_json::Value::Null,
                now_ms,
            );
            return refused(AttackRefusal::TooFast);
        }
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return refused(AttackRefusal::NotInWorld);
        };
        if !player.spread.take(request, now_ms) {
            return Vec::new();
        }
        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
            // The blast fired its one shot; the next primary shot counts from a primary shot.
            if shrapnel_blast.is_some() {
                vitals.shrapnel_blast = None;
            } else {
                vitals.last_shot_frame = Some(request.frame);
            }
        }
        // The shooter and every player that sees it get the shot (Observed: retail's 2570 is in
        // 104 ledgers, its request 2719 in 25: the others are remote shooters' shots). The server
        // makes no projectile entity for a spread shot: a primary shot's radb shots are hit
        // scans; whether retail makes entities for a blast's (`m_isHitScan` 0) is Unknown.
        let processed = ServerMessage::SpreadshotProcessed(SpreadshotProcessedMsg {
            request: request.clone(),
            damage: lowercase_crc32(&row.damage_id),
            config,
        });
        self.send_reliable(shooter.clone(), &processed);
        for viewer in self.seers_of(entity) {
            self.send_reliable(viewer, &processed);
        }
        let reach = SpreadReach {
            from: position,
            line: AimLine {
                yaw: look.yaw,
                pitch: look.pitch,
            },
            range_m,
            spread_per_m: if shrapnel_blast.is_some() {
                BLAST_SPREAD_PER_M
            } else {
                PRIMARY_SPREAD_PER_M
            },
        };
        let mut results =
            self.pellets_on_objects(shooter, request, (&row.damage_id, &reach), now_ms);
        for object in self.quest_objects_of_pellets(entity, request, &reach) {
            results.push(self.hit_paced(
                shooter,
                object,
                &row.damage_id,
                None,
                Pace::of(false),
                now_ms,
            ));
        }
        let places = self.attack_places(entity);
        let body_of = |target: u64| {
            places
                .iter()
                .find(|(number, _, _)| *number == target)
                .map_or(PLAYER_CAPSULE, |(_, _, body)| *body)
        };
        let foes = self.foe_places(entity);
        let on_bodies: Vec<Result<AttackOutcome, AttackRefusal>> = request
            .pellet_targets()
            .into_iter()
            .map(|target| {
                if let Some((_, at, body)) = foes.iter().find(|(foe, _, _)| *foe == target) {
                    if !reach.meets(&*self.ground, *at, *body) {
                        return Err(self.out_of_reach(entity, now_ms));
                    }
                    let pace = Pace::of(false);
                    return self.hit_paced(shooter, target, &row.damage_id, None, pace, now_ms);
                }
                if spawn_index(target).is_none() {
                    return Err(AttackRefusal::UnknownTarget);
                }
                let view = self
                    .target_view(target)
                    .ok_or(AttackRefusal::UnknownTarget)?;
                if view.dead {
                    return Err(AttackRefusal::TargetDead);
                }
                if view.returning {
                    return Err(AttackRefusal::Returning);
                }
                if !reach.meets(&*self.ground, view.position, body_of(target)) {
                    return Err(self.out_of_reach(entity, now_ms));
                }
                self.strike(
                    Strike {
                        entity,
                        number,
                        attacker: shooter,
                        target,
                        view: &view,
                        held: Some(held),
                        row,
                        headshot: false,
                        volume: None,
                        struck_from: None,
                        rated: true,
                        base_damage: None,
                        pull_to: None,
                        distance_scale: PLAIN_DAMAGE_FACTOR,
                    },
                    now_ms,
                    |amount, crit, killed, scale| {
                        DamageDealtMsg::pellet(number, target, amount, scale, crit, killed)
                    },
                )
            })
            .collect();
        results.extend(on_bodies);
        results
    }

    /// The hit and death messages since the last call.
    pub fn take_messages(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.combat_messages)
    }

    /// Queues `message` for `connection`, reliable on the message channel.
    pub(super) fn send_reliable(&mut self, connection: ConnectionRef, message: &ServerMessage) {
        match message.envelope() {
            Ok(envelope) => self.combat_messages.push(Outgoing {
                connection,
                channel: MESSAGE_CHANNEL,
                reliable: true,
                envelopes: vec![envelope],
            }),
            Err(error) => tracing::error!(%error, "combat message not encoded"),
        }
    }

    /// The player `number` uses the item of its quick slot `quick_slot` (a paperdoll slot,
    /// [`slot::QUICK_SLOTS`]) at `now_ms`. A healing potion is
    /// drunk unless the slot is empty, holds a disabled item (`javelin.disabled-item-classes`),
    /// or the item's cooldown runs (xp-potion-exit note, section 2.5): one less in the slot, the
    /// cooldown, the heal (`health` + `health share` x max, at most to the max) and the heal's
    /// visual script, without a heal number (retail `newchar-linux-2026-09-12`: the 608 at
    /// 517.215 s and the health 548.35 to 865.59 at 517.231 s, no 4298 in the whole ledger; a
    /// 4298 tells a healer of another player). Another consumable (food: live 2026-10-29, the
    /// light ration gave no buff from the quick slot) is used as from the bag
    /// ([`SimWorld::consume`]).
    pub(super) fn drink(&mut self, number: u64, quick_slot: u32, now_ms: u64, server_ms: u64) {
        let Some(entity) = self.player_by_number(number) else {
            return;
        };
        let worn = self
            .world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref()?.worn_item(quick_slot))
            .map(str::to_owned);
        // Food and other consumables that do not heal at once take effect as a use from the bag.
        if let Some(item) = worn
            && self.combat.data.heal_of_item(&item).is_none()
        {
            self.consume(
                entity,
                number,
                &item,
                super::item_calls::UsedFrom::Worn(quick_slot),
                now_ms,
            );
            return;
        }
        let data = Arc::clone(&self.combat.data);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let player = &mut *player;
        let Some(gear) = player.gear.as_mut() else {
            tracing::debug!(player = number, "drink: no gear");
            return;
        };
        let Some(item) = gear.worn_item(quick_slot).map(str::to_owned) else {
            tracing::debug!(
                player = number,
                quick_slot,
                "drink: the quick slot is empty"
            );
            return;
        };
        if self.content.is_item_disabled(&item) {
            tracing::debug!(player = number, item, "drink: the item's class is disabled");
            return;
        }
        let Some(heal) = data.heal_of_item(&item) else {
            tracing::debug!(player = number, item, "drink: the item does not heal");
            return;
        };
        let now_us = server_ms.saturating_mul(US_PER_MS);
        let cooldown = Some((heal.cooldown_id.as_str(), heal.cooldown_s));
        let held = super::item_calls::held_of_cooldown(
            &self.content.item_rules,
            Some(&*gear),
            &heal.cooldown_id,
        );
        if !super::item_calls::start_cooldown(&mut player.cooldowns, &item, cooldown, &held, now_us)
        {
            tracing::debug!(player = number, item, "drink: the cooldown runs");
            return;
        }
        gear.use_one(quick_slot, ItemReason::Use);
        player.cooldowns_changed = true;
        // The held `HealMod`s and `ConsumableHealMod`s scale the potion (disease: less).
        let heal_scale = player
            .status_effects
            .heal_scale(&self.content.status_effects, true);
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return;
        };
        let max = f64::from(vitals.health.max());
        // The heal fits a `u32`: it is below the max health and a flat amount.
        let amount = ((heal.health + heal.health_share * max) * heal_scale).round() as u32;
        let healed = vitals.health.heal(amount);
        tracing::debug!(player = number, item, amount, healed, "drink");
        // The players who see it get the potion's visual script too (Observed: retail sent
        // other players 59,527 608s on another player's entity in 212 ledgers).
        let script = AdjustFxScriptsMsg::on(number, heal.script);
        self.send_with_seers(entity, &[ServerMessage::AdjustFxScripts(script)]);
        self.run_own_passives(
            entity,
            (Trigger::UsedConsumable, EventCause::used(&item)),
            now_ms,
        );
    }

    /// The dead player of `connection` lives again with full health, when `min_respawn_ms` have
    /// passed since its death (M6-B spec section 8.2), at a respawn place, never where it died
    /// (respawn note, 2026-09-18: retail moved its three open-world deaths 305 to 541 m): in the
    /// tutorial at the start of its newest fight ([`Tutorial::respawn_at`]); in the open world
    /// at the respawn point `point` its client chose, else at the known point nearest its death
    /// ([`SimWorld::nearest_known_respawn`]: the open world's, or its start beach's watchtower
    /// before its first inn). In the open world a public point farther than
    /// [`RESPAWN_REACH_M`] from the death place is not taken: the player comes back at the point
    /// nearest its death, and the try counts for its flag score. No mob keeps it as a target, a respawn point is walked
    /// floor, and the body falls from its new place to the floor it finds (in the tutorial after
    /// the move into the water: into the sea). Gives where it came back.
    ///
    /// # Errors
    ///
    /// Returns [`RespawnRefusal`] when there is no player, it is alive, or it died too recently.
    pub fn request_respawn(
        &mut self,
        connection: &ConnectionRef,
        point: Option<u64>,
        now_ms: u64,
    ) -> Result<Position, RespawnRefusal> {
        if self.in_arena_match() {
            return Err(RespawnRefusal::InArenaMatch);
        }
        let min_ms = self.combat.min_respawn_ms;
        let entity = self
            .by_connection
            .get(connection)
            .copied()
            .ok_or(RespawnRefusal::NotInWorld)?;
        let vitals = self
            .world
            .get::<Vitals>(entity)
            .ok_or(RespawnRefusal::NotInWorld)?;
        let since = vitals.dead_since_ms.ok_or(RespawnRefusal::NotDead)?;
        if now_ms.saturating_sub(since) < min_ms {
            return Err(RespawnRefusal::TooSoon);
        }
        // In a war's instance the dead respawn at their side's place at a wave
        // ([`super::war_fight`]); in an Outpost Rush match at their team's spot
        // ([`super::outpost_rush`]).
        let war_place = match self.outpost_rush_respawn(entity) {
            Some(spot) => Some(spot),
            None => self.war_respawn(entity, now_ms)?,
        };
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return Err(RespawnRefusal::NotInWorld);
        };
        vitals.health.refill();
        vitals.dead_since_ms = None;
        let mut player = self
            .world
            .get_mut::<Player>(entity)
            .ok_or(RespawnRefusal::NotInWorld)?;
        player.lives_since_ms = Some(self.server_ms);
        let number = player.number;
        let died_at = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position())
            .ok_or(RespawnRefusal::NotInWorld)?;
        let to = if let Some(at) = war_place {
            at
        } else if self.is_tutorial() {
            self.tutorials
                .get(&number)
                .map_or(TUTORIAL_START, Tutorial::respawn_at)
        } else if let Some(at) = self.dungeon_respawn(entity) {
            at
        } else if let Some((at, _)) = self.leave_key_arena(entity) {
            at
        } else {
            let public = point.and_then(|point| self.content.travel.spawn_point(point));
            let out_of_reach = !self.instance_sim
                && public.is_some_and(|[x, y, _]| {
                    died_at.horizontal_distance(Position { x, y, z: died_at.z }) > RESPAWN_REACH_M
                });
            if out_of_reach {
                self.note_suspect(
                    entity,
                    Suspect::FarRespawn,
                    || serde_json::json!({ "point": point, "at": public }),
                    now_ms,
                );
            }
            let at = public
                .filter(|_| !out_of_reach)
                .or_else(|| {
                    point
                        .filter(|_| public.is_none())
                        .and_then(|point| self.own_spawn_point(entity, point, died_at))
                })
                .unwrap_or_else(|| self.nearest_known_respawn(entity, died_at));
            let at = Position {
                x: at[0],
                y: at[1],
                z: at[2],
            };
            // A respawn point stands on a floor. The tutorial's respawn places are not all
            // floors: the one after the move into the water is in the air over the sea.
            self.walked_floor.walked(at);
            at
        };
        self.mobs.forget(number);
        self.scripted_swings.retain(|swing| swing.target != number);
        self.place_player(entity, to, None, Placement::Drop, now_ms);
        Ok(to)
    }

    /// Notes what the input records `records` (the newest first) of the player of `connection`
    /// leave for the fights: the target it locks, and whether its script guards it after them. Its
    /// attacks, dodges, blocks and item uses are the script's own ([`super::script_step`]).
    pub fn attack_input(&mut self, connection: &ConnectionRef, records: &[InputRecord]) {
        let Some(entity) = self.by_connection.get(connection).copied() else {
            return;
        };
        let Some((number, blocking)) = self
            .world
            .get::<Player>(entity)
            .map(|player| (player.number, player.script.guards))
        else {
            return;
        };
        let (Some(newest), Some(mut vitals)) =
            (records.first(), self.world.get_mut::<Vitals>(entity))
        else {
            return;
        };
        let was_blocking = std::mem::replace(&mut vitals.guards, blocking);
        if was_blocking != blocking {
            tracing::debug!(player = number, blocking, "block");
            vitals.guard_broken &= blocking;
        }
        let lock_target = newest.lock_target();
        if std::mem::replace(&mut vitals.lock_target, lock_target) != lock_target {
            tracing::info!(player = number, target = ?lock_target, "lock target");
        }
        vitals.target_locked = record_target_lock(newest.bit_0.unwrap_or_default());
        if was_blocking
            && !blocking
            && let Some(mut player) = self.world.get_mut::<Player>(entity)
        {
            player.stamina.block_released();
        }
    }

    /// Lands what the players' scripts did up to `now_ms`, then the projectiles that got to their
    /// mob ([`SimWorld::projectile_flights_due`]).
    pub(super) fn player_swings_due(
        &mut self,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut results = self.script_batches_due(now_ms);
        self.tick_shot_entities(now_ms);
        results.extend(self.projectile_flights_due(now_ms));
        results
    }

    /// The script of player `entity` fires the spread shot of `attack` at `now_ms`: the request
    /// that waited for it.
    pub(super) fn spread_shot_fired(
        &mut self,
        entity: Entity,
        now_ms: u64,
    ) -> Option<SpreadshotRequestMsg> {
        self.world.get_mut::<Player>(entity)?.spread.fired(now_ms)
    }

    /// The script of player `entity` fires `attack` with a spread-shot weapon: whether the shot
    /// request of its client lands it. A blast makes that request the blast's
    /// ([`Vitals::shrapnel_blast`]) until the next other shot, and a shot of an ability frees the
    /// request from the primary fire's gap.
    pub(super) fn expect_spread_shot(&mut self, entity: Entity, attack: &BasicAttack) -> bool {
        let primary = self
            .hand_stance(entity)
            .is_some_and(|stance| stance.fired_shot(attack).is_some());
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return false;
        };
        let blast = attack.action.eq_ignore_ascii_case(SHRAPNEL_BLAST_ACTION);
        vitals.shrapnel_blast = match (&attack.hit, attack.ranged_attack) {
            (
                AttackHit::Projectile { range_m, .. } | AttackHit::HitScan { range_m, .. },
                Some(config),
            ) if blast => Some(ShrapnelBlast {
                range_m: *range_m,
                config,
            }),
            _ => None,
        };
        if !primary {
            vitals.last_shot_frame = None;
        }
        blast || matches!(attack.hit, AttackHit::HitScan { .. })
    }

    /// The stance of the weapon in the hand of player `entity`, else of its bare hands
    /// ([`SimWorld::bare_stance`]).
    pub(super) fn hand_stance(&self, entity: Entity) -> Option<&Stance> {
        let data = &self.combat.data;
        self.held_weapon(entity).map_or_else(
            || self.bare_stance(data, entity),
            |(weapon, _)| data.stance(weapon.stance),
        )
    }

    /// Runs the stamina of every player one tick at `now_ms`.
    pub(super) fn tick_stamina(&mut self, now_ms: u64) {
        let rules = &self.content.status_effects;
        let mut query = self.world.query::<&mut Player>();
        for mut player in query.iter_mut(&mut self.world) {
            // A multiple near 1.
            let regen_scale = player.status_effects.stamina_regen_scale(rules) as f32;
            player.stamina.tick(now_ms, regen_scale);
        }
    }

    /// Moves every player's hands on to `now_ms` at server time `server_ms`: a new weapon in a
    /// main-hand option gets its shots, a drawn weapon reaches the hand, an empty one is loaded.
    pub(super) fn tick_hands(&mut self, now_ms: u64, server_ms: u64) {
        let data = Arc::clone(&self.combat.data);
        let weapon_of = |item: &str| {
            let weapon = data.weapon_of_item(item)?;
            Some((weapon.max_loaded_ammo, weapon.reload_ms))
        };
        let mut query = self.world.query::<&mut Player>();
        for mut player in query.iter_mut(&mut self.world) {
            if let Some(gear) = player.gear.as_mut() {
                gear.arm(weapon_of, unix_ns(server_ms));
                gear.tick_hands(now_ms, unix_ns(server_ms));
            }
        }
    }

    /// The weapon in the hand of the player `entity` with its gear score, when its row is known.
    /// How the player `entity` blocks a projectile: whole with an ability that says so
    /// ([`super::standing`]), with the shield worn with its weapon in the
    /// hand when that has `CanBlockRanged`, else with that weapon (Inferred: a shield's block is
    /// the shield's); `None` when neither blocks one.
    fn ranged_block_of(&self, entity: Entity) -> Option<RangedBlock> {
        /// "You can now block 100% of the ranged attack damage" (`Passive_Greatsword_Def_7`).
        const WHOLE_BLOCK: RangedBlock = RangedBlock {
            health_scale: 0.0,
            stamina_scale: 1.0,
        };
        let player = self.world.get::<Player>(entity)?;
        if player.standing.blocks_ranged {
            return Some(WHOLE_BLOCK);
        }
        let gear = player.gear.as_ref()?;
        let block = |item: &str| self.combat.data.weapon_of_item(item)?.ranged_block;
        gear.off_hand_weapon()
            .and_then(block)
            .or_else(|| gear.main_weapon().and_then(|(item, _)| block(item)))
    }

    /// the `BlockStability` of the block of player `entity`: its shield's when the weapon in the
    /// hand comes with one, else the weapon's. the block action takes the off-hand weapon under the
    /// tag `Shield_OH`; retail: the shield's own fits 152 of 156 blocks with a shield, the
    /// weapon's none
    fn block_stability(&self, entity: Entity) -> f64 {
        self.world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref())
            .filter(|gear| gear.held_shield())
            .and_then(|gear| self.combat.data.weapon_of_item(gear.off_hand_weapon()?))
            .map_or_else(
                || self.hand_weapon(entity).block_stability,
                |shield| shield.block_stability,
            )
    }

    pub(super) fn held_weapon(&self, entity: Entity) -> Option<(WeaponRow, u32)> {
        let (item, gear_score) = self
            .world
            .get::<Player>(entity)?
            .gear
            .as_ref()?
            .main_weapon()?;
        Some((*self.combat.data.weapon_of_item(item)?, gear_score))
    }

    /// Whether player `entity` fights with its bare hands when it holds no weapon: its gear is
    /// loaded and the tables hold the `Unarmed` row; else it fights with the configured weapon.
    fn fights_bare_handed(&self, entity: Entity) -> bool {
        self.combat.data.unarmed_weapon().is_some()
            && self
                .world
                .get::<Player>(entity)
                .is_some_and(|player| player.gear.is_some())
    }

    /// The weapon row of player `entity` when it holds no weapon: its bare hands (`Unarmed`),
    /// else the configured weapon ([`SimWorld::fights_bare_handed`]).
    pub(super) fn bare_hands(&self, entity: Entity) -> WeaponRow {
        let data = &self.combat.data;
        match data.unarmed_weapon() {
            Some(unarmed) if self.fights_bare_handed(entity) => *unarmed,
            _ => *data.weapon(),
        }
    }

    /// The stance of player `entity` when it holds no weapon: the stance of no weapon, else the
    /// configured weapon's ([`SimWorld::fights_bare_handed`]).
    fn bare_stance<'d>(&self, data: &'d CombatData, entity: Entity) -> Option<&'d Stance> {
        if self.fights_bare_handed(entity) {
            data.unarmed_stance()
        } else {
            data.stance(data.weapon().stance)
        }
    }

    /// The weapon row of the hand of player `entity`: the weapon it holds, else its bare hands
    /// ([`SimWorld::bare_hands`]).
    pub(super) fn hand_weapon(&self, entity: Entity) -> WeaponRow {
        self.held_weapon(entity)
            .map_or_else(|| self.bare_hands(entity), |(weapon, _)| weapon)
    }

    /// Every living, not returning mob, here or a ghost, with its place and body.
    fn living_mobs(&mut self) -> Vec<(u64, Position, Capsule)> {
        self.mob_states()
            .filter(|(_, _, state)| state.health > 0 && !state.returning)
            .map(|(mob, at, _)| (mob, at, self.mobs.capsule(mob)))
            .collect()
    }

    /// [`SimWorld::target_places`] with each mob only where it is now: what a shot in the air
    /// meets.
    pub(super) fn mob_places_now(&mut self) -> Vec<(u64, Position, Capsule)> {
        self.living_mobs()
            .into_iter()
            .map(|(mob, at, body)| (mob, self.mobs.body_centre(mob, at), body))
            .collect()
    }

    /// Every living, not returning mob, here or a ghost, with its body, centred
    /// ([`crate::mobs::Mobs::body_centre`]) at each place where it stood in the look-back
    /// ([`super::mob_trail`]): the client shows it a little behind the server.
    pub(super) fn target_places(&mut self) -> Vec<(u64, Position, Capsule)> {
        let candidates = self.living_mobs();
        let places: Vec<(u64, Position, Capsule)> = candidates
            .iter()
            .flat_map(|(mob, at, body)| {
                std::iter::once(*at)
                    .chain(self.mob_trails.recent(*mob))
                    .map(move |place| (*mob, place, *body))
            })
            .collect();
        places
            .into_iter()
            .map(|(mob, place, body)| (mob, self.mobs.body_centre(mob, place), body))
            .collect()
    }

    /// The bodies of the mobs (here or ghosts) within [`CHARACTER_SEARCH_M`] of `at` on the
    /// ground plane, each around its middle ([`crate::mobs::Mobs::bodies_facing`]):
    /// the player's body does not walk, lunge or follow its camera through
    /// one ([`nw_sim_core::AmongCharacters`]). Observed: the client's capsule stops at a mob's
    /// (`AICharacterCollider_*` filters block the player's, `default.collisionfilters`), and in
    /// the live run of 2026-11-12 (16:52:28 to 16:52:35) the server's body went through the
    /// standing pistoleer to 0.14 m of its centre and stayed 0.5 m beyond it, so the light
    /// swings along the client's view swept the air behind the mob. Each body stands where the
    /// client of the player, of round trip `round_trip`, shows the mob at `now_ms`
    /// ([`super::mob_trail::MobTrails::shown`]), in the body it had then; a mob in a clip without
    /// collision has none.
    pub(super) fn character_bodies_near(
        &mut self,
        at: Position,
        now_ms: u64,
        round_trip: Duration,
    ) -> Vec<CharacterBody> {
        // The mobs of [`Self::mob_states`] in its order: the ghosts, then the awake mobs near
        // `at` from the place grid (not every awake mob).
        let mut near: Vec<(u64, Position, bool)> = self
            .ghost_mob_states()
            .map(|(mob, place, state)| (mob, place, state.health > 0))
            .collect();
        near.extend(self.mobs.awake_near(at));
        near.into_iter()
            .filter_map(|(mob, place, alive)| {
                // A mob of this tick has no trail yet.
                let (shown_ms, shown_at, yaw) = self
                    .mob_trails
                    .shown(mob, now_ms, round_trip)
                    .or_else(|| alive.then(|| (now_ms, place, self.mobs.facing(mob))))?;
                (shown_at.horizontal_distance(at) < CHARACTER_SEARCH_M
                    && !self.mobs.passed_bodies(mob, shown_ms))
                .then(|| self.mobs.bodies_facing(mob, shown_at, yaw, shown_ms))
            })
            .flatten()
            .collect()
    }

    /// Fires the shot of `swing` at `now_ms`: it flies, or hits at once, along the aim
    /// ([`SimWorld::cast`]).
    pub(super) fn land(
        &mut self,
        swing: &PlayerSwing,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let done = |refusal| vec![Err(refusal)];
        let Some(entity) = self.by_connection.get(&swing.attacker).copied() else {
            return done(AttackRefusal::NotInWorld);
        };
        if self
            .world
            .get::<Vitals>(entity)
            .is_some_and(|vitals| vitals.health.is_dead())
        {
            return done(AttackRefusal::Dead);
        }
        let Some(position) = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position())
        else {
            return done(AttackRefusal::NotInWorld);
        };
        let places = self.attack_places(entity);
        match swing.attack.hit.clone() {
            // A melee hit lands by the script's hit events.
            AttackHit::Melee { .. } => vec![Err(AttackRefusal::NotWeaponAttack)],
            AttackHit::Projectile {
                range_m,
                radius_m,
                flight,
                falloff,
                drop_after_m,
                ..
            } => self.fire(
                swing,
                Shot::projectile(range_m, radius_m, flight)
                    .with_falloff(falloff)
                    .with_drop_after(drop_after_m),
                position,
                &places,
                now_ms,
            ),
            AttackHit::HitScan { range_m, .. } => {
                self.fire(swing, Shot::hit_scan(range_m), position, &places, now_ms)
            }
        }
    }

    /// The hit volume of mob `mob` with the middle of its body at `centre` that `gap` finds
    /// nearest ([`nearest_volume`]); `None` for a mob without hit volumes.
    pub(super) fn met_volume(
        &self,
        mob: u64,
        centre: Position,
        gap: impl Fn(&PlacedVolume) -> f32,
    ) -> Option<MetVolume> {
        nearest_volume(&self.volumes_at(mob, centre), gap)
    }

    /// The hit volumes of mob `mob` with the middle of its body at `centre`, posed as it is now,
    /// in world space; none for a mob without. They stand around the creature's root, not around
    /// its capsule: a
    /// mammoth's capsule is 2.5 m before its root.
    fn volumes_at(&self, mob: u64, centre: Position) -> Vec<PlacedVolume> {
        let root = self.mobs.root_of_centre(mob, centre);
        self.volumes_posed(mob, root, self.last_now_ms)
            .unwrap_or_default()
    }

    /// whether the swing `shape` meets a hit volume of mob `mob` with the middle of its body at
    /// `centre`. the client swings at the filter `PlayerMeleeAttackFilter` (`FUN_14482b130`, `FUN_144860cd0`): it meets hit
    /// volumes and no character's capsule. the capsule still counts too: in 23,462 retail hits the
    /// volumes alone miss 4.0 %, the capsule alone 2.5 %, either 1.5 %. retail swings meet the
    /// posed parts: on 1,129 hits it names a head, the posed parts say head on 25 %, the parts at
    /// rest on 12 % of 1,099
    pub(super) fn swing_meets_volume(
        &self,
        mob: u64,
        centre: Position,
        shape: &SweptShape,
    ) -> bool {
        let root = self.mobs.root_of_centre(mob, centre);
        self.mobs
            .hit_volumes(mob)
            .filter(|(volumes, _, size)| {
                !shape.is_beyond(root, self.posed_reach_m(mob, volumes, *size))
            })
            .is_some()
            && self
                .volumes_at(mob, centre)
                .iter()
                .any(|volume| shape.gap_to(volume) <= 0.0)
    }

    /// The hit volume of body `number` nearest the point `at`; `None` for a player and for a mob
    /// without hit volumes.
    pub(super) fn volume_at(&self, number: u64, at: Position) -> Option<MetVolume> {
        let (stands, _) = self.mobs.places(number)?;
        let point = [at.x, at.y, at.z];
        self.met_volume(number, self.mobs.body_centre(number, stands), |volume| {
            volume.gap_to_segment([point, point])
        })
    }

    /// Fires `shot` of `swing` from `position` along its aim ([`SimWorld::shot_aim`]) at
    /// `now_ms`. The shot of a flying spell ([`BasicAttack::spell`]) puts the spell's status
    /// effects on the mob it hurts and opens its secondary and tertiary spells where it ends
    /// ([`SimWorld::open_inner_spells`]).
    fn fire(
        &mut self,
        swing: &PlayerSwing,
        shot: Shot,
        position: Position,
        places: &[(u64, Position, Capsule)],
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let Some((position, line)) = self.launch_aim(&shot, (position, swing.aim), places) else {
            return vec![Err(AttackRefusal::NoAim)];
        };
        let spell = swing.attack.spell.as_deref().and_then(|spell| {
            let shooter = self.by_connection.get(&swing.attacker).copied()?;
            Some((spell, self.caster(shooter)?.launched_from(position)))
        });
        let effects = spell
            .as_ref()
            .filter(|(spell, _)| !spell.status_effects.is_empty())
            .map(|(spell, caster)| (spell.status_effects.as_slice(), caster.number));
        let damage_row = swing.attack.damage_row.as_str();
        let source = match swing.attack.spell.as_deref() {
            Some(spell) => Some(ShotSource::Spell(&spell.id)),
            None => swing
                .attack
                .ranged_attack
                .map(|attack| ShotSource::Clip(damage_row, attack)),
        };
        let hit = ShotHit {
            source,
            effects,
            ..ShotHit::plain(damage_row)
        };
        if shot.flies() {
            let spell = spell.map(|(spell, caster)| (spell.clone(), caster));
            self.send_in_air(
                &swing.attacker,
                (shot, hit),
                (position, line),
                spell,
                now_ms,
            );
            return Vec::new();
        }
        let (outcomes, end) = self.cast(
            &swing.attacker,
            (shot, hit),
            (position, line),
            places,
            now_ms,
        );
        if let Some((spell, caster)) = spell {
            self.open_inner_spells(&caster, spell, (&shot, line), (end, None), now_ms);
        }
        outcomes
    }

    /// Why mob `target` here took no hit ([`SimWorld::apply_hit`] gave none): it takes no hits
    /// now ([`crate::mobs::Mobs::set_invulnerable`]), which player `attacker` sees when it is to
    /// show, else it is dead.
    fn refused_hit(&mut self, target: u64, attacker: u64) -> AttackRefusal {
        let Some(immune) = self.mobs.invulnerable(target) else {
            return AttackRefusal::TargetDead;
        };
        if immune.display_immune {
            self.show_immune(attacker, target);
        }
        AttackRefusal::Invulnerable
    }

    /// player `attacker` of this sim sees that `target` took no hit of it; a mob sees nothing
    fn show_immune(&mut self, attacker: u64, target: u64) {
        let Some(connection) = self
            .player_by_number(attacker)
            .and_then(|entity| self.world.get::<Player>(entity))
            .map(|player| player.connection.clone())
        else {
            return;
        };
        self.send_reliable(
            connection,
            &ServerMessage::CombatEffect(CombatEffectMsg::DisplayImmuneText {
                header: FacetHeader::of(nw_messages::facet::component::DAMAGE_RECEIVER, attacker),
                target: facet_entity(target),
            }),
        );
    }

    /// whether the hit of row `row` of `attacker` misses player `target` (`entity`), which takes no
    /// hits now: a clip of its running fragments (the dodge rolls, Rapier Evasion, Entombed,
    /// death's door and the rise from it) or a cutscene ([`Player::shields`]). a row with
    /// [`AttackRow::ignores_shields`] lands. one with `ShowImmuneOnHit` (the dodges, Evasion, the
    /// rise) shows it to the attacker ([`SimWorld::show_immune`])
    pub(super) fn shield_takes_hit(
        &mut self,
        entity: Entity,
        (target, attacker): (u64, u64),
        row: Option<RowKey>,
        now_ms: u64,
    ) -> bool {
        let shields = self
            .world
            .get::<Player>(entity)
            .map_or(Shields::NONE, Player::shields);
        if !shields.any() || row.is_some_and(|row| self.combat.data.ignores_shields(row)) {
            return false;
        }
        tracing::debug!(attacker, target, "hit on a player missed: invulnerable");
        if shields.shown > 0 {
            self.show_immune(attacker, target);
        }
        self.run_passives(
            (entity, attacker),
            &[Trigger::HitTakenWhileInvulnerable],
            (row, 0),
            now_ms,
        );
        true
    }

    /// What an attack sees of the mob `target`: here, or a ghost of its owner.
    fn target_view(&mut self, target: u64) -> Option<TargetView> {
        if let Some(mob) = self.mobs.get(target) {
            let view = TargetView {
                position: mob.position,
                dead: mob.health.is_dead(),
                returning: mob.returning(self.mobs.ai()),
                level: 0,
                vitals: None,
                owner: None,
            };
            return Some(TargetView {
                level: self.mobs.level(target).unwrap_or_default(),
                vitals: self.mobs.vitals_of(target),
                ..view
            });
        }
        let (owner, ghost) = self.ghost(target)?;
        let state = ghost.mob?;
        Some(TargetView {
            position: ghost.position,
            dead: state.health == 0,
            returning: state.returning,
            level: state.level,
            vitals: Some(state.vitals_id),
            owner: Some(owner.clone()),
        })
    }

    /// A hit of `amount` with `threat` from `attacker` for `owner`, the sim of `target`; a mob's
    /// hit on a player carries the stamina its block takes and whether it is a projectile's, a
    /// player's hit on a mob its stagger for the mob's grit.
    fn remote_hit(
        &self,
        owner: BusId,
        (target, attacker): (u64, u64),
        (amount, threat): (u32, u64),
        blow: RemoteBlow,
    ) -> RemoteHit {
        let (mob_blow, player_stagger) = match blow {
            RemoteBlow::Mob(blow) => (Some(blow), 0.0),
            RemoteBlow::Player { stagger } => (None, stagger),
        };
        RemoteHit {
            owner,
            hit: Hit {
                target,
                attacker,
                attacker_sim: self.me.id.clone(),
                amount,
                threat,
                block_stamina_milli: mob_blow.map(|blow| Hit::milli_of(blow.stamina)),
                block_raise_milli: mob_blow
                    .map_or(0, |blow| Hit::signed_milli_of(blow.stamina_raise)),
                ranged: mob_blow.is_some_and(|blow| blow.ranged),
                unblockable: mob_blow.is_some_and(|blow| !blow.blockable),
                spares_downed: mob_blow.is_some_and(|blow| blow.spares_downed),
                power_level: mob_blow.map_or(0, |blow| blow.power_level),
                hit_stun: mob_blow.map_or(0, |blow| blow.hit_stun),
                stagger_milli: Hit::milli_of(mob_blow.map_or(player_stagger, |blow| blow.stagger)),
                breakout_milli: mob_blow.map_or(0, |blow| Hit::milli_of(blow.breakout)),
                forced: mob_blow.is_some_and(|blow| blow.forced),
                row: mob_blow
                    .and_then(|blow| blow.row)
                    .map(|row| (row.table, row.row)),
            },
        }
    }

    /// A player's hit `hit` from another sim lands on `hit.target` here at `now_ms`: the grit
    /// of a mob takes its stagger ([`Hit::stagger`]; the attacker's sim runs no block for a mob
    /// of another sim), then the hit applies ([`SimWorld::apply_hit`]).
    pub fn remote_player_hit(&mut self, hit: &Hit, now_ms: u64) -> Option<AttackOutcome> {
        let stagger = hit.stagger();
        if stagger > 0.0 && self.mobs.get(hit.target).is_some() {
            self.grit_hit(hit.target, hit.attacker, stagger, now_ms);
        }
        self.apply_hit(hit.target, hit.attacker, hit.amount, hit.threat, now_ms)
    }

    /// Applies a hit of `amount` with `threat` from `attacker` on `target`, a mob or a player of
    /// this sim. Returns `None` when the target is not here, is dead, (a mob) is returning, or
    /// (a player) is frozen for a handoff, whose offer already carries its health, or takes no
    /// damage ([`SimWorld::takes_no_damage`]).
    pub fn apply_hit(
        &mut self,
        target: u64,
        attacker: u64,
        amount: u32,
        threat: u64,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        self.apply_hit_with(target, attacker, amount, threat, now_ms, None)
    }

    /// Applies the hit of a siege area of `style` ([`MobHitStyle::of_area`]; `None`: a row the
    /// tables lack) and of `health` (the slice's base damage times the row's coefficient) from
    /// `source` on `target`. A player of this sim takes it less its worn armor's share against
    /// the hit's category, and its 3601 carries the hit's type and the share kept (Observed:
    /// `invasion-71657c7d8159622a` 862.680 s, item `9:1125.1355:0.707632` = 1,200 x 1.325 x
    /// 0.707632); a mob takes it whole (Inferred: no capture shows a siege area on a mob).
    pub(super) fn area_hit(
        &mut self,
        target: u64,
        source: u64,
        health: f64,
        style: Option<&MobHitStyle>,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let kept: f64 = if let Some(entity) = self.player_by_number(target) {
            let row = style.and_then(|style| style.row);
            if self.shield_takes_hit(entity, (target, source), row, now_ms) {
                return None;
            }
            let armor = self.worn_armor_shares(target, source);
            style
                .unwrap_or(&MobHitStyle::PLAIN)
                .parts()
                .iter()
                .map(|part| part.share * (1.0 - armor.against(part.category)))
                .sum()
        } else {
            1.0
        };
        // A hit of a few thousand points.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a hit of thousands"
        )]
        let amount = (health * kept).round().max(0.0) as u32;
        self.apply_hit_with(target, source, amount, 0, now_ms, style)
    }

    /// Mob `mob`, killed by player `killer`, counts for the kill tasks of the quests of each
    /// player the kill credits ([`SimWorld::kill_credit_takers`]; `TaskKillContribution`; the
    /// tutorial counts its kills in its encounter); a player of another sim gets it with the
    /// kill's [`nw_bus::KillCredit`] ([`SimWorld::remote_kill_credit`]).
    pub(super) fn quest_kill(&mut self, mob: u64, killer: u64, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let Some((vitals_id, categories)) = self
            .mobs
            .vitals_of(mob)
            .and_then(|vitals| content.kill_types.of(vitals))
        else {
            return;
        };
        let spawn_categories = content
            .kill_types
            .spawn_categories(self.mobs.category_of(mob));
        let kill = Event::Killed {
            vitals_id,
            categories,
            spawn_categories: &spawn_categories,
        };
        for taker in self.kill_credit_takers(mob, killer) {
            self.quest_event(taker, kill, now_ms);
        }
    }

    /// [`SimWorld::apply_hit`] of a mob hit of `style`: a player's 3601 carries its damage type
    /// (else [`DEFAULT_HIT_TAG`]) and one item per affix part, each with the share its own armor
    /// let through ([`SimWorld::landed_parts`]).
    pub(super) fn apply_hit_with(
        &mut self,
        target: u64,
        attacker: u64,
        amount: u32,
        threat: u64,
        now_ms: u64,
        style: Option<&MobHitStyle>,
    ) -> Option<AttackOutcome> {
        if spawn_index(target).is_some() {
            let [x, y, z] = self.attacker_position(attacker);
            let from = Position { x, y, z };
            let hurt = if style.is_some_and(|style| self.ignores_shields(style)) {
                Mobs::hurt_through_shield
            } else {
                Mobs::hurt
            };
            if !hurt(&mut self.mobs, target, attacker, from, threat, now_ms) {
                return None;
            }
            // A scripted boss's rules, then the mob's health floor ([`super::health_floors`]).
            let amount = self.boss_hit_amount(target, attacker, amount, now_ms);
            let amount = self.floored_hit(target, attacker, amount);
            let damage = self.mobs.get_mut(target)?.health.take(amount);
            self.note_mob_damage(target, attacker, amount);
            self.outpost_rush_hit(target, attacker, amount);
            tracing::debug!(
                mob = target,
                attacker,
                amount,
                left = self.mobs.health(target),
                "mob hurt"
            );
            let outcome = match damage {
                Damage::Killed if self.goes_to_door(target, now_ms) => {
                    AttackOutcome::Hit { target, amount }
                }
                Damage::Killed => {
                    self.mobs.died(target, now_ms);
                    AttackOutcome::Killed { target }
                }
                Damage::Hurt | Damage::AlreadyDead => AttackOutcome::Hit { target, amount },
            };
            if damage != Damage::AlreadyDead {
                self.wear_weapon(attacker);
            }
            if matches!(outcome, AttackOutcome::Killed { .. }) {
                self.mob_killed(target, attacker, now_ms);
            }
            return Some(outcome);
        }
        let entity = self.player_by_number(target)?;
        let player = self.world.get::<Player>(entity)?;
        let vitals = self.world.get::<Vitals>(entity)?;
        let style = style.unwrap_or(&MobHitStyle::PLAIN);
        if vitals.passes_hit(
            style.spares_downed,
            self.content.deaths_door.delay_ms,
            now_ms,
        ) || player.frozen
            || self.takes_no_damage(entity, self.ignores_shields(style))
        {
            return None;
        }
        let connection = player.connection.clone();
        let attacker_at = if style.beam {
            NO_PLACE
        } else {
            self.attacker_position(attacker)
        };
        let (through, parts) = self.landed_parts(entity, target, attacker, style);
        // A hit of a few thousand points.
        let amount = (f64::from(amount) * through).round() as u32;
        let row = style.row;
        let amount = self.survived_hit((entity, attacker), (row, amount), now_ms);
        self.player_hit_taken(entity);
        let skips_door = style.effect.is_some_and(|effect| effect.skips_deaths_door);
        let goes_down = !skips_door && self.goes_down(entity, attacker);
        let mut vitals = self.world.get_mut::<Vitals>(entity)?;
        let max_health = amount_of(vitals.health.max());
        let finishes = vitals.downed();
        let damage = match vitals.deaths_door_since_ms {
            Some(since) => {
                // retail names the finisher, not the one who put the player down (8 of 8)
                vitals.close_deaths_door(now_ms.saturating_sub(since), now_ms);
                Damage::Killed
            }
            None => vitals.health.take(amount),
        };
        if damage == Damage::AlreadyDead {
            return None;
        }
        let downs = damage == Damage::Killed && !finishes && goes_down;
        let killer = (damage == Damage::Killed)
            .then(|| self.killer_of(target, attacker))
            .flatten();
        let mut vitals = self.world.get_mut::<Vitals>(entity)?;
        if downs {
            vitals.open_deaths_door(killer, now_ms);
            tracing::debug!(player = target, attacker, "player at death's door");
        } else if damage == Damage::Killed {
            vitals.dead_since_ms = Some(now_ms);
        }
        // Death's door ends the effects with `RemoveOnDeathsDoor` (1,573 rows: burns, slows,
        // stuns).
        let rules = &self.content.status_effects;
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.combat.hit_taken(now_ms);
            if downs {
                player
                    .status_effects
                    .set_life(rules, Life::DeathsDoor, self.server_ms);
            }
        }
        // A hit ends a summon and takes mount stamina; a death ends the ride ([`super::mount`]).
        self.mount_hit(
            entity,
            amount_of(amount),
            max_health,
            damage == Damage::Killed,
            now_ms,
        );
        self.outpost_rush_hit(target, attacker, amount);
        let total = amount_of(amount);
        let items = parts
            .iter()
            .map(|part| DamageItem {
                tag: part.tag,
                // Shares of a hit: f32 holds them.
                amount: total * part.share as f32,
                scale: self.mobs.hit_scale(attacker, part.kept as f32),
            })
            .collect();
        let melee = MeleeDamage {
            attacker,
            max_health,
            attacker_at,
            items,
        };
        let mut told = OnDamageMsg::melee(target, &melee);
        if let Some(thing) = style.thing {
            told.u64_c = self.facet_of(thing);
        }
        self.send_reliable(connection.clone(), &ServerMessage::OnDamage(told));
        if damage == Damage::Hurt || downs {
            return Some(AttackOutcome::Hit { target, amount });
        }
        let effect = style.effect.map(|effect| effect.crc);
        self.player_died((entity, target), (killer, effect), connection);
        Some(AttackOutcome::Killed { target })
    }

    /// whether the hit or the tick of `style` lands on one that takes no damage else
    fn ignores_shields(&self, style: &MobHitStyle) -> bool {
        match style.effect {
            Some(tick) => tick.ignores_shields,
            None => style
                .row
                .is_some_and(|row| self.combat.data.ignores_shields(row)),
        }
    }

    /// Who `attacker` is as the killer of player `target`: a mob, a player (of this sim, seen from
    /// another one or handed on to it) or a thing of the level; `None` for `target` itself (a fall,
    /// an effect of its own, a GM's kill).
    fn killer_of(&mut self, target: u64, attacker: u64) -> Option<Killer> {
        (attacker != target).then(|| Killer {
            number: attacker,
            player: self.player_killer(attacker),
        })
    }

    /// Player `entity` leaves this sim: a recap can still name it as the killer.
    pub(super) fn note_gone_killer(&mut self, entity: Entity) {
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let killer = self.killer_here(player);
        self.gone_killers
            .note(player.number, killer, self.last_now_ms);
    }

    /// What a recap shows of `player` of this sim.
    fn killer_here(&self, player: &Player) -> PlayerKiller {
        PlayerKiller {
            name: GhostName::of(&player.name),
            character: Some(player.character),
            icon: player
                .look
                .as_ref()
                .map_or_else(PlayerIconData::default, PlayerIconData::of),
            facts: player.killer_facts(),
        }
    }

    /// What a recap shows of player `number`: of this sim, seen from another one or gone from here
    /// ([`GoneKillers`]); nothing but that it is a player when it was handed on and is not known;
    /// `None` when it is no player.
    fn player_killer(&mut self, number: u64) -> Option<PlayerKiller> {
        if spawn_index(number).is_some() {
            return None;
        }
        if let Some(entity) = self.player_by_number(number) {
            let player = self.world.get::<Player>(entity)?;
            return Some(self.killer_here(player));
        }
        let seen = self.ghost(number).and_then(|(_, ghost)| {
            let player = ghost.player.as_ref()?;
            let look = player.look.map(PlayerLook::of_choices);
            Some(PlayerKiller {
                name: player.name,
                character: Some(player.character),
                icon: look
                    .as_ref()
                    .map_or_else(PlayerIconData::default, PlayerIconData::of),
                facts: player.killer,
            })
        });
        seen.or_else(|| self.gone_killers.of(number)).or_else(|| {
            self.player_elsewhere(number)
                .map(|_| PlayerKiller::default())
        })
    }

    /// Whether player `entity` killed by `attacker` goes down to death's door first: the sim's
    /// game mode allows it and the attacker is not too many levels above
    /// ([`nw_content::deaths_door::DeathsDoorRules::takes`]).
    fn goes_down(&mut self, entity: Entity, attacker: u64) -> bool {
        let attacker_player = self.player_by_number(attacker);
        let progression = &self.content.progression;
        let experience_of = |entity: Entity| Some(self.world.get::<Player>(entity)?.experience);
        let attacker_level = self.mob_level(attacker).or_else(|| {
            let experience = attacker_player.and_then(experience_of)?;
            Some(progression.shown_level_of(experience))
        });
        let gap = experience_of(entity)
            .zip(attacker_level)
            .and_then(|(own, attacker)| progression.level_gap(own, attacker));
        let mode = self.instance_run.as_ref().map(|run| run.game_mode());
        // The loser of a duel goes down; it does not die (Observed: retail `duel_capture`).
        let duel = self
            .world
            .get::<Player>(entity)
            .is_some_and(|player| self.duels.fighting(player.number, attacker));
        duel || self.content.deaths_door.takes(mode, gap)
    }

    /// Player `target` (`entity`) died by `killer`, of the damage of `effect` when it was one over
    /// time (its CRC-32): its mobs hear of it, its quests count the
    /// death, its worn items wear, its weapon goes away, its departure is saved and its client
    /// gets its death recap.
    pub(super) fn player_died(
        &mut self,
        (entity, target): (Entity, u64),
        (killer, effect): (Option<Killer>, Option<u32>),
        connection: ConnectionRef,
    ) {
        let attacker = killer.map_or(target, |killer| killer.number);
        self.mobs.player_died(target);
        if let Some(player) = self.world.get::<Player>(entity) {
            let at = player.tracked.position();
            tracing::info!(
                target: PLAY_TARGET,
                player = target,
                attacker,
                x = at.x,
                y = at.y,
                z = at.z,
                "died"
            );
        }
        self.meta_event(entity, super::meta_achievements::MetaEvent::Died);
        let now_ms = self.last_now_ms;
        self.ffa_died(entity, now_ms);
        self.quest_event(target, crate::objectives::Event::Died, now_ms);
        // A death wears the worn items (durability loss, [`super::repair`]); a player killer
        // makes it a PvP death.
        let by_player = killer.is_some_and(|killer| killer.player.is_some());
        self.wear_at_death(entity, by_player);
        // A player's kill of a player counts for the killer's quests as game event
        // `PlayerKill` (Inferred: the only use of that id in the game data is the event of
        // `C10A_Q6_KillPlayers`, "Kill Players in the Citadel", no row of `GameEventData` has
        // it, and no retail capture of that quest exists).
        if by_player {
            self.quest_event_anywhere(
                attacker,
                crate::objectives::Event::GameEvent(PLAYER_KILL_EVENT),
                now_ms,
            );
        }
        // A death puts the drawn weapon away (retail: 161 put-aways at the 4299).
        let time_ns = unix_ns(self.server_ms);
        if let Some(mut player) = self.world.get_mut::<Player>(entity)
            && let Some(gear) = player.gear.as_mut()
        {
            gear.put_away(time_ns);
        }
        self.end_lost_counts(entity, now_ms);
        if let Some(departure) = self.departure(entity) {
            self.deaths.push(departure);
        }
        let recap = self.death_recap((entity, target), (killer, effect));
        self.send_reliable(connection, &ServerMessage::DeathRecap(recap));
        self.arena_death(target, attacker);
    }

    /// The death recap of player `target` (`entity`), who died by `killer`, of the damage of
    /// `effect`. Observed (retail, 299 recaps): a mob gives its text tag only; no killer gives no
    /// name; a player (8 recaps) gives its name, character, icon, company, `PvP_XP` rank and the
    /// weapon in its hand, and its client then asks for the player (4150 and 6676, both answered
    /// here). The time it lived is in whole seconds; its best time is never less. Not known here:
    /// the best time of the lives before, so this life's goes out.
    fn death_recap(
        &self,
        (entity, target): (Entity, u64),
        (killer, effect): (Option<Killer>, Option<u32>),
    ) -> DeathRecapMsg {
        let since = self
            .world
            .get::<Player>(entity)
            .and_then(|player| player.lives_since_ms);
        let lived_ms = since.map_or(0, |since| self.server_ms.saturating_sub(since));
        // Days in seconds: f32 holds them.
        let lived_s = (lived_ms / MS_PER_SECOND) as f32;
        let recap = DeathRecapMsg {
            seconds_since_revive: lived_s,
            best_survival_seconds: lived_s,
            killing_effect: effect.unwrap_or_default(),
            ..DeathRecapMsg::of(target)
        };
        let Some(killer) = killer else {
            return recap;
        };
        let Some(player) = killer.player else {
            return DeathRecapMsg {
                killer_name: self.mob_name(killer.number),
                ..recap
            };
        };
        let company = player.facts.company.and_then(|id| self.company_look(id));
        let (guild_name, guild_crest) = company
            .map_or((recap.guild_name, recap.guild_crest), |look| {
                (look.name, look.crest)
            });
        DeathRecapMsg {
            killer_name: player.name.as_str().into(),
            // the client shows the player's screen only with a character
            by_player: player.character.is_some(),
            killer_character: player
                .character
                .map(|character| character.hyphenated().to_string().into_bytes())
                .unwrap_or_default(),
            guild_name,
            guild_crest,
            icon: player.icon,
            killer_pvp_rank: u32::from(player.facts.pvp_rank),
            // Inferred: the one in the hand when the hit or the tick came. The retail recaps of a
            // player do not tell it apart from the one that gave the effect.
            weapon: player
                .facts
                .weapon
                .map_or(recap.weapon, |weapon| killing_descriptor(&weapon)),
            ..recap
        }
    }

    /// The text tag of mob `number` in a death recap; empty for anything without one.
    fn mob_name(&self, number: u64) -> Vec<u8> {
        let name = self.mobs.vitals_of(number).and_then(|vitals| {
            let category = self.mobs.category_of(number);
            self.content.kill_types.name_of(vitals, category)
        });
        name.unwrap_or_default().into()
    }

    /// Where `attacker` stands: a mob or a player, here or as a ghost; the origin when it is
    /// none of them (retail always names the creature's position in a hit on a player).
    pub(super) fn attacker_position(&mut self, attacker: u64) -> [f32; 3] {
        self.attacker_at(attacker)
            .map_or(NO_PLACE, |at| [at.x, at.y, at.z])
    }

    /// Where `attacker` (a mob, a player of this sim, a ghost or a start object that hits) is;
    /// `None` when it is not known here.
    pub(super) fn attacker_at(&mut self, attacker: u64) -> Option<Position> {
        match self.mobs.get(attacker) {
            Some(mob) => Some(mob.position),
            None => self
                .player_by_number(attacker)
                .and_then(|entity| self.world.get::<Body>(entity))
                .map(|body| body.motion.position())
                .or_else(|| self.ghost(attacker).map(|(_, ghost)| ghost.position))
                .or_else(|| self.encounter_objects.place_of(attacker)),
        }
    }

    /// A player's unblocked hit of stagger `stagger` from `attacker` lands on mob `target` of
    /// this sim at `now_ms`: the mob's grit takes it ([`Mobs::grit_hit`]), and its stagger
    /// faces the side the attacker stands on.
    pub(super) fn grit_hit(&mut self, target: u64, attacker: u64, stagger: f32, now_ms: u64) {
        let from = self.attacker_at(attacker);
        self.mobs.grit_hit(target, stagger, from, now_ms);
    }

    /// The player with entity number `number`.
    pub(super) fn player_by_number(&mut self, number: u64) -> Option<Entity> {
        let mut query = self.world.query::<(Entity, &Player)>();
        query
            .iter(&self.world)
            .find(|(_, player)| player.number == number)
            .map(|(entity, _)| entity)
    }

    /// Starts the swings `started` at `now_ms`, server time `server_ms` (their animation) and
    /// gives the swings that hit now: each lands its mob's hit delay after its start (retail: the
    /// hit came a fixed time after the attack started, per creature; creature-animation note,
    /// section 5.1).
    pub(super) fn swings_landing(
        &mut self,
        started: Vec<MobAttackIntent>,
        now_ms: u64,
        server_ms: u64,
    ) -> Vec<(MobAttackIntent, Option<MoveHit>)> {
        for swing in started {
            let pending = |lands_after_ms: u64, hit| PendingMobSwing {
                lands_ms: now_ms.saturating_add(lands_after_ms),
                started_ms: server_ms,
                swing: swing.clone(),
                hit,
            };
            match (swing.mob_move, &swing.strike) {
                (Some(mob_move), _) => {
                    self.mob_timelines
                        .play(swing.mob, mob_move.fragment, mob_move.length_ms);
                    for hit in mob_move.hits {
                        self.swings.push(pending(hit.at_ms, Some(*hit)));
                    }
                }
                // A damage window hits when it comes; its tree plays the attack.
                (None, Some(_)) => self.swings.push(pending(0, None)),
                (None, None) => {
                    self.mob_timelines.attacked(swing.mob);
                    self.swings
                        .push(pending(self.mobs.hit_delay_ms(swing.mob), None));
                }
            }
        }
        let (landing, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.swings)
            .into_iter()
            .partition(|pending| now_ms >= pending.lands_ms);
        self.swings = later;
        landing
            .into_iter()
            // A mob that died or reeled from a player's hit before its swing landed does not hit.
            .filter(|pending| {
                self.mobs.lives(pending.swing.mob)
                    && !self
                        .mob_timelines
                        .reeled_since(pending.swing.mob, pending.started_ms)
            })
            .map(|pending| (pending.swing, pending.hit))
            .collect()
    }

    /// Whether the swing `intent` of a mob reaches a body at `body` at `now` (it was judged last
    /// at `judged`). A damage window casts the shape of its clip from there to here, and one
    /// without a shape touches nobody: the mob neither turns nor steps to the body, as its
    /// `Homing` clips did both (`crate::mob_homing`). A mob that a pace moves and that has a reach
    /// lunges first, when the target is within its lunge turn of where it aimed: toward the body,
    /// up to its longest lunge, to where it stops or the bodies touch; then its wedge must touch
    /// the body (collision note: every retail mob hit landed 0.79 to 1.65 m from the player). One
    /// without a reach hits within its gait's swing start plus
    /// [`crate::mobs::SWING_HIT_MARGIN_M`].
    fn mob_swing_reaches(
        &mut self,
        intent: &MobAttackIntent,
        (judged, now): (Option<SwingMoment>, SwingMoment),
        body: Position,
    ) -> bool {
        if let Some(strike) = &intent.strike {
            return strike.shape.as_ref().is_some_and(|shape| {
                let opens = SwingMoment {
                    at_ms: shape.opens_ms,
                    ..now
                };
                let closes_ms = strike.open_until_ms.unwrap_or(now.at_ms);
                let to = SwingMoment {
                    at_ms: now.at_ms.min(closes_ms),
                    ..now
                };
                swung(shape, judged.unwrap_or(opens), to)
                    .is_some_and(|swept| swept.touches(body, PLAYER_CAPSULE))
            });
        }
        let [x, y, z] = now.frame.translation;
        let at = Position { x, y, z };
        let capsule = self.mobs.capsule(intent.mob);
        let reach = self.mobs.reach(intent.mob);
        let Some(reach) = reach else {
            return self
                .mobs
                .hit_reach_m(intent.mob)
                .is_some_and(|reach_m| body.horizontal_distance(at) <= reach_m);
        };
        let aim = yaw_toward(at, intent.target_at);
        let toward = yaw_toward(at, body);
        let (from, facing) = if turn(aim, toward).abs() <= reach.lunge_turn_rad {
            let stop_m = capsule.radius_m + PLAYER_CAPSULE.radius_m + LUNGE_GAP_M;
            let near = capsule.nearest(self.mobs.body_centre(intent.mob, at), body);
            let lunge_m = (body.horizontal_distance(near) - stop_m).clamp(0.0, reach.lunge_max_m);
            let from = self
                .mobs
                .lunge_over(intent.mob, body, lunge_m, &*self.mob_ground)
                .unwrap_or(at);
            (from, toward)
        } else {
            (at, aim)
        };
        Wedge {
            from: self.mobs.centre_facing(intent.mob, from, Some(facing)),
            own: self.mobs.capsule_facing(intent.mob, Some(facing)),
            facing,
            reach_m: reach.reach_m,
            half_arc_rad: MOB_SWING_HALF_ARC_RAD,
        }
        .touches(body, PLAYER_CAPSULE)
    }

    /// The crit chance and multiplier of player `entity`'s hits with `weapon`: the weapon's, plus
    /// its held effects' `CritChanceModifier` and `CritDamageModifier`.
    pub(super) fn player_crit(&self, entity: Entity, weapon: &WeaponRow) -> (f64, f64) {
        let (chance, damage) = self
            .world
            .get::<Player>(entity)
            .map_or((0.0, 0.0), |player| {
                player
                    .status_effects
                    .crit_mods(&self.content.status_effects)
            });
        (
            (weapon.crit_chance + chance).clamp(0.0, 1.0),
            weapon.crit_multiplier + damage,
        )
    }

    /// `W` of a hit of player `entity` with `weapon`: the multiple of the weapon's damage from
    /// the player's level and from each attribute the weapon scales with
    /// ([`nw_content::attribute_damage::AttributeDamage::scaling`]). An attribute counts with
    /// the points its held effects add (food). Unknown: attribute points of worn gear are not
    /// counted (the sim does not read them).
    pub(super) fn damage_scaling(&self, entity: Entity, weapon: &WeaponRow) -> f64 {
        self.level_and_attributes(entity)
            .map_or(PLAIN_DAMAGE_FACTOR, |(level, values)| {
                self.content
                    .attribute_damage
                    .scaling(level, values, weapon.scaling)
            })
    }

    /// The level (from 1, as the damage and heal rules count it) and the attribute values (by
    /// attribute id, with the points its held effects add: food) of player `entity`.
    pub(super) fn level_and_attributes(
        &self,
        entity: Entity,
    ) -> Option<(u32, [u32; ATTRIBUTE_COUNT])> {
        let content = &self.content;
        let player = self.world.get::<Player>(entity)?;
        // The progression counts levels from 0; the damage rule from 1.
        let level = content.progression.level_of(player.experience) + 1;
        Some((level, player.attribute_values(content)))
    }

    /// The least health damage leaves player `entity` ([`StatusEffects::health_floor`]).
    pub(super) fn health_floor(&self, entity: Entity) -> u32 {
        self.world.get::<Player>(entity).map_or(0, |player| {
            player
                .status_effects
                .health_floor(&self.content.status_effects)
        })
    }

    /// What a hit of `attacker` (damage row `row`) for `amount` takes from player `entity` at
    /// `now_ms`: nothing below its health floor. One that would kill it fires its
    /// `OnFatalDamageTaken` passives, and one of them that names a health
    /// (`SetHealthOnFatalDamageTaken`) leaves it that health.
    fn survived_hit(
        &mut self,
        (entity, attacker): (Entity, u64),
        (row, amount): (Option<RowKey>, u32),
        now_ms: u64,
    ) -> u32 {
        let floor = self.health_floor(entity);
        let Some(vitals) = self.world.get::<Vitals>(entity).copied() else {
            return amount;
        };
        let current = vitals.health.current();
        let amount = amount.min(current.saturating_sub(floor));
        if amount < current || current == 0 || vitals.downed() {
            return amount;
        }
        let fatal = [Trigger::FatalDamageTaken];
        let left = self.fatal_hit_health((entity, attacker), row, now_ms);
        self.run_passives((entity, attacker), &fatal, (row, amount), now_ms);
        let Some(left) = left else {
            return amount;
        };
        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
            vitals.health = Health::at(left, vitals.health.max());
        }
        0
    }

    /// The share the equip load of player `entity` adds to the damage of its hits
    /// (`EquipLoadDamageMult*`: light 0.15, medium 0, heavy -0.15 in build 25810808).
    pub(super) fn equip_load_damage(&self, entity: Entity) -> f64 {
        self.world
            .get::<Player>(entity)
            .and_then(|player| player.status_effects.equip_load())
            .map_or(0.0, |load| self.content.equip_load_damage(load))
    }

    /// The multiple of player `entity`'s armor against a hit of `category` from its held effects
    /// (`PhysicalArmor`, `ElementalArmor`) and its abilities.
    fn player_armor_scale(&self, entity: Entity, category: DamageCategory) -> f64 {
        self.world.get::<Player>(entity).map_or(1.0, |player| {
            let physical = category != DamageCategory::Elemental;
            let own = if physical {
                player.standing.physical_armor
            } else {
                player.standing.elemental_armor
            };
            let held = player
                .status_effects
                .armor_scale(&self.content.status_effects, physical);
            (held + own).max(0.0)
        })
    }

    /// The share of a hit of `category` by `attacker` that the worn armor of player `number`
    /// takes off: of [`SimWorld::player_armor`], a mob's hit by [`mob_hit_armor_share`] against
    /// its level's gear score, else (a player's) by [`armor_share`] against
    /// [`SimWorld::attacker_gear_score`].
    pub(super) fn worn_armor_share(
        &mut self,
        number: u64,
        attacker: u64,
        category: DamageCategory,
    ) -> f64 {
        let armor = self.player_armor(number, category);
        match self.mob_gear_score(attacker) {
            Some(gear_score) => mob_hit_armor_share(armor, gear_score),
            None => armor_share(armor, self.attacker_gear_score(attacker)),
        }
    }

    /// [`SimWorld::worn_armor_share`] of the hits of each category.
    fn worn_armor_shares(&mut self, number: u64, attacker: u64) -> ArmorShares {
        ArmorShares {
            physical: self.worn_armor_share(number, attacker, DamageCategory::Physical),
            elemental: self.worn_armor_share(number, attacker, DamageCategory::Elemental),
        }
    }

    /// `worn` once the rend effects of the player `defender` lower its armor
    /// ([`SimWorld::player_armor_scale`]); a ghost's (`None`) take theirs at home.
    fn rent_armor_shares(&self, defender: Option<Entity>, worn: ArmorShares) -> ArmorShares {
        let rent = |category| {
            rent_share(
                worn.against(category),
                defender.map_or(1.0, |defender| self.player_armor_scale(defender, category)),
                category,
            )
        };
        ArmorShares {
            physical: rent(DamageCategory::Physical),
            elemental: rent(DamageCategory::Elemental),
        }
    }

    /// The parts of the hit of `attacker` in `style` as they land on player `target` (its
    /// `entity`), and the share of the hit that its status effects let through (`Abs*`, each
    /// part by its own type).
    fn landed_parts(
        &mut self,
        entity: Entity,
        target: u64,
        attacker: u64,
        style: &MobHitStyle,
    ) -> (f64, Vec<LandedPart>) {
        let worn = self.worn_armor_shares(target, attacker);
        let rent = self.rent_armor_shares(Some(entity), worn);
        // each part, what lands of it after armor, and the share that effects and gems let through
        let weighed: Vec<(HitPart, f64, f64)> = style
            .parts()
            .into_iter()
            .map(|part| {
                let dealt = part.share
                    * (1.0 - rent.against(part.category))
                    * self.mob_hit_scale(attacker, part.tag);
                let let_through = (self.player_taken_share(entity, part.tag)
                    - self.worn_ward(entity, part.tag))
                .max(0.0);
                (part, dealt, let_through)
            })
            .collect();
        let dealt: f64 = weighed.iter().map(|(_, dealt, _)| dealt).sum();
        let through: f64 = weighed
            .iter()
            .map(|(_, dealt, let_through)| dealt * let_through)
            .sum();
        let share_of = |part: f64, whole: f64| if whole > 0.0 { part / whole } else { 0.0 };
        let parts = weighed
            .iter()
            .map(|(part, dealt, let_through)| LandedPart {
                tag: part.tag,
                share: share_of(dealt * let_through, through),
                kept: (1.0 - worn.against(part.category)) * let_through,
            })
            .collect();
        (share_of(through, dealt), parts)
    }

    /// how the damage over time `tick` of a mob's effect lands on player `number` (`entity`);
    /// `None` for one without a damage type and for one of no mob. Observed (retail 3601): the
    /// armor takes its share when a hit gave the effect (scorpion, slinger, naga; 6,237 of 6,339
    /// typed ticks lost a share), none when no hit did (`AI_Poison_55` of an earth wolf, the
    /// sandworm's storm). the player's resistances count for both (0.85, 1.15 and 6.0 on ticks
    /// without armor), and a tick without a type takes neither (2,155 of 2,260 whole, 105 at 0.9 by
    /// something else: Unknown)
    pub(super) fn tick_landing(
        &mut self,
        entity: Entity,
        number: u64,
        tick: &VitalsTick,
    ) -> Option<TickLanding> {
        let tag = tick
            .damage_type
            .filter(|_| spawn_index(tick.source).is_some())?;
        let style = MobHitStyle::of_typed_tick(tag, tick.armor.unwrap_or(DamageCategory::True));
        let worn = self.worn_armor_shares(number, tick.source);
        let armor = self.rent_armor_shares(Some(entity), worn);
        let (through, parts) = self.landed_parts(entity, number, tick.source, &style);
        Some(TickLanding {
            style,
            dealt: 1.0 - armor.against(style.category),
            through,
            scale: parts.first()?.kept as f32,
        })
    }

    /// the hit of mob `mob` without a row's factor and before armor: what the effects it gives take
    /// their share of. `None` for one that is no mob here
    pub(super) fn mob_plain_hit(&self, mob: u64) -> Option<f64> {
        let state = self.mobs.get(mob)?;
        Some(f64::from(mob_hit(&state.attack, NO_ARMOR_SHARE).amount))
    }

    /// the share that the ward gems player `entity` wears take off a hit of damage type `tag`
    /// (elements on retail hits; slash, thrust and strike Inferred: same table and columns).
    /// a perk with `OnlyInOpenWorld` takes nothing off in an instance
    fn worn_ward(&self, entity: Entity, tag: u8) -> f64 {
        self.world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref())
            .map_or(0.0, |gear| {
                let in_open_world = self.instance_run.is_none();
                self.combat
                    .data
                    .worn_ward(&gear.worn_perks(), tag, in_open_world)
            })
    }

    /// The damage that the effects mob `mob` holds add to its hits (`OnHitAffixes`: the buff a
    /// mob rolls for its life, a leader's call, a rage). Observed (retail 3601): the shots of a
    /// musketeer are half `Fire`, half `Nature` or whole by the buff it shows.
    fn held_affixes(&self, mob: u64) -> Vec<AffixDamage> {
        self.mob_effects.get(&mob).map_or_else(Vec::new, |effects| {
            self.combat
                .data
                .effect_affixes()
                .iter()
                .filter(|(effect, _)| effects.holds(*effect))
                .map(|(_, affix)| *affix)
                .collect()
        })
    }

    /// the affixes of a hit of `row` by mob `mob`: the row's own, then those of the effects the
    /// mob holds when the row takes them ([`AttackRow::takes_held_affixes`])
    fn mob_affixes(&self, mob: u64, row: &AttackRow) -> [Option<AffixDamage>; MAX_HIT_AFFIXES] {
        let held = if row.takes_held_affixes() {
            self.held_affixes(mob)
        } else {
            Vec::new()
        };
        hit_affixes(row.affix.into_iter().chain(held))
    }

    /// The `GearScore` of the level row (`VitalsLevelData`) of mob or defended object `attacker`;
    /// `None` for any other attacker.
    fn mob_gear_score(&mut self, attacker: u64) -> Option<u32> {
        self.mobs
            .level(attacker)
            .or_else(|| self.encounter_objects.defended_level(attacker))
            .and_then(|level| self.combat.data.level(level))
            .map(|row| row.gear_score)
    }

    /// The gear score of `attacker` that a defender's armor mitigates: a mob's level row's
    /// `GearScore` (`VitalsLevelData`), a player's weapon in the hand; else (a player of another
    /// sim, a player with no weapon) the weakest weapon gear score, `Min Possible Weapon Gear
    /// Score` (Inferred).
    pub(super) fn attacker_gear_score(&mut self, attacker: u64) -> u32 {
        let mob = self.mob_gear_score(attacker);
        let player = self.player_by_number(attacker).and_then(|entity| {
            let (_, gear_score) = self
                .world
                .get::<Player>(entity)?
                .gear
                .as_ref()?
                .main_weapon()?;
            Some(gear_score)
        });
        mob.or(player)
            .unwrap_or(nw_sim_core::combat::MIN_WEAPON_GEAR_SCORE)
    }

    /// The armor rating of player `number` against a hit of `category`: over its worn armor
    /// items, each item's share of a set (`ArmorRatingScaleFactor`) times its set's physical or
    /// elemental scale factor times the rating of its gear score ([`armor_rating`];
    /// `ArmorItemDefinitions`). Inferred: the pieces add. Retail check:
    /// `a_player_keeps_the_retail_share_of_a_mob_hit` of `nw-sim-core`.
    /// A player of another sim (a ghost) rates by the items that show on it, at their base gear
    /// score (Inferred: a ghost carries no gear score).
    pub(super) fn player_armor(&mut self, number: u64, category: DamageCategory) -> f64 {
        let entity = self.player_by_number(number);
        let worn: Vec<(&str, u32)> =
            match entity.and_then(|entity| self.world.get::<Player>(entity)?.gear.as_ref()) {
                Some(gear) => {
                    let visible = gear.visible_items();
                    ARMOR_SLOTS
                        .iter()
                        .filter_map(|slot_id| {
                            let gear_score = visible
                                .iter()
                                .find(|item| item.slot == *slot_id)?
                                .item?
                                .gear_score;
                            Some((gear.worn_item(*slot_id)?, gear_score))
                        })
                        .collect()
                }
                None => self
                    .ghost(number)
                    .and_then(|(_, ghost)| ghost.player.as_ref())
                    .map(|player| {
                        player
                            .items
                            .iter()
                            .flatten()
                            .filter(|item| ARMOR_SLOTS.contains(&u32::from(item.slot)))
                            .filter_map(|item| {
                                let kit = self.content.kits.item_at(item.item_index)?;
                                Some((kit.item_id.as_str(), kit.gear_score))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            };
        worn.into_iter()
            .filter_map(|(item, gear_score)| {
                let armor = self.combat.data.armor_of_item(item)?;
                let scale = if category == DamageCategory::Elemental {
                    armor.elemental_scale
                } else {
                    armor.physical_scale
                };
                Some(armor.rating_share * scale * armor_rating(gear_score))
            })
            .sum()
    }

    /// How the hit `intent` of a mob, of the move hit `move_hit` when it has one, lands on the
    /// player `defender`, from its damage rows: the row's damage type and affix, its multiple, and
    /// the stamina a block takes ([`AttackRow::block_stamina`], with the `BlockStability` of a
    /// defender of this sim ([`SimWorld::block_stability`]) and its level
    /// ([`SimWorld::level_block_scale`]), else of the config's weapon: a player of another sim
    /// blocks there, and its sim takes the level then). The row is the damage window's (its
    /// multiple is the row's coefficient, [`crate::mobs::ROW_CARRIES_ATTACK`]), or a paced mob's
    /// move row over its attack row (which the pace's attack factor fits), times its second
    /// phase's multiple. A mob without rows the tables have hits with [`DEFAULT_HIT_TAG`] and
    /// takes [`DEFAULT_BLOCK_STAMINA`].
    fn mob_hit_style(
        &self,
        intent: &MobAttackIntent,
        move_hit: Option<MoveHit>,
        defender: Option<Entity>,
    ) -> MobHitStyle {
        let data = &self.combat.data;
        let plain = MobHitStyle {
            spares_downed: intent
                .strike
                .as_ref()
                .is_none_or(|strike| strike.spares_downed),
            ..MobHitStyle::PLAIN
        };
        // The mob's empower buffs raise what a block takes (`StaminaDamageModifier`).
        // A multiple near 1.
        let empower = self.mob_effects.get(&intent.mob).map_or(1.0, |effects| {
            effects.block_stamina_scale(&self.content.status_effects) as f32
        });
        let stability = defender.map_or(data.weapon().block_stability, |defender| {
            self.block_stability(defender)
        });
        let level_scale = defender.map_or(FULL_BLOCK_SCALE, |defender| {
            self.level_block_scale(self.mobs.level(intent.mob), defender)
        });
        let price_scale = empower * level_scale;
        let block_stamina_raise = self.mob_block_stamina_raise(intent.mob) as f32;
        if let Some(strike) = &intent.strike {
            let Some(row) = data.mob_attack(&strike.table, &strike.row) else {
                tracing::warn!(mob = intent.mob, ?strike, "mob damage row missing");
                return plain;
            };
            let weapon = strike
                .weapon
                .as_deref()
                .and_then(|weapon| data.weapon_of_item(weapon));
            let ammo = strike
                .ranged
                .as_ref()
                .and_then(|clip| clip.ammo.as_deref())
                .map_or(PLAIN_DAMAGE_FACTOR, |ammo| data.ammo_damage(ammo));
            let block_stamina = match (strike.beam_block, weapon) {
                // A few dozen stamina points.
                (Some(price), _) => row.block_price(f64::from(price), stability) as f32,
                (None, Some(weapon)) => row.block_stamina(weapon, stability) as f32,
                (None, None) => DEFAULT_BLOCK_STAMINA,
            };
            return MobHitStyle {
                tag: row.damage_type.unwrap_or(DEFAULT_HIT_TAG),
                affixes: self.mob_affixes(intent.mob, row),
                damage_scale: row.coefficient,
                ammo,
                block_stamina: block_stamina * price_scale,
                block_stamina_raise,
                row: Some(RowKey::of(&row.table, &row.damage_id)),
                ranged: row.ranged,
                blockable: row.blockable,
                spares_downed: plain.spares_downed,
                category: row.category,
                power_level: row.power_level,
                hit_stun: row.hit_stun,
                // A stagger of a few hundred.
                stagger: weapon.map_or(0.0, |weapon| row.stagger(weapon) as f32),
                // A count of a few hits.
                breakout: row.stun_breakout as f32,
                forced: row.forced,
                beam: strike.beam_block.is_some(),
                effect: None,
                thing: None,
            };
        }
        let mob = intent.mob;
        let Some(attack) = self.mobs.attack(mob) else {
            return plain;
        };
        let attack_row = data.table_attack(attack.table, attack.row);
        let row = match move_hit {
            Some(hit) => data.table_attack(attack.table, hit.row),
            None => attack_row,
        };
        let weapon = data.weapon_of_item(attack.weapon);
        let (Some(row), Some(attack_row), Some(weapon)) = (row, attack_row, weapon) else {
            tracing::warn!(mob, ?attack, "mob attack rows missing");
            return plain;
        };
        let phase_mult = self
            .mobs
            .phase_two(mob)
            .map_or(1.0, |phase| phase.damage_mult);
        MobHitStyle {
            tag: row.damage_type.unwrap_or(DEFAULT_HIT_TAG),
            affixes: self.mob_affixes(intent.mob, row),
            damage_scale: row.coefficient / attack_row.coefficient * phase_mult,
            ammo: PLAIN_DAMAGE_FACTOR,
            // A few dozen stamina points.
            block_stamina: row.block_stamina(weapon, stability) as f32 * price_scale,
            block_stamina_raise,
            row: Some(RowKey::of(&row.table, &row.damage_id)),
            ranged: row.ranged,
            blockable: row.blockable,
            spares_downed: plain.spares_downed,
            category: row.category,
            power_level: row.power_level,
            hit_stun: row.hit_stun,
            // A stagger of a few hundred.
            stagger: row.stagger(weapon) as f32,
            // A count of a few hits.
            breakout: row.stun_breakout as f32,
            forced: row.forced,
            beam: false,
            effect: None,
            thing: None,
        }
    }

    /// what a block of player `defender` pays of a mob's price: less against a mob below its
    /// level ([`block_level_scale`]), all when `mob_level` is not known
    fn level_block_scale(&self, mob_level: Option<u32>, defender: Entity) -> f32 {
        mob_level.zip(self.world.get::<Player>(defender)).map_or(
            FULL_BLOCK_SCALE,
            |(mob, player)| {
                block_level_scale(
                    mob,
                    self.content.progression.shown_level_of(player.experience),
                )
            },
        )
    }

    /// what the block tracker ([`REPEATED_BLOCK_EFFECTS`]) of player `entity` does at a blocked
    /// hit of `attacker` with row `row`: the abilities the held effects equip that the hit fires,
    /// by their own rows. a held block meets their `RequireReaction` (Observed: 5 of 5 retail held
    /// blocks with no health lost started the effect)
    fn repeated_block<'a>(
        &self,
        content: &'a PlayerContent,
        (entity, attacker): (Entity, u64),
        row: Option<RowKey>,
        now_ms: u64,
    ) -> Vec<Fired<'a>> {
        let Some(player) = self.world.get::<Player>(entity) else {
            return Vec::new();
        };
        let equipped: Vec<HeldAbility<'a>> = REPEATED_BLOCK_EFFECTS
            .iter()
            .filter_map(|effect| content.status_effects.by_id(effect))
            .filter(|rule| player.status_effects.holds(rule.crc))
            .filter_map(|rule| Some((rule.equip_ability.as_deref()?, PLAIN_ABILITY)))
            .collect();
        if equipped.is_empty() {
            return Vec::new();
        }
        self.with_event(
            content,
            (entity, attacker),
            (&[Trigger::BlockedHitTaken], EventCause::default()),
            (row, true),
            now_ms,
            |_, ready, event, effects| {
                let book = &content.passive_abilities;
                fired(book, &equipped, ready, event, effects, now_ms)
            },
        )
        .unwrap_or_default()
    }

    /// puts on player `entity` the effects that `repeated` ([`SimWorld::repeated_block`]) gives
    /// its holder at a block that held
    fn note_repeated_block(
        &mut self,
        content: &PlayerContent,
        entity: Entity,
        repeated: &[Fired<'_>],
    ) {
        let server_ms = self.server_ms;
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let holder = Application::plain(player.number);
        for effect in repeated.iter().flat_map(|fired| &fired.ability.effects) {
            if let Effect::Apply {
                side: Side::Holder,
                ids,
            } = effect
            {
                for id in ids {
                    player
                        .status_effects
                        .add_named(&content.status_effects, id, holder, server_ms);
                }
            }
        }
    }

    /// what the level gap makes of the hit `blow` of mob `mob` on player `defender`
    /// ([`nw_content::combat::CombatData::incoming_hit`]), with the level of the mob; `None` when
    /// it leaves the hit as it is. a hit with no damage row has no power level to change, and a
    /// player's hit was never seen to change
    pub(super) fn incoming_hit(
        &self,
        mob: u64,
        defender: Entity,
        blow: &Blow,
    ) -> Option<(IncomingHit, u32)> {
        blow.row?;
        let level = self.mob_level(mob)?;
        let experience = self.world.get::<Player>(defender)?.experience;
        let gap = self.content.progression.level_gap(experience, level);
        let hit = self.combat.data.incoming_hit(blow.power_level, gap)?;
        Some((hit, level))
    }

    /// the level of mob `mob`, one of this sim or the ghost of another sim's
    fn mob_level(&self, mob: u64) -> Option<u32> {
        self.mobs
            .level(mob)
            .or_else(|| Some(self.ghost(mob)?.1.mob?.level))
    }

    /// How the player `entity` (number `target`) takes the hit of `amount` of `attacker` (a mob,
    /// or a player's PvP hit) whose block takes the stamina of `blow`: the health it takes and
    /// how its block met the hit, or `None` when it takes none.
    ///
    /// - A player whose client has not spawned into the world yet takes no hit (spawn
    ///   protection: it would die at the loading screen otherwise).
    /// - A swing into a dodge roll misses: retail sends no hit message then.
    /// - A held block with stamina takes the hit's block stamina and no health; in the tutorial
    ///   retail sends 2218 `blocked` 1 with no 3601, in the open world only the stamina change
    ///   (newchar-retail 1353915: `cur` 100 to 86.8, no 2218, no 3601).
    /// - The blocked hit that takes the last stamina breaks the guard: it takes half its health
    ///   and the block ends until the key is let go (newchar-retail 422387: `cur` 24.265 to 0,
    ///   2218 `blocked` 1 and a 3601 of 17.025, the same attack unblocked 34.05; `isBlockActive`
    ///   0 at 422423 while the key stayed held).
    /// - In the tutorial every other hit comes with 2218 `blocked` 0; retail sent no 2218 in the
    ///   open world (0 of 34 hits in general-other-01, none in newchar-retail after 764894).
    /// - A projectile's hit (`blow`'s flag) is blocked only by a weapon with `CanBlockRanged`
    ///   ([`SimWorld::ranged_block_of`]): its block takes the block stamina times
    ///   `RangedBlockStaminaDamageScaling`, and `RangedBlockHealthDamageScaling` of the health
    ///   passes it. Observed: 4 of 5 retail great sword blocks of a mob's ranged row paid the 0.7;
    ///   that the health share passes is Inferred from the data.
    /// - A block's price takes one sum: what the attacker's effects add ([`Blow::stamina_raise`]),
    ///   less the player's reductions and the 0.15 of a second hit within 0.5 s
    ///   ([`SimWorld::repeated_block`]), for a player's hit too (Inferred: the rows ask nothing
    ///   about the attacker).
    /// - A block fires the player's `OnBlockedHitTaken` passives, a guard break its
    ///   `OnBlockBreak` ones ([`super::passives`]); the hit's row `row` is known for a mob of
    ///   this sim.
    /// - A held block that takes the whole hit plays its hit reaction here
    ///   ([`super::hit_reaction`]: the upper-body shake); a hit that passes plays it where it
    ///   lands ([`SimWorld::shake`]).
    fn defend(
        &mut self,
        entity: Entity,
        (target, attacker): (u64, u64),
        (amount, row): (u32, Option<RowKey>),
        blow: Blow,
        now_ms: u64,
    ) -> Option<(u32, Option<Guard>)> {
        let vitals = *self.world.get::<Vitals>(entity)?;
        if !vitals.spawned {
            return None;
        }
        if self.shield_takes_hit(entity, (target, attacker), row, now_ms) {
            return None;
        }
        let tutorial = self.is_tutorial();
        let ranged_block = blow.ranged.then(|| self.ranged_block_of(entity));
        let (can_block, block_stamina, passes) = match ranged_block {
            None => (blow.blockable, blow.stamina, 0.0),
            Some(None) => (false, blow.stamina, 1.0),
            Some(Some(block)) => (
                blow.blockable,
                // A few dozen stamina points.
                blow.stamina * block.stamina_scale as f32,
                block.health_scale,
            ),
        };
        // The passives of a blocked hit take a share of its block stamina. The row of
        // `Passive_Greatsword_Def_7` ("reduce the stamina damage from all attacks while blocking")
        // names `OnBlockedHit`.
        let mut block_mods = self.passive_hit_mods(
            entity,
            attacker,
            &[Trigger::BlockedHitTaken, Trigger::BlockedHit],
            row,
            now_ms,
        );
        let content = Arc::clone(&self.content);
        let repeated = self.repeated_block(&content, (entity, attacker), row, now_ms);
        // one sum with the attacker's raise: `AI_Shattering` 0.5 against a player's 0.15 is 1.35
        block_mods.block_taken +=
            HitMods::of(&repeated).block_taken - f64::from(blow.stamina_raise);
        let block_taken = block_mods.block_taken_scale();
        let mut player = self.world.get_mut::<Player>(entity)?;
        let block_up = !player.script.block_disabled;
        // A few dozen stamina points.
        let block_stamina = block_stamina * block_taken as f32;
        let guard = (can_block && vitals.blocking() && block_up && player.stamina.current() > 0.0)
            .then(|| player.stamina.blocked_hit(block_stamina));
        let stamina = player.stamina.current();
        let connection = player.connection.clone();
        tracing::debug!(
            attacker,
            target,
            guards = vitals.guards,
            guard_broken = vitals.guard_broken,
            ?guard,
            stamina,
            amount,
            "hit on a player"
        );
        if tutorial {
            self.send_reliable(
                connection,
                &ServerMessage::MeleeHit(MeleeHitMsg::on(target, guard.is_some())),
            );
        }
        let passed = match guard {
            // A hit of a few hundred points.
            Some(Guard::Held) => {
                Some((f64::from(amount) * passes).round() as u32).filter(|passed| *passed > 0)
            }
            Some(Guard::Broken) => {
                self.world.get_mut::<Vitals>(entity)?.guard_broken = true;
                Some(amount / BROKEN_GUARD_DAMAGE_DIVISOR)
            }
            None => Some(amount),
        };
        if guard == Some(Guard::Held) {
            self.note_repeated_block(&content, entity, &repeated);
        }
        if guard.is_some() {
            self.outpost_rush_blocked(target, amount.saturating_sub(passed.unwrap_or(0)));
        }
        let trigger = match guard {
            Some(Guard::Held) => Some(Trigger::BlockedHitTaken),
            Some(Guard::Broken) => Some(Trigger::BlockBreak),
            None => None,
        };
        if let Some(trigger) = trigger {
            self.run_passives(
                (entity, attacker),
                &[trigger],
                (row, passed.unwrap_or(0)),
                now_ms,
            );
        }
        // The hit fills the player's heart rune: its row's `HitRuneCharge`, or
        // `HitBlockedRuneCharge` for a block that held.
        if let Some(row) = row {
            let charge = self.combat.data.rune_charge(row);
            let points = if matches!(guard, Some(Guard::Held)) {
                charge.hit_blocked
            } else {
                charge.hit
            };
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                // A charge of some points.
                #[allow(clippy::cast_possible_truncation, reason = "charge points up to 100")]
                player.abilities.charge.gain(points as f32);
            }
        }
        if passed.is_none() {
            // A block that took the whole hit lands nothing, and still shakes the upper body
            // (Observed, newchar 2026-09-18: `22=20` after the blocked 2218 at 414.090 s).
            self.react_to_hit(entity, attacker, blow, guard, now_ms);
        }
        passed.map(|amount| (amount, guard))
    }

    /// The hit reaction of the hit of `attacker` (a mob or a player) that `outcome` landed on
    /// player `entity` with `blow` and `guard` ([`super::hit_reaction`]): a hit that left the
    /// player alive shakes it.
    fn shake(
        &mut self,
        entity: Entity,
        attacker: u64,
        (blow, guard): (Blow, Option<Guard>),
        outcome: Option<&AttackOutcome>,
        now_ms: u64,
    ) {
        if matches!(outcome, Some(AttackOutcome::Hit { .. })) {
            self.react_to_hit(entity, attacker, blow, guard, now_ms);
        }
    }

    /// A mob hit from another sim on player `target` of this one, with `blow` (its block stamina
    /// and whether it is a projectile's): it takes its block and dodge here, where the player's
    /// state is, then lands. Returns `None` when it takes no health
    /// (see [`SimWorld::defend`]) or the player is not here.
    pub fn remote_mob_hit(
        &mut self,
        target: u64,
        attacker: u64,
        amount: u32,
        blow: Blow,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let entity = self.player_by_number(target)?;
        if self.passes_mob_hit(entity, blow.spares_downed, now_ms) {
            return None;
        }
        // the mob's sim does not know the player's level, but this one has the mob's ghost
        let blow = Blow {
            stamina: blow.stamina * self.level_block_scale(self.mob_level(attacker), entity),
            ..blow
        };
        let (amount, guard) =
            self.defend(entity, (target, attacker), (amount, blow.row), blow, now_ms)?;
        let style = MobHitStyle {
            row: blow.row,
            spares_downed: blow.spares_downed,
            ..MobHitStyle::PLAIN
        };
        let outcome = self.apply_hit_with(target, attacker, amount, 0, now_ms, Some(&style));
        self.shake(entity, attacker, (blow, guard), outcome.as_ref(), now_ms);
        if outcome.is_some() {
            self.run_passives(
                (entity, attacker),
                &[Trigger::HitTaken],
                (None, amount),
                now_ms,
            );
        }
        outcome
    }

    /// Applies the mobs' hits on the players of this sim; a hit on a player ghost goes to its
    /// sim. A swing of a damage window is judged again each tick while its window is open, for the
    /// players it did not hit yet: the body still moves in by its `Homing` clips then. Judged
    /// once at the window's start, the beach first mate's `Attack_Close_2H_Axe_05` (window
    /// 0.650 to 1.067 s, homing move 0.600 to 0.833 s) missed a player 2.6 m away who stood
    /// still (live 2026-11-26 00:22). Retail: 5 hits of that attack landed 687 to 779 ms after
    /// its start, inside the window and after its start, from starts up to 3.07 m away.
    pub(super) fn mob_hits(
        &mut self,
        intents: Vec<(MobAttackIntent, Option<MoveHit>)>,
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        let mobs = &self.mobs;
        self.swing_hits.retain(|mob, _| mobs.lives(*mob));
        // A mob that died or reeled since its first look does not hit any more.
        let waiting: Vec<_> = std::mem::take(&mut self.open_swings)
            .into_iter()
            .filter(|open| {
                self.mobs.lives(open.swing.mob)
                    && !self
                        .mob_timelines
                        .reeled_since(open.swing.mob, open.since_ms)
            })
            .map(|open| (open.swing, open.hit, Some((open.since_ms, open.judged))))
            .collect();
        let mut on_others = Vec::new();
        let mut on_targets: Vec<AttackOutcome> = intents
            .into_iter()
            .map(|(intent, move_hit)| (intent, move_hit, None))
            .chain(waiting)
            .filter_map(|(intent, move_hit, waits)| {
                if EncounterObjects::is_object(intent.target) {
                    self.mob_hit_on_object(&intent, move_hit, now_ms);
                    return None;
                }
                if let Some(held) = self.war_structure(intent.target) {
                    self.mob_hit_on_structure(&intent, move_hit, held);
                    return None;
                }
                let defender = self.player_by_number(intent.target);
                let (amount, style, at) = self.mob_intent_hit(&intent, move_hit, defender)?;
                if waits.is_none() {
                    // The row and its block stamina let a guard break be checked against the
                    // damage table (live 2026-12-12: heavy hits took 40 to 58 stamina).
                    tracing::debug!(
                        mob = intent.mob,
                        target = intent.target,
                        x = at.x,
                        y = at.y,
                        z = at.z,
                        amount,
                        attack = intent.strike.as_ref().map(|strike| strike.row.as_str()),
                        block_stamina = style.block_stamina,
                        "mob attack"
                    );
                }
                if let Some(clip) = intent
                    .strike
                    .as_ref()
                    .and_then(|strike| strike.ranged.as_ref())
                {
                    self.fire_mob_shot(&intent, clip, amount, style, at, now_ms);
                    return None;
                }
                let now = SwingMoment {
                    at_ms: now_ms,
                    frame: body_frame(
                        at,
                        self.mobs
                            .facing(intent.mob)
                            .unwrap_or_else(|| yaw_toward(at, intent.target_at)),
                    ),
                };
                let moments = (waits.map(|(_, judged)| judged), now);
                self.mob_swing_on_pylons(&intent, &style, moments, now_ms);
                on_others.extend(self.mob_swing_on_others(&intent, move_hit, moments, now_ms));
                // A swing at a player who moved away misses: retail sends no hit message.
                let body = self.player_place(intent.target)?;
                let reaches = self.mob_swing_reaches(&intent, moments, body);
                let open = intent.strike.as_ref().is_some_and(|strike| {
                    strike
                        .open_until_ms
                        .is_some_and(|until_ms| now_ms < until_ms)
                        && strike
                            .hit
                            .as_ref()
                            .is_some_and(|hit| self.mobs.plays_swing(intent.mob, hit.swing))
                });
                if open {
                    self.open_swings.push(OpenMobSwing {
                        since_ms: waits.map_or(self.server_ms, |(since_ms, _)| since_ms),
                        judged: now,
                        swing: intent.clone(),
                        hit: move_hit,
                    });
                }
                if !reaches {
                    // A swing that hit this target before is no attack that did not start.
                    let struck = intent
                        .strike
                        .as_ref()
                        .and_then(|strike| strike.hit.as_ref())
                        .is_some_and(|hit| {
                            self.swing_hits
                                .get(&intent.mob)
                                .is_some_and(|hits| hits.struck(hit.swing, intent.target))
                        });
                    if !open && !struck {
                        tracing::debug!(
                            mob = intent.mob,
                            attack = intent.strike.as_ref().map(|strike| strike.row.as_str()),
                            reason = "out of reach",
                            distance = at.horizontal_distance(body),
                            dz = body.z - at.z,
                            "mob attack not started"
                        );
                    }
                    return None;
                }
                // The other windows of a key that hit already are the same hit.
                if !self.first_swing_hit(&intent, intent.target) {
                    return None;
                }
                self.land_mob_hit(intent.target, intent.mob, amount, style, now_ms)
            })
            .collect();
        on_targets.append(&mut on_others);
        on_targets
    }

    /// Where player `number` is: one of this sim, or a ghost.
    pub(super) fn player_place(&mut self, number: u64) -> Option<Position> {
        match self.player_by_number(number) {
            Some(entity) => Some(self.world.get::<Body>(entity)?.motion.position()),
            None => self.ghost(number).map(|(_, ghost)| ghost.position),
        }
    }

    /// The hits of the swing `intent` on the players beside its target: the shape of its clip
    /// hits each one it touches between `moments`, once. Observed (retail, 833 ledgers): 880 of
    /// the 11,322 swing hits on the recorded player came from a mob that looked at another player
    /// since before the swing; of 776 players within 1 m of the hit one, 186 lost health within
    /// 50 ms of the hit, 20 to 33 a second or two away from it.
    fn mob_swing_on_others(
        &mut self,
        intent: &MobAttackIntent,
        move_hit: Option<MoveHit>,
        moments: (Option<SwingMoment>, SwingMoment),
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        let swings_shape = intent
            .strike
            .as_ref()
            .is_some_and(|strike| strike.shape.is_some());
        if !swings_shape {
            return Vec::new();
        }
        let owner = self.mobs.owner(intent.mob);
        let mut hits = Vec::new();
        for seen in self.players_seen() {
            if seen.entity == intent.target
                || owner.is_some_and(|owner| owner != seen.entity)
                || !self.mob_swing_reaches(intent, moments, seen.position)
                || !self.first_swing_hit(intent, seen.entity)
            {
                continue;
            }
            let hit = MobAttackIntent {
                target: seen.entity,
                target_at: seen.position,
                ..intent.clone()
            };
            let defender = self.player_by_number(seen.entity);
            if let Some((amount, style, _)) = self.mob_intent_hit(&hit, move_hit, defender) {
                hits.extend(self.land_mob_hit(seen.entity, intent.mob, amount, style, now_ms));
            }
        }
        hits
    }

    /// The amount and style of the hit of `intent` on its target `defender` (`None`: a player
    /// ghost), and where the mob is: its attack's hit after the target's armor, scaled by its
    /// row and its effects.
    pub(super) fn mob_intent_hit(
        &mut self,
        intent: &MobAttackIntent,
        move_hit: Option<MoveHit>,
        defender: Option<Entity>,
    ) -> Option<(u32, MobHitStyle, Position)> {
        // The same hit for a player of this sim and one of another (a ghost).
        let style = self.mob_hit_style(intent, move_hit, defender);
        let worn = self.worn_armor_shares(intent.target, intent.mob);
        let armor = self.rent_armor_shares(defender, worn);
        let (amount, at) = self.mob_hit_through(intent, &style, &armor)?;
        Some((amount, style, at))
    }

    /// The amount of the hit of `intent` in `style` once `armor` takes its share off each part,
    /// and where the mob is: its attack's hit ([`SimWorld::hit_source`]), scaled by its row and
    /// its effects.
    fn mob_hit_through(
        &self,
        intent: &MobAttackIntent,
        style: &MobHitStyle,
        armor: &ArmorShares,
    ) -> Option<(u32, Position)> {
        let own_damage = intent.strike.as_ref().and_then(|strike| strike.base_damage);
        let (mut attack, at) = self
            .hit_source(intent.mob)
            .or_else(|| self.thing_hit_source(intent.mob, own_damage?.into()))?;
        if let Some(base_damage) = own_damage {
            attack.base_damage = f64::from(base_damage);
        }
        let scaled: f64 = style
            .parts()
            .iter()
            .map(|part| {
                let hit = mob_hit(&attack, armor.against(part.category));
                f64::from(hit.amount)
                    * style.damage_scale
                    * part.share
                    * self.mob_hit_scale(intent.mob, part.tag)
            })
            .sum();
        // A hit of a few hundred points.
        Some((scaled.round() as u32, at))
    }

    /// Whether the swing `intent` meets `target` for the first time under its damage key.
    fn first_swing_hit(&mut self, intent: &MobAttackIntent, target: u64) -> bool {
        intent
            .strike
            .as_ref()
            .and_then(|strike| strike.hit.as_ref())
            .is_none_or(|hit| {
                self.swing_hits
                    .entry(intent.mob)
                    .or_default()
                    .first(hit, target)
            })
    }

    /// The swing `intent` of a mob in `style` also lands on each pylon it reaches between
    /// `moments` ([`Self::mob_swing_reaches`], [`super::ice_pylons`]), once each (Observed: a
    /// retail pylon lost health among the mobs of an expedition).
    fn mob_swing_on_pylons(
        &mut self,
        intent: &MobAttackIntent,
        style: &MobHitStyle,
        moments: (Option<SwingMoment>, SwingMoment),
        now_ms: u64,
    ) {
        for (pylon, place) in self.standing_pylons() {
            if self.mob_swing_reaches(intent, moments, place)
                && self.first_swing_hit(intent, pylon)
                && let Some((amount, _)) = self.mob_hit_through(intent, style, &ArmorShares::NONE)
            {
                self.mob_hits_pylon(intent.mob, pylon, amount, now_ms);
            }
        }
    }

    /// The hit of `intent` on the defended start object it targets
    /// ([`super::encounter_roots::EncounterObjects::hurt`]), at `now_ms`: its row's hit after
    /// the armor of the object's vitals level against the mob's gear score, as a player's hit on
    /// a mob takes its level's armor (Inferred: the structure's own `PhysicalMitigation` and
    /// `ABS` cells are not read, as for a mob). Inferred: it lands when its window comes, with
    /// no reach check (the tree starts the structure attack within 2.25 m of the object, which
    /// does not move), and a ranged clip's shot lands at once.
    fn mob_hit_on_object(
        &mut self,
        intent: &MobAttackIntent,
        move_hit: Option<MoveHit>,
        now_ms: u64,
    ) {
        let Some(armor) = self
            .encounter_objects
            .defended_level(intent.target)
            .and_then(|level| self.combat.data.level(level))
            .copied()
        else {
            return;
        };
        let style = self.mob_hit_style(intent, move_hit, None);
        let gear_score = self.attacker_gear_score(intent.mob);
        let share = |category| armor_share(mob_armor(&armor, category), gear_score);
        let armor = ArmorShares {
            physical: share(DamageCategory::Physical),
            elemental: share(DamageCategory::Elemental),
        };
        let Some((amount, _)) = self.mob_hit_through(intent, &style, &armor) else {
            return;
        };
        if self.encounter_objects.hurt(intent.target, amount, now_ms) {
            tracing::debug!(
                mob = intent.mob,
                object = intent.target,
                amount,
                health = self.encounter_objects.defended_health(intent.target),
                "mob hit a defended object"
            );
        }
    }

    /// The hit of `intent` on the fort structure `held` it targets (an invasion mob's objective,
    /// [`super::invasions`]): its row's hit after the structure's armor
    /// ([`mob_hit_armor_share`]). It lands as a hit on a defended object does
    /// ([`Self::mob_hit_on_object`]).
    pub(super) fn mob_hit_on_structure(
        &mut self,
        intent: &MobAttackIntent,
        move_hit: Option<MoveHit>,
        held: HeldHit,
    ) {
        let style = self.mob_hit_style(intent, move_hit, None);
        let share = mob_hit_armor_share(STRUCTURE_ARMOR, self.attacker_gear_score(intent.mob));
        let armor = ArmorShares {
            physical: share,
            elemental: share,
        };
        let Some((amount, _)) = self.mob_hit_through(intent, &style, &armor) else {
            return;
        };
        self.hurt_held(held, amount, intent.mob);
        tracing::debug!(
            mob = intent.mob,
            structure = intent.target,
            amount,
            health = self.structure_health(intent.target),
            "mob hit a fort structure"
        );
    }

    /// whether a mob's hit does nothing to player `entity` for its life ([`Vitals::passes_hit`]):
    /// it fires no passive and takes no block then
    fn passes_mob_hit(&self, entity: Entity, spares_downed: bool, now_ms: u64) -> bool {
        let delay_ms = self.content.deaths_door.delay_ms;
        self.world
            .get::<Vitals>(entity)
            .is_some_and(|vitals| vitals.passes_hit(spares_downed, delay_ms, now_ms))
    }

    /// Lands a mob's hit of `amount` in `style` on the player `target`: on a player of this sim
    /// it takes the block and dodge ([`SimWorld::defend`]) and its row's status effects; a hit
    /// on a player ghost goes to its sim.
    pub(super) fn land_mob_hit(
        &mut self,
        target: u64,
        mob: u64,
        amount: u32,
        style: MobHitStyle,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        if let Some(entity) = self.player_by_number(target) {
            if self.passes_mob_hit(entity, style.spares_downed, now_ms) {
                return None;
            }
            // the player's passives that a hit taken fires lower it, in one sum with the buff
            // that `amount` holds already. Observed (retail 3601): 90 hits fit only the sum
            // 1 + 0.25 - 0.2, 11 only the product
            let raised = 1.0 + self.mob_equipped_damage(mob);
            let lowered = self
                .passive_hit_mods(entity, mob, &[Trigger::HitTaken], style.row, now_ms)
                .taken_share;
            let taken = (raised - lowered).max(0.0) / raised;
            // A hit of a few hundred points.
            let amount = (f64::from(amount) * taken).round() as u32;
            let (amount, guard) = self.defend(
                entity,
                (target, mob),
                (amount, style.row),
                style.blow(),
                now_ms,
            )?;
            let outcome = self.apply_hit_with(target, mob, amount, 0, now_ms, Some(&style));
            self.shake(entity, mob, (style.blow(), guard), outcome.as_ref(), now_ms);
            if outcome.is_some() {
                self.player_hit_effects_taken(entity, mob, (style.row, None), amount);
                self.run_passives(
                    (entity, mob),
                    &[Trigger::HitTaken],
                    (style.row, amount),
                    now_ms,
                );
                if guard.is_none() {
                    self.run_mob_hit((mob, entity), (style.row, amount), now_ms);
                }
            }
            return outcome;
        }
        let (owner, ghost) = self.ghost(target)?;
        let owner = owner.clone();
        (ghost.mob.is_none() && ghost.life() != Life::Dead).then(|| {
            AttackOutcome::Remote(self.remote_hit(
                owner,
                (target, mob),
                (amount, 0),
                RemoteBlow::Mob(style.blow()),
            ))
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_sim_core::MobState;

    use super::*;
    use crate::combat::RespawnRefusal;
    use crate::combat::test_support::{TEST_PLAYER_HEALTH, test_data_of};
    use crate::combat::tests::test_combat;
    use crate::config::tests::committed;
    use crate::mobs::{RESPAWN_LOOK_MS, VitalsSpawn, mob_entity};
    use crate::travel_rules::tests::respawn_rules;
    use crate::world::duel::tests::{statuses, winner};
    use crate::world::game_mode_entity::PLAYING_STATUS;
    use crate::world::gear::{self, Gear, HandMove};
    use crate::world::mob_trail::MobPlace;
    use crate::world::tests::{
        BORDER_X, CELL_M, MANY, MAX_PLAYERS, NOW, SERVER_TIME, admit_at, camera_record, connection,
        hold_block, join, messages_to, settings, slot, standing, states_of, table, test_spawn,
        tick, world_with_spawns, world_with_spawns_in,
    };
    use crate::world::{MAX_INPUT_FRAME_S, MoveError, TickOutput, WorldSettings};
    use nw_bus::{Ghost, MobGhost, Point};
    use nw_content::combat::{CombatData, CombatRows};
    use nw_content::player_attacks::stance_key;
    use nw_content::starter::EquipSlot;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
    use nw_messages::client_input::INPUT_FRAME_S;
    use nw_messages::stat_multipliers::PLAIN_STAT_MULTIPLIER;
    use nw_messages::{
        BodyCodec, CombatEffectMsg, DamageDealtMsg, DeathRecapMsg, FacetHeader, RAW_ID_LEN,
        ServerMessage, SpreadHit,
    };
    use nw_sim_core::StartBeach;

    const LIGHT: &str = "1H_Sword_Attack1";
    const MOB_X: f32 = CELL_M / 2.0;
    /// 64 x 1.0 x (1 - 0.35), rounded.
    const SWORD_HIT: u32 = 42;
    const MOB_HEALTH: u32 = 1000;
    const INTERVAL_MS: u64 = crate::config::DEFAULT_MIN_ATTACK_INTERVAL_MS;
    const TICK_MS: u64 = 33;
    /// retail's longest wait for a normal dead mob
    const LONGEST_MOB_RESPAWN_MS: u64 = 300_000;
    /// The committed `min_respawn_ms`.
    const MIN_RESPAWN_MS: u64 = 2_000;
    /// Far beyond any wait.
    const LONG_AFTER_MS: u64 = 60_000;
    const LETHAL: u32 = 100_000;

    fn mob() -> u64 {
        mob_entity(0)
    }

    /// A world with one mob and player 1 two metres from it.
    fn fight() -> SimWorld {
        fight_at(MOB_X + 2.0)
    }

    /// A world with one mob and player 1 at `x`.
    fn fight_at(x: f32) -> SimWorld {
        fight_in(world_with_spawns(vec![test_spawn(MOB_X)]), x)
    }

    /// [`fight`] on the tutorial level.
    fn tutorial_fight() -> SimWorld {
        let mut tutorial = settings(MANY, MAX_PLAYERS);
        tutorial.level = nw_messages::TUTORIAL_LEVEL;
        fight_in(
            world_with_spawns_in(tutorial, vec![test_spawn(MOB_X)]),
            MOB_X + 2.0,
        )
    }

    /// `world` with player 1 at `x`.
    fn fight_in(mut world: SimWorld, x: f32) -> SimWorld {
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, x);
        world
    }

    fn health_of(world: &mut SimWorld, number: u64) -> Health {
        let entity = world.player_by_number(number).expect("player");
        world.world.get::<Vitals>(entity).expect("vitals").health
    }

    fn mob_health(world: &mut SimWorld) -> Health {
        world.mobs.get_mut(mob()).expect("mob").health
    }

    /// The Demon Storm veil of the live run of 2026-11-30, put next to player 1 at (`x`, 10,
    /// 50): its spawn point (`Darkness_Hive_Membrane_5`, here the test mob) 1.64 m east and
    /// 2.79 m north of the player and 0.82 m below it (live: the player at 7346.30, 2884.60, 64.19
    /// for the spawn at 7347.94, 2887.39, 63.37), its hit box as `content-tool structure-boxes`
    /// placed it (half size 1.6 x 2.5 x 4 m around -1.6, 0.5, 4 of the slice, turned 60 degrees).
    /// The player stands at the box's face: 3.24 m from the spawn point, where 161 live swings
    /// touched nothing. The veil is awake after one tick.
    fn veil_fight(player: [f32; 2]) -> SimWorld {
        const SPAWN_OFFSET: [f32; 3] = [1.64, 2.79, -0.82];
        const TURN_DEG: f32 = 60.0;
        const BOX_CENTRE: [f32; 3] = [-1.6, 0.5, 4.0];
        const HALF_EXTENTS: [f32; 3] = [1.6, 2.5, 4.0];
        const PLAYER_Z: f32 = 50.0;
        let face = [MOB_X, 10.0];
        let spawn = [
            face[0] + SPAWN_OFFSET[0],
            face[1] + SPAWN_OFFSET[1],
            PLAYER_Z + SPAWN_OFFSET[2],
        ];
        let (sin, cos) = TURN_DEG.to_radians().sin_cos();
        let centre = [
            spawn[0] + BOX_CENTRE[0] * cos - BOX_CENTRE[1] * sin,
            spawn[1] + BOX_CENTRE[0] * sin + BOX_CENTRE[1] * cos,
            spawn[2] + BOX_CENTRE[2],
        ];
        let veil = VitalsSpawn {
            position: spawn,
            ..test_spawn(MOB_X)
        };
        let mut world = world_with_spawns(vec![veil]);
        let boxes = nw_world::structure_boxes::StructureBoxes::of([
            nw_world::structure_boxes::StructureBox {
                vitals_id: crate::combat::test_support::TEST_MOB.to_owned(),
                slice: "worldevent_destr_starterbeach_cave_veil_00.dynamicslice".to_owned(),
                spawn,
                spawn_yaw_deg: TURN_DEG,
                centre,
                half_extents: HALF_EXTENTS,
                yaw_deg: TURN_DEG,
                respawn_s: Some([10.0, 10.0]),
            },
        ]);
        assert_eq!(
            world.mobs.set_structure_boxes(&boxes),
            1,
            "the veil spawn takes the box"
        );
        let mut world = fight_in(world, face[0]);
        let entity = world.player_by_number(1).expect("player");
        let place = Position {
            x: player[0],
            y: player[1],
            z: PLAYER_Z,
        };
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion =
            nw_sim_core::Motion::new(place, NOW, &limits);
        tick(&mut world, NOW);
        world
    }

    /// A shot along the face of the veil's box, or at its middle from in front of it, meets the
    /// box; a shot past its side does not.
    #[test]
    fn a_shot_meets_the_veil_s_box_where_its_line_enters_it() {
        let face = [MOB_X, 10.0];
        let world = veil_fight(face);
        let hit_box = world.mobs.hit_box(mob()).expect("the veil's box");
        let from = Position {
            x: face[0],
            y: face[1],
            z: 50.0,
        };
        let toward = |yaw: f32| crate::world::projectile::AimLine { yaw, pitch: 0.0 };
        let places = vec![(mob(), from, crate::mobs::DEFAULT_MOB_CAPSULE)];
        let at_middle = yaw_toward(from, hit_box.centre);
        let met = world.shot_places(&places, from, toward(at_middle));
        assert!(
            met[0].1.horizontal_distance(hit_box.stand_in(from).0) < 1.0,
            "it enters at the face: {:?}",
            met[0]
        );
        let shot = Shot::hit_scan(30.0);
        assert!(
            crate::world::projectile::first_on_line(&shot, from, toward(at_middle), &met).is_some()
        );
        let past = at_middle + std::f32::consts::FRAC_PI_2;
        let met = world.shot_places(&places, from, toward(past));
        assert_eq!(
            crate::world::projectile::first_on_line(&shot, from, toward(past), &met),
            None
        );
    }

    /// The veil comes back after its spawn group's respawn time (data: 10 to 10 s; retail
    /// Windsward 2026-11-30: a new veil at its place 13.07 s after the kill at 556.91 s), not the
    /// sim's 62 s.
    #[test]
    fn a_broken_veil_comes_back_after_its_spawner_s_respawn_time() {
        const VEIL_RESPAWN_MS: u64 = 10_000;
        let mut world = veil_fight([MOB_X, 10.0]);
        world.mobs.get_mut(mob()).expect("veil").health.take(LETHAL);
        world.mobs.died(mob(), NOW);
        tick(&mut world, NOW + VEIL_RESPAWN_MS - TICK_MS);
        assert_eq!(world.mobs.health(mob()), Some(0), "still broken");
        tick(&mut world, NOW + VEIL_RESPAWN_MS);
        assert!(
            world.mobs.health(mob()).is_some_and(|health| health > 0),
            "back after its spawner's time"
        );
    }

    /// [`awake_fight`] with player 1 at `x`.
    fn awake_fight_at(x: f32) -> SimWorld {
        let mut world = fight_at(x);
        tick(&mut world, NOW);
        world
    }

    fn amount(hit: u32) -> f32 {
        f32::from(u16::try_from(hit).expect("small"))
    }

    /// The 2071 of a light sword hit on the mob: the config's attack rows name no damage type,
    /// and the config's armor share.
    fn light_hit_dealt(world: &SimWorld) -> DamageDealtMsg {
        let item = DamageItem {
            tag: HIT_TAG,
            amount: amount(SWORD_HIT),
            scale: (1.0 - world.combat.armor_share) as f32,
        };
        DamageDealtMsg::melee(1, mob(), item, false, false)
    }

    /// A mob's vitals row scales a hit of a damage type (`WKN*` less `ABS*`). Retail: a thrust
    /// hit on a starter sailor (`WKNThrust` 0.2) had the scale 0.8413777 where the slash hit of
    /// the same sword had 0.70114803 (own capture of 2026-09-18); the 2071 carries the armor
    /// share times that row share.
    #[test]
    fn a_mob_row_scales_a_hit_of_a_damage_type_it_is_weak_to_or_absorbs() {
        const WEAKNESS: f64 = 0.2;
        const ABSORPTION: f64 = 0.3;
        /// [`SWORD_HIT`] times 1.2 and times 0.7, rounded.
        const WEAK_HIT: u32 = 50;
        const ABSORBED_HIT: u32 = 29;
        let dealt_with = |added: f64| {
            let mut source = crate::combat::test_support::test_source();
            source.base_types[0].1.taken_by_type = vec![(HIT_TAG, added)];
            let mut world = fight();
            world.combat.data = Arc::new(test_data_of(source));
            tick(&mut world, NOW);
            world.take_messages();
            world
                .attack(&connection(1), mob(), LIGHT, NOW)
                .expect("hit");
            let dealt = messages_to(&world.take_messages(), 1)
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::DamageDealt(dealt) => Some(dealt),
                    _ => None,
                })
                .expect("a 2071");
            let kept = 1.0 - world.combat.armor_share;
            (
                dealt.items,
                MOB_HEALTH - mob_health(&mut world).current(),
                kept,
            )
        };
        for (added, hit) in [(WEAKNESS, WEAK_HIT), (-ABSORPTION, ABSORBED_HIT)] {
            let (items, lost, kept) = dealt_with(added);
            assert_eq!(lost, hit, "the mob loses the scaled hit");
            assert_eq!(
                items,
                vec![DamageItem {
                    tag: HIT_TAG,
                    amount: amount(hit),
                    scale: (kept * (1.0 + added)) as f32,
                }]
            );
        }
    }

    /// Retail: 510 of 560 melee hits that could crit from behind a mob were crits; the test
    /// sword never crits from the front.
    #[test]
    fn a_hit_from_behind_a_mob_is_a_crit() {
        let mut world = fight();
        tick(&mut world, NOW);
        let dealt_from = |world: &mut SimWorld, to: nw_bus::Point, now: u64| {
            world.teleport_player(1, to, now);
            world.take_messages();
            world
                .attack(&connection(1), mob(), LIGHT, now)
                .expect("hit");
            messages_to(&world.take_messages(), 1)
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::DamageDealt(dealt) => Some(dealt),
                    _ => None,
                })
                .expect("a 2071")
        };
        let at = world.mobs.get(mob()).expect("mob").position;
        let yaw = world.mobs.facing(mob()).expect("a tree mob faces");
        // One metre behind and one ahead, along its facing (-sin, cos).
        let place = |ahead: f32| nw_bus::Point {
            x: at.x - yaw.sin() * ahead,
            y: at.y + yaw.cos() * ahead,
            z: at.z,
        };
        let front = dealt_from(&mut world, place(1.0), NOW + TICK_MS);
        assert!(!front.is_crit(), "from the front: {front:?}");
        let back = dealt_from(&mut world, place(-1.0), NOW + TICK_MS + INTERVAL_MS);
        assert!(back.is_crit(), "from behind: {back:?}");
    }

    /// A shield guard of 50 that takes all of a blocked hit (retail damned pistoleer: 50 of 50,
    /// 2 per second).
    const SHIELD_GUARD: MobGuard = MobGuard {
        stamina_max: 50.0,
        stamina_initial: 50.0,
        regen_per_s: 2.0,
        mitigation: 1.0,
        beast: false,
    };

    #[test]
    fn a_guarded_mob_sends_each_health_change_after_its_block() {
        // Live 2026-12-11 (VM, a gold pistoleer sentry of 1,120): its health bar went to 876 at
        // the first hit and stayed there through its first block, every later hit and its
        // death, while ours went down to 0. Each health change after a block goes to the
        // player who fights it.
        const HIT: u32 = 100;
        const HITS_AFTER_BLOCK: u32 = 3;
        const RECEIVER_COMPONENT: u64 = 3;
        const ALC_COMPONENT: u64 = 6;
        const VITALS_COMPONENT: u64 = 10;
        // A look with a damage receiver on the test mob's vitals row: its states go the prefab
        // way.
        let first = |component: u64, state: &nw_messages::MemberState| {
            serde_json::json!({
                "component": component,
                "class": state.type_index(),
                "body": hex::encode(state.body().expect("a body")),
            })
        };
        let prefab = serde_json::json!([{
            "vitals_id": nw_formats::objectstream::lowercase_crc32(
                crate::combat::test_support::TEST_MOB,
            ),
            "vitals_name": null,
            "asset": hex::encode([7; 16]),
            "sub_id": 2,
            "alc_component": ALC_COMPONENT,
            "vitals_component": VITALS_COMPONENT,
            "look_component": null,
            "first_members": [
                first(
                    RECEIVER_COMPONENT,
                    &nw_messages::MemberState::DamageReceiver(Default::default()),
                ),
                first(
                    ALC_COMPONENT,
                    &nw_messages::MemberState::Alc(nw_messages::AlcState::mob_at_rest(Some(0))),
                ),
            ],
            "death_members": [],
            "drawn_members": [],
        }]);
        let prefabs =
            nw_content::mob_prefabs::MobPrefabs::parse(&prefab.to_string()).expect("prefab table");
        let (mob_looks, _) = crate::player_content::MobLooks::of(&prefabs);
        let mut combat = test_combat();
        combat.spawns = vec![test_spawn(MOB_X)].into();
        let mut world = fight_in(
            SimWorld::new(
                settings(MANY, MAX_PLAYERS),
                crate::login::WorldIds::random(0).expect("ids"),
                Arc::new(Flat),
                slot("sim-a"),
                combat,
                Arc::new(crate::player_content::PlayerContent {
                    mob_looks,
                    ..crate::player_content::PlayerContent::default()
                }),
            ),
            MOB_X + 2.0,
        );
        world.mobs.set_guard(mob(), SHIELD_GUARD);
        let mut now = NOW;
        tick(&mut world, now);
        let sent_health = |world: &SimWorld, out: &TickOutput| {
            states_of(world, &out.messages, &connection(1), mob())
                .iter()
                .find_map(|state| match state {
                    nw_messages::MemberState::Vitals(vitals) => vitals.slot_0?.health_amount,
                    _ => None,
                })
        };
        world.apply_hit(mob(), 1, HIT, 0, now + 1).expect("a hit");
        now += TICK_MS;
        let first = tick(&mut world, now);
        assert_eq!(
            sent_health(&world, &first),
            Some(amount_of(MOB_HEALTH - HIT))
        );
        assert!(world.mobs.blocking(mob()), "the guard is up");
        world
            .attack(&connection(1), mob(), LIGHT, now + 1)
            .expect("a blocked hit");
        for _ in 0..2 {
            now += TICK_MS;
            tick(&mut world, now);
        }
        for hit in 1..=HITS_AFTER_BLOCK {
            world.apply_hit(mob(), 1, HIT, 0, now + 1).expect("a hit");
            now += TICK_MS;
            let out = tick(&mut world, now);
            assert_eq!(
                sent_health(&world, &out),
                Some(amount_of(MOB_HEALTH - HIT * (hit + 1))),
                "the health after hit {hit} after the block"
            );
        }
    }

    #[test]
    fn a_raised_mob_block_stops_a_hit_and_the_attacker_sees_it_resisted() {
        // All-capture sweep 2026-11-09: 3,315 of 4,586 direct player hits on a mob whose
        // damage receiver said `isBlockActive` 1 came back `Resisted` with 0 damage.
        let mut world = fight();
        world.mobs.set_guard(mob(), SHIELD_GUARD);
        tick(&mut world, NOW);
        assert!(
            world.mobs.blocking(mob()),
            "the guarded mob raises its block"
        );
        world.take_messages();
        let before = mob_health(&mut world).current();
        world
            .attack(&connection(1), mob(), LIGHT, NOW + TICK_MS)
            .expect("hit");
        assert_eq!(
            mob_health(&mut world).current(),
            before,
            "the block stops all of it"
        );
        let dealt: Vec<DamageDealtMsg> = messages_to(&world.take_messages(), 1)
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::DamageDealt(dealt) => Some(dealt),
                _ => None,
            })
            .collect();
        assert_eq!(dealt.len(), 1);
        assert!(dealt[0].is_resisted(), "{:?}", dealt[0]);
    }

    #[test]
    fn a_large_mob_guard_shows_254_segments_and_its_first_blocked_hit_lowers_them() {
        // `Evil_Knight_Heavy_Named_DG_GreatCleave_00`: `StaminaBaseMax` 250, 2 per 0 s, x
        // `Dungeon+` 6 = 1,500; retail child 44 is 254 on its card and 250 after its first hit
        // (EXP-Glacial-Tarn interest 35, 535.163 s). A sword light's 36 x 0.4 x 0.75 = 10.8 of
        // 1,500 leaves 1,489.2, 252 of 254 segments.
        const SWORD_BLOCK_DAMAGE: f64 = 36.0;
        const LIGHT_BLOCK_MOD: f64 = 0.4;
        const DUNGEON_PLUS_STAMINA_MOD: f64 = 6.0;
        const AFTER_ONE_LIGHT: u8 = 252;
        let knight = MobGuard::of((250, 250, 2, 0), 1)
            .expect("a guard")
            .in_category(DUNGEON_PLUS_STAMINA_MOD);
        let mut source = crate::combat::test_support::test_source();
        source.weapons[0].1.block_stamina_damage = SWORD_BLOCK_DAMAGE;
        for row in &mut source.attacks {
            if row.damage_id == LIGHT {
                row.block_stamina_mod = LIGHT_BLOCK_MOD;
            }
        }
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        world.mobs.set_guard(mob(), knight);
        tick(&mut world, NOW);
        assert!(world.mobs.blocking(mob()), "the guard is up");
        assert_eq!(
            world.guard_segments(mob()),
            Some(nw_messages::MAX_STAMINA_SEGMENTS),
            "a full guard of 1,500 shows 254"
        );
        world
            .attack(&connection(1), mob(), LIGHT, NOW + TICK_MS)
            .expect("a hit");
        assert_eq!(world.guard_segments(mob()), Some(AFTER_ONE_LIGHT));
    }

    #[test]
    fn an_unblocked_hit_lowers_the_stamina_bar_of_a_mob_whose_grit_is_on() {
        // `Bear_Grizzly_Named_00`: 1,000 stamina of 200 segments, `BlockDamageMitigation` 0
        // (its block stops nothing); a great sword heavy's stagger, 60 x 1.85.
        const BEAR_STAMINA: f32 = 1_000.0;
        const GREAT_SWORD_STAGGER: f64 = 60.0;
        const HEAVY_STAGGER_MOD: f64 = 1.85;
        const FULL_BEAR: u8 = 200;
        /// The entity number of a player of another sim.
        const REMOTE_PLAYER: u64 = 900;
        let bear = MobGuard::of((1_000, 1_000, 0, 0), 0)
            .expect("a stamina")
            .in_vitals_categories(Some("Bear_Grizzly_Named_00,Hostile,Beast,Predator"));
        let mut source = crate::combat::test_support::test_source();
        source.weapons[0].1.stagger_damage = GREAT_SWORD_STAGGER;
        for row in &mut source.attacks {
            if row.damage_id == LIGHT {
                row.stagger_mod = HEAVY_STAGGER_MOD;
            }
        }
        let data = Arc::new(test_data_of(source));
        let stagger = (GREAT_SWORD_STAGGER * HEAVY_STAGGER_MOD) as f32;
        // A player of another sim: its sim sends the hit's stagger with it.
        let remote_hit = Hit {
            target: mob(),
            attacker: REMOTE_PLAYER,
            attacker_sim: slot("sim-b").id,
            amount: 1,
            threat: 1,
            block_stamina_milli: None,
            block_raise_milli: 0,
            ranged: false,
            unblockable: false,
            spares_downed: false,
            power_level: 0,
            hit_stun: 0,
            stagger_milli: Hit::milli_of(stagger),
            breakout_milli: 0,
            forced: false,
            row: None,
        };
        // The world's mobs think with the AI of its combat settings.
        let hit_bar = |ai, remote: bool| {
            let mut combat = committed().combat_settings(
                Arc::clone(&data),
                Arc::from([]),
                ai,
                crate::combat::test_support::test_scripts(),
            );
            combat.spawns = vec![test_spawn(MOB_X)].into();
            let mut world = fight_in(
                SimWorld::new(
                    crate::world::tests::settings(
                        crate::world::tests::MANY,
                        crate::world::tests::MAX_PLAYERS,
                    ),
                    crate::login::WorldIds::random(0).expect("ids"),
                    Arc::new(Flat),
                    slot("sim-a"),
                    combat,
                    Arc::default(),
                ),
                MOB_X + 2.0,
            );
            world.mobs.set_guard(mob(), bear);
            tick(&mut world, NOW);
            assert_eq!(world.guard_segments(mob()), Some(FULL_BEAR));
            if remote {
                world
                    .remote_player_hit(&remote_hit, NOW + TICK_MS)
                    .expect("a hit");
            } else {
                world
                    .attack(&connection(1), mob(), LIGHT, NOW + TICK_MS)
                    .expect("a hit");
            }
            world.guard_segments(mob())
        };
        // A beast: its grit takes 0.75 of the share.
        let lost = MobGuard::grit_loss(stagger, 0.0, nw_content::combat::GritBody::Large);
        let after_one = Some(nw_messages::stamina_segments(
            BEAR_STAMINA - lost,
            BEAR_STAMINA,
        ));
        assert_eq!(
            hit_bar(crate::combat::tests::test_stagger_mob_ai(), true),
            after_one,
            "a hit from another sim takes the stagger it carries"
        );
        assert_eq!(
            hit_bar(crate::combat::tests::test_stagger_mob_ai(), false),
            Some(nw_messages::stamina_segments(
                BEAR_STAMINA - lost,
                BEAR_STAMINA
            )),
            "its grit takes the stagger from its stamina"
        );
        assert_eq!(
            hit_bar(crate::combat::tests::test_mob_ai(), false),
            Some(FULL_BEAR),
            "a mob without the stagger keeps it"
        );
    }

    #[test]
    fn light_sword_hits_in_a_row_break_a_raised_mob_guard_and_the_next_hit_lands() {
        // The live "infinite block" (2026-11-12 16:52:21 to 16:52:34): six blocked hits 1.1 s
        // apart, because only every second swing landed. With the damned pistoleer's guard
        // (`StaminaBaseMax` 50, `StaminaBaseTickRate` 2, `StaminaTickDelay` 1) and the sword's
        // rows (`SwordT*` `BlockStaminaDamage` 36, `1H_Sword_Attack1` `BlockStaminaDmgMod` 0.4),
        // every swing of a combo landing breaks it.
        const SWORD_BLOCK_DAMAGE: f64 = 36.0;
        const LIGHT_BLOCK_MOD: f64 = 0.4;
        const PISTOLEER_GUARD: MobGuard = MobGuard {
            stamina_max: 50.0,
            stamina_initial: 50.0,
            regen_per_s: 2.0,
            mitigation: 1.0,
            beast: false,
        };
        /// Light swings of a sword combo land about this far apart (live: 0.55 s).
        const SWING_GAP_MS: u64 = 550;
        /// Hits of 10.8 stamina (0.75 of 14.4) against a regen of 1.1 per gap: the sixth
        /// empties 50.
        const HITS_TO_BREAK: usize = 6;
        let mut source = crate::combat::test_support::test_source();
        source.weapons[0].1.block_stamina_damage = SWORD_BLOCK_DAMAGE;
        for row in &mut source.attacks {
            if row.damage_id == LIGHT {
                row.block_stamina_mod = LIGHT_BLOCK_MOD;
            }
        }
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        world.mobs.set_guard(mob(), PISTOLEER_GUARD);
        tick(&mut world, NOW);
        assert!(world.mobs.blocking(mob()), "the guard is up");
        let full = mob_health(&mut world).current();
        let mut at = NOW;
        for hit in 1..=HITS_TO_BREAK {
            at += SWING_GAP_MS;
            tick(&mut world, at);
            world
                .attack(&connection(1), mob(), LIGHT, at)
                .expect("a hit");
            assert_eq!(
                mob_health(&mut world).current(),
                full,
                "blocked hit {hit} takes no health"
            );
            // Each blocked hit lowers the guard the mob's states show (ALC child 44).
            if hit < HITS_TO_BREAK {
                let stamina = world.mobs.guard_stamina(mob()).expect("a guard");
                assert!(
                    stamina > 0.0 && stamina < PISTOLEER_GUARD.stamina_max,
                    "after hit {hit}: {stamina}"
                );
            }
        }
        assert_eq!(
            world.mobs.guard_stamina(mob()),
            Some(0.0),
            "the breaking hit empties it"
        );
        at += SWING_GAP_MS;
        tick(&mut world, at);
        assert!(!world.mobs.blocking(mob()), "the guard broke");
        world
            .attack(&connection(1), mob(), LIGHT, at)
            .expect("a hit");
        assert!(
            mob_health(&mut world).current() < full,
            "the hit after the break lands"
        );
    }

    #[test]
    fn a_held_passive_raises_the_hit_that_fires_it_then_waits_its_cooldown() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::PassiveAbilities;
        const PASSIVE: &str = "Passive_Test_DmgOnLight";
        /// `ActivationCooldown` seconds, and the time after which it fires again.
        const COOLDOWN_S: f64 = 1.0;
        const AFTER_COOLDOWN_MS: u64 = 1_000;
        /// Between two attacks: past the attack interval, inside the cooldown.
        const NEXT_ATTACK_MS: u64 = 500;
        /// The passive's `BaseDamage`: it adds into the sum `M` of the hit formula.
        const BASE_DAMAGE: f64 = 0.5;
        /// 64 x (1 + 0.5) x (1 - 0.35) = 62.4, rounded: the formula rounds once, after the
        /// sum (package 1 combat finding), not the rounded plain hit x 1.5.
        const BOOSTED_HIT: u32 = 62;
        let rows: [nw_content::generated::AbilityData; 1] =
            [serde_json::from_value(serde_json::json!({
                "ability_id": PASSIVE,
                "on_hit": true,
                "base_damage": BASE_DAMAGE,
                "damage_table_row": LIGHT,
                "activation_cooldown": COOLDOWN_S
            }))
            .expect("row")];
        let mut world = fight();
        let mut content = (*world.content).clone();
        // Every value of the first attribute holds the passive.
        content.attribute_bonuses = AttributeBonuses::build([(0, 0, PASSIVE.to_owned())], []);
        content.passive_abilities = PassiveAbilities::build(&rows, []);
        world.content = Arc::new(content);
        let dealt = |world: &mut SimWorld, at_ms: u64| {
            let before = mob_health(world).current();
            world
                .attack(&connection(1), mob(), LIGHT, at_ms)
                .expect("hit");
            before - mob_health(world).current()
        };
        let boosted = dealt(&mut world, NOW);
        let plain = dealt(&mut world, NOW + NEXT_ATTACK_MS);
        assert_eq!(plain, SWORD_HIT, "inside the cooldown: the plain hit");
        assert_eq!(boosted, BOOSTED_HIT, "BaseDamage 0.5 adds half of the base");
        assert_eq!(
            dealt(&mut world, NOW + AFTER_COOLDOWN_MS),
            boosted,
            "the cooldown ran out"
        );
    }

    #[test]
    fn a_self_heal_row_takes_the_target_stacks_as_its_potency() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::{EffectMatch, PassiveAbilities};
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const PASSIVE: &str = "Upgrade_VoidGauntlet_VoidBlade_HealOnHvy";
        const REND: &str = "VoidGauntlet_Disintegrate";
        const HEAL: &str = "VoidGauntlet_VoidBlade_HealOnHvy";
        const HEAL_SHARE: f64 = 0.05;
        const MOST_STACKS: u8 = 3;
        /// Past the heal's `BaseDuration` of 0.1 s.
        const HEAL_GONE_MS: u64 = 200;
        let rows: [nw_content::generated::AbilityData; 1] =
            [serde_json::from_value(serde_json::json!({
                "ability_id": PASSIVE,
                "on_hit": true,
                "damage_table_row": LIGHT,
                "status_effect_damage_table_row_override": LIGHT,
                "self_apply_status_effect": HEAL,
                "target_status_effect": REND,
                "target_status_effect_comparison": "GreaterThanOrEqual",
                "target_status_effect_stack_size": 1
            }))
            .expect("row")];
        let effect = |id: &str| EffectSourceRow {
            status_id: id.to_owned(),
            stack_max: Some(i64::from(MOST_STACKS)),
            ..EffectSourceRow::default()
        };
        let healed = |stacks: u8| {
            let mut world = fight();
            let mut content = (*world.content).clone();
            content.attribute_bonuses = AttributeBonuses::build([(0, 0, PASSIVE.to_owned())], []);
            content.passive_abilities = PassiveAbilities::build(&rows, []);
            content.status_effects = StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    effect(REND),
                    EffectSourceRow {
                        base_duration_s: Some(0.1),
                        tick_s: Some(1.0),
                        hit_share: Some(HEAL_SHARE),
                        scales_with_healer: true,
                        ..effect(HEAL)
                    },
                ],
                ..StatusEffectSource::default()
            });
            world.content = Arc::new(content);
            let rules = world.content.status_effects.clone();
            for _ in 0..stacks {
                let effects = world.mob_effects.entry(mob()).or_default();
                effects.add_by_id(&rules, REND, 1.0, 1, NOW);
            }
            world
                .attack(&connection(1), mob(), LIGHT, NOW)
                .expect("hit");
            let entity = world.by_connection[&connection(1)];
            let later_ms = world.server_ms + HEAL_GONE_MS;
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            let held = player.status_effects.stacks_of(
                &rules,
                &EffectMatch::Ids(vec![HEAL.to_owned()]),
                None,
            );
            let changes = player.status_effects.tick(&rules, later_ms, 0.0);
            let heal: f64 = changes.iter().map(|change| change.health).sum();
            let coefficient = world.combat.data.attack(LIGHT).expect("row").coefficient;
            let base = world.spell_heal_base(entity) * coefficient * world.healer_scaling(1);
            (held, heal / (base * HEAL_SHARE))
        };
        for stacks in [1, MOST_STACKS] {
            let (held, shares) = healed(stacks);
            assert_eq!(held, 1, "one stack, as retail's");
            assert!(
                (shares - f64::from(stacks)).abs() < 1e-6,
                "{stacks} stacks heal {shares} shares of the Focus heal base"
            );
        }
    }

    #[test]
    fn a_hit_above_its_ceiling_is_clamped_and_flagged() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::PassiveAbilities;
        const PASSIVE: &str = "Passive_Test_StackedPastEveryRetailOne";
        /// A passive `BaseDamage` far past every retail modifier sum.
        const BASE_DAMAGE: f64 = 50.0;
        let rows: [nw_content::generated::AbilityData; 1] =
            [serde_json::from_value(serde_json::json!({
                "ability_id": PASSIVE,
                "on_hit": true,
                "base_damage": BASE_DAMAGE,
                "damage_table_row": LIGHT,
            }))
            .expect("row")];
        let mut world = fight();
        let mut content = (*world.content).clone();
        content.attribute_bonuses = AttributeBonuses::build([(0, 0, PASSIVE.to_owned())], []);
        content.passive_abilities = PassiveAbilities::build(&rows, []);
        world.content = Arc::new(content);
        let before = mob_health(&mut world).current();
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("hit");
        let dealt = before - mob_health(&mut world).current();
        let unclamped = f64::from(SWORD_HIT) * (1.0 + BASE_DAMAGE);
        assert!(
            f64::from(dealt) < unclamped / 2.0,
            "clamped: {dealt} of about {unclamped}"
        );
        let rows = world.take_audit_rows(NOW);
        assert!(
            rows.iter()
                .any(|row| (row.command.as_str(), row.target.as_str())
                    == ("damage", "above_ceiling")),
            "flagged: {rows:?}"
        );
    }

    #[test]
    fn a_plain_hit_is_under_its_ceiling_and_not_flagged() {
        let mut world = fight();
        let before = mob_health(&mut world).current();
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("hit");
        assert_eq!(before - mob_health(&mut world).current(), SWORD_HIT);
        assert!(world.take_audit_rows(NOW).is_empty());
    }

    #[test]
    fn a_hit_sends_the_attacker_a_2071() {
        let mut world = fight();
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("hit");
        assert_eq!(
            messages_to(&world.take_messages(), 1),
            vec![ServerMessage::DamageDealt(light_hit_dealt(&world))]
        );
        assert!(world.take_messages().is_empty(), "taken once");
        let entity = world.by_connection[&connection(1)];
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        let status = player.combat.take_change(NOW, NOW).expect("in combat");
        assert_eq!(status.in_combat, Some(true), "the hit starts the combat");
    }

    #[test]
    fn a_hit_on_an_absorbing_mob_sends_the_attacker_a_2071_and_a_1924() {
        /// How long the mob absorbs hits, from `NOW`.
        const ABSORB_MS: u64 = 1_000;
        let mut world = fight();
        let mob = world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, None, None, NOW)
            .expect("rows");
        world.mobs.absorb(mob, NOW + ABSORB_MS);
        world.attack(&connection(1), mob, LIGHT, NOW).expect("hit");
        assert_eq!(
            messages_to(&world.take_messages(), 1),
            vec![
                ServerMessage::DamageDealt(DamageDealtMsg::absorbed(1, mob)),
                ServerMessage::CombatEffect(CombatEffectMsg::DisplayImmuneText {
                    header: FacetHeader::of(nw_messages::facet::component::DAMAGE_RECEIVER, 1),
                    target: nw_messages::facet_entity(mob),
                }),
            ]
        );
        assert_eq!(
            world.mobs.health(mob),
            Some(MOB_HEALTH),
            "an absorbed hit does no damage"
        );
    }

    /// The shots and reload time of the test blunderbuss (retail `BlunderbussT2`: 2, 1.46 s).
    const BLUNDERBUSS_SHOTS: u8 = 2;
    const BLUNDERBUSS_RELOAD_MS: u64 = 1_460;
    /// The blunderbuss's `MannequinTag`.
    const BLUNDERBUSS_STANCE: &str = "2H_Ranged,Blunderbuss";

    /// [`fight_at`] `x` with player 1 wearing the kit sword, whose stats are a spread-shot weapon,
    /// and a row of the Azoth Shrapnel Blast's damage ([`SHRAPNEL_DAMAGE_ROW`]).
    fn shooter_at(x: f32) -> SimWorld {
        const BLUNDERBUSS: &str = "BlunderbussT2";
        let mut source = crate::combat::test_support::test_source();
        let sword = source.weapons[0].1;
        source.weapons.push((
            BLUNDERBUSS.to_owned(),
            WeaponRow {
                spread_shot: true,
                max_loaded_ammo: BLUNDERBUSS_SHOTS,
                reload_ms: BLUNDERBUSS_RELOAD_MS,
                stance: stance_key(BLUNDERBUSS_STANCE),
                ..sword
            },
        ));
        source
            .item_stats
            .push((gear::tests::SWORD.to_owned(), BLUNDERBUSS.to_owned()));
        let blast_row = AttackRow {
            damage_id: SHRAPNEL_DAMAGE_ROW.to_owned(),
            ..source.attacks[0].clone()
        };
        source.attacks.push(blast_row);
        let data = test_data_of(source);
        let mut world = fight_at(x);
        world.combat = committed().combat_settings(
            Arc::new(data),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").gear = gear::tests::starter_gear();
        world.tick_hands(NOW, SERVER_TIME);
        world
    }

    /// [`fight_at`] `x` with player 1 holding a blunderbuss in main-hand option 1 (the kit sword
    /// with spread-shot stats) and a melee weapon in option 2 (the kit staff with the test
    /// sword's stats).
    fn gun_and_blade_at(x: f32) -> SimWorld {
        const BLUNDERBUSS: &str = "BlunderbussT2";
        let mut source = crate::combat::test_support::test_source();
        let (blade, sword) = source.weapons[0].clone();
        source.weapons.push((
            BLUNDERBUSS.to_owned(),
            WeaponRow {
                spread_shot: true,
                max_loaded_ammo: BLUNDERBUSS_SHOTS,
                reload_ms: BLUNDERBUSS_RELOAD_MS,
                stance: stance_key(BLUNDERBUSS_STANCE),
                ..sword
            },
        ));
        source
            .item_stats
            .push((gear::tests::SWORD.to_owned(), BLUNDERBUSS.to_owned()));
        source
            .item_stats
            .push((gear::tests::STAFF.to_owned(), blade));
        let data = test_data_of(source);
        let mut world = fight_at(x);
        world.combat = committed().combat_settings(
            Arc::new(data),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        let entity = world.by_connection[&connection(1)];
        let mut gear = gear::tests::starter_gear().expect("gear");
        let kits = gear::tests::kits();
        assert!(gear.add(
            kits.item(gear::tests::STAFF).expect("staff"),
            1,
            ItemReason::GmGive
        ));
        let staff = gear::instance_id(gear::tests::CHARACTER, gear::tests::STAFF);
        assert_eq!(
            gear.equip(
                0,
                slot::MAIN_HAND_OPTION_2,
                1,
                staff,
                gear::tests::none_disabled
            ),
            Ok(gear::tests::STAFF.to_owned())
        );
        world.world.get_mut::<Player>(entity).expect("player").gear = Some(gear);
        world.tick_hands(NOW, SERVER_TIME);
        tick(&mut world, NOW);
        world
    }

    fn drawn(world: &SimWorld) -> Option<u32> {
        let entity = world.by_connection[&connection(1)];
        world.world.get::<Player>(entity)?.gear.as_ref()?.drawn()
    }

    /// The yaw of a shooter that looks west, at the mob.
    const LOOKS_WEST: f32 = std::f32::consts::FRAC_PI_2;

    /// Player 1 of `world` looks at the mob, its script fires a shot and its client asks for
    /// `request` at `now_ms`.
    fn fire_spread(
        world: &mut SimWorld,
        request: &SpreadshotRequestMsg,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").view = Some(nw_messages::LookDir {
            yaw: LOOKS_WEST,
            pitch: 0.0,
        });
        assert!(world.spread_shot_fired(entity, now_ms).is_none());
        world.spreadshot(&connection(1), request, now_ms)
    }

    /// A client cannot name what its shot cannot meet: a mob behind the player's back takes
    /// nothing.
    #[test]
    fn a_pellet_on_a_mob_behind_the_player_is_refused() {
        let mut world = shooter_at(MOB_X + 6.0);
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").view = Some(nw_messages::LookDir {
            yaw: -LOOKS_WEST,
            pitch: 0.0,
        });
        assert!(world.spread_shot_fired(entity, NOW).is_none());
        assert_eq!(
            world.spreadshot(&connection(1), &shot(2), NOW).as_slice(),
            [Err(AttackRefusal::OutOfReach)]
        );
    }

    /// A request without a shot of the server's own script does nothing; it waits for the shot,
    /// and for no more than [`SPREAD_WAIT_MS`].
    #[test]
    fn a_shot_request_waits_for_the_script_s_shot() {
        let mut world = shooter_at(MOB_X + 2.0);
        let entity = world.by_connection[&connection(1)];
        let look = nw_messages::LookDir {
            yaw: LOOKS_WEST,
            pitch: 0.0,
        };
        world.world.get_mut::<Player>(entity).expect("player").view = Some(look);
        let request = shot(2);
        assert!(world.spreadshot(&connection(1), &request, NOW).is_empty());
        assert_eq!(
            world.spread_shot_fired(entity, NOW + 1).as_ref(),
            Some(&request)
        );
        assert!(matches!(
            world
                .spreadshot(&connection(1), &request, NOW + 1)
                .as_slice(),
            [Ok(AttackOutcome::Hit { .. })]
        ));
        let mut world = shooter_at(MOB_X + 2.0);
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").view = Some(look);
        assert!(world.spreadshot(&connection(1), &request, NOW).is_empty());
        assert!(
            world
                .spread_shot_fired(entity, NOW + SPREAD_WAIT_MS)
                .is_none()
        );
    }

    /// A shot takes one shell, by the script's step alone, and the last one still lands. Observed
    /// (retail, [`shot_records`]): two shots, then a reload. The request took one more, so the
    /// owner's gun was empty after each shot (client trace 2026-12-23, records 6859 and 6882).
    #[test]
    fn a_shot_request_takes_no_shell_of_its_own() {
        const ONE_SHELL: Option<u32> = Some(1);
        let mut world = shooter_at(NEAR_MOB_X);
        let entity = world.by_connection[&connection(1)];
        for (left, frame) in (0..BLUNDERBUSS_SHOTS)
            .rev()
            .zip((FIRST_SHOT_FRAME..).step_by(usize::from(SHOT_RECORDS)))
        {
            {
                let mut player = world.world.get_mut::<Player>(entity).expect("player");
                let gear = player.gear.as_mut().expect("gear");
                gear.take_loaded(ONE_SHELL, NOW);
            }
            let results = fire_spread(&mut world, &shot_at_frame(ONE_HIT_PELLETS, frame), NOW);
            assert!(
                matches!(results.as_slice(), [Ok(AttackOutcome::Hit { .. })]),
                "{results:?}"
            );
            let player = world.world.get::<Player>(entity).expect("player");
            assert_eq!(player.gear.as_ref().and_then(Gear::held_loaded), Some(left));
        }
    }

    /// The hand follows the client's own weapon keys only: a shot request while the blade is in
    /// the hand is refused and takes nothing in hand.
    #[test]
    fn a_shot_with_the_blade_in_hand_is_refused_and_the_blade_stays() {
        let mut world = gun_and_blade_at(MOB_X + 2.0);
        let entity = world.by_connection[&connection(1)];
        {
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            let gear = player.gear.as_mut().expect("gear");
            assert!(gear.draw(1, NOW, 0), "the weapon key of option 2");
        }
        world.tick_hands(NOW + LONG_AFTER_MS, SERVER_TIME);
        assert_eq!(drawn(&world), Some(slot::MAIN_HAND_OPTION_2), "the blade");
        let results = fire_spread(&mut world, &shot(2), NOW + LONG_AFTER_MS);
        assert!(
            matches!(results.as_slice(), [Err(AttackRefusal::NotWeaponAttack)]),
            "{results:?}"
        );
        assert_eq!(
            drawn(&world),
            Some(slot::MAIN_HAND_OPTION_2),
            "the blade stays"
        );
    }

    /// A shot of `pellets` pellets on [`mob`], whose last pellet missed.
    fn shot(pellets: usize) -> SpreadshotRequestMsg {
        const HIT: [u8; 2] = [0x00, 0x10];
        const MISS: [u8; 2] = [0xff, 0xfe];
        let mut pellets = vec![HIT; pellets];
        if let Some(last) = pellets.last_mut() {
            *last = MISS;
        }
        SpreadshotRequestMsg {
            header: FacetHeader::of(0, 1),
            frame: 0,
            flag: 1,
            seed: 0,
            origin: [MOB_X + 2.0, 0.0, 0.0],
            direction: [0; 6],
            pellets,
            hits: vec![SpreadHit {
                raw_id: [0; RAW_ID_LEN],
                facet_entity: nw_messages::facet_entity(mob()),
                extra: 0,
            }],
            times: vec![0],
        }
    }

    /// The input records between two hip-fire shots: the blunderbuss hip fire's `CanTransition`
    /// marker at 0.76666665 s (`player_blunderbuss.adb`), the shortest retail gap (23 records on
    /// 5 of 56 gaps, 2026-09-18).
    const SHOT_RECORDS: u16 = 23;
    /// [`SHOT_RECORDS`] in ms.
    const SHOT_GAP_MS: u64 = SHOT_RECORDS as u64 * INPUT_RECORD_MS as u64;

    /// [`shot`] in the client's input record `frame`.
    fn shot_at_frame(pellets: usize, frame: u16) -> SpreadshotRequestMsg {
        SpreadshotRequestMsg {
            frame,
            ..shot(pellets)
        }
    }

    /// The input record of the first of the two primary shots of the gap tests.
    const FIRST_SHOT_FRAME: u16 = 100;

    /// Player 1 of `world` fires a primary shot in input record [`FIRST_SHOT_FRAME`] (it hits),
    /// `between` happens, and the player fires one more `records` records later: that shot's
    /// outcome.
    fn second_primary_shot(
        mut world: SimWorld,
        records: u16,
        between: impl FnOnce(&mut SimWorld),
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let first = fire_spread(
            &mut world,
            &shot_at_frame(ONE_HIT_PELLETS, FIRST_SHOT_FRAME),
            NOW,
        );
        assert!(first.iter().all(Result::is_ok), "{first:?}");
        between(&mut world);
        fire_spread(
            &mut world,
            &shot_at_frame(ONE_HIT_PELLETS, FIRST_SHOT_FRAME + records),
            NOW,
        )
    }

    /// [`shooter_at`] [`NEAR_MOB_X`] whose client's frames are `frame_s` long: the script runner
    /// read one still record of that frame time ([`SimWorld::move_from_input`]).
    fn shooter_with_frames(frame_s: f32) -> SimWorld {
        /// The counter of the still record.
        const STILL_RECORD: u16 = 1;
        let mut world = shooter_at(NEAR_MOB_X);
        let mut record = still_record(&world, STILL_RECORD);
        record.bit_5 = Some(frame_s);
        let _ = world.move_from_input(&connection(1), &[record], NOW);
        world
    }

    #[test]
    fn the_shot_gap_is_the_hip_fire_can_transition_marker_in_records() {
        /// The hip fire's 767 ms in whole 50 ms frames.
        const THROTTLED_SHOT_RECORDS: u64 = 15;
        /// The runner's frame time before it read a record.
        const NO_FRAME_S: f32 = 0.0;
        let stance = crate::combat::test_support::test_player_attacks()
            .stance(stance_key(BLUNDERBUSS_STANCE))
            .cloned()
            .expect("blunderbuss stance");
        let hip_fire = stance.attack(AttackKind::Light).expect("hip fire");
        assert_eq!(hip_fire.can_transition_ms, Some(767));
        assert_eq!(
            shot_records(hip_fire, INPUT_FRAME_S),
            u64::from(SHOT_RECORDS)
        );
        assert_eq!(
            shot_records(hip_fire, MAX_INPUT_FRAME_S),
            THROTTLED_SHOT_RECORDS
        );
        assert_eq!(
            shot_records(hip_fire, NO_FRAME_S),
            u64::from(SHOT_RECORDS),
            "a 30 Hz record"
        );
    }

    #[test]
    fn the_shot_gap_counts_the_client_records_not_the_arrival() {
        let mut world = shooter_at(MOB_X + 2.0);
        let first = fire_spread(&mut world, &shot_at_frame(2, 100), NOW);
        assert!(first.iter().all(Result::is_ok), "{first:?}");
        // Both arrive in one tick: the network held the first back.
        let second = fire_spread(&mut world, &shot_at_frame(2, 100 + SHOT_RECORDS), NOW);
        assert!(
            matches!(second.as_slice(), [Ok(AttackOutcome::Hit { .. })]),
            "{second:?}"
        );
        // The counter wraps.
        let mut world = shooter_at(MOB_X + 2.0);
        fire_spread(&mut world, &shot_at_frame(2, u16::MAX), NOW);
        assert_eq!(
            fire_spread(
                &mut world,
                &shot_at_frame(2, SHOT_RECORDS - 2),
                NOW + SHOT_GAP_MS
            )
            .as_slice(),
            [Err(AttackRefusal::TooFast)]
        );
    }

    #[test]
    fn each_pellet_that_hit_is_one_hit_after_the_answer() {
        const SIX: usize = 6;
        const EIGHT: usize = 8;
        let mut world = shooter_at(MOB_X + 2.0);
        let request = shot(SIX);
        let results = fire_spread(&mut world, &request, NOW);
        assert_eq!(results.len(), SIX - 1, "the missed pellet does nothing");
        assert!(results.iter().all(|result| matches!(
            result,
            Ok(AttackOutcome::Hit { target, .. }) if *target == mob()
        )));
        let messages = messages_to(&world.take_messages(), 1);
        // The blunderbuss stance's light attack row (`Blunderbuss_Primary_Attack`).
        let expected = SpreadshotProcessedMsg {
            request,
            damage: lowercase_crc32("Blunderbuss_Primary_Attack"),
            config: HIP_SPREAD,
        };
        let ServerMessage::SpreadshotProcessed(answer) = &messages[0] else {
            panic!("the answer comes first: {:?}", messages[0]);
        };
        // The answer does not carry the frame, origin and times, so compare its bytes.
        assert_eq!(answer.encode(), expected.encode());
        // 64 x 1.0: the held weapon's gear score against armor rating 0 lets all of it through.
        const PELLET_HIT: u32 = 64;
        const ALL_THROUGH: f32 = 1.0;
        let pellet =
            DamageDealtMsg::pellet(1, mob(), amount(PELLET_HIT), ALL_THROUGH, false, false);
        assert_eq!(
            messages[1..],
            vec![ServerMessage::DamageDealt(pellet); SIX - 1]
        );
        assert_eq!(
            fire_spread(
                &mut world,
                &shot_at_frame(EIGHT, SHOT_RECORDS - 1),
                NOW + SHOT_GAP_MS
            )
            .as_slice(),
            [Err(AttackRefusal::TooFast)]
        );
        fire_spread(
            &mut world,
            &shot_at_frame(EIGHT, SHOT_RECORDS),
            NOW + SHOT_GAP_MS,
        );
        assert!(matches!(
            &messages_to(&world.take_messages(), 1)[0],
            ServerMessage::SpreadshotProcessed(answer) if answer.config == HIP_NINE_SPREAD
        ));
    }
    /// The radb shots (flat indexes in `rangedattackdatabase.radb`, build 25810808) of the
    /// blunderbuss's primary shot clips ([`PrimaryShotFacts`]).
    /// `BlunderbussPrimaryFire_Spread`: the hip shot (disc radius 0.53 m at 10 m).
    const HIP_SPREAD: u64 = 230;
    /// `BlunderbussPrimaryFire_Spread9`: the hip shot with the Nine effect (0.53 m).
    const HIP_NINE_SPREAD: u64 = 231;
    /// `BlunderbussASB_Spreadshot`: the blast with no upgrade (5 custom shots, 12 m).
    const BLAST_SPREAD: u64 = 224;
    /// `BlunderbussASB_Spreadshot_mod1`: the blast with its first upgrade (5 custom shots, 16 m).
    const BLAST_FIRST_UPGRADE_SPREAD: u64 = 225;
    /// `BlunderbussASB_Spreadshot_mod2v2`: the blast with its second upgrade (9 custom shots,
    /// 16 m).
    const BLAST_SECOND_UPGRADE_SPREAD: u64 = 226;

    /// Where the test shooters stand: 2 m east of the mob.
    const NEAR_MOB_X: f32 = MOB_X + 2.0;
    /// The pellets of a test primary shot whose one hit leaves the mob most of its health: two,
    /// the last of which missed ([`shot`]).
    const ONE_HIT_PELLETS: usize = 2;

    /// The hits of the fragments of action `action` in the installed ability table of `world`,
    /// in table order.
    fn fragment_hits<'a>(
        world: &'a SimWorld,
        action: &'a str,
    ) -> impl Iterator<Item = &'a BasicAttack> {
        world
            .combat
            .data
            .player_abilities()
            .hits
            .iter()
            .map(|hit| &hit.attack)
            .filter(move |attack| attack.action == action)
    }

    /// The hit of the first fragment of action `action` ([`fragment_hits`]).
    fn fragment_hit(world: &SimWorld, action: &str) -> BasicAttack {
        fragment_hits(world, action)
            .next()
            .cloned()
            .expect("the fragment's hit")
    }

    /// The installed table keeps the blast fragment's three upgrade clips as cases in file
    /// order, each with its own shot (`player_blunderbuss.adb`): `NoMods` 12 m, `ASB_Mod1` and
    /// `Discord` 16 m, radb 224, 225 and 226 (`BlunderbussASB_Spreadshot`, `_mod1` and
    /// `_mod2v2`). Before, it had the `NoMods` shot only, and no case named its radb shot.
    #[test]
    fn the_blast_s_fragment_has_a_case_per_upgrade_clip() {
        const PLAIN_M: f32 = 12.0;
        const UPGRADED_M: f32 = 16.0;
        let world = shooter_at(NEAR_MOB_X);
        let shots: Vec<(Option<f32>, Option<u64>)> = fragment_hit(&world, SHRAPNEL_BLAST_ACTION)
            .hit_cases
            .iter()
            .map(|case| {
                let range_m = match case.hit {
                    AttackHit::Projectile { range_m, .. } => Some(range_m),
                    AttackHit::Melee { .. } | AttackHit::HitScan { .. } => None,
                };
                (range_m, case.ranged_attack)
            })
            .collect();
        assert_eq!(
            shots,
            [
                (Some(PLAIN_M), Some(BLAST_SPREAD)),
                (Some(UPGRADED_M), Some(BLAST_FIRST_UPGRADE_SPREAD)),
                (Some(UPGRADED_M), Some(BLAST_SECOND_UPGRADE_SPREAD)),
            ]
        );
    }

    #[test]
    fn the_target_lock_needs_both_its_flags_and_no_lock_component() {
        const CAMERA_LOCK: u64 = 1 << 8;
        assert!(record_target_lock(TARGET_LOCK_FLAGS));
        assert!(!record_target_lock(CAMERA_LOCK));
        assert!(!record_target_lock(TARGET_LOCK_FLAGS & !CAMERA_LOCK));
        assert!(!record_target_lock(TARGET_LOCK_FLAGS | LOCK_COMPONENT_FLAG));
    }

    /// [`shooter_at`] `x` whose blunderbuss stance's hip fire `edit` changed.
    fn shooter_with_hip_fire(x: f32, edit: impl FnOnce(&mut BasicAttack)) -> SimWorld {
        let mut world = shooter_at(x);
        let mut stances = crate::combat::test_support::test_stances();
        let blunderbuss = stances
            .iter_mut()
            .find(|stance| stance.tags == BLUNDERBUSS_STANCE)
            .expect("the blunderbuss stance");
        edit(blunderbuss.light.as_mut().expect("the hip fire"));
        let data = (*world.combat.data).clone().with_player_attacks(
            nw_content::player_attacks::PlayerAttacks::of_stances(stances),
        );
        world.combat.data = Arc::new(data);
        world
    }

    /// A primary shot's answer names the radb shot of the clip that the shot's facts pick from
    /// the table's cases ([`BasicAttack::pick_case`]), and its pellets reach as far as that
    /// clip's shot: a table whose plain hip clip fires shot 900 at 30 m answers 900 and hits a
    /// mob 20 m away. Before: the server named the shot from constants of its own (230) and took
    /// the range of the hip fire's own hit (14 m).
    #[test]
    fn a_primary_shot_answers_and_reaches_as_the_shot_of_its_picked_clip() {
        /// The test table's shot of the plain hip clip, and its range.
        const TABLE_SHOT: u64 = 900;
        const TABLE_RANGE_M: f32 = 30.0;
        /// Past the hip fire's 14 m, short of the test table's 30 m.
        const AWAY_M: f32 = 20.0;
        let mut world = shooter_with_hip_fire(MOB_X + AWAY_M, |hip| {
            let plain = &mut hip.hit_cases[0];
            plain.ranged_attack = Some(TABLE_SHOT);
            let AttackHit::HitScan { range_m, .. } = &mut plain.hit else {
                panic!("the hip fire's shot is a hit scan");
            };
            *range_m = TABLE_RANGE_M;
        });
        world.take_messages();
        let pellets = fire_spread(&mut world, &shot(ONE_HIT_PELLETS), NOW);
        assert!(
            matches!(pellets.as_slice(), [Ok(AttackOutcome::Hit { .. })]),
            "{pellets:?}"
        );
        assert!(matches!(
            &messages_to(&world.take_messages(), 1)[0],
            ServerMessage::SpreadshotProcessed(answer) if answer.config == TABLE_SHOT
        ));
    }

    /// A client whose input the server throttles to 20 Hz sends 50 ms frames: the hip fire's
    /// 767 ms pass in fewer records, and the gap counts them so ([`shot_records`]). Retail: 3
    /// answered primary shots of 50 ms frames came 16, 16 and 18 records (800 to 900 ms) after
    /// an answered primary shot. Before: the gap was 23 records of 33 ms, and they were too fast.
    #[test]
    fn a_throttled_client_s_shot_gap_counts_its_50_ms_frames() {
        /// The gaps of the retail shots of 50 ms frames, in records.
        const RETAIL_GAPS: [u16; 3] = [16, 16, 18];
        for records in RETAIL_GAPS {
            let second =
                second_primary_shot(shooter_with_frames(MAX_INPUT_FRAME_S), records, |_| {});
            assert!(
                matches!(second.as_slice(), [Ok(AttackOutcome::Hit { .. })]),
                "{records} records: {second:?}"
            );
        }
    }

    /// The short primary shots that retail did not answer stay too fast at their 30 Hz frames:
    /// 1, 2, 3, 4 and 19 records after a primary shot (retail answered the shot before the
    /// 19-record one, and not the ones before the others).
    #[test]
    fn the_short_primary_shots_retail_did_not_answer_stay_too_fast() {
        /// The gaps of the retail shots, in records.
        const RETAIL_GAPS: [u16; 5] = [1, 2, 3, 4, 19];
        for records in RETAIL_GAPS {
            assert_eq!(
                second_primary_shot(shooter_with_frames(INPUT_FRAME_S), records, |_| {}).as_slice(),
                [Err(AttackRefusal::TooFast)],
                "{records} records"
            );
        }
    }

    /// At the client's 30 Hz frames the gap stays 23 records: 22 are too fast, 23 are not.
    /// Retail: no answered primary shot of 30 Hz frames came less than 23 records after an
    /// answered primary shot with no ability between.
    #[test]
    fn a_30_hz_client_s_shot_22_records_after_a_shot_is_too_fast() {
        let after =
            |records| second_primary_shot(shooter_with_frames(INPUT_FRAME_S), records, |_| {});
        assert_eq!(
            after(SHOT_RECORDS - 1).as_slice(),
            [Err(AttackRefusal::TooFast)]
        );
        let at_gap = after(SHOT_RECORDS);
        assert!(
            matches!(at_gap.as_slice(), [Ok(AttackOutcome::Hit { .. })]),
            "{at_gap:?}"
        );
    }

    #[test]
    fn a_shot_without_a_spread_shot_weapon_is_refused() {
        let mut world = fight();
        assert_eq!(
            fire_spread(&mut world, &shot(1), NOW).as_slice(),
            [Err(AttackRefusal::NotWeaponAttack)]
        );
        assert!(messages_to(&world.take_messages(), 1).is_empty());
    }

    #[test]
    fn a_pellet_out_of_range_is_refused() {
        // `BlunderbussPrimaryFire_Spread`: a hit scan of 14 m.
        const SPREAD_RANGE_M: f32 = 14.0;
        let mut world = shooter_at(MOB_X + SPREAD_RANGE_M - 1.0);
        assert!(matches!(
            fire_spread(&mut world, &shot(2), NOW).as_slice(),
            [Ok(AttackOutcome::Hit { .. })]
        ));
        let mut world = shooter_at(MOB_X + SPREAD_RANGE_M + 1.0);
        assert_eq!(
            fire_spread(&mut world, &shot(2), NOW).as_slice(),
            [Err(AttackRefusal::OutOfReach)]
        );
    }

    #[test]
    fn a_remote_hit_sends_the_attacker_a_2071() {
        let mut world = border();
        world.set_ghosts(
            &sim_b(),
            vec![mob_ghost(BORDER_X + 1.0, MOB_HEALTH, false)],
            NOW,
        );
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("remote hit");
        assert_eq!(
            messages_to(&world.take_messages(), 1),
            vec![ServerMessage::DamageDealt(light_hit_dealt(&world))]
        );
    }

    /// Ticks `world` until the mob swings at player 1: that tick's output.
    fn until_swing(world: &mut SimWorld, from_ms: u64) -> (u64, crate::world::TickOutput) {
        let mut now = from_ms;
        loop {
            let before = player_stamina(world, 1);
            let output = tick(world, now);
            if !output.mob_hits.is_empty() || player_stamina(world, 1) < before {
                return (now, output);
            }
            now += TICK_MS;
            assert!(now < from_ms + LONG_AFTER_MS, "the mob never swung");
        }
    }

    #[test]
    fn a_blocked_mob_hit_does_no_damage_and_sends_no_2218_in_the_open_world() {
        let mut world = fight();
        hold_block(&mut world, 1, true);
        let (_, output) = until_swing(&mut world, NOW);
        assert!(output.mob_hits.is_empty(), "a blocked hit did damage");
        assert_eq!(health_of(&mut world, 1).current(), TEST_PLAYER_HEALTH);
        let stamina = player_stamina(&mut world, 1);
        assert!(stamina < 100.0, "the block took stamina: {stamina}");
        assert!(
            messages_to(&output.messages, 1)
                .iter()
                .all(|message| !matches!(message, ServerMessage::MeleeHit(_))),
            "retail sends no 2218 in the open world"
        );
    }

    #[test]
    fn a_block_fires_the_blocked_hit_passives_of_the_blocker() {
        // `Passive_Sword_Defender_StaminaOnBlock` shape: stamina back on a blocked hit.
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::PassiveAbilities;
        const PASSIVE: &str = "Passive_Test_StaminaOnBlock";
        /// `Stamina` points (an integer cell).
        const STAMINA_POINTS: i64 = 10;
        const STAMINA_BACK: f32 = 10.0;
        let rows: [nw_content::generated::AbilityData; 1] =
            [serde_json::from_value(serde_json::json!({
                "ability_id": PASSIVE,
                "on_blocked_hit_taken": true,
                "stamina": STAMINA_POINTS
            }))
            .expect("row")];
        let stamina_after_block = |with_passive: bool| {
            let mut world = fight();
            if with_passive {
                let mut content = (*world.content).clone();
                content.attribute_bonuses =
                    AttributeBonuses::build([(0, 0, PASSIVE.to_owned())], []);
                content.passive_abilities = PassiveAbilities::build(&rows, []);
                world.content = Arc::new(content);
            }
            hold_block(&mut world, 1, true);
            until_swing(&mut world, NOW);
            player_stamina(&mut world, 1)
        };
        let plain = stamina_after_block(false);
        assert!(plain < 100.0, "the block took stamina: {plain}");
        assert!(
            (stamina_after_block(true) - (plain + STAMINA_BACK).min(100.0)).abs() < 1e-3,
            "the passive gives its stamina back"
        );
    }

    /// The passive `rows` held by every player of `world` (an ability at 0 attribute points).
    pub(in crate::world) fn holding(
        world: &mut SimWorld,
        rows: &[nw_content::generated::AbilityData],
    ) {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::PassiveAbilities;
        let mut content = (*world.content).clone();
        content.attribute_bonuses =
            AttributeBonuses::build(rows.iter().map(|row| (0, 0, row.ability_id.clone())), []);
        content.passive_abilities = PassiveAbilities::build(rows, []);
        world.content = Arc::new(content);
    }

    /// Client data: `Upgrade_WarHammer_ClearOut_FortifyAOE` (`OnHit`) casts
    /// `WarHammer_Spell_ClearOut_Fortify`, an area of `WarHammer_ClearOut_FortifyBuff` on
    /// friends around its holder. A fired passive's `CastSpell` opens its spell's area at the
    /// holder; before, the column was not read.
    #[test]
    fn a_fired_passive_casts_its_spell_at_its_holder() {
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const AURA_SPELL: &str = "Spell_Test_Aura";
        const AURA: &str = "Status_Test_Aura";
        const AURA_S: f64 = 10.0;
        const AURA_MS: i64 = 5_000;
        const AURA_RADIUS_M: f32 = 6.0;
        let mut world = fight();
        let mut source = crate::combat::test_support::test_source();
        source.mob_spells.push(nw_content::combat::MobSpell {
            row: nw_content::player_abilities::SpellRow {
                id: AURA_SPELL.to_owned(),
                types: None,
                shape: Some("Sphere".to_owned()),
                radius_m: Some(AURA_RADIUS_M),
                cast_distance_m: None,
                duration_ms: Some(AURA_MS),
                damage_row: None,
                status_effects: vec![AURA.to_owned()],
                target_types: Some("Friend".to_owned()),
                mana_cost: None,
                projectile: None,
                clear_on_exit: false,
                clear_on_end: false,
                secondary: None,
                tertiary: None,
                slice_lasting_ms: None,
                attach_to_owner: true,
                siphon: false,
                blasts: Vec::new(),
                ahead_box: None,
                slice_life_ms: None,
                areas_from_ms: None,
                keeps_old_life: false,
                split: None,
                pulses: Vec::new(),
                structures: false,
                spares_downed: false,
                rain: None,
                touch: None,
                thrown: None,
                gifts: Vec::new(),
                trail: None,
                casts: Vec::new(),
            },
            ranged: false,
            table: None,
            channel_s: None,
            place: nw_content::combat::SpellPlace::default(),
        });
        world.combat.data = Arc::new(crate::combat::test_support::with_runner_tables(
            nw_content::combat::CombatData::build(
                source,
                &nw_content::combat::CombatRows::default(),
            )
            .expect("rows")
            .with_player_attacks(crate::combat::test_support::test_player_attacks()),
        ));
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: AURA.to_owned(),
                    base_duration_s: Some(AURA_S),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        let caster: nw_content::generated::AbilityData =
            serde_json::from_value(serde_json::json!({
                "ability_id": "Passive_Test_CastOnHit",
                "on_hit": true,
                "cast_spell": AURA_SPELL
            }))
            .expect("row");
        holding(&mut world, &[caster]);
        assert!(world.spell_areas.is_empty());
        assert!(matches!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Ok(AttackOutcome::Hit { .. })
        ));
        assert_eq!(world.spell_areas.len(), 1, "the passive's spell");
        world.tick_spell_areas(NOW);
        let entity = world.player_by_number(1).expect("player");
        let aura = world.content.status_effects.by_id(AURA).expect("rule").crc;
        assert!(
            world
                .world
                .get::<Player>(entity)
                .expect("player")
                .status_effects
                .holds(aura),
            "the holder stands in its friend area"
        );
    }

    /// Client data: `WeaponItemDefinitions` row `Unarmed` (`BaseDamage` 175) and the attacks
    /// of no weapon (`Unarmed_Punch_Attack1` and on). A player whose gear holds no weapon in
    /// the hand fights with them, not with the configured sword.
    #[test]
    fn a_player_with_no_weapon_fights_with_its_bare_hands() {
        const UNARMED_DAMAGE: f64 = 175.0;
        let mut world = fight();
        let entity = world.player_by_number(1).expect("player");
        world.world.get_mut::<Player>(entity).expect("player").gear =
            Some(gear::tests::gear_with_staff());
        let sword_damage = world.combat.data.weapon().base_damage;
        let mut source = crate::combat::test_support::test_source();
        let sword = source.weapons[0].1;
        source.weapons.push((
            "Unarmed".to_owned(),
            nw_content::combat::WeaponRow {
                base_damage: UNARMED_DAMAGE,
                ..sword
            },
        ));
        source.item_stats.clear();
        world.combat.data = Arc::new(crate::combat::test_support::with_runner_tables(
            nw_content::combat::CombatData::build(
                source,
                &nw_content::combat::CombatRows::default(),
            )
            .expect("rows")
            .with_player_attacks(crate::combat::test_support::test_player_attacks()),
        ));
        assert!(
            world.held_weapon(entity).is_none(),
            "no weapon row in the hand"
        );
        assert_eq!(world.bare_hands(entity).base_damage, UNARMED_DAMAGE);
        assert_ne!(sword_damage, UNARMED_DAMAGE);
        let tags = |stance: Option<&Stance>| stance.map(|stance| stance.tags.clone());
        assert_eq!(
            tags(world.hand_stance(entity)),
            tags(world.combat.data.unarmed_stance())
        );
    }

    /// A passive that `column` fires and that gives `STAMINA_POINTS` stamina back.
    fn stamina_passive(column: &str) -> nw_content::generated::AbilityData {
        serde_json::from_value(serde_json::json!({
            "ability_id": format!("Passive_Test_{column}"),
            column: true,
            "stamina": STAMINA_POINTS
        }))
        .expect("row")
    }

    /// The stamina points of [`stamina_passive`].
    const STAMINA_POINTS: i64 = 10;
    /// What a test takes from the stamina first, so that a gain shows.
    const STAMINA_SPENT: f32 = 30.0;

    /// The stamina of player 1 of `world` after `event` with and without a passive that
    /// `column` fires, its stamina spent first.
    fn stamina_after(column: &str, event: impl Fn(&mut SimWorld)) -> (f32, f32) {
        let run = |with_passive: bool| {
            let mut world = fight();
            if with_passive {
                holding(&mut world, &[stamina_passive(column)]);
            }
            let entity = world.player_by_number(1).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .stamina
                .blocked_hit(STAMINA_SPENT);
            event(&mut world);
            player_stamina(&mut world, 1)
        };
        (run(false), run(true))
    }

    /// `AbilityData.OnHitTakenWhileInvulnerable` (32 rows, the dodge success perks): a hit that
    /// the dodge's invulnerable time took fires it.
    #[test]
    fn a_hit_in_the_dodge_s_invulnerable_time_fires_the_dodge_success_passives() {
        let (plain, with) = stamina_after("on_hit_taken_while_invulnerable", |world| {
            let entity = world.player_by_number(1).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .action_shields = nw_messages::Shields::one(true);
            assert_eq!(
                world.defend(entity, (1, mob()), (SWORD_HIT, None), blow(0.0, false), NOW),
                None,
                "the roll takes the hit"
            );
        });
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((with - plain - back).abs() < 1e-3, "{plain} then {with}");
    }

    /// the invulnerable clip of a running action of player `number`
    fn shield_player(world: &mut SimWorld, number: u64, shields: Shields) {
        let entity = world.player_by_number(number).expect("player");
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.action_shields = shields;
    }

    /// the immune text that player `attacker` gets for `target`
    fn immune_text(attacker: u64, target: u64) -> ServerMessage {
        ServerMessage::CombatEffect(CombatEffectMsg::DisplayImmuneText {
            header: FacetHeader::of(nw_messages::facet::component::DAMAGE_RECEIVER, attacker),
            target: nw_messages::facet_entity(target),
        })
    }

    /// retail (739 of 1924): the text goes to the attacker, under the header of its 2071, and names
    /// the player that dodged. a clip without `ShowImmuneOnHit` (death's door) shows none
    #[test]
    fn a_hit_in_a_dodge_shows_the_attacker_its_immune_text() {
        const DODGER: u64 = 2;
        let texts = |shields: Shields| {
            let mut world = fight();
            join(&mut world, DODGER, MOB_X + 3.0);
            flag(&mut world, 1);
            flag(&mut world, DODGER);
            shield_player(&mut world, DODGER, shields);
            world.take_messages();
            assert_eq!(
                world.attack(&connection(1), DODGER, LIGHT, NOW),
                Ok(AttackOutcome::Missed)
            );
            let sent = world.take_messages();
            [1, DODGER].map(|number| messages_to(&sent, number))
        };
        assert_eq!(
            texts(Shields::one(true)),
            [vec![immune_text(1, DODGER)], Vec::new()]
        );
        assert_eq!(texts(Shields::one(false)), [Vec::new(), Vec::new()]);
    }

    #[test]
    fn a_mob_s_hit_in_a_dodge_shows_no_text() {
        let mut world = fight();
        shield_player(&mut world, 1, Shields::one(true));
        world.take_messages();
        let entity = world.player_by_number(1).expect("player");
        assert_eq!(
            world.defend(entity, (1, mob()), (SWORD_HIT, None), blow(0.0, false), NOW),
            None
        );
        assert!(world.take_messages().is_empty());
    }

    /// [`fight`] with [`BREATH_ROW`] of the test mob's table, which ignores shields
    fn breath_fight() -> SimWorld {
        let mut source = crate::combat::test_support::test_source();
        source.attacks.push(AttackRow {
            damage_id: BREATH_ROW.to_owned(),
            table: test_strike().table,
            ignores_shields: true,
            ..source.attacks[0].clone()
        });
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        world
    }

    /// a row with `IgnoreInvulnerable`
    const BREATH_ROW: &str = "Test_Breath";

    /// retail (3601): of 58,638 direct hits 14 came in a dodge, of a broodmother, a seraph, a torso
    /// boss and others whose rows have `IgnoreInvulnerable`
    #[test]
    fn a_hit_that_ignores_shields_lands_in_a_dodge() {
        let mut world = breath_fight();
        shield_player(&mut world, 1, Shields::one(true));
        let entity = world.player_by_number(1).expect("player");
        let table = test_strike().table;
        let mut lands = |row: &str| {
            let row = Some(RowKey::of(&table, row));
            world.defend(entity, (1, mob()), (SWORD_HIT, row), blow(0.0, false), NOW)
        };
        assert_eq!(lands(&test_strike().row), None);
        assert_eq!(lands(BREATH_ROW), Some((SWORD_HIT, None)));
    }

    /// Isabella's `Kill_Self` has `IgnoreInvulnerable`
    #[test]
    fn a_hit_that_ignores_shields_lands_on_an_immune_mob() {
        let mut world = breath_fight();
        let full = mob_health(&mut world);
        let immune = crate::mobs::Invulnerable {
            display_immune: true,
        };
        world.mobs.set_invulnerable(mob(), Some(immune));
        let table = test_strike().table;
        assert!(
            world
                .mob_self_hit(mob(), (&table, BREATH_ROW), NOW)
                .is_some()
        );
        assert!(mob_health(&mut world).current() < full.current());
    }

    /// retail: 297 of the 739 texts name a mob, each without a 2071
    #[test]
    fn a_hit_on_an_immune_mob_shows_the_text_when_the_mob_is_to_show_it() {
        let mut world = fight();
        let immune = crate::mobs::Invulnerable {
            display_immune: true,
        };
        world.mobs.set_invulnerable(mob(), Some(immune));
        world.take_messages();
        let refused = world.attack(&connection(1), mob(), LIGHT, NOW);
        assert_eq!(refused, Err(AttackRefusal::Invulnerable));
        assert_eq!(
            messages_to(&world.take_messages(), 1),
            [immune_text(1, mob())]
        );
    }

    #[test]
    fn a_siege_area_misses_a_player_in_a_dodge() {
        const HEALTH: f64 = 100.0;
        let mut world = fight();
        let style = MobHitStyle::of_area(&crate::combat::test_support::test_source().attacks[0]);
        shield_player(&mut world, 1, Shields::one(true));
        let hit = |world: &mut SimWorld| world.area_hit(1, mob(), HEALTH, Some(&style), NOW);
        assert_eq!(hit(&mut world), None);
        shield_player(&mut world, 1, Shields::NONE);
        assert!(hit(&mut world).is_some());
    }

    /// `AbilityData.OnContributedKill` (`Foc_Bonus_250_1`): another player's kill of a mob
    /// fires it for a player whose hits earned credit on the mob, here or by a credit from
    /// another sim, and not for one that never hit.
    #[test]
    fn a_kill_fires_the_contributed_kill_passives_of_the_credited_players() {
        /// More than the credit share of any test mob's health.
        const CREDITED_DAMAGE: u32 = 1_000_000;
        let killed_by_two = |hit_first: bool| {
            stamina_after("on_contributed_kill", move |world| {
                join(world, 2, MOB_X + 3.0);
                if hit_first {
                    world.note_mob_damage(mob(), 1, CREDITED_DAMAGE);
                }
                world.reward_kill(mob(), 2);
            })
        };
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        let (plain, with) = killed_by_two(true);
        assert!((with - plain - back).abs() < 1e-3, "{plain} then {with}");
        let (plain, with) = killed_by_two(false);
        assert!(
            (with - plain).abs() < 1e-3,
            "no hit, no credit: {plain} then {with}"
        );
        let (plain, with) = stamina_after("on_contributed_kill", |world| {
            let credit = nw_bus::KillCredit {
                player: 1,
                vitals: world.mobs.vitals_of(mob()).expect("vitals"),
                level: 1,
                spawn_category: None,
                credited: 2,
                killer: false,
            };
            world.remote_kill_credit(&credit, NOW);
        });
        assert!(
            (with - plain - back).abs() < 1e-3,
            "a credit from another sim: {plain} then {with}"
        );
    }

    /// `AbilityData.OnWeaponSwap` (5 rows): a hand change of the player's actions that takes the
    /// other weapon in the hand fires it ([`HandMove::Swapped`]); a draw with every weapon
    /// sheathed and the weapon in the hand do not.
    #[test]
    fn a_weapon_swap_fires_the_swap_passives_and_a_draw_does_not() {
        let mut world = gun_and_blade_at(MOB_X + 2.0);
        let entity = world.player_by_number(1).expect("player");
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        let gear = player.gear.as_mut().expect("gear");
        let first = gear
            .drawn()
            .map_or(0, |drawn| drawn - slot::MAIN_HAND_OPTION_1);
        let other = 1 - first;
        gear.put_away(0);
        let mut take = |option| gear.take_hands((option, true), NOW, 0);
        assert_eq!(take(first), HandMove::Drawn, "from all sheathed");
        assert_eq!(take(first), HandMove::Kept, "the weapon in the hand");
        assert_eq!(take(other), HandMove::Swapped);
        let (plain, with) = stamina_after("on_weapon_swap", |world| {
            let entity = world.player_by_number(1).expect("player");
            world.run_own_passives(entity, (Trigger::WeaponSwap, EventCause::default()), NOW);
        });
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((with - plain - back).abs() < 1e-3, "{plain} then {with}");
    }

    /// `AbilityData.OnUsedConsumable` (21 rows, the earring potion perks): an event of the
    /// player's own with no other side fires it, and its effects on the other side go nowhere.
    #[test]
    fn a_consumable_use_fires_the_consumable_passives() {
        let (plain, with) = stamina_after("on_used_consumable", |world| {
            let entity = world.player_by_number(1).expect("player");
            world.run_own_passives(
                entity,
                (Trigger::UsedConsumable, EventCause::default()),
                NOW,
            );
        });
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((with - plain - back).abs() < 1e-3, "{plain} then {with}");
    }

    /// `IsConsumableIds` and `IsNotConsumableIds`: the earring potion perks list the potions
    /// that fire them (`Ability_Perk_Earring_OnPotionDmg`: `PotionHealthT1` ... and the lowercase
    /// `serumregent5`), and food fires none of them.
    #[test]
    fn a_consumable_passive_fires_only_on_its_listed_items() {
        const POTION: &str = "PotionHealthT1";
        const SERUM: &str = "SerumRegenT5";
        const FOOD: &str = "FoodT1";
        let listed = |column: &str| -> nw_content::generated::AbilityData {
            serde_json::from_value(serde_json::json!({
                "ability_id": format!("Passive_Test_{column}"),
                "on_used_consumable": true,
                column: format!("{POTION},serumregent5"),
                "stamina": STAMINA_POINTS
            }))
            .expect("row")
        };
        let gain = |row: &nw_content::generated::AbilityData, item: &str| {
            let mut world = fight();
            holding(&mut world, std::slice::from_ref(row));
            let entity = world.player_by_number(1).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .stamina
                .blocked_hit(STAMINA_SPENT);
            let before = player_stamina(&mut world, 1);
            world.run_own_passives(
                entity,
                (Trigger::UsedConsumable, EventCause::used(item)),
                NOW,
            );
            player_stamina(&mut world, 1) - before
        };
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        let fires = |row, item| (gain(row, item) - back).abs() < 1e-3;
        let only = listed("is_consumable_ids");
        assert!(fires(&only, POTION));
        assert!(fires(&only, SERUM), "the ids match in any case");
        assert!(!fires(&only, FOOD), "food is not listed");
        let but = listed("is_not_consumable_ids");
        assert!(!fires(&but, POTION));
        assert!(fires(&but, FOOD));
    }

    /// The effect columns of a fired passive on the sim (`SelfApplyStatusEffect`,
    /// `OtherApplyStatusEffect`, `RemoveStatusEffects`): a hit puts its effects on the player
    /// and on the mob, and a later event takes the player's off.
    #[test]
    fn a_fired_passive_applies_its_effects_to_both_sides_and_removes_its_own() {
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const BUFF: &str = "Status_Test_PassiveBuff";
        const DEBUFF: &str = "Status_Test_PassiveDebuff";
        let mut world = fight();
        let mut content = (*world.content).clone();
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects: [BUFF, DEBUFF]
                .map(|id| EffectSourceRow {
                    status_id: id.to_owned(),
                    ..EffectSourceRow::default()
                })
                .to_vec(),
            damage_types: Vec::new(),
            ..StatusEffectSource::default()
        });
        world.content = Arc::new(content);
        let rows: [nw_content::generated::AbilityData; 2] = [
            serde_json::from_value(serde_json::json!({
                "ability_id": "Passive_Test_OnHitEffects",
                "on_hit": true,
                "self_apply_status_effect": BUFF,
                "other_apply_status_effect": DEBUFF
            }))
            .expect("row"),
            serde_json::from_value(serde_json::json!({
                "ability_id": "Passive_Test_OnSwapRemove",
                "on_weapon_swap": true,
                "remove_status_effects": BUFF
            }))
            .expect("row"),
        ];
        holding(&mut world, &rows);
        let rules = world.content.status_effects.clone();
        let crc = |id: &str| rules.by_id(id).expect("rule").crc;
        let entity = world.player_by_number(1).expect("player");
        let holds = |world: &SimWorld| {
            world
                .world
                .get::<Player>(entity)
                .expect("player")
                .status_effects
                .holds(crc(BUFF))
        };
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("hit");
        assert!(holds(&world), "the holder's effect");
        assert!(
            world
                .mob_effects
                .get(&mob())
                .is_some_and(|effects| effects.holds(crc(DEBUFF))),
            "the effect on the mob"
        );
        world.run_own_passives(entity, (Trigger::WeaponSwap, EventCause::default()), NOW);
        assert!(!holds(&world), "removed by the second passive");
    }

    /// Client data (build 25810808): Essence Rupture's hit puts `VoidGauntlet_EssenceRupture`
    /// on the mob, which equips `VoidGauntlet_EssenceRupture_HealAttacker` (`OnHitTaken`,
    /// `RequireReaction`, `OtherApplyStatusEffect` `VoidGauntlet_EssenceRupture_Heal`:
    /// `HealthModifierDamageBased` 0.2). A hit on the ruptured mob heals its attacker by 0.2 of
    /// the hit; a hit on a mob without it heals nothing. Before, mobs ran no ability of their
    /// effects, and the rupture healed nothing (live test, 2026-11-20).
    #[test]
    fn a_hit_on_a_ruptured_mob_heals_its_attacker_by_the_share_of_the_hit() {
        use nw_content::passive_abilities::PassiveAbilities;
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const RUPTURE: &str = "VoidGauntlet_EssenceRupture";
        const HEAL_ATTACKER: &str = "VoidGauntlet_EssenceRupture_HealAttacker";
        const HEAL: &str = "VoidGauntlet_EssenceRupture_Heal";
        const HEAL_SHARE: f64 = 0.2;
        const HEAL_DURATION_S: f64 = 0.1;
        const HEAL_TICK_S: f64 = 1.0;
        const RUPTURE_DURATION_S: f64 = 10.0;
        const HURT: u32 = 500;
        let healed = |ruptured: bool| {
            let mut world = fight();
            let mut content = (*world.content).clone();
            content.status_effects = StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    EffectSourceRow {
                        status_id: RUPTURE.to_owned(),
                        base_duration_s: Some(RUPTURE_DURATION_S),
                        equip_ability: Some(HEAL_ATTACKER.to_owned()),
                        ..EffectSourceRow::default()
                    },
                    EffectSourceRow {
                        status_id: HEAL.to_owned(),
                        base_duration_s: Some(HEAL_DURATION_S),
                        tick_s: Some(HEAL_TICK_S),
                        hit_share: Some(HEAL_SHARE),
                        ..EffectSourceRow::default()
                    },
                ],
                damage_types: Vec::new(),
                ..StatusEffectSource::default()
            });
            let row: nw_content::generated::AbilityData =
                serde_json::from_value(serde_json::json!({
                    "ability_id": HEAL_ATTACKER,
                    "on_hit_taken": true,
                    "require_reaction": true,
                    "other_apply_status_effect": HEAL
                }))
                .expect("row");
            // In the book, held by no player: the mob's effect equips it.
            content.passive_abilities = PassiveAbilities::build(&[row], []);
            world.content = Arc::new(content);
            let rules = world.content.status_effects.clone();
            if ruptured {
                let server_ms = world.server_ms;
                assert!(
                    world
                        .mob_effects
                        .entry(mob())
                        .or_default()
                        .add_by_id(&rules, RUPTURE, 1.0, 1, server_ms)
                );
            }
            let entity = world.player_by_number(1).expect("player");
            world
                .world
                .get_mut::<Vitals>(entity)
                .expect("vitals")
                .health
                .take(HURT);
            let health = |world: &SimWorld| {
                world
                    .world
                    .get::<Vitals>(entity)
                    .expect("vitals")
                    .health
                    .current()
            };
            let before = health(&world);
            let outcome = world
                .attack(&connection(1), mob(), LIGHT, NOW)
                .expect("hit");
            let AttackOutcome::Hit { amount, .. } = outcome else {
                panic!("a hit: {outcome:?}");
            };
            world.tick_status_effects(NOW);
            (health(&world) - before, amount)
        };
        let (gained, amount) = healed(true);
        assert!(amount > 0, "the hit dealt damage");
        let share = (f64::from(amount) * HEAL_SHARE).round() as u32;
        assert!(
            gained.abs_diff(share) <= 1,
            "healed {gained} of a {amount} hit"
        );
        assert_eq!(healed(false).0, 0, "no rupture, no heal");
    }

    /// A passive that `trigger_cell` fires (`"column": true`, or `"ability_trigger": cell`) with
    /// `named` (its condition cell and ids), giving `STAMINA_POINTS` stamina back.
    fn named_stamina_passive(
        trigger: (&str, serde_json::Value),
        named: (&str, &str),
    ) -> nw_content::generated::AbilityData {
        let mut row = serde_json::json!({
            "ability_id": "Passive_Test_Named",
            "stamina": STAMINA_POINTS
        });
        row[trigger.0] = trigger.1;
        row[named.0] = serde_json::Value::from(named.1);
        serde_json::from_value(row).expect("row")
    }

    /// The stamina player 1 of `world` got back from its passives in `event`, its stamina spent
    /// first.
    fn stamina_back(world: &mut SimWorld, event: impl FnOnce(&mut SimWorld)) -> f32 {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .stamina
            .blocked_hit(STAMINA_SPENT);
        let before = player_stamina(world, 1);
        event(world);
        player_stamina(world, 1) - before
    }

    /// `OnStatusEffectApplied` (137 rows) with `StatusEffectBeingApplied`: retail's
    /// `Passive_Greatsword_Off_4` added its effect a median 52 ms after
    /// `Greatsword_Stance_Offense` (3,461 times). The application of the named effect fires the
    /// row; another effect's does not.
    #[test]
    fn an_applied_status_effect_fires_the_rows_that_name_it() {
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const STANCE: &str = "Greatsword_Stance_Offense";
        const OTHER: &str = "Status_Test_Other";
        let back_after = |applied: &str| {
            let mut world = fight();
            let mut content = (*world.content).clone();
            content.status_effects = StatusEffectRules::build(StatusEffectSource {
                effects: [STANCE, OTHER]
                    .map(|id| EffectSourceRow {
                        status_id: id.to_owned(),
                        ..EffectSourceRow::default()
                    })
                    .to_vec(),
                damage_types: Vec::new(),
                ..StatusEffectSource::default()
            });
            world.content = Arc::new(content);
            holding(
                &mut world,
                &[named_stamina_passive(
                    ("on_status_effect_applied", true.into()),
                    ("status_effect_being_applied", STANCE),
                )],
            );
            let rules = world.content.status_effects.clone();
            stamina_back(&mut world, |world| {
                let entity = world.player_by_number(1).expect("player");
                assert!(
                    world
                        .world
                        .get_mut::<Player>(entity)
                        .expect("player")
                        .status_effects
                        .add_by_id(&rules, applied, 1.0, 1, NOW)
                );
                world.run_applied_effects(NOW);
            })
        };
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((back_after(STANCE) - back).abs() < 1e-3, "the named effect");
        assert!(back_after(OTHER).abs() < 1e-3, "another effect");
    }

    /// `AbilityTrigger` `OnPerform` and `AfterPerform` with `AbilityList`: retail's
    /// `Status_SkillPerk_Rapier_Evade` came a median 180 ms after the press, the
    /// `AfterPerform` `Status_Perk_Musket_Traps_Haste` 1,367 ms after it. The use (or end) of
    /// a listed ability fires its row; another ability's does not.
    #[test]
    fn a_used_or_ended_ability_fires_the_rows_that_list_it() {
        const LISTED: &str = "Ability_Rapier_Evasion";
        const OTHER: &str = "Ability_Rapier_Flurry";
        for (cell, trigger) in [
            ("OnPerform", Trigger::Performed),
            ("AfterPerform", Trigger::AfterPerformed),
        ] {
            let back_after = |used: &str| {
                let mut world = fight();
                holding(
                    &mut world,
                    &[named_stamina_passive(
                        ("ability_trigger", cell.into()),
                        ("ability_list", LISTED),
                    )],
                );
                stamina_back(&mut world, |world| {
                    let entity = world.player_by_number(1).expect("player");
                    let ability = nw_formats::objectstream::lowercase_crc32(used);
                    world.performed_passives(entity, (trigger, ability), NOW);
                })
            };
            #[allow(clippy::cast_precision_loss, reason = "ten points")]
            let back = STAMINA_POINTS as f32;
            assert!((back_after(LISTED) - back).abs() < 1e-3, "{cell}: listed");
            assert!(back_after(OTHER).abs() < 1e-3, "{cell}: another ability");
        }
    }

    /// `OnHealed` (65 rows): retail's `StatusEffect_Infix_Flail_EmpoweringHeal_TrackingStacks`
    /// came a median 159 ms after the healer's 4298 `OnHealed` (583 of 679). A heal of another
    /// player fires the healer's row; a heal of itself does not.
    #[test]
    fn a_heal_of_another_player_fires_the_healers_healed_passives() {
        const PLAYER_2: u64 = 2;
        const HEALED: u32 = 50;
        let back_after = |target: u64| {
            let mut world = fight();
            join(&mut world, PLAYER_2, MOB_X + 3.0);
            holding(&mut world, &[stamina_passive("on_healed")]);
            stamina_back(&mut world, |world| {
                world.healed_passives((1, target), (HEALED, None), NOW);
            })
        };
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((back_after(PLAYER_2) - back).abs() < 1e-3, "another player");
        assert!(back_after(1).abs() < 1e-3, "itself");
    }

    /// A damage row's own `StatusEffect` lands on a player it hits, as on a mob (retail rows:
    /// `2H_Spear_Skewer_Stab` puts `Spear_Skewer_Bleed` on its target).
    #[test]
    fn a_pvp_hit_puts_its_rows_status_effect_on_the_foe() {
        use nw_content::status_effects::{
            EffectSourceRow, HitEffectRow, StatusEffectRules, StatusEffectSource,
        };
        const PLAYER_2: u64 = 2;
        const BLEED: &str = "Status_Test_Bleed";
        const BLEED_S: f64 = 10.0;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        flag(&mut world, 1);
        flag(&mut world, PLAYER_2);
        let table = world
            .combat
            .data
            .attack(LIGHT)
            .expect("the light row")
            .table
            .clone();
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: BLEED.to_owned(),
                    base_duration_s: Some(BLEED_S),
                    ..EffectSourceRow::default()
                }],
                hit_effects: vec![HitEffectRow {
                    table,
                    damage_id: LIGHT.to_owned(),
                    status_effects: BLEED.to_owned(),
                }],
                ..StatusEffectSource::default()
            });
        assert!(matches!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Ok(AttackOutcome::Hit { .. })
        ));
        let foe = world.player_by_number(PLAYER_2).expect("foe");
        let rules = &world.content.status_effects;
        let bleed = rules.by_id(BLEED).expect("rule").crc;
        assert!(
            world
                .world
                .get::<Player>(foe)
                .expect("foe")
                .status_effects
                .holds(bleed)
        );
    }

    /// `AbilityData.OnCritTaken` (12 rows: `EquipLoad_CritDmgReduction_*` and the crit perks):
    /// a crit of another player fires the target's crit-taken passives, and their damage
    /// reduction lowers the hit.
    #[test]
    fn a_pvp_crit_fires_the_crit_taken_passives_of_its_target() {
        const PLAYER_2: u64 = 2;
        /// A crit on every hit.
        const CERTAIN: f64 = 1.0;
        const HALF: f64 = 0.5;
        let crits: nw_content::generated::AbilityData = serde_json::from_value(serde_json::json!({
            "ability_id": "Passive_Test_AlwaysCrit",
            "on_hit": true,
            "crit_chance": CERTAIN
        }))
        .expect("row");
        let halves: nw_content::generated::AbilityData =
            serde_json::from_value(serde_json::json!({
                "ability_id": "Passive_Test_CritTakenHalved",
                "on_crit_taken": true,
                "base_damage_reduction": HALF
            }))
            .expect("row");
        let dealt = |rows: &[nw_content::generated::AbilityData]| {
            let mut world = fight();
            join(&mut world, PLAYER_2, MOB_X + 3.0);
            flag(&mut world, 1);
            flag(&mut world, PLAYER_2);
            holding(&mut world, rows);
            match world.attack(&connection(1), PLAYER_2, LIGHT, NOW) {
                Ok(AttackOutcome::Hit { amount, .. }) => amount,
                other => panic!("a hit: {other:?}"),
            }
        };
        let crit = dealt(std::slice::from_ref(&crits));
        let halved = dealt(&[crits, halves]);
        /// The hit rounds to whole points.
        const ROUNDING: f64 = 1.0;
        assert!(
            (f64::from(halved) - f64::from(crit) * HALF).abs() <= ROUNDING,
            "{crit} halved: {halved}"
        );
    }

    #[test]
    fn a_blocked_mob_hit_sends_2218_blocked_in_the_tutorial() {
        let mut world = tutorial_fight();
        hold_block(&mut world, 1, true);
        let (_, output) = until_swing(&mut world, NOW);
        assert!(output.mob_hits.is_empty(), "a blocked hit did damage");
        assert!(
            messages_to(&output.messages, 1)
                .contains(&ServerMessage::MeleeHit(MeleeHitMsg::on(1, true)))
        );
    }

    #[test]
    fn a_projectile_passes_a_block_without_can_block_ranged_and_a_sword_halves_it() {
        const BLOCK_STAMINA: f32 = 16.5;
        const AMOUNT: u32 = 40;
        // Build 25810808 swords: `RangedBlockHealthDamageScaling` and
        // `RangedBlockStaminaDamageScaling` 0.5.
        const SWORD_SCALE: f64 = 0.5;
        let blocked = |world: &mut SimWorld, ranged: bool| {
            let entity = world.player_by_number(1).expect("player");
            world.defend(
                entity,
                (1, mob()),
                (AMOUNT, None),
                blow(BLOCK_STAMINA, ranged),
                NOW,
            )
        };
        let mut world = fight();
        hold_block(&mut world, 1, true);
        assert_eq!(blocked(&mut world, false), None, "a swing is blocked");
        let stamina = player_stamina(&mut world, 1);
        assert_eq!(
            blocked(&mut world, true),
            Some((AMOUNT, None)),
            "the test sword cannot block a projectile"
        );
        assert!((player_stamina(&mut world, 1) - stamina).abs() < f32::EPSILON);
        let held = {
            let entity = world.player_by_number(1).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            let gear = player.gear.insert(gear::tests::gear_with_staff());
            gear.main_weapon().expect("a weapon").0.to_owned()
        };
        let mut source = crate::combat::test_support::test_source();
        let (sword_id, sword) = source.weapons[0].clone();
        source.item_stats.push((held, sword_id));
        source.weapons[0].1 = WeaponRow {
            ranged_block: Some(RangedBlock {
                health_scale: SWORD_SCALE,
                stamina_scale: SWORD_SCALE,
            }),
            ..sword
        };
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        assert_eq!(
            blocked(&mut world, true),
            Some((AMOUNT / 2, Some(Guard::Held))),
            "half passes"
        );
        let taken = stamina - player_stamina(&mut world, 1);
        assert!((taken - BLOCK_STAMINA * SWORD_SCALE as f32).abs() < 0.01);
    }

    /// A mob's shot asks the block for what the blocking weapon does with a ranged hit (retail: a
    /// great sword pays 0.7 of the price for `Dynasty_Musketeer_PowderBurn`).
    #[test]
    fn a_mob_s_ranged_row_makes_a_ranged_blow() {
        for ranged in [false, true] {
            let mut world = fight();
            let mut source = crate::combat::test_support::test_source();
            for row in &mut source.attacks {
                row.ranged = ranged;
            }
            world.combat.data = Arc::new(test_data_of(source));
            let swing = MobAttackIntent {
                mob: mob(),
                target: 1,
                target_at: Position {
                    x: MOB_X,
                    y: 10.0,
                    z: 50.0,
                },
                mob_move: None,
                strike: Some(test_strike()),
            };
            assert_eq!(
                world.mob_hit_style(&swing, None, None).blow().ranged,
                ranged
            );
        }
    }

    #[test]
    fn a_rend_lowers_the_armor_share_and_true_damage_takes_no_armor() {
        const SHARE: f64 = 0.5;
        assert!((rent_share(SHARE, 1.0, DamageCategory::Physical) - SHARE).abs() < 1e-12);
        // Armor 1 against 1 is half; 0.9 of it is 0.9 / 1.9.
        let rent = rent_share(SHARE, 0.9, DamageCategory::Elemental);
        assert!((rent - 0.9 / 1.9).abs() < 1e-12);
        assert_eq!(rent_share(SHARE, 1.0, DamageCategory::True), 0.0);
        assert_eq!(rent_share(0.0, 0.9, DamageCategory::Physical), 0.0);
    }

    /// A blockable blow of `stamina`.
    const fn blow(stamina: f32, ranged: bool) -> Blow {
        Blow {
            row: None,
            stamina,
            stamina_raise: 0.0,
            ranged,
            blockable: true,
            spares_downed: false,
            power_level: 0,
            hit_stun: 0,
            stagger: 0.0,
            breakout: 0.0,
            forced: false,
            critical: false,
        }
    }

    #[test]
    fn an_unblockable_hit_passes_a_held_block_and_takes_no_stamina() {
        const BLOCK_STAMINA: f32 = 16.5;
        const AMOUNT: u32 = 40;
        let mut world = fight();
        hold_block(&mut world, 1, true);
        let entity = world.player_by_number(1).expect("player");
        let unblockable = Blow {
            blockable: false,
            ..blow(BLOCK_STAMINA, false)
        };
        assert_eq!(
            world.defend(entity, (1, mob()), (AMOUNT, None), unblockable, NOW),
            Some((AMOUNT, None)),
            "a boss wipe goes through the block"
        );
        assert!((player_stamina(&mut world, 1) - 100.0).abs() < f32::EPSILON);
        assert!(
            world
                .remote_mob_hit(1, mob(), AMOUNT, unblockable, NOW)
                .is_some(),
            "also from another sim"
        );
        assert_eq!(
            world.defend(
                entity,
                (1, mob()),
                (AMOUNT, None),
                blow(BLOCK_STAMINA, false),
                NOW
            ),
            None
        );
    }

    /// [`awake_fight`] with the great sword's reaction rows in every stance
    /// ([`crate::world::hit_reaction::test_support`]).
    fn reacting_fight() -> SimWorld {
        reacting_fight_at(MOB_X + 2.0)
    }

    /// [`reacting_fight`] with player 1 at `x`.
    fn reacting_fight_at(x: f32) -> SimWorld {
        let mut world = awake_fight_at(x);
        world.combat.data = Arc::new(crate::world::hit_reaction::test_support::with_reactions(
            test_data_of(crate::combat::test_support::test_source()),
        ));
        world
    }

    /// A front hit of `power_level` that stuns for `hit_stun` frames.
    const fn shaking(power_level: u32, hit_stun: u32) -> Blow {
        Blow {
            power_level,
            hit_stun,
            ..blow(0.0, false)
        }
    }

    /// Each hit reaches the player's script with its guard, its side and its reaction count, for
    /// the next record.
    #[test]
    fn a_hit_reaches_the_script_as_the_server_took_it() {
        const LEVEL: u32 = 2;
        let mut world = reacting_fight();
        let entity = world.player_by_number(1).expect("player");
        let mut struck = |blow: Blow, guard: Option<Guard>| {
            world.react_to_hit(entity, mob(), blow, guard, NOW);
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.script.hit.take().expect("the hit")
        };
        let held = struck(shaking(LEVEL, 18), Some(Guard::Held));
        assert!(held.blocked && !held.depleted_stamina && !held.forced);
        assert_eq!(held.power_level, 2);
        let broken = struck(shaking(LEVEL, 18), Some(Guard::Broken));
        assert!(broken.blocked && broken.depleted_stamina);
        let breaking = Blow {
            breakout: 1.0,
            forced: true,
            ..shaking(LEVEL, 18)
        };
        let first = struck(breaking, None);
        assert!(!first.blocked && first.forced);
        assert_eq!(first.breakout, 1.0);
        assert_eq!(struck(breaking, None).breakout, 2.0, "the second in a row");
    }

    /// Retail's `reactionFlags` of a hit that grit holds: no reaction (`08`) and no push (`10`), in
    /// 305 of 305. A plain hit has neither. The push itself stays in the state, the client clears it.
    #[test]
    fn a_hit_that_grit_holds_does_not_push() {
        const HELD_FLAGS: u8 = 0x18;
        let mut world = reacting_fight();
        let entity = world.player_by_number(1).expect("player");
        let mut flags = |grit: bool| {
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.script.grit = grit;
            world.react_to_hit(entity, mob(), shaking(2, 15), None, NOW);
            let player = world.world.get::<Player>(entity).expect("player");
            player.script.hit.as_ref().expect("the hit").flags()
        };
        assert_eq!(flags(false), 0);
        assert_eq!(flags(true), HELD_FLAGS);
    }

    /// [`shaking`] with a full cell of the reaction count.
    const fn counted(power_level: u32, hit_stun: u32) -> Blow {
        Blow {
            breakout: 1.0,
            ..shaking(power_level, hit_stun)
        }
    }

    /// The reaction count that player 1 has after the `hits`, each a time after [`NOW`] in retail
    /// records of 1/30 s, a blow and its guard.
    fn count_after(world: &mut SimWorld, hits: &[(u64, Blow, Option<Guard>)]) -> f32 {
        const RECORDS_PER_S: u64 = 30;
        let entity = world.player_by_number(1).expect("player");
        for &(record, blow, guard) in hits {
            let at_ms = NOW + record * 1_000 / RECORDS_PER_S;
            world.react_to_hit(entity, mob(), blow, guard, at_ms);
        }
        let player = world.world.get::<Player>(entity).expect("player");
        player.script.hit.as_ref().expect("the hit").breakout
    }

    /// A hit that grit holds starts no reaction: its count is over 2 records later, where a flinch
    /// that plays goes on to its own end in record 16.
    #[test]
    fn a_hit_that_grit_holds_keeps_no_count() {
        const HELD: u64 = 4;
        const FLINCH_END: u64 = 16;
        const LATER: u64 = 2;
        const LEVEL: u32 = 2;
        // the count after the `hits` with grit on, which come after the ones `before` it
        let count = |before: &[(u64, Blow, Option<Guard>)], hits: &[_]| {
            let mut world = reacting_fight();
            if !before.is_empty() {
                count_after(&mut world, before);
            }
            let entity = world.player_by_number(1).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.script.grit = true;
            count_after(&mut world, hits)
        };
        for held in [counted(0, 0), counted(LEVEL, 15)] {
            for guard in [None, Some(Guard::Held)] {
                let hits = [(0, held, guard), (LATER, held, guard)];
                assert_eq!(count(&[], &hits), 1.0);
            }
            let next = |record| {
                let flinch = [(0, counted(0, 0), None)];
                count(&flinch, &[(HELD, held, None), (record, held, None)])
            };
            assert_eq!(next(FLINCH_END), 3.0, "the flinch keeps the count");
            assert_eq!(next(FLINCH_END + LATER), 1.0, "the flinch is over");
        }
    }

    /// Retail's hits of a `NoReaction` row have the flag `08` alone (270 of 270 with no grit on) and
    /// `10` too when grit holds them (13). They cut a flinch and its count, and leave a stagger alone.
    #[test]
    fn a_hit_of_a_no_reaction_row_cuts_a_flinch() {
        const ROW_FLAGS: u8 = 0x08;
        const HELD_FLAGS: u8 = 0x18;
        const LANDS: u64 = 4;
        const NEXT: u64 = 6;
        const STUN: u32 = 20;
        let mut source = crate::combat::test_support::test_source();
        let row = &mut source.attacks[0];
        row.impact.no_reaction = true;
        let quiet = Blow {
            row: Some(RowKey::of(&row.table, &row.damage_id)),
            ..counted(0, 0)
        };
        let data = Arc::new(crate::world::hit_reaction::test_support::with_reactions(
            test_data_of(source),
        ));
        let count = |first: Blow| {
            let mut world = reacting_fight();
            world.combat.data = Arc::clone(&data);
            let next = counted(0, 0);
            let hits = [(0, first, None), (LANDS, quiet, None), (NEXT, next, None)];
            count_after(&mut world, &hits)
        };
        assert_eq!(count(counted(0, 0)), 1.0, "the flinch is cut");
        assert_eq!(count(counted(2, STUN)), 3.0, "the stagger goes on");
        for (grit, flags) in [(false, ROW_FLAGS), (true, HELD_FLAGS)] {
            let mut world = reacting_fight();
            world.combat.data = Arc::clone(&data);
            let entity = world.player_by_number(1).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.script.grit = grit;
            count_after(&mut world, &[(0, quiet, None)]);
            let player = world.world.get::<Player>(entity).expect("player");
            assert_eq!(player.script.hit.as_ref().expect("the hit").flags(), flags);
        }
    }

    /// The records after a hit in which retail has its count at 0 again: a flinch 16 (4,963 of
    /// 6,541), a held block 19, a stagger its `HitStun`, a knockdown the record after its marker at
    /// 50. A hit in the record of the end still adds to the count, one 2 records later does not.
    #[test]
    fn a_hit_adds_to_the_count_until_the_reaction_is_over() {
        const LATER: u64 = 2;
        for (first, guard, end) in [
            (counted(0, 0), None, 16),
            (counted(2, 15), Some(Guard::Held), 19),
            (counted(1, 15), None, 15),
            (counted(2, 20), None, 20),
            (counted(3, 30), None, 30),
            (counted(4, 30), None, 50),
        ] {
            let next = |record| {
                let hits = [(0, first, guard), (record, counted(0, 0), None)];
                count_after(&mut reacting_fight(), &hits)
            };
            let level = first.power_level;
            assert_eq!(next(end), 2.0, "level {level}, record {end}");
            assert_eq!(next(end + LATER), 1.0, "level {level}, after record {end}");
        }
    }

    /// Player 1's input record `number` of a still client: the at-rest inputs of every retail
    /// record, its camera behind the body.
    fn still_record(world: &SimWorld, number: u16) -> InputRecord {
        let entity = world.by_connection[&connection(1)];
        let at = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position();
        let level = nw_messages::LookDir {
            yaw: 0.0,
            pitch: 0.0,
        };
        camera_record(number, at, level, [0.0; 2], &standing(), &standing())
    }

    #[test]
    fn a_mob_hit_from_another_sim_takes_the_block_here() {
        const BLOCK_STAMINA: f32 = 16.5;
        const AMOUNT: u32 = 40;
        let mut world = fight();
        hold_block(&mut world, 1, true);
        assert!(
            world
                .remote_mob_hit(1, mob(), AMOUNT, blow(BLOCK_STAMINA, false), NOW)
                .is_none(),
            "a blocked hit takes no health"
        );
        assert_eq!(health_of(&mut world, 1).current(), TEST_PLAYER_HEALTH);
        assert!((player_stamina(&mut world, 1) - (100.0 - BLOCK_STAMINA)).abs() < 0.01);
        hold_block(&mut world, 1, false);
        assert!(
            world
                .remote_mob_hit(1, mob(), AMOUNT, blow(BLOCK_STAMINA, false), NOW + TICK_MS)
                .is_some(),
            "an open player takes it"
        );
        assert_eq!(
            health_of(&mut world, 1).current(),
            TEST_PLAYER_HEALTH - AMOUNT
        );
    }

    fn player_stamina(world: &mut SimWorld, number: u64) -> f32 {
        let entity = world.player_by_number(number).expect("player");
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .stamina
            .current()
    }

    #[test]
    fn a_block_without_stamina_lets_the_hit_through() {
        let mut world = fight();
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .stamina
            .blocked_hit(LETHAL as f32);
        hold_block(&mut world, 1, true);
        let mut now = NOW;
        while now < NOW + LONG_AFTER_MS {
            let output = tick(&mut world, now);
            let messages = messages_to(&output.messages, 1);
            assert!(
                !messages.contains(&ServerMessage::MeleeHit(MeleeHitMsg::on(1, true))),
                "no block at 0 stamina"
            );
            if !output.mob_hits.is_empty() {
                assert!(health_of(&mut world, 1).current() < TEST_PLAYER_HEALTH);
                return;
            }
            now += TICK_MS;
        }
        panic!("the mob never hit");
    }

    /// The starter mystic's chest (`HeavyChest_Balanced`: 0.35 of a set).
    const CHEST: &str = "MysticArchetypeChest";
    const CHEST_STATS: &str = "HeavyChest_Balanced";
    /// The chest's physical and elemental set scales.
    const SET_SCALE: f64 = 0.874_996_5;
    const ELEMENTAL_SCALE: f64 = 0.5;
    /// The gear score of the starter kit's armor and of the level 1 mob.
    const KIT_GEAR_SCORE: u32 = 75;
    const MOB_GEAR_SCORE: u32 = 50;

    /// The fight world with player 1 in the starter kit, whose chest is [`CHEST_STATS`], against
    /// mobs of gear score [`MOB_GEAR_SCORE`]; the player's entity.
    fn armored_fight() -> (SimWorld, Entity) {
        let mut source = crate::combat::test_support::test_source();
        source.levels[0].1.gear_score = MOB_GEAR_SCORE;
        source
            .item_stats
            .push((CHEST.to_owned(), CHEST_STATS.to_owned()));
        let chest = nw_content::combat::ArmorRow {
            rating_share: 0.35,
            physical_scale: SET_SCALE,
            elemental_scale: ELEMENTAL_SCALE,
        };
        source.armors.push((CHEST_STATS.to_owned(), chest));
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").gear = gear::tests::starter_gear();
        (world, entity)
    }

    /// A player's worn armor rates by its pieces (`ArmorItemDefinitions` of the kit chest,
    /// `HeavyChest_Balanced`: 0.35 of a set, physical scale 0.875) against the mob's level gear
    /// score (retail level 1: 50), physical and elemental apart; without the chest it takes
    /// nothing off.
    #[test]
    fn worn_armor_takes_its_share_of_a_mob_hit() {
        let (mut world, entity) = armored_fight();
        let against = |scale: f64| {
            let armor = 0.35 * scale * armor_rating(KIT_GEAR_SCORE);
            mob_hit_armor_share(armor, MOB_GEAR_SCORE)
        };
        let physical = world.worn_armor_share(1, mob(), DamageCategory::Physical);
        assert!((physical - against(SET_SCALE)).abs() < 1e-9, "{physical}");
        let elemental = world.worn_armor_share(1, mob(), DamageCategory::Elemental);
        assert!((elemental - against(ELEMENTAL_SCALE)).abs() < 1e-9);
        world.world.get_mut::<Player>(entity).expect("player").gear = None;
        assert_eq!(
            world.worn_armor_share(1, mob(), DamageCategory::Physical),
            0.0
        );
    }

    /// A shield worn in the off-hand slot rates with the armor, sheathed on the back as in the
    /// hand (`WeaponItemDefinitions` `1hShieldAT2`: 0.25 of a set, set scales 0.055).
    #[test]
    fn a_worn_shield_rates_with_the_armor_on_the_back() {
        const SHIELD: &str = "1hShieldAT2";
        const SHIELD_SHARE: f64 = 0.25;
        const SHIELD_SCALE: f64 = 0.055;
        let mut source = crate::combat::test_support::test_source();
        source.levels[0].1.gear_score = MOB_GEAR_SCORE;
        source
            .item_stats
            .push((SHIELD.to_owned(), SHIELD.to_owned()));
        source.armors.push((
            SHIELD.to_owned(),
            nw_content::combat::ArmorRow {
                rating_share: SHIELD_SHARE,
                physical_scale: SHIELD_SCALE,
                elemental_scale: SHIELD_SCALE,
            },
        ));
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        let kits = gear::tests::kits_with(&[(SHIELD, "Weapon+EquippableOffHand+Shield")]);
        let mut gear = Gear::starter(&kits, gear::tests::CHARACTER, Some(gear::tests::BACKSTORY))
            .expect("kit");
        assert!(gear.add(kits.item(SHIELD).expect("shield"), 1, ItemReason::GmGive));
        gear.equip(
            gear.bag_slot_of(SHIELD).expect("in the bag"),
            slot::OFF_HAND_OPTION_1,
            1,
            gear::instance_id(gear::tests::CHARACTER, SHIELD),
            gear::tests::none_disabled,
        )
        .expect("worn");
        assert_eq!(gear.hands().off_hand, None, "on the back");
        let gear_score = gear
            .visible_items()
            .iter()
            .find(|item| item.slot == slot::OFF_HAND_OPTION_1)
            .and_then(|item| item.item)
            .expect("the shield")
            .gear_score;
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").gear = Some(gear);
        let armor = SHIELD_SHARE * SHIELD_SCALE * armor_rating(gear_score);
        let share = world.worn_armor_share(1, mob(), DamageCategory::Physical);
        assert!(share > 0.0, "the shield rates");
        assert!(
            (share - mob_hit_armor_share(armor, MOB_GEAR_SCORE)).abs() < 1e-9,
            "{share}"
        );
    }

    /// A siege area's hit on a player takes the worn armor's share against its row's category
    /// off and carries its row's damage type and the share kept in the 3601 (a T1 barrel's
    /// `FireBarrelDropper_DoT`: `Fire`, elemental, 1,200 x 1.325); a mob takes it whole.
    #[test]
    fn a_siege_area_hit_on_a_player_takes_its_row_type_and_the_armor_share() {
        const FIRE_TAG: u8 = 9;
        const BARREL_COEFFICIENT: f64 = 1.325;
        // A tenth of the barrel's hit: the test player and the test mob hold about 1,000 health.
        const BARREL_HEALTH: f64 = 1_200.0 * BARREL_COEFFICIENT / 10.0;
        let (mut world, _) = armored_fight();
        let mut row = crate::combat::test_support::test_source().attacks[0].clone();
        row.damage_type = Some(FIRE_TAG);
        row.category = DamageCategory::Elemental;
        row.coefficient = BARREL_COEFFICIENT;
        row.affix = None;
        let style = MobHitStyle::of_area(&row);
        let kept = 1.0 - world.worn_armor_share(1, mob(), DamageCategory::Elemental);
        assert!(kept < 1.0, "the chest takes a share: {kept}");
        let expected = (BARREL_HEALTH * kept).round() as u32;
        world.take_messages();
        assert_eq!(
            world.area_hit(1, mob(), BARREL_HEALTH, Some(&style), NOW),
            Some(AttackOutcome::Hit {
                target: 1,
                amount: expected
            })
        );
        let damage: Vec<OnDamageMsg> = messages_to(&world.take_messages(), 1)
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::OnDamage(damage) => Some(damage),
                _ => None,
            })
            .collect();
        assert_eq!(damage.len(), 1, "{damage:?}");
        let item = &damage[0].items[0];
        assert_eq!(item.tag, FIRE_TAG, "the row's damage type");
        assert!((item.amount - amount(expected)).abs() < f32::EPSILON);
        assert!(
            (f64::from(item.scale) - kept).abs() < 1e-6,
            "the share kept"
        );
        let before = mob_health(&mut world).current();
        world.area_hit(mob(), 1, BARREL_HEALTH, Some(&style), NOW);
        assert_eq!(
            before - mob_health(&mut world).current(),
            BARREL_HEALTH.round() as u32,
            "a mob takes it whole"
        );
    }

    /// A tick of `health` on player 1 from the mob, of type [`FIRE`], that `armor` takes off.
    fn fire_tick(health: f64, armor: Option<DamageCategory>) -> VitalsTick {
        VitalsTick {
            effect: 0,
            source: mob(),
            health: -health,
            stamina: 0.0,
            damage_type: Some(FIRE),
            armor,
            cast: None,
        }
    }

    /// retail 3601: 75 poisons went on after their mob died or left, with the same armor share
    #[test]
    fn a_tick_lands_the_same_after_its_mob_left() {
        const RAW: f64 = 100.0;
        let (mut world, entity) = armored_fight();
        let giver = world
            .mobs
            .spawn_gm(test_spawn(MOB_X), None, None)
            .expect("a GM mob");
        let tick = VitalsTick {
            source: giver,
            ..fire_tick(RAW, Some(DamageCategory::Elemental))
        };
        let here = tick_lands(&mut world, entity, tick);
        assert!(here.1 < 1.0, "armor counts: {here:?}");
        assert!(world.mobs.remove_gm(giver));
        assert_eq!(tick_lands(&mut world, entity, tick), here);
    }

    /// the tick that takes the last health loses its armor share too
    #[test]
    fn armor_counts_on_the_tick_that_kills() {
        const RAW: f64 = 100.0;
        let tick = fire_tick(RAW, Some(DamageCategory::Elemental));
        let (mut world, entity) = armored_fight();
        let (through, share) = tick_lands(&mut world, entity, tick);
        assert!(f64::from(through) < RAW);
        for (spare, stands) in [(1, true), (0, false)] {
            let (mut world, entity) = armored_fight();
            let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
            let health = vitals.health.current();
            vitals.health.take(health - through - spare);
            assert_eq!(tick_lands(&mut world, entity, tick), (through, share));
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            assert_eq!(vitals.health.current() > 0, stands, "{spare} to spare");
        }
    }

    /// `tick` runs on player 1: the health it took, and the scale of its number.
    fn tick_lands(world: &mut SimWorld, entity: Entity, tick: VitalsTick) -> (u32, f64) {
        let health = |world: &SimWorld| {
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            vitals.health.current()
        };
        let before = health(world);
        world.take_messages();
        world.player_vitals_tick(entity, 1, tick, NOW);
        let scale = messages_to(&world.take_messages(), 1)
            .into_iter()
            .find_map(|message| match message {
                ServerMessage::OnDamage(damage) => Some(f64::from(damage.items[0].scale)),
                _ => None,
            })
            .expect("a number");
        (before - health(world), scale)
    }

    /// retail 3601: armor takes its share of a tick that a hit gave, by its category, and none of
    /// one without a hit or without a type
    #[test]
    fn armor_takes_its_share_of_a_tick_that_a_hit_gave() {
        const RAW: f64 = 100.0;
        let (mut world, entity) = armored_fight();
        let mut kept = |category| 1.0 - world.worn_armor_share(1, mob(), category);
        let [physical, elemental] =
            [DamageCategory::Physical, DamageCategory::Elemental].map(&mut kept);
        assert!(physical < elemental && elemental < 1.0);
        let typeless = VitalsTick {
            damage_type: None,
            ..fire_tick(RAW, Some(DamageCategory::Physical))
        };
        for (tick, expected) in [
            (fire_tick(RAW, Some(DamageCategory::Physical)), physical),
            (fire_tick(RAW, Some(DamageCategory::Elemental)), elemental),
            (fire_tick(RAW, None), 1.0),
            (typeless, 1.0),
        ] {
            let (lost, scale) = tick_lands(&mut world, entity, tick);
            assert_eq!(lost, (RAW * expected).round() as u32, "{tick:?}");
            assert!((scale - expected).abs() < 1e-6, "{scale} of {tick:?}");
        }
    }

    /// retail 3601: ticks without armor have the scales 0.85 and 1.15 of the player's effects. The
    /// tick that kills takes the share one time, as each other does
    #[test]
    fn a_resistance_counts_one_time_on_a_tick_also_on_the_last() {
        const HALF: &str = "Test_Half_Fire";
        const RAW: f64 = 100.0;
        let mut world = fight();
        let entity = world.by_connection[&connection(1)];
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                status_id: HALF.to_owned(),
                absorption: vec![("Fire".to_owned(), 0.5)],
                ..EffectSourceRow::default()
            }],
            damage_types: vec![("Fire".to_owned(), FIRE, DamageCategory::Elemental)],
            ..StatusEffectSource::default()
        });
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        assert!(player.status_effects.add_by_id(&rules, HALF, 1.0, 1, NOW));
        Arc::make_mut(&mut world.content).status_effects = rules;
        assert_eq!(
            tick_lands(&mut world, entity, fire_tick(RAW, None)),
            (50, 0.5)
        );
        let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
        let left = vitals.health.current();
        vitals.health.take(left - 40);
        assert_eq!(tick_lands(&mut world, entity, fire_tick(RAW, None)).0, 40);
    }

    #[test]
    fn a_paced_swing_lands_after_its_hit_delay() {
        const DELAY_MS: u64 = 456;
        let mut world = fight();
        let pace = crate::mobs::Pace {
            attack_factor: 1.0,
            swing_gap_ms: (2_500, 4_000),
            speed_mps: 5.5,
            hit_delay_ms: DELAY_MS,
            attack: BOSS_ATTACK,
            gait: nw_sim_core::Gait {
                swing_start_m: 3.0,
                run_beyond_m: 3.0,
                walk_speed_mps: 5.5,
            },
            sight_m: 20.0,
            hit_scale: 1.0,
            capsule: crate::mobs::DEFAULT_MOB_CAPSULE,
            reach: None,
            moves: &[],
            phase_two: None,
        };
        let mob = world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, Some(pace), None, NOW)
            .expect("rows");
        let swing = MobAttackIntent {
            mob,
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: None,
        };
        assert!(
            world
                .swings_landing(vec![swing.clone()], NOW, SERVER_TIME)
                .is_empty()
        );
        assert!(
            world
                .swings_landing(Vec::new(), NOW + DELAY_MS - 1, SERVER_TIME)
                .is_empty()
        );
        assert_eq!(
            world.swings_landing(Vec::new(), NOW + DELAY_MS, SERVER_TIME),
            [(swing, None)]
        );
        assert!(
            world
                .swings_landing(Vec::new(), NOW + DELAY_MS + 1, SERVER_TIME)
                .is_empty(),
            "once"
        );
    }

    /// A strike of the test tree's damage row (`mob_ai::test_support`) with a sphere around the
    /// mob that touches a player's body 2 m away.
    fn test_strike() -> crate::mob_ai::Strike {
        use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
        const SPHERE_M: f32 = 1.8;
        const UP_M: f32 = 1.0;
        let path = nw_content::player_attacks::ShapePath {
            shape: nw_content::player_attacks::ShapeKind::Sphere { radius_m: SPHERE_M },
            step_ms: 0.0,
            poses: vec![nw_formats::rigid::Rigid::translation([0.0, 0.0, UP_M])],
        };
        crate::mob_ai::Strike {
            table: TEST_MOB_TABLE.to_owned(),
            row: TEST_MOB_ROW.to_owned(),
            weapon: None,
            shape: Some(crate::mob_ai::StrikeShape {
                path: Arc::new(path),
                opens_ms: NOW,
                scale: 1.0,
            }),
            ranged: None,
            open_until_ms: None,
            hit: None,
            base_damage: None,
            beam_block: None,
            spares_downed: true,
        }
    }

    /// puts player `number` at death's door since `since_ms`, with a delay of `delay_ms`
    pub(in crate::world) fn put_at_door(
        world: &mut SimWorld,
        number: u64,
        (since_ms, delay_ms): (u64, u64),
    ) {
        const DOOR_MS: u64 = 120_000;
        Arc::make_mut(&mut world.content).deaths_door =
            nw_content::deaths_door::DeathsDoorRules::new((DOOR_MS, delay_ms), &[], None);
        let entity = world.player_by_number(number).expect("player");
        let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
        vitals.health = Health::at(0, vitals.health.max());
        vitals.deaths_door_since_ms = Some(since_ms);
    }

    /// retail: ordinary moves reached a downed player 72 times past the delay and ended none, his
    /// attacker's finisher ended 27
    #[test]
    fn only_a_finisher_ends_a_downed_player() {
        const DELAY_MS: u64 = 1_000;
        let hits = |spares_downed: bool, after_ms: u64| {
            let mut world = fight();
            put_at_door(&mut world, 1, (NOW, DELAY_MS));
            let swing = MobAttackIntent {
                mob: mob(),
                target: 1,
                target_at: Position {
                    x: MOB_X + 2.0,
                    y: 10.0,
                    z: 50.0,
                },
                mob_move: None,
                strike: Some(crate::mob_ai::Strike {
                    spares_downed,
                    ..test_strike()
                }),
            };
            world.mob_hits(vec![(swing, None)], NOW + after_ms)
        };
        assert!(hits(true, DELAY_MS).is_empty());
        assert!(hits(false, DELAY_MS - 1).is_empty(), "in the delay");
        assert_eq!(hits(false, DELAY_MS), [AttackOutcome::Killed { target: 1 }]);
    }

    /// a hit from another sim says whether it ends a downed player
    #[test]
    fn a_finisher_of_another_sim_ends_a_downed_player() {
        let hit = |spares_downed: bool| {
            let mut world = border();
            put_at_door(&mut world, 1, (NOW, 0));
            let blow = Blow {
                spares_downed,
                ..blow(0.0, false)
            };
            let sent = world.remote_hit(sim_b(), (1, mob()), (1, 0), RemoteBlow::Mob(blow));
            assert_eq!(sent.hit.spares_downed, spares_downed);
            world.remote_mob_hit(1, mob(), 1, blow, NOW)
        };
        assert_eq!(hit(true), None);
        assert_eq!(hit(false), Some(AttackOutcome::Killed { target: 1 }));
    }

    #[test]
    fn a_swing_at_a_player_out_of_reach_misses() {
        let mut world = fight();
        join(&mut world, 2, MOB_X + 10.0);
        let swing = |target, x| MobAttackIntent {
            mob: mob(),
            target,
            target_at: Position {
                x,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(test_strike()),
        };
        world.mob_hits(vec![(swing(2, MOB_X + 10.0), None)], NOW);
        assert!(
            messages_to(&world.take_messages(), 2).is_empty(),
            "10 m away"
        );
        assert_eq!(
            world
                .mob_hits(vec![(swing(1, MOB_X + 2.0), None)], NOW)
                .len(),
            1,
            "2 m away"
        );
    }

    /// retail (`Tempests_Heart-5f447d152b6eab98`, unix ms 1792088082662): Isabella takes hits again
    /// 31 ms before her own hit kills her
    #[test]
    fn an_immune_mob_takes_no_hit_of_its_own() {
        let mut world = fight();
        let full = mob_health(&mut world);
        let immune = crate::mobs::Invulnerable {
            display_immune: true,
        };
        world.mobs.set_invulnerable(mob(), Some(immune));
        let strike = test_strike();
        let row = (strike.table.as_str(), strike.row.as_str());
        assert_eq!(world.mob_self_hit(mob(), row, NOW), None);
        assert_eq!(mob_health(&mut world), full);
        world.mobs.set_invulnerable(mob(), None);
        assert!(world.mob_self_hit(mob(), row, NOW).is_some());
        assert!(mob_health(&mut world).current() < full.current());
    }

    /// retail: 248 of 250 fiends died of the hit of their own self destruct
    #[test]
    fn a_mob_dies_of_its_own_hit_and_the_player_takes_none() {
        const MAX_HITS: usize = 10_000;
        let mut world = fight();
        let (player, full) = (health_of(&mut world, 1), mob_health(&mut world));
        let strike = test_strike();
        let mut own_hit = || {
            let row = (strike.table.as_str(), strike.row.as_str());
            let outcome = world.mob_self_hit(mob(), row, NOW);
            (outcome, mob_health(&mut world), health_of(&mut world, 1))
        };
        let (outcome, left, _) = own_hit();
        assert!(matches!(outcome, Some(AttackOutcome::Hit { target, .. }) if target == mob()));
        assert!(left.current() < full.current());
        let killed = (0..MAX_HITS).map(|_| own_hit()).find(|(outcome, ..)| {
            matches!(outcome, Some(AttackOutcome::Killed { target }) if *target == mob())
        });
        let (_, left, unhurt) = killed.expect("it dies");
        assert!(left.is_dead());
        assert_eq!(unhurt, player);
    }

    /// Retail: 880 of 11,322 swing hits came from a mob that looked at another player.
    #[test]
    fn a_swing_hits_each_player_it_touches_one_time() {
        let mut world = fight();
        join(&mut world, 2, MOB_X + 1.0);
        join(&mut world, 3, MOB_X + 10.0);
        let swing_of = |mob| MobAttackIntent {
            mob,
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(crate::mob_ai::Strike {
                hit: Some(crate::mob_ai::SwingHit {
                    swing: 1,
                    key: "atk1".to_owned(),
                }),
                ..test_strike()
            }),
        };
        let health = |world: &mut SimWorld, number| {
            let entity = world.player_by_number(number).expect("in the world");
            world
                .world
                .get::<Vitals>(entity)
                .expect("vitals")
                .health
                .current()
        };
        let full = [1, 2, 3].map(|number| health(&mut world, number));
        let hits = world.mob_hits(vec![(swing_of(mob()), None)], NOW);
        assert_eq!(hits.len(), 2, "the two beside it");
        let after = [1, 2, 3].map(|number| health(&mut world, number));
        assert!(after[0] < full[0] && after[1] < full[1], "{after:?}");
        assert_eq!(after[2], full[2], "10 m away");
        assert!(
            world
                .mob_hits(vec![(swing_of(mob()), None)], NOW)
                .is_empty(),
            "one time in a swing"
        );
        // a personal mob is there for its owner alone
        let own = world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, None, None, NOW)
            .expect("rows");
        assert_eq!(world.mob_hits(vec![(swing_of(own), None)], NOW).len(), 1);
    }

    /// The damage windows of one swing with one `DamageKey` are one hit: the two `atk1` capsules
    /// of a thunderous phantom's stab hit a player once (live 2026-12-11 21:35: twice in one
    /// tick). Another key of the swing hits again, and so does the next swing.
    #[test]
    fn a_swing_lands_one_hit_per_damage_key_on_a_target() {
        let mut world = fight();
        let window = |swing, key: &str| MobAttackIntent {
            mob: mob(),
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(crate::mob_ai::Strike {
                hit: Some(crate::mob_ai::SwingHit {
                    swing,
                    key: key.to_owned(),
                }),
                ..test_strike()
            }),
        };
        let both = vec![(window(1, "atk1"), None), (window(1, "atk1"), None)];
        assert_eq!(
            world.mob_hits(both, NOW).len(),
            1,
            "the two windows hit once"
        );
        assert!(
            world
                .mob_hits(vec![(window(1, "atk1"), None)], NOW)
                .is_empty(),
            "nor later in the swing"
        );
        assert_eq!(
            world.mob_hits(vec![(window(1, "atk2"), None)], NOW).len(),
            1,
            "another key"
        );
        assert_eq!(
            world.mob_hits(vec![(window(2, "atk1"), None)], NOW).len(),
            1,
            "the next swing"
        );
    }

    /// A mob's structure attack on a supply of the Preiddeu Farms defence takes the supply's
    /// health by the mob's hit after the armor of the supply's vitals level (Inferred; the test
    /// level has no armor), it hits no player, and a broken supply takes no more hits.
    #[test]
    fn a_mob_s_swing_at_a_defended_object_takes_its_health_until_it_breaks() {
        use crate::world::encounter_roots::tests::{
            SUPPLY_HEALTH, SUPPLY_LEVEL, SUPPLY_SLICE, supply_table,
        };
        let mut world = fight();
        let mut source = crate::combat::test_support::test_source();
        let level = source.levels[0].1;
        source.levels.push((SUPPLY_LEVEL, level));
        world.combat.data = Arc::new(crate::combat::test_support::with_runner_tables(
            CombatData::build(source, &CombatRows::default()).expect("rows"),
        ));
        world.encounter_objects = EncounterObjects::build(&supply_table());
        let at = [MOB_X + 1.0, 10.0, 50.0];
        let supply = world
            .encounter_objects
            .spawn(SUPPLY_SLICE, at, 0.0)
            .expect("supply");
        let swing = MobAttackIntent {
            mob: mob(),
            target: supply,
            target_at: Position {
                x: at[0],
                y: at[1],
                z: at[2],
            },
            mob_move: None,
            strike: Some(test_strike()),
        };
        let style = world.mob_hit_style(&swing, None, None);
        let (amount, _) = world
            .mob_hit_through(&swing, &style, &ArmorShares::NONE)
            .expect("the mob's hit");
        assert!(amount > 0);
        assert!(
            world.mob_hits(vec![(swing.clone(), None)], NOW).is_empty(),
            "no player takes it"
        );
        assert_eq!(
            world.encounter_objects.defended_health(supply),
            Some(SUPPLY_HEALTH - amount)
        );
        let mut swings = 1;
        while world.encounter_objects.defended_place(supply).is_some() {
            world.mob_hits(vec![(swing.clone(), None)], NOW);
            swings += 1;
            assert!(swings <= SUPPLY_HEALTH / amount + 1, "it breaks");
        }
        assert_eq!(world.encounter_objects.defended_health(supply), Some(0));
        world.mob_hits(vec![(swing, None)], NOW);
        assert_eq!(world.encounter_objects.defended_health(supply), Some(0));
        assert!(
            world.encounter_objects.stands(supply),
            "it stands for its delay"
        );
    }

    /// A swing is judged again each tick while its window is open and its action plays.
    #[test]
    fn a_swing_reaches_a_player_who_comes_in_reach_while_its_window_is_open() {
        const OPEN_MS: u64 = 400;
        const TICK_MS: u64 = 33;
        const FAR_X: f32 = MOB_X + 10.0;
        const STEPS: u64 = 200;
        // The mob starts its attack on the player beside it.
        let attacking = || {
            let mut world = fight();
            let mut now = NOW;
            for _ in 0..STEPS {
                tick(&mut world, now);
                if let Some(swing) = (0..=1).find(|swing| world.mobs.plays_swing(mob(), *swing)) {
                    world.open_swings.clear();
                    return (world, now, swing);
                }
                now += TICK_MS;
            }
            panic!("the mob attacks");
        };
        let put = |world: &mut SimWorld, x: f32| {
            world.teleport_player(
                1,
                Point {
                    x,
                    y: 10.0,
                    z: 50.0,
                },
                NOW,
            );
        };
        let strike = |now: u64, swing: u32| MobAttackIntent {
            mob: mob(),
            target: 1,
            target_at: Position {
                x: FAR_X,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(crate::mob_ai::Strike {
                open_until_ms: Some(now + OPEN_MS),
                hit: Some(crate::mob_ai::SwingHit {
                    swing,
                    key: "open".to_owned(),
                }),
                ..test_strike()
            }),
        };
        // The window closes before the player is in reach: one miss.
        let (mut late, now, swing) = attacking();
        put(&mut late, FAR_X);
        let intents = vec![(strike(now, swing), None)];
        assert!(late.mob_hits(intents, now).is_empty(), "10 m away");
        assert_eq!(
            late.open_swings.len(),
            1,
            "it waits while the window is open"
        );
        assert!(late.mob_hits(Vec::new(), now + OPEN_MS).is_empty());
        assert!(late.open_swings.is_empty(), "the window closed");
        // The player comes in reach in time: one hit.
        let (mut world, now, swing) = attacking();
        put(&mut world, FAR_X);
        let intents = vec![(strike(now, swing), None)];
        assert!(world.mob_hits(intents, now).is_empty(), "10 m away");
        put(&mut world, MOB_X + 1.0);
        assert_eq!(world.mob_hits(Vec::new(), now + TICK_MS).len(), 1);
        assert!(
            world.mob_hits(Vec::new(), now + 2 * TICK_MS).is_empty(),
            "it hits once"
        );
        // The action is over: the swing does not wait.
        let (mut over, now, swing) = attacking();
        put(&mut over, FAR_X);
        let intents = vec![(strike(now, swing + 1), None)];
        assert!(over.mob_hits(intents, now).is_empty(), "10 m away");
        assert!(over.open_swings.is_empty(), "another action plays");
    }

    #[test]
    fn a_mob_with_a_reach_lunges_to_the_player_and_hits() {
        const REACH: crate::mobs::MobReach = crate::mobs::MobReach {
            lunge_max_m: 2.0,
            lunge_turn_rad: std::f32::consts::FRAC_PI_4,
            reach_m: 1.4,
        };
        let pace = crate::mobs::Pace {
            attack_factor: 1.0,
            swing_gap_ms: (2_500, 4_000),
            speed_mps: 5.5,
            hit_delay_ms: 0,
            attack: BOSS_ATTACK,
            gait: nw_sim_core::Gait {
                swing_start_m: 3.0,
                run_beyond_m: 3.0,
                walk_speed_mps: 5.5,
            },
            sight_m: 20.0,
            hit_scale: 1.0,
            capsule: crate::mobs::DEFAULT_MOB_CAPSULE,
            reach: Some(REACH),
            moves: &[],
            phase_two: None,
        };
        // Player 1 stands 3 m east of the paced mob: out of its 1.4 m reach until it lunges.
        let mut world = fight_at(MOB_X + 3.0);
        let mob = world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, Some(pace), None, NOW)
            .expect("rows");
        let at = |x| Position {
            x,
            y: 10.0,
            z: 50.0,
        };
        let swing = |aimed_x| MobAttackIntent {
            mob,
            target: 1,
            target_at: at(aimed_x),
            mob_move: None,
            strike: None,
        };
        assert_eq!(
            world.mob_hits(vec![(swing(MOB_X + 3.0), None)], NOW).len(),
            1
        );
        // It lunges until a gap is left between the bodies: 0.5 + 0.4 + the gap.
        let stop_m = crate::mobs::DEFAULT_MOB_CAPSULE.radius_m
            + crate::world::hit_shape::PLAYER_CAPSULE.radius_m
            + LUNGE_GAP_M;
        let lunged = world.mobs.get_mut(mob).expect("mob").position;
        assert!((at(MOB_X + 3.0).horizontal_distance(lunged) - stop_m).abs() < 1e-3);
        // Already there, it stays: it never steps into the player.
        assert_eq!(
            world.mob_hits(vec![(swing(MOB_X + 3.0), None)], NOW).len(),
            1
        );
        let again = world.mobs.get_mut(mob).expect("mob").position;
        assert!((at(MOB_X + 3.0).horizontal_distance(again) - stop_m).abs() < 1e-3);
        // Aimed west of itself, the player east is beyond its lunge turn and behind its wedge.
        assert!(
            world
                .mob_hits(vec![(swing(MOB_X - 10.0), None)], NOW)
                .is_empty()
        );
    }

    #[test]
    fn a_mob_hit_sends_the_player_a_3601() {
        let mut world = fight();
        let mut now = NOW;
        loop {
            let output = tick(&mut world, now);
            if let Some(AttackOutcome::Hit {
                target,
                amount: hit,
            }) = output.mob_hits.first()
            {
                assert_eq!(*target, 1);
                let messages = messages_to(&output.messages, 1);
                assert!(
                    messages.iter().any(|message| matches!(
                        message,
                        ServerMessage::OnDamage(damage)
                            if damage.items[0].amount == amount(*hit)
                                && damage.u64_c == nw_messages::facet_entity(mob())
                    )),
                    "{messages:?}"
                );
                assert!(
                    messages
                        .iter()
                        .all(|message| !matches!(message, ServerMessage::MeleeHit(_))),
                    "retail sends no 2218 in the open world: {messages:?}"
                );
                return;
            }
            now += TICK_MS;
            assert!(now < NOW + LONG_AFTER_MS, "the mob never hit");
        }
    }

    #[test]
    fn a_mob_hit_sends_2218_unblocked_in_the_tutorial() {
        let mut world = tutorial_fight();
        let (_, output) = until_swing(&mut world, NOW);
        assert_eq!(output.mob_hits.len(), 1);
        assert!(
            messages_to(&output.messages, 1)
                .contains(&ServerMessage::MeleeHit(MeleeHitMsg::on(1, false)))
        );
    }

    /// The damage table, rows and weapon of the test paces: the plain swing (slash, block mod
    /// 0.2), a hit of half its coefficient, and a hit with a half fire affix.
    const BOSS_TABLE: &str = "BossDamageTable";
    const BOSS_WEAPON: &str = "BossSword";
    const BOSS_ATTACK: crate::mobs::PaceAttack = crate::mobs::PaceAttack {
        table: BOSS_TABLE,
        row: "Boss_Swing",
        weapon: BOSS_WEAPON,
    };
    /// `DamageTypeData`: Slash 4, Fire 9.
    const SLASH: u8 = 4;
    const FIRE: u8 = 9;

    /// [`fight`] with the rows of [`BOSS_ATTACK`]: its weapon's `BlockStaminaDamage`
    /// `block_damage` and the player's sword's `BlockStability` `stability`.
    fn boss_rows_fight(block_damage: f64, stability: f64) -> SimWorld {
        let mut source = crate::combat::test_support::test_source();
        let sword = source.weapons[0].1;
        source.weapons[0].1 = WeaponRow {
            block_stability: stability,
            ..sword
        };
        source.weapons.push((
            BOSS_WEAPON.to_owned(),
            WeaponRow {
                block_stamina_damage: block_damage,
                ..sword
            },
        ));
        source
            .item_stats
            .push((BOSS_WEAPON.to_owned(), BOSS_WEAPON.to_owned()));
        for (row, coefficient, affix) in [
            ("Boss_Swing", 1.0, None),
            ("Boss_Half", 0.5, None),
            (
                "Boss_Fire",
                1.0,
                Some(nw_content::combat::AffixDamage {
                    share: 0.5,
                    damage_type: FIRE,
                    category: DamageCategory::Elemental,
                    additive: false,
                }),
            ),
        ] {
            source.attacks.push(nw_content::combat::AttackRow {
                damage_id: row.to_owned(),
                coefficient,
                added_damage: 0.0,
                can_crit: false,
                threat: 0,
                threat_multiplier: 1.0,
                taunt: None,
                damage_type: Some(SLASH),
                table: BOSS_TABLE.to_owned(),
                block_stamina_mod: 0.2,
                blockable: true,
                category: DamageCategory::Physical,
                affix,
                backstab: true,
                headshot: true,
                ranged: false,
                rune_charge: nw_content::combat::RuneChargeRow::default(),
                power_level: 0,
                hit_stun: 0,
                creature_hit_stun: 0,
                creature: nw_content::combat::CreatureHit::default(),
                stagger_mod: 0.0,
                stun_breakout: 0.0,
                forced: false,
                ignores_shields: false,
                impact: nw_content::combat::ImpactRow::default(),
            });
        }
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        world
    }

    /// An area hit on a creature names one of its hit volumes, the one nearest the area's
    /// centre: a torso hit on a beast without one showed no damage number (VM 2026-12-27).
    #[test]
    fn an_area_hit_names_a_part_of_the_mob() {
        use nw_content::creature_animations::{HitVolume, VolumeForm};
        use nw_formats::objectstream::lowercase_crc32;

        const BACK_MM: i32 = 900;
        const HEAD_MM: i32 = 1_700;
        let ball = |name: &str, height_mm: i32| HitVolume {
            name: name.to_owned(),
            from_mm: [0, 0, height_mm],
            to_mm: [0, 0, height_mm],
            radius_mm: 200,
            form: VolumeForm::Round,
            headshot: false,
            legshot: false,
        };
        let mob = mob_entity(0);
        let mut world = fight();
        world.mobs.set_bodies(Arc::new(
            crate::mobs::MobBodies::default().with_hit_volumes(crate::mobs::ByLook::new(
                [],
                [(
                    lowercase_crc32(crate::combat::test_support::TEST_MOB),
                    Arc::from([ball("Back", BACK_MM), ball("Head", HEAD_MM)]),
                )],
            )),
        ));
        let stands = world.mobs.get(mob).expect("mob").position;
        #[allow(clippy::cast_precision_loss, reason = "a few metres")]
        let centre = Position {
            z: stands.z + HEAD_MM as f32 / 1_000.0,
            ..stands
        };
        let row = crate::combat::test_support::test_source().attacks[0]
            .damage_id
            .clone();
        world.take_messages();
        let hit = world.hit_paced(&connection(1), mob, &row, None, Pace::area(centre), NOW);
        assert!(matches!(hit, Ok(AttackOutcome::Hit { .. })), "{hit:?}");
        let named: Vec<u32> = messages_to(&world.take_messages(), 1)
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::DamageDealt(dealt) => Some(dealt.u32_d),
                _ => None,
            })
            .collect();
        assert_eq!(named, [lowercase_crc32("Head")]);
    }

    /// Reap's pull row (`GreatAxe_JudgementsReach_Pull`, `ImpactDistanceY` -2; build 25810808)
    /// brings the mob it hits 2 m toward the player, and a pull longer than the gap stops where
    /// the bodies meet. Before, live 2026-12-03: the pull row hit and the mob stayed.
    #[test]
    fn a_hit_of_a_pull_row_brings_the_mob_toward_the_player() {
        const PULL_ROW: &str = "Test_Pull";
        const PULL_M: f64 = 2.0;
        const LONG_PULL_M: f64 = 9.0;
        const PLAYER_GAP_M: f32 = 5.0;
        let pull_world = |metres: f64| {
            let mut source = crate::combat::test_support::test_source();
            let mut row = source.attacks[0].clone();
            row.damage_id = PULL_ROW.to_owned();
            row.can_crit = false;
            row.impact = crate::combat::test_support::pulling(metres);
            source.attacks.push(row);
            let mut world = fight_at(MOB_X + PLAYER_GAP_M);
            world.combat = committed().combat_settings(
                Arc::new(test_data_of(source)),
                Arc::from([]),
                crate::combat::tests::test_mob_ai(),
                crate::combat::test_support::test_scripts(),
            );
            world
        };
        let mob = mob_entity(0);
        let mut world = pull_world(PULL_M);
        let hit = world.hit_paced(&connection(1), mob, PULL_ROW, None, Pace::of(false), NOW);
        assert!(matches!(hit, Ok(AttackOutcome::Hit { .. })), "{hit:?}");
        let at = world.mobs.get(mob).expect("mob").position;
        #[allow(clippy::cast_possible_truncation, reason = "a pull of a few metres")]
        let pulled_x = MOB_X + PULL_M as f32;
        assert!((at.x - pulled_x).abs() < 1e-3, "{at:?}");
        let mut world = pull_world(LONG_PULL_M);
        let _ = world.hit_paced(&connection(1), mob, PULL_ROW, None, Pace::of(false), NOW);
        let at = world.mobs.get(mob).expect("mob").position;
        let touch_m = PLAYER_CAPSULE.radius_m + world.mobs.capsule(mob).radius_m;
        assert!(
            (at.x - (MOB_X + PLAYER_GAP_M - touch_m)).abs() < 1e-3,
            "it stops at the player's body: {at:?}"
        );
    }

    /// A fight with a boss beside player 1: one move of two hits, the second of half the
    /// coefficient, and a second phase with double damage whose move's row has a fire half.
    fn boss_fight() -> (SimWorld, u64, MobAttackIntent) {
        const HITS: [MoveHit; 2] = [
            MoveHit {
                at_ms: 300,
                row: "Boss_Swing",
            },
            MoveHit {
                at_ms: 900,
                row: "Boss_Half",
            },
        ];
        const MOVE: crate::mobs::MobMove = crate::mobs::MobMove {
            fragment: crate::mobs::MoveFragment {
                fragment: 53,
                action: 19,
                tail: 0x8e,
            },
            length_ms: 2_800,
            hits: &HITS,
        };
        const FIRE_HITS: [MoveHit; 1] = [MoveHit {
            at_ms: 300,
            row: "Boss_Fire",
        }];
        const FIRE_MOVE: crate::mobs::MobMove = crate::mobs::MobMove {
            hits: &FIRE_HITS,
            ..MOVE
        };
        const MOVES: [crate::mobs::MobMove; 1] = [MOVE];
        const FIRE_MOVES: [crate::mobs::MobMove; 1] = [FIRE_MOVE];
        let pace = crate::mobs::Pace {
            attack_factor: 1.0,
            swing_gap_ms: (1_000, 1_000),
            speed_mps: 5.5,
            hit_delay_ms: 0,
            attack: BOSS_ATTACK,
            gait: nw_sim_core::Gait {
                swing_start_m: 3.0,
                run_beyond_m: 3.0,
                walk_speed_mps: 5.5,
            },
            sight_m: 20.0,
            hit_scale: 1.0,
            capsule: crate::mobs::DEFAULT_MOB_CAPSULE,
            reach: None,
            moves: &MOVES,
            phase_two: Some(crate::mobs::PhaseTwo {
                moves: &FIRE_MOVES,
                damage_mult: 2.0,
            }),
        };
        let mut world = boss_rows_fight(0.0, 0.0);
        let boss = world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, Some(pace), None, NOW)
            .expect("rows");
        let swing = MobAttackIntent {
            mob: boss,
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: Some(MOVE),
            strike: None,
        };
        (world, boss, swing)
    }

    #[test]
    fn each_hit_of_a_move_lands_at_its_time() {
        let (mut world, _, swing) = boss_fight();
        assert!(
            world
                .swings_landing(vec![swing], NOW, SERVER_TIME)
                .is_empty()
        );
        let first = world.swings_landing(Vec::new(), NOW + 300, SERVER_TIME);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].1.map(|hit| hit.at_ms), Some(300));
        assert!(
            world
                .swings_landing(Vec::new(), NOW + 899, SERVER_TIME)
                .is_empty()
        );
        let second = world.swings_landing(Vec::new(), NOW + 900, SERVER_TIME);
        assert_eq!(second[0].1.map(|hit| hit.at_ms), Some(900));
    }

    #[test]
    fn a_second_phase_hit_is_larger_and_half_fire() {
        let (mut world, boss, swing) = boss_fight();
        let hit = swing.mob_move.expect("move").hits[0];
        let half_hit = swing.mob_move.expect("move").hits[1];
        let halved = world.mob_hits(vec![(swing.clone(), Some(half_hit))], NOW);
        world.take_messages();
        let first_phase = world.mob_hits(vec![(swing.clone(), Some(hit))], NOW);
        let [AttackOutcome::Hit { amount: base, .. }] = first_phase.as_slice() else {
            panic!("a hit: {first_phase:?}");
        };
        let damage_items = |world: &mut SimWorld| -> Vec<(u8, f32)> {
            messages_to(&world.take_messages(), 1)
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::OnDamage(damage) => Some(
                        damage
                            .items
                            .iter()
                            .map(|item| (item.tag, item.amount))
                            .collect(),
                    ),
                    _ => None,
                })
                .expect("a 3601")
        };
        assert_eq!(damage_items(&mut world), vec![(SLASH, amount(*base))]);
        assert!(
            matches!(halved.as_slice(), [AttackOutcome::Hit { amount, .. }] if 2 * amount == *base),
            "the coefficient over the attack row's: {halved:?}"
        );
        world.mobs.enter_phase_two(boss);
        let fire_hit = MoveHit {
            at_ms: 300,
            row: "Boss_Fire",
        };
        let second_phase = world.mob_hits(vec![(swing, Some(fire_hit))], NOW);
        let [
            AttackOutcome::Hit {
                amount: doubled, ..
            },
        ] = second_phase.as_slice()
        else {
            panic!("a hit: {second_phase:?}");
        };
        assert_eq!(*doubled, 2 * base);
        let half = amount(*doubled) / 2.0;
        assert_eq!(damage_items(&mut world), vec![(SLASH, half), (FIRE, half)]);
    }

    /// The parts of retail hits (3601, each amount over its scale and the mob's own hit; build
    /// 25810808).
    #[test]
    fn each_affix_takes_its_share_of_what_the_others_left() {
        const NATURE: u8 = 14;
        const CORRUPTION: u8 = 11;
        const SHOT_AMMO: f64 = 1.2;
        let affix = |damage_type, share, additive| AffixDamage {
            share,
            damage_type,
            category: DamageCategory::Elemental,
            additive,
        };
        let parts = |affixes: &[AffixDamage], ammo: f64| -> Vec<(u8, f64)> {
            MobHitStyle {
                tag: SLASH,
                affixes: hit_affixes(affixes.iter().copied()),
                ammo,
                ..MobHitStyle::PLAIN
            }
            .parts()
            .into_iter()
            .map(|part| (part.tag, part.share))
            .collect()
        };
        let same = |found: Vec<(u8, f64)>, retail: &[(u8, f64)]| {
            assert_eq!(found.len(), retail.len(), "{found:?}");
            for ((tag, share), (retail_tag, retail_share)) in found.iter().zip(retail) {
                assert_eq!(tag, retail_tag);
                assert!((share - retail_share).abs() < 1e-9, "{found:?} {retail:?}");
            }
        };
        same(parts(&[], PLAIN_DAMAGE_FACTOR), &[(SLASH, 1.0)]);
        // `Dynasty_Musketeer_60` with a fire buff, row 0.4: 0.24 and 0.2.
        same(
            parts(&[affix(FIRE, 0.5, false)], SHOT_AMMO),
            &[(SLASH, 0.6), (FIRE, 0.5)],
        );
        // The commander's quarter fire row under a corruption buff: 3:2:3.
        same(
            parts(
                &[affix(FIRE, 0.25, false), affix(CORRUPTION, 0.5, false)],
                PLAIN_DAMAGE_FACTOR,
            ),
            &[(SLASH, 0.375), (FIRE, 0.25), (CORRUPTION, 0.375)],
        );
        // An upyr thrall's additive half: 0.2 and 0.1.
        same(
            parts(&[affix(NATURE, 0.5, true)], PLAIN_DAMAGE_FACTOR),
            &[(SLASH, 1.0), (NATURE, 0.5)],
        );
        // `FL_AnubianGuardian_Spearman_Named_09FL01a`: 0.1549, 0.1549 and 0.031.
        same(
            parts(
                &[affix(CORRUPTION, 0.5, false), affix(FIRE, 0.2, true)],
                PLAIN_DAMAGE_FACTOR,
            ),
            &[(SLASH, 0.5), (CORRUPTION, 0.5), (FIRE, 0.1)],
        );
    }

    /// Retail's armor let another share of each part through: 913 of 1,079 hits of two parts
    /// have two scales (3601, build 25810808).
    #[test]
    fn each_part_of_a_hit_takes_its_own_armor() {
        let (mut world, entity) = armored_fight();
        let style = MobHitStyle {
            tag: SLASH,
            affixes: hit_affixes([AffixDamage {
                share: 0.5,
                damage_type: FIRE,
                category: DamageCategory::Elemental,
                additive: false,
            }]),
            ..MobHitStyle::PLAIN
        };
        let kept = [DamageCategory::Physical, DamageCategory::Elemental]
            .map(|category| 1.0 - world.worn_armor_share(1, mob(), category));
        assert!((kept[0] - kept[1]).abs() > 1e-3, "{kept:?}");
        let (through, parts) = world.landed_parts(entity, 1, mob(), &style);
        assert_eq!(through, 1.0, "no effect takes a share");
        assert_eq!(
            parts.iter().map(|part| part.tag).collect::<Vec<_>>(),
            [SLASH, FIRE]
        );
        for (part, kept) in parts.iter().zip(kept) {
            assert!((part.kept - kept).abs() < 1e-9);
            let raw = part.share / kept;
            let first_raw = parts[0].share / parts[0].kept;
            assert!((raw - first_raw).abs() < 1e-9, "equal halves before armor");
        }
    }

    /// a datasheet with `rows`
    fn sheet<T>(rows: Vec<T>) -> nw_content::table::Table<T> {
        nw_content::table::Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows,
        }
    }

    /// `AI_Damage_Buff` (build 25810808: equips `AI_Brutal`, `BaseDamage` 0.25) and an ability
    /// that adds the same share on a hit only
    const DAMAGE_BUFF: &str = "AI_Damage_Buff";
    const DAMAGE_BUFF_SHARE: f64 = 0.25;
    const ON_HIT_BUFF: &str = "Mut_Ice_SlowDamage_1_Buff";

    /// a fight whose content has [`DAMAGE_BUFF`] and [`ON_HIT_BUFF`]
    fn fight_with_damage_buffs() -> SimWorld {
        const BRUTAL: &str = "AI_Brutal";
        const ON_HIT_ABILITY: &str = "Mut_Ice_SlowDamage_1";
        let tables = nw_content::Tables {
            status_effect_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "status_id": DAMAGE_BUFF, "equip_ability": BRUTAL },
                    { "status_id": ON_HIT_BUFF, "equip_ability": ON_HIT_ABILITY },
                ]))
                .expect("rows"),
            )],
            ability_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "ability_id": BRUTAL, "base_damage": DAMAGE_BUFF_SHARE },
                    { "ability_id": ON_HIT_ABILITY, "base_damage": DAMAGE_BUFF_SHARE, "on_hit": true },
                ]))
                .expect("rows"),
            )],
            ..nw_content::Tables::default()
        };
        let mut world = fight();
        world.content = Arc::new(crate::player_content::PlayerContent {
            status_effects: nw_content::status_effects::StatusEffectRules::from_tables(&tables),
            ..crate::player_content::PlayerContent::default()
        });
        world
    }

    /// the test mob holds status effect `effect`
    fn mob_holds(world: &mut SimWorld, effect: &str) {
        holds_effect(world, mob(), effect);
    }

    /// mob `mob` holds status effect `effect`
    fn holds_effect(world: &mut SimWorld, mob: u64, effect: &str) {
        let content = Arc::clone(&world.content);
        let held = world.mob_effects.entry(mob).or_default().add_by_id(
            &content.status_effects,
            effect,
            1.0,
            mob,
            NOW,
        );
        assert!(held, "{effect}");
    }

    /// `Mut_Fir_Curse3_Minor_Damage` (-0.5) kills a mob at health 1, and `AI_Heal_10percent`
    /// comes in the same step
    #[test]
    fn a_heal_at_once_does_not_raise_a_mob_that_just_died() {
        const DAMAGE: &str = "Mut_Fir_Curse3_Minor_Damage";
        const HEAL: &str = "AI_Heal_10percent";
        let mut world = fight();
        let tables = nw_content::Tables {
            status_effect_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "status_id": DAMAGE, "health_modifier_percent": -0.5 },
                    { "status_id": HEAL, "health": 1, "health_modifier_percent": 0.1 },
                ]))
                .expect("rows"),
            )],
            ..nw_content::Tables::default()
        };
        Arc::make_mut(&mut world.content).status_effects =
            nw_content::status_effects::StatusEffectRules::from_tables(&tables);
        let mob_of_world = world.mobs.get_mut(mob()).expect("mob");
        mob_of_world.health = Health::at(1, mob_of_world.health.max());
        mob_holds(&mut world, DAMAGE);
        mob_holds(&mut world, HEAL);
        world.pay_at_once(mob(), NOW);
        assert!(mob_health(&mut world).is_dead());
    }

    /// retail's `Dynasty_Heavy_Named_08QP08a` hits 0.875 for a row of 0.7
    #[test]
    fn a_mob_with_the_damage_buff_hits_a_quarter_harder() {
        let mut world = fight_with_damage_buffs();
        mob_holds(&mut world, ON_HIT_BUFF);
        assert_eq!(world.mob_hit_scale(mob(), SLASH), 1.0, "only on a hit");
        mob_holds(&mut world, DAMAGE_BUFF);
        assert_eq!(world.mob_equipped_damage(mob()), DAMAGE_BUFF_SHARE);
        assert_eq!(world.mob_hit_scale(mob(), SLASH), 1.0 + DAMAGE_BUFF_SHARE);
    }

    /// retail 3601: 90 hits fit only the sum 1 + 0.25 - 0.2, 11 only the product
    #[test]
    fn the_damage_buff_and_the_players_reduction_are_one_sum() {
        const REDUCTION: f64 = 0.2;
        const PLAIN_AMOUNT: f64 = 100.0;
        let reduction: nw_content::generated::AbilityData =
            serde_json::from_value(serde_json::json!({
                "ability_id": "Passive_Test_LessTaken",
                "on_hit_taken": true,
                "base_damage_reduction": REDUCTION
            }))
            .expect("row");
        let mut world = fight_with_damage_buffs();
        mob_holds(&mut world, DAMAGE_BUFF);
        holding(&mut world, &[reduction]);
        let amount = (PLAIN_AMOUNT * (1.0 + DAMAGE_BUFF_SHARE)).round() as u32;
        let landed = match world.land_mob_hit(1, mob(), amount, MobHitStyle::PLAIN, NOW) {
            Some(AttackOutcome::Hit { amount, .. }) => amount,
            other => panic!("a hit: {other:?}"),
        };
        let sum = PLAIN_AMOUNT * (1.0 + DAMAGE_BUFF_SHARE - REDUCTION);
        assert_eq!(landed, sum.round() as u32);
    }

    /// `PerkID_Gem_FireWard4` (build 25810808: `ABSFire` 0.04): retail's fire part of a hit has
    /// 0.96 of the scale of the part beside it (3601, one outpost rush, two hits). The client's
    /// sheet adds the same cells (Inferred), so one, two and five gems take their sum off one time
    #[test]
    fn worn_ward_gems_take_their_sum_off_their_own_type_one_time() {
        const GEM: &str = "PerkID_Gem_FireWard4";
        const WARD: f64 = 0.04;
        const ARCANE: u8 = 8;
        const PIECES: [(u32, EquipSlot); 5] = [
            (slot::HEAD, EquipSlot::Head),
            (slot::CHEST, EquipSlot::Chest),
            (slot::HANDS, EquipSlot::Hands),
            (slot::LEGS, EquipSlot::Legs),
            (slot::FEET, EquipSlot::Feet),
        ];
        let mut source = crate::combat::test_support::test_source();
        source.perk_wards = vec![nw_content::combat::PerkWard {
            perk: GEM.to_owned(),
            scale: nw_content::perk_effects::GearScoreScale::default(),
            absorbed: vec![(FIRE, WARD)],
            only_in_open_world: false,
        }];
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        let entity = world.by_connection[&connection(1)];
        let style = MobHitStyle {
            tag: ARCANE,
            category: DamageCategory::Elemental,
            affixes: hit_affixes([AffixDamage {
                share: 0.5,
                damage_type: FIRE,
                category: DamageCategory::Elemental,
                additive: false,
            }]),
            ..MobHitStyle::PLAIN
        };
        let mut hit_with = |gems: usize| {
            let mut worn = gear::tests::starter_gear().expect("kit");
            for (at, (slot_id, kind)) in PIECES.into_iter().enumerate() {
                let mut piece = gear::tests::kits().item(CHEST).expect("chest").clone();
                piece.slot = Some(kind);
                piece.perk_ids = (at < gems).then(|| GEM.to_owned()).into_iter().collect();
                worn.wear_new(&piece, slot_id).expect("worn");
            }
            world.world.get_mut::<Player>(entity).expect("player").gear = Some(worn);
            world.landed_parts(entity, 1, mob(), &style)
        };
        let (bare_through, bare) = hit_with(0);
        assert!((bare_through - 1.0).abs() < 1e-9, "{bare_through}");
        for (gems, sheet) in [(1, WARD), (2, 2.0 * WARD), (5, 5.0 * WARD)] {
            let (through, parts) = hit_with(gems);
            assert!((through - (1.0 - sheet / 2.0)).abs() < 1e-9, "{through}");
            let ([arcane, fire], [bare_arcane, bare_fire]) = (parts.as_slice(), bare.as_slice())
            else {
                panic!("two parts: {parts:?}");
            };
            assert!((fire.kept / bare_fire.kept - (1.0 - sheet)).abs() < 1e-9);
            assert!((fire.share / arcane.share - (1.0 - sheet)).abs() < 1e-9);
            assert!((arcane.kept - bare_arcane.kept).abs() < 1e-9, "same armor");
        }
    }

    /// The hits of a mob with a damage buff carry the buff's part; without the buff none
    /// (retail: the musketeers of one camp hit with `Fire`, `Nature` or thrust alone).
    #[test]
    fn a_mob_s_damage_buff_adds_its_part_to_its_hits() {
        const BUFF: &str = "Test_Fire_Buff";
        const FIRE_HALF: AffixDamage = AffixDamage {
            share: 0.5,
            damage_type: FIRE,
            category: DamageCategory::Elemental,
            additive: false,
        };
        let mut source = crate::combat::test_support::test_source();
        source.effect_affixes = vec![(BUFF.to_owned(), FIRE_HALF)];
        let mut world = fight();
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        world.content = Arc::new(crate::player_content::PlayerContent {
            status_effects: nw_content::status_effects::StatusEffectRules::from_tables(
                &nw_content::Tables {
                    status_effect_data: vec![nw_content::table::Table {
                        source_path: String::new(),
                        unique_id: String::new(),
                        rows: serde_json::from_value(serde_json::json!([{ "status_id": BUFF }]))
                            .expect("rows"),
                    }],
                    ..nw_content::Tables::default()
                },
            ),
            ..crate::player_content::PlayerContent::default()
        });
        assert!(world.held_affixes(mob()).is_empty(), "no buff");
        let content = Arc::clone(&world.content);
        assert!(world.mob_effects.entry(mob()).or_default().add_by_id(
            &content.status_effects,
            BUFF,
            1.0,
            mob(),
            NOW,
        ));
        assert_eq!(world.held_affixes(mob()), [FIRE_HALF]);
        let affixes = |damage_id: &str| {
            let row = AttackRow {
                damage_id: damage_id.to_owned(),
                affix: None,
                ..crate::combat::test_support::test_source().attacks[0].clone()
            };
            world.mob_affixes(mob(), &row)
        };
        assert_eq!(affixes("ShardSpike"), hit_affixes([FIRE_HALF]));
        assert_eq!(
            affixes("ShardSpikeExplosion"),
            hit_affixes([]),
            "retail: the explosion of the same shard hits whole"
        );
    }

    #[test]
    fn a_blocked_hit_takes_the_attackers_weapon_and_row_stamina() {
        // Retail tutorial: the legionnaire's `Legionnaire_LightStab` (block mod 0.2) with
        // `Legion_1HSpear` (`BlockStaminaDamage` 100) on a warhammer of `BlockStability` 27 took
        // 14.6 stamina.
        const RETAIL_LOSS: f32 = 14.6;
        let mut world = boss_rows_fight(100.0, 27.0);
        let mob = rows_mob(&mut world);
        let loss = blocked_swing(&mut world, mob);
        assert!((loss - RETAIL_LOSS).abs() < 1e-3, "{loss}");
    }

    /// a mob of [`BOSS_ATTACK`] beside player 1 of a [`boss_rows_fight`]
    fn rows_mob(world: &mut SimWorld) -> u64 {
        let pace = crate::mobs::Pace {
            attack_factor: 1.0,
            swing_gap_ms: (1_000, 1_000),
            speed_mps: 5.5,
            hit_delay_ms: 0,
            attack: BOSS_ATTACK,
            gait: nw_sim_core::Gait {
                swing_start_m: 3.0,
                run_beyond_m: 3.0,
                walk_speed_mps: 5.5,
            },
            sight_m: 20.0,
            hit_scale: 1.0,
            capsule: crate::mobs::DEFAULT_MOB_CAPSULE,
            reach: None,
            moves: &[],
            phase_two: None,
        };
        world
            .mobs
            .spawn_personal(test_spawn(MOB_X), 1, false, Some(pace), None, NOW)
            .expect("rows")
    }

    /// the stamina that player 1's block pays for one swing of `mob`
    fn blocked_swing(world: &mut SimWorld, mob: u64) -> f32 {
        hold_block(world, 1, true);
        let before = player_stamina(world, 1);
        let swing = MobAttackIntent {
            mob,
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: None,
        };
        assert!(
            world.mob_hits(vec![(swing, None)], NOW).is_empty(),
            "blocked"
        );
        before - player_stamina(world, 1)
    }

    /// player `number` has shown level `level`
    fn at_level(world: &mut SimWorld, number: u64, level: u32) {
        const LEVELS: u32 = 70;
        const EXPERIENCE_PER_LEVEL: u32 = 100;
        let mut content = (*world.content).clone();
        content.progression = nw_content::progression::Progression::build(
            (0..LEVELS).map(|at| (i64::from(at), i64::from(at * EXPERIENCE_PER_LEVEL))),
            [],
            std::iter::empty::<(&str, i64)>(),
        );
        world.content = Arc::new(content);
        let entity = world.player_by_number(number).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .experience = (level - 1) * EXPERIENCE_PER_LEVEL;
    }

    /// retail, 858 of 1,075 blocks: 5 % less for each level the mob is lower, never under half,
    /// and nothing more for a mob above the player
    #[test]
    fn a_block_pays_less_for_a_mob_below_the_player() {
        const PLAYER_LEVEL: u32 = 70;
        let mut world = fight();
        at_level(&mut world, 1, PLAYER_LEVEL);
        let entity = world.player_by_number(1).expect("player");
        for (mob, share) in [
            (70, 1.0),
            (69, 0.95),
            (68, 0.9),
            (62, 0.6),
            (60, 0.5),
            (45, 0.5),
            (72, 1.0),
        ] {
            let scale = world.level_block_scale(Some(mob), entity);
            assert!((scale - share).abs() < 1e-6, "level {mob}: {scale}");
        }
        assert_eq!(world.level_block_scale(None, entity), 1.0, "no level known");
    }

    /// retail, one player: 3.366 at a gap of 3 and 3.168 at a gap of 4 is one price of 3.96
    #[test]
    fn the_level_gap_scales_the_whole_price_of_a_swing() {
        const FULL: f32 = 20.0;
        let mut world = boss_rows_fight(100.0, 0.0);
        let mob = rows_mob(&mut world);
        let mob_level = world.mobs.level(mob).expect("level");
        for (gap, share) in [(0, 1.0), (3, 0.85), (4, 0.8), (30, 0.5)] {
            at_level(&mut world, 1, mob_level + gap);
            let entity = world.player_by_number(1).expect("player");
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .stamina = Default::default();
            let loss = blocked_swing(&mut world, mob);
            assert!((loss - FULL * share).abs() < 1e-3, "gap {gap}: {loss}");
        }
    }

    /// the mob's own sim does not know the player's level: the player's sim takes it from the ghost
    #[test]
    fn a_block_of_a_mob_of_another_sim_takes_the_level_of_its_ghost() {
        const PRICE: f32 = 20.0;
        const PLAYER_LEVEL: u32 = 40;
        let loss = |mob_level: u32| {
            let mut world = border();
            at_level(&mut world, 1, PLAYER_LEVEL);
            let mut ghost = mob_ghost(BORDER_X + 1.0, MOB_HEALTH, false);
            ghost.mob = ghost.mob.map(|mob| MobGhost {
                level: mob_level,
                ..mob
            });
            world.set_ghosts(&sim_b(), vec![ghost], NOW);
            hold_block(&mut world, 1, true);
            let before = player_stamina(&mut world, 1);
            assert!(
                world
                    .remote_mob_hit(1, mob(), 1, blow(PRICE, false), NOW)
                    .is_none()
            );
            before - player_stamina(&mut world, 1)
        };
        assert!((loss(PLAYER_LEVEL) - PRICE).abs() < 1e-3);
        assert!((loss(PLAYER_LEVEL - 4) - PRICE * 0.8).abs() < 1e-3);
    }

    /// the stun of each damage row of [`gap_fight`], frames
    const OWN_STUN: u32 = 10;

    /// gives `world` the level gap rows of build 25810808 (10 to 20 levels above: power level 0
    /// becomes 1 with a stun of 20, and no death's door), and player 1 the shown level `level`
    fn with_gap_rows(world: &mut SimWorld, level: u32) {
        const GAPS: std::ops::RangeInclusive<i64> = 10..=20;
        const DOOR_MS: (u64, u64) = (120_000, 1_000);
        let mut source = crate::combat::test_support::test_source();
        source.power_level_shifts = GAPS
            .map(|disparity| nw_content::combat::PowerLevelShift {
                disparity,
                required: 0,
                adjusted: 1,
                adjusted_hit_stun: 20,
            })
            .collect();
        for row in &mut source.attacks {
            row.hit_stun = OWN_STUN;
            row.impact.hit.stun = OWN_STUN;
        }
        world.combat.data = Arc::new(crate::world::hit_reaction::test_support::with_reactions(
            test_data_of(source),
        ));
        at_level(world, 1, level);
        Arc::make_mut(&mut world.content).deaths_door =
            nw_content::deaths_door::DeathsDoorRules::new(DOOR_MS, &[], Some(*GAPS.start()));
    }

    /// player 1 of shown level `level` and a mob of level `mob_level` of another sim
    fn gap_fight(level: u32, mob_level: u32) -> SimWorld {
        let mut world = border();
        with_gap_rows(&mut world, level);
        let mut ghost = mob_ghost(BORDER_X + 1.0, MOB_HEALTH, false);
        ghost.mob.as_mut().expect("a mob").level = mob_level;
        world.set_ghosts(&sim_b(), vec![ghost], NOW);
        world
    }

    /// what the script of player 1 takes of a hit of `attacker` with a damage row of
    /// `power_level`: its power level, its stun, and the attacker's level that the client hears
    fn shaken(world: &mut SimWorld, attacker: u64, power_level: u32) -> (i32, f32, u8) {
        let row = crate::combat::test_support::test_source().attacks[0].clone();
        let blow = Blow {
            row: Some(RowKey::of(&row.table, &row.damage_id)),
            ..shaking(power_level, OWN_STUN)
        };
        let entity = world.player_by_number(1).expect("player");
        world.react_to_hit(entity, attacker, blow, None, NOW);
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        let hit = player.script.hit.take().expect("the hit");
        let told = player
            .extra_members
            .iter()
            .find_map(|member| match &member.state {
                nw_messages::MemberState::Recorded { class, body }
                    if *class == nw_messages::player_components::REACTION_TRACKING_TYPE_INDEX =>
                {
                    body.last().copied()
                }
                _ => None,
            })
            .expect("the client hears of it");
        (hit.power_level, hit.stun_frames, told)
    }

    /// retail: 63 of 63 weak hits of level 80 mobs left level 70 players as they were, and 16,762
    /// of 16,762 hits told level 0. below 70 the client's own rule (`FUN_14683ebe0`,
    /// `FUN_146891750`) counts from the shown level
    #[test]
    fn a_weak_hit_of_a_far_higher_mob_shakes_a_player_below_level_70_only() {
        const OWN: f32 = OWN_STUN as f32;
        for (level, mob_level, power_level, taken) in [
            (70, 80, 0, (0, OWN, 0)),
            (70, 95, 0, (0, OWN, 0)),
            (69, 79, 0, (1, 20.0, 79)),
            (69, 78, 0, (0, OWN, 0)),
            (69, 95, 0, (1, 20.0, 95)),
            (55, 65, 0, (1, 20.0, 65)),
            (55, 64, 0, (0, OWN, 0)),
            (55, 65, 2, (2, OWN, 0)),
        ] {
            let mut world = gap_fight(level, mob_level);
            assert_eq!(
                shaken(&mut world, mob(), power_level),
                taken,
                "level {level}, mob {mob_level}, power {power_level}"
            );
        }
    }

    /// retail (964): `Corrupted_Tiger_Named_DG_Ebonscale` lies at death's door until both tigers
    /// hold two `AI_Joven_Oro_Death`, so its effects stay and new ones come. its swing still lands
    #[test]
    fn a_mob_at_the_door_acts_on_and_holds_its_effects() {
        use crate::mobs::tests::{door_combat, reads_its_vitals_state};
        use crate::world::status_effects::VitalsTick;
        use crate::world::tests::world_with_combat;
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const ENDS: &str = "AI_Stun_2sec";
        const STAYS: &str = "AI_Joven_Oro_Death";
        const HEAL: f64 = 10.0;
        let combat = door_combat(reads_its_vitals_state);
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a"])).expect("table");
        let effect = |id: &str, remove_on_deaths_door| EffectSourceRow {
            status_id: id.to_owned(),
            base_duration_s: Some(-1.0),
            stack_max: Some(2),
            remove_on_deaths_door,
            ..EffectSourceRow::default()
        };
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![effect(ENDS, true), effect(STAYS, false)],
                ..StatusEffectSource::default()
            });
        world.server_ms = SERVER_TIME;
        let give = |world: &mut SimWorld, id: &str| {
            let rules = &world.content.status_effects;
            let effects = world.mob_effects.entry(mob()).or_default();
            effects.add_by_id(rules, id, 1.0, mob(), SERVER_TIME)
        };
        assert!(give(&mut world, ENDS) && give(&mut world, STAYS));
        let most = mob_health(&mut world).max();
        let fell = world.mob_takes_from_mob(mob(), mob(), (most, false), NOW);
        assert_eq!(
            fell,
            Some(AttackOutcome::Hit {
                target: mob(),
                amount: most
            })
        );
        assert!(world.mobs.at_door(mob()) && world.mobs.lives(mob()));
        assert!(give(&mut world, STAYS), "a new one comes");
        world.tick_status_effects(NOW);
        let holds = |world: &SimWorld, id: &str| {
            let rule = world.content.status_effects.by_id(id).expect("rule");
            world
                .mob_effects
                .get(&mob())
                .is_some_and(|effects| effects.holds(rule.crc))
        };
        assert!(!holds(&world, ENDS));
        assert!(holds(&world, STAYS));
        let heal = VitalsTick {
            effect: lowercase_crc32(STAYS),
            health: HEAL,
            source: mob(),
            stamina: 0.0,
            damage_type: None,
            armor: None,
            cast: None,
        };
        world.mob_vitals_tick(mob(), heal, NOW);
        assert!(mob_health(&mut world).is_dead(), "a heal is no revive");
        assert_eq!(
            world.mob_takes_from_mob(mob(), mob(), (most, false), NOW),
            None
        );
        let swing = MobAttackIntent {
            mob: mob(),
            target: 1,
            target_at: Position {
                x: MOB_X + 2.0,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(test_strike()),
        };
        let lands = |world: &mut SimWorld| {
            world
                .swings_landing(vec![swing.clone()], NOW, SERVER_TIME)
                .len()
        };
        assert_eq!(lands(&mut world), 1);
        world.mobs.died(mob(), NOW);
        assert!(!world.mobs.lives(mob()));
        assert_eq!(lands(&mut world), 0);
    }

    /// whether a deadly hit of `attacker` sends player 1 to death's door; else it dies at once
    fn goes_to_the_door(world: &mut SimWorld, attacker: u64) -> bool {
        match world.apply_hit(1, attacker, LETHAL, 0, NOW) {
            Some(AttackOutcome::Hit { .. }) => true,
            Some(AttackOutcome::Killed { .. }) => false,
            other => panic!("no deadly hit: {other:?}"),
        }
    }

    /// retail 1025 at 161.372 s: a level 80 mob sent a level 70 player to death's door, as in 21
    /// of 21 such deaths
    #[test]
    fn a_far_higher_mob_kills_a_player_below_level_70_at_once() {
        for (level, mob_level, door) in [
            (70, 80, true),
            (70, 95, true),
            (69, 80, false),
            (69, 79, false),
            (69, 78, true),
            (55, 65, false),
            (55, 64, true),
        ] {
            let mut world = gap_fight(level, mob_level);
            assert_eq!(
                goes_to_the_door(&mut world, mob()),
                door,
                "level {level}, mob {mob_level}"
            );
        }
    }

    /// the same rule for a mob of this sim, and a player's hit as before: its door goes by the
    /// gap of the two players, and its hit never changes
    #[test]
    fn the_level_gap_counts_for_a_mob_of_this_sim_and_for_a_player() {
        const PLAYER_2: u64 = 2;
        const GAP: u32 = 10;
        let mob_level = fight().mobs.level(mob()).expect("level");
        for (gap, door, power_level) in [(GAP, false, 1), (GAP - 1, true, 0)] {
            let mut world = fight();
            with_gap_rows(&mut world, mob_level - gap);
            assert_eq!(shaken(&mut world, mob(), 0).0, power_level, "gap {gap}");
            assert_eq!(goes_to_the_door(&mut world, mob()), door, "gap {gap}");
        }
        for (level, other, door) in [(55, 65, false), (55, 64, true), (70, 70, true)] {
            let mut world = fight();
            join(&mut world, PLAYER_2, MOB_X + 3.0);
            with_gap_rows(&mut world, level);
            at_level(&mut world, PLAYER_2, other);
            assert_eq!(shaken(&mut world, PLAYER_2, 0), (0, OWN_STUN as f32, 0));
            assert_eq!(
                goes_to_the_door(&mut world, PLAYER_2),
                door,
                "level {level} against {other}"
            );
        }
    }

    /// the level part was measured on mobs only: a player's hit costs the same at each level
    #[test]
    fn a_player_s_hit_costs_a_block_the_same_at_each_level() {
        const PLAYER_2: u64 = 2;
        let loss = |target_level: u32| {
            let mut source = crate::combat::test_support::test_source();
            source.weapons[0].1.block_stamina_damage = 100.0;
            for row in &mut source.attacks {
                row.block_stamina_mod = 0.2;
            }
            let mut world = fight();
            world.combat.data = Arc::new(test_data_of(source));
            join(&mut world, PLAYER_2, MOB_X + 3.0);
            flag(&mut world, 1);
            flag(&mut world, PLAYER_2);
            at_level(&mut world, PLAYER_2, target_level);
            hold_block(&mut world, PLAYER_2, true);
            let before = player_stamina(&mut world, PLAYER_2);
            assert_eq!(
                world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
                Ok(AttackOutcome::Missed),
                "blocked"
            );
            before - player_stamina(&mut world, PLAYER_2)
        };
        let same_level = loss(1);
        assert!(same_level > 0.0);
        assert!((loss(70) - same_level).abs() < 1e-3);
    }

    /// retail: the shield's own stability fits 152 of 156 blocks with a shield, the weapon's none.
    /// a staff does not draw the shield, so its block keeps the staff's
    #[test]
    fn a_block_with_a_shield_takes_the_shield_s_stability() {
        const SHIELD: &str = "1hShieldAT2";
        const SWORD_STABILITY: f64 = 22.0;
        const SHIELD_STABILITY: f64 = 30.0;
        const STAFF_STABILITY: f64 = 10.0;
        let with_shield = |main_hand: &str, shield: bool| {
            let mut world = fight();
            let mut source = crate::combat::test_support::test_source();
            let sword = source.weapons[0].1;
            let (row_id, _) = source.weapons[0].clone();
            source.weapons[0].1.block_stability = SWORD_STABILITY;
            for (item, stability) in [
                (SHIELD, SHIELD_STABILITY),
                (gear::tests::STAFF, STAFF_STABILITY),
            ] {
                source.weapons.push((
                    item.to_owned(),
                    WeaponRow {
                        block_stability: stability,
                        ..sword
                    },
                ));
                source.item_stats.push((item.to_owned(), item.to_owned()));
            }
            source
                .item_stats
                .push((gear::tests::SWORD.to_owned(), row_id));
            world.combat.data = Arc::new(test_data_of(source));
            let kits = gear::tests::kits_with(&[(SHIELD, "Weapon+EquippableOffHand+Shield")]);
            let mut worn =
                Gear::starter(&kits, gear::tests::CHARACTER, Some(gear::tests::BACKSTORY))
                    .expect("kit");
            worn.wear_new(
                kits.item(main_hand).expect("weapon"),
                slot::MAIN_HAND_OPTION_1,
            )
            .expect("worn");
            if shield {
                worn.wear_new(kits.item(SHIELD).expect("shield"), slot::OFF_HAND_OPTION_1)
                    .expect("worn");
            }
            let entity = world.player_by_number(1).expect("player");
            world.world.get_mut::<Player>(entity).expect("player").gear = Some(worn);
            world.block_stability(entity)
        };
        assert_eq!(with_shield(gear::tests::SWORD, false), SWORD_STABILITY);
        assert_eq!(with_shield(gear::tests::SWORD, true), SHIELD_STABILITY);
        assert_eq!(with_shield(gear::tests::STAFF, true), STAFF_STABILITY);
    }

    const TRACKER: &str = "Block_Spam_Reduction_Tracker";
    const REDUCTION: &str = "Block_Spam_Reduction";
    /// a held effect whose ability changes a block too (`BlockDamageReduction` -0.3)
    const FLAG: &str = "GM_CTF_Flag";
    /// `AI_StaminaDamage_Buff` equips `AI_Shattering` (`BlockDamage` 0.5)
    const STAMINA_BUFF: &str = "AI_StaminaDamage_Buff";
    const STAMINA_RAISE: f32 = 0.5;

    /// `world` with the block tracker's rows, the flag's and the mob's stamina buff (build
    /// 25810808), and a passive of player 1 that takes `own` off each block
    fn with_block_rows(world: &mut SimWorld, own: f64) {
        const OWN: &str = "Passive_Test_LessBlock";
        let tables = nw_content::Tables {
            status_effect_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "status_id": TRACKER, "base_duration": -1.0, "stack_max": 1,
                      "use_lightweight_replication": true,
                      "equip_ability": "Block_StaminaDmgReduction_Tracker" },
                    { "status_id": REDUCTION, "base_duration": 0.5, "duration_max": 0.5,
                      "stack_max": 1, "use_lightweight_replication": true,
                      "equip_ability": "Block_StaminaDmgReduction_Reduction" },
                    { "status_id": FLAG, "base_duration": -1.0, "stack_max": 1,
                      "equip_ability": "Ability_GM_CTF_Flag_IncreaseBlockDam" },
                    { "status_id": STAMINA_BUFF, "equip_ability": "AI_Shattering" },
                ]))
                .expect("rows"),
            )],
            ability_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "ability_id": "Block_StaminaDmgReduction_Tracker",
                      "on_blocked_hit_taken": true, "require_reaction": true,
                      "dont_have_status_effect": REDUCTION,
                      "self_apply_status_effect": REDUCTION },
                    { "ability_id": "Block_StaminaDmgReduction_Reduction",
                      "on_blocked_hit_taken": true, "require_reaction": true,
                      "status_effect": REDUCTION, "block_damage_reduction": 0.15 },
                    { "ability_id": "Ability_GM_CTF_Flag_IncreaseBlockDam",
                      "on_blocked_hit_taken": true, "block_damage_reduction": -0.3 },
                    { "ability_id": "AI_Shattering", "block_damage": STAMINA_RAISE },
                    { "ability_id": OWN, "on_blocked_hit_taken": true,
                      "block_damage_reduction": own },
                ]))
                .expect("rows"),
            )],
            ..nw_content::Tables::default()
        };
        let mut content = (*world.content).clone();
        content.status_effects =
            nw_content::status_effects::StatusEffectRules::from_tables(&tables);
        content.passive_abilities =
            nw_content::passive_abilities::PassiveAbilities::from_tables(&tables);
        content.attribute_bonuses =
            nw_content::attribute_bonuses::AttributeBonuses::build([(0, 0, OWN.to_owned())], []);
        world.content = Arc::new(content);
        hold_block(world, 1, true);
    }

    /// player 1 holds status effect `effect` from server time `at_ms`
    fn player_holds(world: &mut SimWorld, effect: &str, at_ms: u64) {
        let content = Arc::clone(&world.content);
        let entity = world.player_by_number(1).expect("player");
        assert!(
            world
                .world
                .get_mut::<Player>(entity)
                .expect("player")
                .status_effects
                .add_named(
                    &content.status_effects,
                    effect,
                    Application::plain(1),
                    at_ms
                ),
            "{effect}"
        );
    }

    /// when player 1's reduction of a second blocked hit ends; `None`: it has none
    fn reduction_ends_ms(world: &mut SimWorld) -> Option<u64> {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .status_effects
            .ends_ms(lowercase_crc32(REDUCTION))
    }

    /// the stamina player 1's block pays for `blow` at server time `at_ms`, with the effects whose
    /// time is over gone
    fn block_paid(world: &mut SimWorld, blow: Blow, at_ms: u64) -> f32 {
        const HEALTH: f64 = 100.0;
        const AMOUNT: u32 = 40;
        world.server_ms = at_ms;
        let content = Arc::clone(&world.content);
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .status_effects
            .tick(&content.status_effects, at_ms, HEALTH);
        let before = player_stamina(world, 1);
        assert_eq!(
            world.defend(entity, (1, mob()), (AMOUNT, None), blow, NOW),
            None,
            "a held block"
        );
        before - player_stamina(world, 1)
    }

    /// retail record of one block: the reduction goes on at 176.329 s with the first hit and again
    /// at 176.865 s. it ran out after 0.5 s, the hit between did not make it longer
    #[test]
    fn a_second_blocked_hit_within_half_a_second_costs_less() {
        const FIRST_MS: u64 = 176_329;
        const SECOND_MS: u64 = 176_629;
        const LATER_MS: u64 = 176_865;
        const HALF_SECOND_MS: u64 = 500;
        const PRICE: f32 = 10.0;
        let mut world = fight();
        with_block_rows(&mut world, 0.0);
        player_holds(&mut world, TRACKER, FIRST_MS);
        let mut paid = |at_ms: u64| {
            let paid = block_paid(&mut world, blow(PRICE, false), at_ms);
            (paid, reduction_ends_ms(&mut world))
        };
        let (first, ends) = paid(FIRST_MS);
        assert!((first - PRICE).abs() < 1e-3, "{first}");
        assert_eq!(ends, Some(FIRST_MS + HALF_SECOND_MS));
        let (second, ends) = paid(SECOND_MS);
        assert!((second - PRICE * 0.85).abs() < 1e-3, "{second}");
        assert_eq!(ends, Some(FIRST_MS + HALF_SECOND_MS), "not longer");
        let (later, ends) = paid(LATER_MS);
        assert!((later - PRICE).abs() < 1e-3, "{later}");
        assert_eq!(ends, Some(LATER_MS + HALF_SECOND_MS));
    }

    /// the 0.15 goes into one sum with the player's other reductions
    #[test]
    fn a_second_blocked_hit_adds_to_the_player_s_own_reduction() {
        const PRICE: f32 = 10.0;
        const START_MS: u64 = 1_000;
        let mut world = fight();
        with_block_rows(&mut world, 0.1);
        player_holds(&mut world, TRACKER, START_MS);
        let first = block_paid(&mut world, blow(PRICE, false), START_MS);
        assert!((first - PRICE * 0.9).abs() < 1e-3, "{first}");
        let second = block_paid(&mut world, blow(PRICE, false), START_MS + 100);
        assert!((second - PRICE * 0.75).abs() < 1e-3, "{second}");
    }

    /// without the script's tracker nothing starts, and a broken guard starts nothing. another held
    /// effect whose ability changes a block stays without effect, as before
    #[test]
    fn only_the_block_tracker_makes_a_second_hit_cheaper() {
        const PRICE: f32 = 10.0;
        const START_MS: u64 = 1_000;
        let mut world = fight();
        with_block_rows(&mut world, 0.0);
        player_holds(&mut world, FLAG, START_MS);
        for at_ms in [START_MS, START_MS + 100] {
            let paid = block_paid(&mut world, blow(PRICE, false), at_ms);
            assert!((paid - PRICE).abs() < 1e-3, "{paid}");
        }
        assert_eq!(reduction_ends_ms(&mut world), None);
        player_holds(&mut world, TRACKER, START_MS);
        let entity = world.player_by_number(1).expect("player");
        let broken = world.defend(entity, (1, mob()), (40, None), blow(1_000.0, false), NOW);
        assert_eq!(broken, Some((20, Some(Guard::Broken))));
        assert_eq!(reduction_ends_ms(&mut world), None);
    }

    /// `AI_StaminaDamage_Buff` on a mob: a price of 20 costs 30, and 27 with the player's 0.15 (one
    /// sum); without the buff 20 and 17
    #[test]
    fn a_mob_s_stamina_buff_and_the_player_s_reduction_are_one_sum() {
        let loss = |buffed: bool, own: f64| {
            let mut world = boss_rows_fight(100.0, 0.0);
            with_block_rows(&mut world, own);
            let mob = rows_mob(&mut world);
            if buffed {
                holds_effect(&mut world, mob, STAMINA_BUFF);
            }
            blocked_swing(&mut world, mob)
        };
        for (buffed, own, price) in [
            (true, 0.0, 30.0),
            (true, 0.15, 27.0),
            (false, 0.0, 20.0),
            (false, 0.15, 17.0),
        ] {
            let paid = loss(buffed, own);
            assert!((paid - price).abs() < 1e-3, "{buffed} {own}: {paid}");
        }
    }

    /// a hit for a player of another sim carries the raise, so that its sim can make the one sum
    #[test]
    fn a_hit_for_another_sim_carries_the_mob_s_stamina_raise() {
        const LESS: f32 = -0.25;
        let world = fight();
        let sent = |stamina_raise: f32| {
            let blow = Blow {
                stamina_raise,
                ..blow(20.0, false)
            };
            world
                .remote_hit(slot("sim-b").id, (9, mob()), (1, 0), RemoteBlow::Mob(blow))
                .hit
                .block_raise()
        };
        assert!((sent(STAMINA_RAISE) - STAMINA_RAISE).abs() < 1e-3);
        assert!((sent(LESS) - LESS).abs() < 1e-3, "{}", sent(LESS));
    }

    /// `Bow/Basic` of build 25810808
    const BOW_FALL: nw_content::player_attacks::DamageFalloff =
        nw_content::player_attacks::DamageFalloff {
            start_m: 30.0,
            length_m: 80.0,
            most: 1.0,
        };

    /// what a shot at `target` that flew off player 1 at `NOW` deals when it lands. the tick
    /// wakes the mobs: a mob has no place for a shot before
    fn shot_deals(world: &mut SimWorld, shot: Shot, target: u64) -> Vec<(u64, u32)> {
        tick(world, NOW);
        world.launch(
            &connection(1),
            (shot, ShotHit::plain(LIGHT)),
            (target, None),
            (
                (
                    Position {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    crate::world::projectile::AimLine {
                        yaw: 0.0,
                        pitch: 0.0,
                    },
                ),
                &[],
            ),
            0.0,
            NOW,
        );
        world
            .projectile_flights_due(NOW)
            .into_iter()
            .map(|result| match result {
                Ok(AttackOutcome::Hit { target, amount }) => (target, amount),
                other => panic!("a hit: {other:?}"),
            })
            .collect()
    }

    /// two shots of one player that land in the same moment both hit
    #[test]
    fn shots_that_land_together_all_hit() {
        let mut world = fight();
        for shot in 1..=2 {
            let dealt = shot_deals(&mut world, arrow(), mob());
            assert_eq!(dealt.len(), 1, "shot {shot}");
        }
    }

    /// retail: the hit comes at the landing, against the creature where it is then
    #[test]
    fn a_shot_in_the_air_meets_the_mob_where_it_is_when_it_gets_there() {
        use crate::world::mob_timeline::yaw_toward;
        use crate::world::projectile::AimLine;

        /// 0.2 s of flight of the arrow
        const AWAY_M: f32 = 20.0;
        const ASIDE_M: f32 = 5.0;
        const NEAR_MS: u64 = 10;
        const THERE_MS: u64 = 250;
        /// after the end of its range
        const OVER_MS: u64 = 2_000;
        // led: aimed beside the mob, which walks there; not led: the mob walks away from the line
        for (lead_m, walk_m, hits) in [(ASIDE_M, ASIDE_M, true), (0.0, ASIDE_M, false)] {
            let mut world = fight_at(MOB_X + AWAY_M);
            tick(&mut world, NOW);
            let place = world.mobs.places(mob()).expect("a mob").0;
            let from = Position {
                x: place.x + AWAY_M,
                ..place
            };
            let toward = Position {
                y: place.y + lead_m,
                ..place
            };
            let aim = AimLine {
                yaw: yaw_toward(from, toward),
                pitch: 0.0,
            };
            world.send_in_air(
                &connection(1),
                (arrow(), ShotHit::plain(LIGHT)),
                (from, aim),
                None,
                NOW,
            );
            assert!(world.projectile_flights_due(NOW + NEAR_MS).is_empty());
            world.mobs.get_mut(mob()).expect("a mob").position.y += walk_m;
            let results = world.projectile_flights_due(NOW + THERE_MS);
            if hits {
                assert!(
                    matches!(results[..], [Ok(AttackOutcome::Hit { .. })]),
                    "{results:?}"
                );
            } else {
                assert!(results.is_empty(), "past it: {results:?}");
                assert_eq!(
                    world.projectile_flights_due(NOW + OVER_MS),
                    [Ok(AttackOutcome::Missed)]
                );
            }
        }
    }

    #[test]
    fn a_throw_in_the_air_hurts_the_mob_on_a_floor_of_the_level() {
        use crate::world::mob_timeline::yaw_toward;
        use crate::world::projectile::tests::{SolidFloor, THROWS, lobbed};

        /// The flight of the throw is under a second.
        const TICKS: u64 = 40;
        let mut world = fight_at(MOB_X + 10.0);
        tick(&mut world, NOW);
        let place = world.mobs.places(mob()).expect("a mob").0;
        world.ground = Arc::new(SolidFloor(place.z));
        let feet = Position {
            x: place.x + 10.0,
            ..place
        };
        let (shot, (from, mut aim)) = lobbed(THROWS[0], feet);
        aim.yaw = yaw_toward(from, place);
        world.send_in_air(
            &connection(1),
            (shot, ShotHit::plain(LIGHT)),
            (from, aim),
            None,
            NOW,
        );
        let results: Vec<_> = (1..=TICKS)
            .flat_map(|tick| world.projectile_flights_due(NOW + tick * crate::config::TICK_MS))
            .collect();
        assert!(
            matches!(results[..], [Ok(AttackOutcome::Hit { .. })]),
            "{results:?}"
        );
    }

    /// a test arrow
    fn arrow() -> Shot {
        Shot::projectile(
            100.0,
            0.15,
            nw_content::player_attacks::Flight {
                base_speed_mps: 100.0,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2: 0.0,
                lifetime_s: 10.0,
                launch: None,
            },
        )
    }

    /// retail bow shots at mobs, pairs of one state: 0.8174 at 44.6 m, 0.7080 at 53.4 m. a shot
    /// without the fall (a musket's) keeps all
    #[test]
    fn a_far_bow_shot_hits_a_mob_softer() {
        for (distance_m, share) in [(10.0, 1.0), (30.0, 1.0), (50.0, 0.75), (70.0, 0.5)] {
            let amount = (f64::from(SWORD_HIT) * share).round() as u32;
            let mut world = fight_at(MOB_X + distance_m);
            assert_eq!(
                shot_deals(&mut world, arrow().with_falloff(Some(BOW_FALL)), mob()),
                [(mob(), amount)],
                "{distance_m} m"
            );
            let mut world = fight_at(MOB_X + distance_m);
            assert_eq!(
                shot_deals(&mut world, arrow(), mob()),
                [(mob(), SWORD_HIT)],
                "{distance_m} m, no fall"
            );
        }
    }

    /// the explosive arrow: Unknown whether its splash loses damage, so it keeps all
    #[test]
    fn a_far_shot_s_splash_keeps_its_damage() {
        const DISTANCE_M: f32 = 70.0;
        const SPLASH_M: f32 = 3.0;
        let mut world = fight_in(
            world_with_spawns(vec![test_spawn(MOB_X), test_spawn(MOB_X - 1.0)]),
            MOB_X + DISTANCE_M,
        );
        let shot = arrow().with_splash(SPLASH_M).with_falloff(Some(BOW_FALL));
        assert_eq!(
            shot_deals(&mut world, shot, mob()),
            [(mob(), SWORD_HIT / 2), (mob_entity(1), SWORD_HIT)]
        );
    }

    /// every retail pair has a mob as its target: a far shot at a player keeps all, as before
    #[test]
    fn a_far_bow_shot_at_a_player_keeps_its_damage() {
        const PLAYER_2: u64 = 2;
        const DISTANCE_M: f32 = 70.0;
        let dealt = |shot: Shot| {
            let mut world = fight();
            join(&mut world, PLAYER_2, MOB_X + 2.0 + DISTANCE_M);
            flag(&mut world, 1);
            flag(&mut world, PLAYER_2);
            shot_deals(&mut world, shot, PLAYER_2)
        };
        assert_eq!(dealt(arrow().with_falloff(Some(BOW_FALL))), dealt(arrow()));
    }

    #[test]
    fn spawn_protection_stops_mobs_until_the_client_spawns() {
        let hit_on_one = |outcome: &AttackOutcome| {
            matches!(outcome,
                AttackOutcome::Hit { target, .. } | AttackOutcome::Killed { target } if *target == 1)
        };
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        // A fresh login (not a handoff): spawn-protected until its client spawns.
        world
            .admit(&admit_at(1, MOB_X + 2.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let mut now = NOW;
        while now < NOW + LONG_AFTER_MS {
            let output = tick(&mut world, now);
            assert!(
                !output.mob_hits.iter().any(hit_on_one),
                "a mob hit the player before it spawned",
            );
            now += TICK_MS;
        }
        assert_eq!(
            health_of(&mut world, 1).current(),
            TEST_PLAYER_HEALTH,
            "the protected player kept full health",
        );
        // The spawn (the client's first time sync request after the card) ends the
        // protection, so the same mob can now hit it. A move would not: the client
        // sends movement before the level has loaded (live 2026-09-22).
        world.heard_from(&connection(1));
        loop {
            let output = tick(&mut world, now);
            if output.mob_hits.iter().any(hit_on_one) {
                return;
            }
            now += TICK_MS;
            assert!(
                now < NOW + 2 * LONG_AFTER_MS,
                "the mob never hit after the spawn"
            );
        }
    }

    #[test]
    fn a_remote_mob_hit_sends_the_player_a_3601() {
        let mut world = border();
        assert!(world.apply_hit(1, mob(), SWORD_HIT, 0, NOW).is_some());
        let messages = messages_to(&world.take_messages(), 1);
        let [ServerMessage::OnDamage(damage)] = messages.as_slice() else {
            panic!("{messages:?}");
        };
        assert_eq!(damage.items[0].amount, amount(SWORD_HIT));
        assert_eq!(
            damage.u64_c,
            nw_messages::facet_entity(mob()),
            "the attacker's facet entity"
        );
        assert_eq!(damage.raw_2, [0x02, 0x00], "a direct hit");
    }

    #[test]
    fn a_death_sends_a_4299() {
        let mut world = fight();
        world.apply_hit(1, mob(), LETHAL, 0, NOW);
        let messages = messages_to(&world.take_messages(), 1);
        assert_eq!(
            messages.last(),
            Some(&ServerMessage::DeathRecap(DeathRecapMsg::of(1)))
        );
        assert!(matches!(messages[0], ServerMessage::OnDamage(_)));
    }

    /// Retail (8 recaps of a player's kill): its character, icon, company, PvP rank and the weapon
    /// in its hand at the hit, also when it has another one at the death.
    #[test]
    fn the_recap_of_a_player_s_kill_shows_the_killer() {
        use crate::world::company_looks::tests::{join_company, listing};
        use crate::world::game_event_log::PVP_XP;
        use nw_content::deaths_door::DeathsDoorRules;
        use nw_content::progression::{Progression, ProgressionSource};
        use nw_messages::LOOK_CHOICES;
        const KILLER: u64 = 2;
        const COMPANY: Uuid = Uuid::from_u128(0xc0_ffee);
        const COMPANY_NAME: &str = "Test Company";
        const RANK_XP: i64 = 100;
        const RANK: u16 = 2;
        const DOOR_MS: u64 = 120_000;
        const LOOK: PlayerLook = PlayerLook::of_choices([3; LOOK_CHOICES]);
        let mut world = fight();
        join(&mut world, KILLER, MOB_X + 3.0);
        let pvp = ProgressionSource {
            id: PVP_XP.to_owned(),
            max_level: 0,
            auto_rank_up: false,
            ranks: vec![(0, RANK_XP)],
        };
        let progression = Progression::default().with_progressions([pvp]);
        let content = Arc::make_mut(&mut world.content);
        content.progression = progression.clone();
        content.deaths_door = DeathsDoorRules::new((DOOR_MS, 0), &[], None);
        let killer = world.player_by_number(KILLER).expect("killer");
        join_company(&mut world, killer, COMPANY);
        let mut player = world.world.get_mut::<Player>(killer).expect("killer");
        let gear = gear::tests::gear_with_staff();
        let weapon = killing_descriptor(&gear.killing_weapon().expect("a weapon"));
        player.gear = Some(gear);
        player.look = Some(LOOK);
        let pvp = progression.categorical(PVP_XP).expect("the PvP points");
        player.masteries.set_pvp_rank(pvp, RANK);
        let (name, character) = (player.name.clone(), player.character);

        assert_eq!(world.take_company_reads(), [COMPANY], "before any hit");
        world.companies_read(&[listing(COMPANY, COMPANY_NAME)]);
        world.apply_hit(1, KILLER, LETHAL, 0, NOW);
        let dead = world.player_by_number(1).expect("player");
        assert!(world.world.get::<Vitals>(dead).expect("vitals").downed());
        let mut player = world.world.get_mut::<Player>(killer).expect("killer");
        player.gear = None;
        world.take_messages();
        assert!(world.give_up_deaths_door(dead, 1, NOW + 1));

        let look = world.company_look(*COMPANY.as_bytes()).expect("read");
        let recap = DeathRecapMsg {
            killer_name: name.into_bytes(),
            killer_character: character.hyphenated().to_string().into_bytes(),
            guild_name: COMPANY_NAME.into(),
            guild_crest: look.crest,
            icon: PlayerIconData::of(&LOOK),
            by_player: true,
            killer_pvp_rank: u32::from(RANK),
            weapon,
            ..DeathRecapMsg::of(1)
        };
        let messages = messages_to(&world.take_messages(), 1);
        assert_eq!(messages.last(), Some(&ServerMessage::DeathRecap(recap)));
    }

    /// A player whose body is gone still is the killer when its damage over time kills: the recap
    /// has its name, its character and its weapon. After a while it is forgotten.
    #[test]
    fn the_damage_over_time_of_a_player_who_left_is_its_kill() {
        const KILLER: u64 = 2;
        for (since_ms, known) in [(0, true), (GONE_KILLER_MS, false)] {
            let mut world = fight();
            for (number, x) in [(KILLER, 3.0), (3, 4.0)] {
                join(&mut world, number, MOB_X + x);
            }
            let killer = world.player_by_number(KILLER).expect("killer");
            let mut player = world.world.get_mut::<Player>(killer).expect("killer");
            let gear = gear::tests::gear_with_staff();
            let weapon = killing_descriptor(&gear.killing_weapon().expect("a weapon"));
            player.gear = Some(gear);
            let (name, character) = (player.name.clone(), player.character);
            world.despawn_player(killer);
            world.last_now_ms += since_ms;
            // the next one that leaves takes the old ones out
            let next = world.player_by_number(3).expect("the next one");
            world.despawn_player(next);
            world.take_messages();

            let entity = world.player_by_number(1).expect("player");
            let tick = VitalsTick {
                source: KILLER,
                ..fire_tick(f64::from(LETHAL), None)
            };
            world.player_vitals_tick(entity, 1, tick, NOW);
            let messages = messages_to(&world.take_messages(), 1);
            let Some(ServerMessage::DeathRecap(recap)) = messages.last() else {
                panic!("no recap: {messages:?}");
            };
            assert_eq!(recap.by_player, known);
            if known {
                assert_eq!(recap.killer_name, name.as_bytes());
                assert_eq!(recap.killer_character, character.to_string().as_bytes());
                assert_eq!(recap.weapon, weapon);
            }
        }
    }

    /// Retail: whole seconds since the last respawn; a revive at death's door does not start them
    /// again (56 of 56).
    #[test]
    fn the_recap_counts_the_life_from_the_respawn_not_from_a_revive() {
        const LIVED_S: u16 = 90;
        const PART_MS: u64 = 700;
        let mut world = dead_fight();
        let respawned_ms = NOW + MIN_RESPAWN_MS;
        world.set_server_time(respawned_ms, SERVER_TIME);
        world
            .request_respawn(&connection(1), None, respawned_ms)
            .expect("respawn");
        let entity = world.player_by_number(1).expect("player");
        let lived_ms = u64::from(LIVED_S) * MS_PER_SECOND + PART_MS;
        world.set_server_time(respawned_ms + lived_ms, SERVER_TIME + lived_ms);
        let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
        vitals.open_deaths_door(None, respawned_ms + PART_MS);
        vitals.rise();
        let recap = world.death_recap((entity, 1), (None, None));
        assert_eq!(recap.seconds_since_revive, f32::from(LIVED_S));
        assert!(recap.best_survival_seconds >= recap.seconds_since_revive);
    }

    /// A fight whose player died at `NOW`.
    fn dead_fight() -> SimWorld {
        let mut world = fight();
        world.apply_hit(1, mob(), LETHAL, 0, NOW);
        world.take_messages();
        world
    }

    #[test]
    fn a_request_after_the_wait_respawns() {
        let mut world = dead_fight();
        assert!(
            world
                .request_respawn(&connection(1), None, NOW + MIN_RESPAWN_MS)
                .is_ok()
        );
        assert_eq!(health_of(&mut world, 1).current(), TEST_PLAYER_HEALTH);
    }

    #[test]
    fn a_request_too_soon_is_refused() {
        let mut world = dead_fight();
        assert_eq!(
            world.request_respawn(&connection(1), None, NOW + MIN_RESPAWN_MS - 1),
            Err(RespawnRefusal::TooSoon)
        );
        assert!(health_of(&mut world, 1).is_dead());
    }

    #[test]
    fn a_request_while_alive_is_refused() {
        let mut world = fight();
        assert_eq!(
            world.request_respawn(&connection(1), None, NOW),
            Err(RespawnRefusal::NotDead)
        );
        assert_eq!(
            world.request_respawn(&connection(7), None, NOW),
            Err(RespawnRefusal::NotInWorld)
        );
    }

    #[test]
    fn a_second_request_does_not_respawn_twice() {
        let mut world = dead_fight();
        let later = NOW + MIN_RESPAWN_MS;
        world
            .request_respawn(&connection(1), None, later)
            .expect("respawn");
        world.apply_hit(1, mob(), SWORD_HIT, 0, later);
        assert_eq!(
            world.request_respawn(&connection(1), None, later),
            Err(RespawnRefusal::NotDead)
        );
        assert_eq!(
            health_of(&mut world, 1).current(),
            TEST_PLAYER_HEALTH - SWORD_HIT,
            "no refill"
        );
    }

    /// The Syndicate and the Marauders (`FactionData`).
    const SYNDICATE: u8 = 1;
    const MARAUDERS: u8 = 2;

    /// Puts the PvP flag on player `number`, a member of `faction`.
    fn flag_of(world: &mut SimWorld, number: u64, faction: u8) {
        let entity = world.player_by_number(number).expect("player");
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.pvp_flagged = true;
        player.faction.faction = faction;
    }

    /// Puts the PvP flag on player `number`: player 1 is of the Syndicate, the others of the
    /// Marauders.
    fn flag(world: &mut SimWorld, number: u64) {
        let faction = if number == 1 { SYNDICATE } else { MARAUDERS };
        flag_of(world, number, faction);
    }

    /// Retail `duel_capture`: the two players of a duel can hurt each other from the end of
    /// its countdown, with no PvP flag; the one whose health reaches 0 goes down, stands up
    /// with its whole health 3 s later, and both leave the duel 8 s after its end.
    #[test]
    fn a_duel_lets_its_two_players_fight_and_the_loser_stands_up() {
        const PLAYER_2: u64 = 2;
        const COUNTDOWN_MS: u64 = 6_000;
        const STAND_UP_MS: u64 = 3_000;
        const LEAVE_MS: u64 = 8_000;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        let first = world.player_by_number(1).expect("player");
        let second = world.player_by_number(PLAYER_2).expect("player");
        assert!(world.start_duel([vec![first], vec![second]]));
        assert!(
            !world.start_duel([vec![first], vec![second]]),
            "one duel at a time"
        );
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget),
            "no hit in the countdown"
        );
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        assert!(world.pvp_foes(first, second) && world.pvp_foes(second, first));
        let outcome = world
            .attack(&connection(1), PLAYER_2, LIGHT, NOW)
            .expect("a duel hit");
        assert!(matches!(outcome, AttackOutcome::Hit { .. }), "{outcome:?}");
        let max = health_of(&mut world, PLAYER_2).max();
        world
            .world
            .get_mut::<Vitals>(second)
            .expect("vitals")
            .health = Health::at(1, max);
        world
            .attack(&connection(1), PLAYER_2, LIGHT, NOW + 1_000)
            .expect("the last hit");
        let vitals = *world.world.get::<Vitals>(second).expect("vitals");
        assert!(
            vitals.downed() && vitals.dead_since_ms.is_none(),
            "down, not dead"
        );
        assert!(!world.pvp_foes(first, second), "the duel ended");
        assert!(world.duels.dueling(1), "the players are still in the mode");
        assert_eq!(winner(&world), Some(0), "the team left standing wins");
        world.server_ms += STAND_UP_MS;
        world.tick_duels();
        let vitals = *world.world.get::<Vitals>(second).expect("vitals");
        assert!(!vitals.fallen());
        assert_eq!(vitals.health.current(), max, "its whole health");
        world.server_ms += LEAVE_MS - STAND_UP_MS;
        world.tick_duels();
        assert!(!world.duels.dueling(1) && !world.duels.dueling(PLAYER_2));
        assert!(
            world.start_duel([vec![first], vec![second]]),
            "a new duel can start"
        );
    }

    /// The status of a duelist that is out (Observed: retail `duel_capture`).
    const DUEL_LOST_STATUS: u8 = 11;

    /// Takes player `target`'s health to 1 and lands player `attacker`'s hit on it at `at_ms`.
    fn last_hit(world: &mut SimWorld, attacker: u64, target: u64, at_ms: u64) {
        let entity = world.player_by_number(target).expect("player");
        let max = health_of(world, target).max();
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .health = Health::at(1, max);
        world
            .attack(&connection(attacker), target, LIGHT, at_ms)
            .expect("the last hit");
    }

    /// Retail (4 of 4 duel ends by health, 2 losers on each team): `WinningTeamIdx` is the team
    /// of the player left standing; before, it was always 0, so a loser of team 0 saw a victory.
    #[test]
    fn a_duel_won_by_the_second_team_names_it_the_winner() {
        const PLAYER_2: u64 = 2;
        const COUNTDOWN_MS: u64 = 6_000;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        let first = world.player_by_number(1).expect("player");
        let second = world.player_by_number(PLAYER_2).expect("player");
        assert!(world.start_duel([vec![first], vec![second]]));
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        last_hit(&mut world, PLAYER_2, 1, NOW);
        assert!(world.world.get::<Vitals>(first).expect("vitals").downed());
        assert_eq!(winner(&world), Some(1));
        assert_eq!(
            statuses(&world),
            [DUEL_LOST_STATUS, PLAYING_STATUS],
            "the loser's status"
        );
    }

    /// A group duel: a duelist that goes down is out (status 11) and its mate fights on; the
    /// duel ends when the whole team is down.
    #[test]
    fn a_group_duel_ends_when_its_last_standing_foe_goes_down() {
        const PLAYERS: [u64; 4] = [1, 2, 3, 4];
        const COUNTDOWN_MS: u64 = 6_000;
        let cap = u32::try_from(PLAYERS.len()).expect("four players");
        let mut world = fight_in(
            world_with_spawns_in(settings(MANY, cap), vec![test_spawn(MOB_X)]),
            MOB_X + 2.0,
        );
        for number in &PLAYERS[1..] {
            join(&mut world, *number, MOB_X + 3.0);
        }
        let [one, two, three, four] =
            PLAYERS.map(|number| world.player_by_number(number).expect("player"));
        assert!(world.start_duel([vec![one, three], vec![two, four]]));
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        last_hit(&mut world, 1, 2, NOW);
        assert!(!world.pvp_foes(one, two), "it is out");
        assert!(world.pvp_foes(one, four), "its mate fights on");
        assert_eq!(winner(&world), None);
        assert_eq!(
            statuses(&world),
            [
                PLAYING_STATUS,
                PLAYING_STATUS,
                DUEL_LOST_STATUS,
                PLAYING_STATUS
            ]
        );
        last_hit(&mut world, 1, 4, NOW + 1_000);
        assert_eq!(winner(&world), Some(0));
        assert_eq!(
            statuses(&world),
            [
                PLAYING_STATUS,
                PLAYING_STATUS,
                DUEL_LOST_STATUS,
                DUEL_LOST_STATUS
            ]
        );
    }

    /// The duelists cannot hurt each other in the countdown even when open-world PvP would let
    /// them (the duel module doc).
    #[test]
    fn flagged_duelists_cannot_hurt_each_other_in_the_countdown() {
        const PLAYER_2: u64 = 2;
        const COUNTDOWN_MS: u64 = 6_000;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        flag(&mut world, 1);
        flag(&mut world, PLAYER_2);
        let first = world.player_by_number(1).expect("player");
        let second = world.player_by_number(PLAYER_2).expect("player");
        assert!(world.pvp_foes(first, second), "open-world foes");
        assert!(world.start_duel([vec![first], vec![second]]));
        assert!(!world.pvp_foes(first, second) && !world.pvp_foes(second, first));
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget),
            "no hit in the countdown"
        );
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        assert!(world.pvp_foes(first, second), "the fight");
    }

    /// A backstab row from behind a foe's facing crits, as it does on a mob; from in front it
    /// does not (a weapon with no crit chance).
    #[test]
    fn a_backstab_on_a_foe_from_behind_crits() {
        const PLAYER_2: u64 = 2;
        const BACKSTAB: &str = "Test_Backstab";
        const CRIT_MULTIPLIER: f64 = 1.5;
        /// Player 2's yaw away from player 1 (east, +x) and toward it (west).
        const FACING_AWAY: f32 = -std::f32::consts::FRAC_PI_2;
        const FACING_TOWARD: f32 = std::f32::consts::FRAC_PI_2;
        let hit_from = |yaw: f32| {
            let mut source = crate::combat::test_support::test_source();
            let sword = source.weapons[0].1;
            source.weapons[0].1 = WeaponRow {
                crit_chance: 0.0,
                crit_multiplier: CRIT_MULTIPLIER,
                ..sword
            };
            let mut row = source.attacks[0].clone();
            row.damage_id = BACKSTAB.to_owned();
            row.can_crit = true;
            row.backstab = true;
            source.attacks.push(row);
            let mut world = fight();
            world.combat = committed().combat_settings(
                Arc::new(test_data_of(source)),
                Arc::from([]),
                crate::combat::tests::test_mob_ai(),
                crate::combat::test_support::test_scripts(),
            );
            join(&mut world, PLAYER_2, MOB_X + 5.0);
            flag(&mut world, 1);
            flag(&mut world, PLAYER_2);
            let target = world.player_by_number(PLAYER_2).expect("player");
            world
                .world
                .get_mut::<Player>(target)
                .expect("player")
                .tracked
                .face(yaw);
            match world.hit_paced(
                &connection(1),
                PLAYER_2,
                BACKSTAB,
                None,
                Pace::of(false),
                NOW,
            ) {
                Ok(AttackOutcome::Hit { amount, .. }) => amount,
                other => panic!("{other:?}"),
            }
        };
        let behind = f64::from(hit_from(FACING_AWAY));
        let front = f64::from(hit_from(FACING_TOWARD));
        assert!(behind > front, "behind {behind}, front {front}");
    }

    /// A mob that lunges stops the player's body where the client still shows the mob, and not
    /// where it went since (client trace of 2026-12-23, record 7976: 0.66 m off).
    #[test]
    fn a_player_s_body_meets_a_mob_where_its_client_shows_it() {
        const LUNGE_M: f32 = 1.0;
        const TICK_MS: u64 = 33;
        let mut world = awake_fight_at(MOB_X + 2.0);
        let mob = mob_entity(0);
        let now = world.mobs.get(mob).expect("the mob").position;
        let before = Position {
            x: now.x + LUNGE_M,
            ..now
        };
        let mut met = |trail: &[Position]| {
            world.mob_trails = Default::default();
            let mut now_ms = NOW;
            for at in trail {
                now_ms += TICK_MS;
                let place = MobPlace {
                    mob,
                    at: *at,
                    yaw: None,
                    sent_ms: Some(now_ms),
                    fighting: false,
                    alive: true,
                };
                world.mob_trails.record(now_ms, std::iter::once(place));
            }
            world.character_bodies_near(now, now_ms, Duration::ZERO)[0].x
        };
        assert!((met(&[before, now]) - before.x).abs() < f32::EPSILON);
        assert!((met(&[now; 10]) - now.x).abs() < f32::EPSILON, "it came");
    }

    #[test]
    fn flagged_players_of_one_faction_are_no_foes() {
        const PLAYER_2: u64 = 2;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        flag_of(&mut world, 1, SYNDICATE);
        flag_of(&mut world, PLAYER_2, SYNDICATE);
        let attacker = world.player_by_number(1).expect("player");
        assert!(world.foe_places(attacker).is_empty(), "one faction");
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget)
        );
        flag_of(&mut world, PLAYER_2, MARAUDERS);
        let foes = world.foe_places(attacker);
        assert_eq!(foes.len(), 1, "the other faction is a foe");
        assert_eq!(foes[0].0, PLAYER_2);
        assert_eq!(
            world.attack_places(attacker).len(),
            world.target_places().len() + 1,
            "an attack meets the mobs and the foe"
        );
    }

    /// Anti-cheat notes 2026-11-28, step 5: a hit on a player has the ceiling of a hit on a
    /// mob; before, a PvP hit (a weapon's or an ability's) went through unchecked.
    #[test]
    fn a_pvp_hit_above_its_ceiling_is_clamped_and_flagged() {
        use nw_content::attribute_bonuses::AttributeBonuses;
        use nw_content::passive_abilities::PassiveAbilities;
        const PLAYER_2: u64 = 2;
        const PASSIVE: &str = "Passive_Test_StackedPastEveryRetailOne";
        /// A passive `BaseDamage` far past every retail modifier sum.
        const BASE_DAMAGE: f64 = 50.0;
        let rows: [nw_content::generated::AbilityData; 1] =
            [serde_json::from_value(serde_json::json!({
                "ability_id": PASSIVE,
                "on_hit": true,
                "base_damage": BASE_DAMAGE,
                "damage_table_row": LIGHT,
            }))
            .expect("row")];
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        flag(&mut world, 1);
        flag(&mut world, PLAYER_2);
        let plain = world
            .attack(&connection(1), PLAYER_2, LIGHT, NOW)
            .expect("a plain PvP hit");
        let AttackOutcome::Hit { amount: plain, .. } = plain else {
            panic!("a hit: {plain:?}");
        };
        assert!(
            world.take_audit_rows(NOW).is_empty(),
            "a plain hit flags nothing"
        );
        let mut content = (*world.content).clone();
        content.attribute_bonuses = AttributeBonuses::build([(0, 0, PASSIVE.to_owned())], []);
        content.passive_abilities = PassiveAbilities::build(&rows, []);
        world.content = Arc::new(content);
        let later = NOW + INTERVAL_MS;
        let before = health_of(&mut world, PLAYER_2).current();
        world
            .attack(&connection(1), PLAYER_2, LIGHT, later)
            .expect("a stacked PvP hit");
        let after = health_of(&mut world, PLAYER_2).current();
        let unclamped = f64::from(plain) * (1.0 + BASE_DAMAGE);
        assert!(
            f64::from(before) < unclamped && after > 0,
            "clamped below the kill: {before} to {after}, unclamped about {unclamped}"
        );
        let rows = world.take_audit_rows(later);
        assert!(
            rows.iter()
                .any(|row| (row.command.as_str(), row.target.as_str())
                    == ("damage", "above_ceiling")),
            "flagged: {rows:?}"
        );
    }

    #[test]
    fn a_flagged_player_hurts_another_flagged_player_with_the_rolled_hit() {
        const PLAYER_2: u64 = 2;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget),
            "no PvP without the flag"
        );
        flag(&mut world, 1);
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget),
            "an unflagged target is no target"
        );
        flag(&mut world, PLAYER_2);
        let outcome = world
            .attack(&connection(1), PLAYER_2, LIGHT, NOW)
            .expect("a PvP hit");
        let AttackOutcome::Hit { amount, .. } = outcome else {
            panic!("a hit: {outcome:?}");
        };
        assert!(amount > 1, "the weapon's damage, not one point: {amount}");
        assert_eq!(
            health_of(&mut world, PLAYER_2).current(),
            TEST_PLAYER_HEALTH - amount
        );
        let messages = world.take_messages();
        let to = |who: u64| {
            messages
                .iter()
                .filter(|out| out.connection == connection(who))
                .count()
        };
        assert_eq!(to(1), 1, "the attacker gets its 2071");
        assert_eq!(to(PLAYER_2), 1, "the target gets its 3601");
        assert_eq!(
            world.attack(&connection(1), PLAYER_2, LIGHT, NOW + 1),
            Err(AttackRefusal::TooFast),
            "the attack interval applies"
        );
    }

    /// `C10A_Q6_KillPlayers` waits for game event `PlayerKill`: a flagged player's kill of a
    /// foe counts it for the killer, not for the one killed.
    #[test]
    fn a_player_s_kill_of_a_foe_is_the_killer_s_player_kill_event() {
        use crate::objectives::{TaskBook, TaskRow};
        use crate::player_content::{ObjectiveRow, QuestBook};
        const PLAYER_2: u64 = 2;
        const QUEST: &str = "C10A_Q6_Citadel";
        const KILLS: &str = "C10A_Q6_KillPlayers";
        const NEEDED: i64 = 3;
        /// Past the death's door delay, past the attack interval.
        const LATER_MS: u64 = 10_000;
        const TRIES: u64 = 4;
        let mut world = fight();
        join(&mut world, PLAYER_2, MOB_X + 3.0);
        let content = Arc::make_mut(&mut world.content);
        content.quests = QuestBook::build(
            [ObjectiveRow {
                id: QUEST.to_owned(),
                root: "root".to_owned(),
                ..ObjectiveRow::default()
            }],
            TaskBook::new(vec![
                TaskRow {
                    task_id: "root".to_owned(),
                    kind: "ConsecutiveTaskContainer".to_owned(),
                    sub_tasks: vec![KILLS.to_owned()],
                    ..TaskRow::default()
                },
                TaskRow {
                    task_id: KILLS.to_owned(),
                    kind: "TaskGameEvent".to_owned(),
                    kill_enemy_type: Some(PLAYER_KILL_EVENT.to_owned()),
                    target_qty: Some(NEEDED),
                    ..TaskRow::default()
                },
            ]),
        );
        for number in [1, PLAYER_2] {
            world.accept_quest(number, QUEST, None, NOW).expect("quest");
        }
        flag(&mut world, 1);
        flag(&mut world, PLAYER_2);
        let target = world.player_by_number(PLAYER_2).expect("player");
        let max = health_of(&mut world, PLAYER_2).max();
        world
            .world
            .get_mut::<Vitals>(target)
            .expect("vitals")
            .health = Health::at(1, max);
        let killed = (0..TRIES).any(|index| {
            matches!(
                world.attack(&connection(1), PLAYER_2, LIGHT, NOW + index * LATER_MS),
                Ok(AttackOutcome::Killed { .. })
            )
        });
        assert!(killed, "the foe died");
        let kills = |world: &SimWorld, number: u64| {
            world
                .quests_of_player(number)
                .iter()
                .find(|quest| quest.def.id == QUEST)
                .and_then(|quest| {
                    quest
                        .run
                        .progress()
                        .into_iter()
                        .find(|task| task.task == lowercase_crc32(&KILLS.to_lowercase()))
                })
                .map(|task| task.progress)
        };
        assert_eq!(kills(&world, 1), Some(1), "the killer's kill");
        assert_eq!(kills(&world, PLAYER_2), None, "no kill for the one killed");
    }

    #[test]
    fn a_refused_attack_sends_no_hit_message() {
        let mut world = fight();
        join(&mut world, 2, MOB_X + 4.5);
        assert_eq!(
            world.attack(&connection(2), mob(), LIGHT, NOW),
            Err(AttackRefusal::OutOfReach)
        );
        world.apply_hit(mob(), 9, LETHAL, 0, NOW);
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Err(AttackRefusal::TargetDead)
        );
        assert!(world.take_messages().is_empty());
    }

    /// A hit on a mob that takes no hits now (a boss in its intro) is refused as such, not as a
    /// hit on a dead mob (live 2026-12-19: the Lost Legacy boss's hits read `target_dead`).
    #[test]
    fn a_hit_on_an_invulnerable_mob_is_refused_as_invulnerable() {
        let mut world = fight();
        let untouchable = crate::mobs::Invulnerable {
            display_immune: false,
        };
        world.mobs.set_invulnerable(mob(), Some(untouchable));
        let refused = world.attack(&connection(1), mob(), LIGHT, NOW);
        assert_eq!(refused, Err(AttackRefusal::Invulnerable));
        assert_eq!(AttackRefusal::Invulnerable.reason(), "target_invulnerable");
        assert!(world.take_messages().is_empty());
        world.mobs.set_invulnerable(mob(), None);
        assert!(
            world
                .attack(&connection(1), mob(), LIGHT, NOW + INTERVAL_MS)
                .is_ok()
        );
    }

    #[test]
    fn a_dead_player_cannot_attack() {
        let mut world = fight();
        assert!(matches!(
            world.apply_hit(1, mob(), LETHAL, 0, NOW),
            Some(AttackOutcome::Killed { .. })
        ));
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Err(AttackRefusal::Dead)
        );
    }

    #[test]
    fn an_unknown_target_is_refused() {
        let mut world = fight();
        assert_eq!(
            world.attack(&connection(1), mob_entity(99), LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget)
        );
        assert_eq!(
            world.attack(&connection(7), mob(), LIGHT, NOW),
            Err(AttackRefusal::NotInWorld)
        );
    }

    #[test]
    fn a_returning_mob_is_refused() {
        // Past its leash the test tree walks home under `ResetAI` (as DistanceLeash).
        const PAST_LEASH_M: f32 = crate::mob_ai::test_support::TEST_LEASH_M + 5.0;
        let mut world = fight();
        world.mobs.get_mut(mob()).expect("mob").position.x += PAST_LEASH_M;
        join(&mut world, 2, MOB_X + PAST_LEASH_M + 1.0);
        tick(&mut world, NOW + TICK_MS);
        assert_eq!(world.mobs.state(mob()), Some(MobState::Return));
        assert_eq!(
            world.attack(&connection(2), mob(), LIGHT, NOW + TICK_MS),
            Err(AttackRefusal::Returning)
        );
    }

    #[test]
    fn an_attack_not_of_the_weapon_is_refused() {
        let mut world = fight();
        assert_eq!(
            world.attack(&connection(1), mob(), "Spoon_Attack", NOW),
            Err(AttackRefusal::NotWeaponAttack)
        );
    }

    #[test]
    fn an_attack_out_of_reach_is_refused() {
        let mut world = fight();
        join(&mut world, 2, MOB_X + 4.5);
        join(&mut world, 3, MOB_X + 3.9);
        assert_eq!(
            world.attack(&connection(2), mob(), LIGHT, NOW),
            Err(AttackRefusal::OutOfReach)
        );
        assert!(
            world.attack(&connection(3), mob(), LIGHT, NOW).is_ok(),
            "reach plus margin"
        );
    }

    #[test]
    fn attacks_faster_than_the_interval_are_refused() {
        let mut world = fight();
        assert!(world.attack(&connection(1), mob(), LIGHT, NOW).is_ok());
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW + INTERVAL_MS - 1),
            Err(AttackRefusal::TooFast)
        );
        assert!(
            world
                .attack(&connection(1), mob(), LIGHT, NOW + INTERVAL_MS)
                .is_ok()
        );
    }

    #[test]
    fn a_player_cannot_attack_a_player() {
        let mut world = fight();
        join(&mut world, 2, MOB_X + 1.0);
        assert_eq!(
            world.attack(&connection(1), 2, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget)
        );
        assert_eq!(
            world.attack(&connection(1), 1, LIGHT, NOW),
            Err(AttackRefusal::UnknownTarget)
        );
    }

    /// Player `number` hits the mob every interval from `from` until it dies; returns the time
    /// of the killing hit and the number of hits.
    fn kill(world: &mut SimWorld, number: u64, from: u64) -> (u64, u32) {
        let mut now = from;
        for hits in 1..=MOB_HEALTH {
            match world
                .attack(&connection(number), mob(), LIGHT, now)
                .expect("hit")
            {
                AttackOutcome::Killed { target } => {
                    assert_eq!(target, mob());
                    return (now, hits);
                }
                AttackOutcome::Hit { amount, .. } => assert_eq!(amount, SWORD_HIT),
                other => panic!("a hit on a local mob, not {other:?}"),
            }
            now += INTERVAL_MS;
        }
        panic!("the mob never died");
    }

    #[test]
    fn a_player_kills_a_mob_and_it_respawns() {
        let mut world = fight();
        let (killed_at, hits) = kill(&mut world, 1, NOW);
        assert_eq!(hits, MOB_HEALTH.div_ceil(SWORD_HIT));
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, killed_at + INTERVAL_MS),
            Err(AttackRefusal::TargetDead)
        );
        // the player stays beside it: the longest wait, then the next look at the dead mobs
        let due_at = killed_at + LONGEST_MOB_RESPAWN_MS;
        tick(&mut world, due_at - 1);
        assert!(mob_health(&mut world).is_dead());
        tick(&mut world, due_at.next_multiple_of(RESPAWN_LOOK_MS));
        assert_eq!(mob_health(&mut world).current(), MOB_HEALTH);
    }

    /// `OnExecuted` (18 rows): retail's `OnKill` perk effects came a median 139 ms after an own
    /// kill (7,983 of 9,253 within 1 s). The killing hit fires the row; the hits before do not.
    #[test]
    fn the_killing_hit_fires_the_executed_passives() {
        let mut world = fight();
        holding(&mut world, &[stamina_passive("on_executed")]);
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .stamina
            .blocked_hit(STAMINA_SPENT);
        let mut now = NOW;
        while mob_health(&mut world).current() > SWORD_HIT {
            let before = player_stamina(&mut world, 1);
            world
                .attack(&connection(1), mob(), LIGHT, now)
                .expect("hit");
            assert!(
                (player_stamina(&mut world, 1) - before).abs() < 1e-3,
                "no kill yet"
            );
            now += INTERVAL_MS;
        }
        let before = player_stamina(&mut world, 1);
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, now),
            Ok(AttackOutcome::Killed { target: mob() })
        );
        #[allow(clippy::cast_precision_loss, reason = "ten points")]
        let back = STAMINA_POINTS as f32;
        assert!((player_stamina(&mut world, 1) - before - back).abs() < 1e-3);
    }

    #[test]
    fn hits_on_a_dying_mob_kill_it_once() {
        let mut world = fight();
        join(&mut world, 2, MOB_X - 2.0);
        let mut now = NOW;
        while mob_health(&mut world).current() > SWORD_HIT {
            world
                .attack(&connection(1), mob(), LIGHT, now)
                .expect("hit");
            now += INTERVAL_MS;
        }
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, now),
            Ok(AttackOutcome::Killed { target: mob() })
        );
        assert_eq!(
            world.attack(&connection(2), mob(), LIGHT, now),
            Err(AttackRefusal::TargetDead)
        );
        assert_eq!(
            world.apply_hit(mob(), 2, SWORD_HIT, 0, now),
            None,
            "a late remote hit too"
        );
    }

    #[test]
    fn a_mob_kills_a_player_who_then_respawns_at_a_respawn_point_not_where_it_died() {
        let mut world = fight();
        set_respawn_points(
            &mut world,
            &[(NEAR_POINT, NEAR_PLACE), (CHOSEN_POINT, CHOSEN_PLACE)],
        );
        let mut deaths = Vec::new();
        let mut now = NOW;
        while deaths.is_empty() && now < NOW + 60_000 {
            deaths = tick(&mut world, now).deaths;
            now += TICK_MS;
        }
        assert_eq!(deaths.len(), 1, "killed once");
        assert_eq!(deaths[0].connection, connection(1));
        assert_eq!(deaths[0].position.x, MOB_X + 2.0, "saved where it died");
        let died_at = now - TICK_MS;
        let later = died_at + LONG_AFTER_MS;
        tick(&mut world, later);
        assert!(
            health_of(&mut world, 1).is_dead(),
            "no respawn without a request"
        );
        // The client named no point: the known respawn point nearest the death.
        let at = world
            .request_respawn(&connection(1), None, later)
            .expect("respawn");
        assert_eq!(health_of(&mut world, 1).current(), TEST_PLAYER_HEALTH);
        let entity = world.player_by_number(1).expect("player");
        let body = world.world.get::<Body>(entity).expect("body");
        assert_eq!(body.motion.position(), at);
        assert_eq!([at.x, at.y, at.z], NEAR_PLACE, "not where it died");
        assert!(world.world.get::<Player>(entity).expect("player").moved);
    }

    /// Two made-up respawn points: one near the fight, one out of its reach.
    const NEAR_POINT: u64 = 0x5e5b_0001;
    const NEAR_PLACE: [f32; 3] = [MOB_X + 200.0, 50.0, 40.0];
    const CHOSEN_POINT: u64 = 0x5e5b_0002;
    const CHOSEN_PLACE: [f32; 3] = [MOB_X + 4.0 * RESPAWN_REACH_M, 800.0, 50.0];

    /// Gives the level of `world` the respawn points `points`.
    fn set_respawn_points(world: &mut SimWorld, points: &[(u64, [f32; 3])]) {
        let mut content = (*world.content).clone();
        content.travel = respawn_rules(points);
        world.content = Arc::new(content);
    }

    #[test]
    fn a_respawn_goes_to_the_point_the_client_chose() {
        /// Where the player died: within the reach of the point.
        const OFF_POINT_M: f32 = RESPAWN_REACH_M - 100.0;
        let mut world = dead_fight();
        set_respawn_points(&mut world, &[(CHOSEN_POINT, CHOSEN_PLACE)]);
        let [x, y, z] = CHOSEN_PLACE;
        let entity = world.player_by_number(1).expect("player");
        let died_at = Position {
            x: x + OFF_POINT_M,
            y,
            z,
        };
        world.place_player(entity, died_at, None, Placement::Stand, NOW);
        let at = world
            .request_respawn(&connection(1), Some(CHOSEN_POINT), NOW + MIN_RESPAWN_MS)
            .expect("respawn");
        assert_eq!([at.x, at.y, at.z], [x, y, z]);
    }

    #[test]
    fn a_respawn_point_far_from_the_death_place_is_not_taken() {
        let mut world = dead_fight();
        set_respawn_points(
            &mut world,
            &[(NEAR_POINT, NEAR_PLACE), (CHOSEN_POINT, CHOSEN_PLACE)],
        );
        let entity = world.player_by_number(1).expect("player");
        let died_at = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position();
        let [x, y, _] = CHOSEN_PLACE;
        assert!(
            died_at.horizontal_distance(Position { x, y, z: died_at.z }) > RESPAWN_REACH_M,
            "the test's death place is far from the point"
        );
        let at = world
            .request_respawn(&connection(1), Some(CHOSEN_POINT), NOW + MIN_RESPAWN_MS)
            .expect("respawn");
        assert_eq!(
            [at.x, at.y, at.z],
            NEAR_PLACE,
            "the point nearest the death instead"
        );
        assert!(
            world.take_audit_rows(NOW + MIN_RESPAWN_MS).is_empty(),
            "one try is no flag"
        );
    }

    /// [`dead_fight`] with player 1 dead at `died_at` on the Windsward beach, its first quest
    /// `06_GetOffBeach` taken; the level's one respawn point is an outpost inland.
    fn dead_on_windsward(died_at: Position) -> SimWorld {
        /// Made up, like the report's: farther from the beach than its watchtower.
        const INLAND: [f32; 3] = [10_000.0, 3_200.0, 170.0];
        let mut world = dead_fight();
        set_respawn_points(&mut world, &[(NEAR_POINT, INLAND)]);
        let entity = world.player_by_number(1).expect("player");
        world.place_player(entity, died_at, None, Placement::Stand, NOW);
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .done_quests
            .push(StartBeach::Windsward.objective().to_owned());
        world
    }

    /// A discord report: a new character died by the Windsward wreck, near the beach start
    /// (9625.99, 2310.47), and came back at an open-world point 970 m away. Its own respawn list holds its beach's watchtower (home point kind 8, the client's
    /// `StartingBeach` respawn type), which is nearer.
    #[test]
    fn a_new_character_dead_on_its_beach_respawns_at_the_beach_watchtower() {
        let died_at = StartBeach::Windsward.start();
        let mut world = dead_on_windsward(died_at);
        let at = world
            .request_respawn(&connection(1), None, NOW + MIN_RESPAWN_MS)
            .expect("respawn");
        assert_eq!([at.x, at.y, at.z], StartBeach::Windsward.home_position());

        let mut world = dead_on_windsward(died_at);
        let at = world
            .request_respawn(
                &connection(1),
                Some(StartBeach::Windsward.home_entity()),
                NOW + MIN_RESPAWN_MS,
            )
            .expect("respawn");
        assert_eq!(
            [at.x, at.y, at.z],
            StartBeach::Windsward.home_position(),
            "the watchtower the client chose"
        );
    }

    #[test]
    fn a_dead_player_cannot_move() {
        let mut world = fight();
        world.apply_hit(1, mob(), LETHAL, 0, NOW);
        let next = Position {
            x: MOB_X + 2.5,
            y: 10.0,
            z: 50.0,
        };
        assert_eq!(
            world.move_to(&connection(1), next, NOW + 100),
            Err(MoveError::Dead)
        );
    }

    #[test]
    fn a_mob_keeps_its_dead_target_until_the_player_lives_again() {
        let mut world = fight();
        world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("hit");
        tick(&mut world, NOW + TICK_MS);
        assert_eq!(world.mobs.target(mob()), Some(1), "its attacker");
        world.apply_hit(1, mob(), LETHAL, 0, NOW + TICK_MS);
        tick(&mut world, NOW + 2 * TICK_MS);
        assert_eq!(world.mobs.target(mob()), Some(1), "there is nobody else");
        assert_eq!(
            world.apply_hit(1, mob(), LETHAL, 0, NOW + 2 * TICK_MS),
            None
        );
        let back = NOW + TICK_MS + MIN_RESPAWN_MS;
        world
            .request_respawn(&connection(1), None, back)
            .expect("respawn");
        assert_eq!(world.mobs.target(mob()), None);
    }

    #[test]
    fn a_mob_lets_a_dead_player_go_who_never_comes_back() {
        const FAR_M: f32 = CELL_M / 4.0;
        let died_ms = NOW + TICK_MS;
        let fallen = || {
            let mut world = fight();
            world
                .attack(&connection(1), mob(), LIGHT, NOW)
                .expect("hit");
            tick(&mut world, died_ms);
            world.apply_hit(1, mob(), LETHAL, 0, died_ms);
            tick(&mut world, died_ms + TICK_MS);
            assert_eq!(world.mobs.target(mob()), Some(1), "there is nobody else");
            world
        };

        let mut moved = fallen();
        let entity = moved.player_by_number(1).expect("player");
        let far = Position {
            x: MOB_X + FAR_M,
            y: 10.0,
            z: 50.0,
        };
        moved.place_player(entity, far, None, Placement::Stand, died_ms + TICK_MS);
        tick(&mut moved, died_ms + 2 * TICK_MS);
        assert_eq!(moved.mobs.target(mob()), None, "moved away");

        let mut left = fallen();
        left.leave(&connection(1));
        for step in 0..3 {
            let now_ms = died_ms + 2 * TICK_MS + crate::world::LINGER_MS + step * TICK_MS;
            tick(&mut left, now_ms);
        }
        assert!(left.player_by_number(1).is_none());
        assert_eq!(left.mobs.target(mob()), None, "its client is gone");
    }

    #[test]
    fn a_death_is_saved_at_once() {
        let mut world = fight();
        world.apply_hit(1, mob(), LETHAL, 0, NOW);
        let deaths = tick(&mut world, NOW + TICK_MS).deaths;
        assert_eq!(deaths.len(), 1);
        assert_eq!(deaths[0].connection, connection(1));
        assert!(
            tick(&mut world, NOW + 2 * TICK_MS).deaths.is_empty(),
            "once"
        );
    }

    fn sim_b() -> BusId {
        slot("sim-b").id
    }

    /// A mob ghost of sim-b at `x`.
    fn mob_ghost(x: f32, health: u32, returning: bool) -> Ghost {
        Ghost {
            entity: mob(),
            position: Point {
                x,
                y: 10.0,
                z: 50.0,
            },
            mob: Some(MobGhost {
                health,
                max_health: MOB_HEALTH,
                health_multiplier: PLAIN_STAT_MULTIPLIER,
                returning,
                vitals_id: 0,
                category_id: 0,
                level: 0,
                asset: None,
                target: None,
            }),
            player: None,
        }
    }

    /// A world of sim-a with player 1 just west of the border.
    fn border() -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, BORDER_X - 1.5);
        world
    }

    #[test]
    fn an_attack_on_a_ghost_goes_to_its_owner() {
        let mut world = border();
        world.set_ghosts(
            &sim_b(),
            vec![mob_ghost(BORDER_X + 1.0, MOB_HEALTH, false)],
            NOW,
        );
        let outcome = world
            .attack(&connection(1), mob(), LIGHT, NOW)
            .expect("remote hit");
        let AttackOutcome::Remote(remote) = outcome else {
            panic!("not remote: {outcome:?}");
        };
        assert_eq!(remote.owner, sim_b());
        assert_eq!((remote.hit.target, remote.hit.attacker), (mob(), 1));
        assert_eq!(remote.hit.amount, SWORD_HIT);
        assert_eq!(remote.hit.attacker_sim, slot("sim-a").id);
    }

    #[test]
    fn a_ghost_mob_is_checked_like_a_local_one() {
        let mut world = border();
        world.set_ghosts(
            &sim_b(),
            vec![mob_ghost(BORDER_X + 1.0, MOB_HEALTH, true)],
            NOW,
        );
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Err(AttackRefusal::Returning)
        );
        world.set_ghosts(&sim_b(), vec![mob_ghost(BORDER_X + 1.0, 0, false)], NOW);
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Err(AttackRefusal::TargetDead)
        );
        world.set_ghosts(
            &sim_b(),
            vec![mob_ghost(BORDER_X + 9.0, MOB_HEALTH, false)],
            NOW,
        );
        assert_eq!(
            world.attack(&connection(1), mob(), LIGHT, NOW),
            Err(AttackRefusal::OutOfReach)
        );
    }

    #[test]
    fn a_mob_hits_a_ghost_player_through_its_sim() {
        /// The coefficient of the test mob's damage row: a ghost player takes it too.
        const ROW_FACTOR: f64 = 3.0;
        let mut world = world_with_spawns(vec![test_spawn(BORDER_X - 1.0)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        let mut source = crate::combat::test_support::test_source();
        for row in &mut source.attacks {
            if row.damage_id == crate::mob_ai::test_support::TEST_MOB_ROW {
                row.coefficient = ROW_FACTOR;
            }
        }
        world.combat.data = Arc::new(test_data_of(source));
        let player = Ghost {
            entity: 9,
            position: Point {
                x: BORDER_X + 1.0,
                y: 10.0,
                z: 50.0,
            },
            mob: None,
            player: None,
        };
        // The test tree's damage window comes this long into its attack.
        let window_ticks = (crate::mob_ai::test_support::TEST_HIT_S * 1000.0) as u64 / TICK_MS + 2;
        let mut remote = None;
        for tick_number in 0..window_ticks {
            let now = NOW + tick_number * TICK_MS;
            world.set_ghosts(&sim_b(), vec![player.clone()], now);
            remote = tick(&mut world, now)
                .mob_hits
                .into_iter()
                .find_map(|outcome| match outcome {
                    AttackOutcome::Remote(remote) => Some(remote),
                    _ => None,
                });
            if remote.is_some() {
                break;
            }
        }
        let remote = remote.expect("the mob hit the ghost player");
        assert_eq!(remote.owner, sim_b());
        assert_eq!((remote.hit.target, remote.hit.attacker), (9, mob()));
        let share = world.worn_armor_share(9, mob(), DamageCategory::Physical);
        let unscaled = (crate::combat::test_support::TEST_LEVEL_DAMAGE * (1.0 - share)).round();
        assert_eq!(
            f64::from(remote.hit.amount),
            (unscaled * ROW_FACTOR).round(),
            "the same hit as on a player of this sim"
        );
    }

    #[test]
    fn a_hit_for_a_mob_of_a_lost_cell_is_dropped() {
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.set_table(&table(&["sim-b", "sim-a"])).expect("table");
        assert_eq!(world.apply_hit(mob(), 1, SWORD_HIT, 0, NOW), None);
    }

    #[test]
    fn a_hit_on_a_dead_mob_is_dropped() {
        let mut world = fight();
        world.apply_hit(mob(), 1, LETHAL, 0, NOW);
        assert_eq!(world.apply_hit(mob(), 1, SWORD_HIT, 0, NOW), None);
    }

    /// Ground at one height everywhere.
    struct Flat;

    impl nw_sim_core::Ground for Flat {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(STRESS_HEIGHT)
        }
    }

    const STRESS_HEIGHT: f32 = 50.0;
    const STRESS_FIGHTS: u32 = 1000;
    /// Fights along one row, this far apart: a mob sees the players of its neighbours too.
    const STRESS_SPACING_M: f32 = 14.0;
    const STRESS_TICKS: u64 = 1800;
    const STRESS_THREADS: usize = 4;
    const STRESS_MOB_RESPAWN_MS: u64 = 5_000;
    const STRESS_VISIBLE: usize = 47;
    const ONE_TICK_MS: f64 = 33.0;
    const P99: f64 = 0.99;

    /// M6-A spec section 12.2: run with
    /// `cargo test --release -p sim fight_stress -- --ignored --nocapture`.
    #[test]
    #[ignore = "release-mode stress test of the M6-A exit"]
    fn fight_stress_keeps_ticks_under_one_tick() {
        let mut combat = test_combat();
        combat.mob_respawn_ms = STRESS_MOB_RESPAWN_MS;
        let x_of = |fight: u32| STRESS_SPACING_M * (1.0 + fight as f32);
        combat.spawns = (0..STRESS_FIGHTS)
            .map(|fight| test_spawn(x_of(fight)))
            .collect();
        let mut world = SimWorld::new(
            WorldSettings {
                tick_threads: STRESS_THREADS,
                ..crate::world::tests::settings(STRESS_VISIBLE, STRESS_FIGHTS * 2)
            },
            crate::login::WorldIds::random(0).expect("ids"),
            std::sync::Arc::new(Flat),
            slot("sim-a"),
            combat,
            std::sync::Arc::default(),
        );
        world.set_table(&table(&["sim-a"])).expect("table");
        for fight in 0..STRESS_FIGHTS {
            join(&mut world, u64::from(fight) + 1, x_of(fight) + 2.0);
        }
        let mut next_attack = vec![NOW; STRESS_FIGHTS as usize];
        let mut times: Vec<f64> = Vec::new();
        let (mut hits, mut kills, mut respawns) = (0_u64, 0_u64, 0_u64);
        for tick_number in 0..STRESS_TICKS {
            let now = NOW + tick_number * TICK_MS;
            let started = std::time::Instant::now();
            for fight in 0..STRESS_FIGHTS {
                if next_attack[fight as usize] > now {
                    continue;
                }
                next_attack[fight as usize] = now + INTERVAL_MS;
                let attacker = connection(u64::from(fight) + 1);
                match world.attack(&attacker, mob_entity(fight), LIGHT, now) {
                    Ok(AttackOutcome::Killed { .. }) => kills += 1,
                    Ok(_) => hits += 1,
                    Err(AttackRefusal::Dead) => {
                        respawns += u64::from(world.request_respawn(&attacker, None, now).is_ok());
                    }
                    Err(_) => {}
                }
            }
            world.tick(now, 0).expect("tick");
            world.take_messages();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        let (p50, p99, max) = (at(0.5), at(P99), times[times.len() - 1]);
        println!(
            "fight stress: {STRESS_FIGHTS} fights, {STRESS_TICKS} ticks, {hits} hits, {kills} kills, {respawns} respawns; tick ms p50 {p50:.2}, p99 {p99:.2}, max {max:.2}"
        );
        assert!(kills > 0, "mobs died and respawned");
        assert!(p99 < ONE_TICK_MS, "tick p99 {p99:.2} ms");
    }

    #[test]
    fn a_dead_player_is_not_handed_off() {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, BORDER_X + 50.0);
        world.apply_hit(1, mob(), LETHAL, 0, NOW);
        assert!(
            tick(&mut world, NOW).handoffs.is_empty(),
            "it stays until its respawn"
        );
        world
            .request_respawn(&connection(1), None, NOW + MIN_RESPAWN_MS)
            .expect("respawn");
        // The respawn is a server move of three states. The handoff waits until that move
        // has gone out. The nearest known point is still past this sim's margin.
        /// The spawn card can take the first tick, then the move is three states.
        const SERVER_MOVE_TICKS: u64 = 4;
        let respawned = NOW + MIN_RESPAWN_MS;
        assert!(
            tick(&mut world, respawned).handoffs.is_empty(),
            "the server move goes before the handoff"
        );
        let mut handed_off = 0;
        for step in 1..=SERVER_MOVE_TICKS {
            handed_off = tick(&mut world, respawned + step).handoffs.len();
        }
        assert_eq!(handed_off, 1);
    }

    #[test]
    fn a_hit_on_a_frozen_player_is_dropped() {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, BORDER_X + 50.0);
        let offer = tick(&mut world, NOW).handoffs[0].offer.clone();
        assert_eq!(
            world.apply_hit(1, mob(), LETHAL, 0, NOW),
            None,
            "the offer has its health"
        );
        assert_eq!(health_of(&mut world, 1).current(), offer.health);
    }

    /// a dead player stays a ghost, so the mob next door keeps it as a mob here does. it gets no
    /// hit, and the mob lets go once it is gone or lives again
    #[test]
    fn a_mob_next_door_keeps_a_dead_ghost_until_it_is_gone_or_lives_again() {
        /// Many ticks of a mob.
        const STEPS: u64 = 60;
        let mut here = world_with_spawns(Vec::new());
        here.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut here, 1, BORDER_X - 1.0);
        let ghosts_at = |world: &mut SimWorld, now_ms| tick(world, now_ms).ghosts[0].1.clone();
        let alive = ghosts_at(&mut here, NOW);
        here.apply_hit(1, mob(), LETHAL, 0, NOW);
        let dead = ghosts_at(&mut here, NOW + TICK_MS);
        let life = |ghosts: &[Ghost]| ghosts[0].player.as_ref().map(|player| player.health > 0);
        assert_eq!((life(&alive), life(&dead)), (Some(true), Some(false)));

        let next_door = || {
            let mut world = world_with_spawns(vec![test_spawn(BORDER_X - 3.0)]);
            world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
            world
        };
        let owner = sim_b();
        let step = |world: &mut SimWorld, ghosts: &[Ghost], from: u64| {
            let mut hits = 0;
            for now_ms in (from..).step_by(TICK_MS as usize).take(STEPS as usize) {
                world.set_ghosts(&owner, ghosts.to_vec(), now_ms);
                hits += tick(world, now_ms).mob_hits.len();
            }
            hits
        };
        let after = |steps: u64| NOW + steps * STEPS * TICK_MS;
        let fallen = || {
            let mut world = next_door();
            assert!(step(&mut world, &alive, after(0)) > 0, "it fights");
            assert_eq!(step(&mut world, &dead, after(1)), 0, "no hit on the dead");
            assert_eq!(world.mobs.target(mob()), Some(1), "nobody else is there");
            world
        };
        let mut world = fallen();
        step(&mut world, &[], after(2));
        assert_eq!(world.mobs.target(mob()), None, "gone");

        let mut world = fallen();
        let far = Ghost {
            position: Point {
                x: BORDER_X - 60.0,
                ..alive[0].position
            },
            ..alive[0].clone()
        };
        step(&mut world, &[far], after(2));
        assert_eq!(world.mobs.target(mob()), None, "alive again, far away");
    }

    #[test]
    fn a_handoff_keeps_the_players_health() {
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, BORDER_X + 50.0);
        world.apply_hit(1, mob(), SWORD_HIT, 0, NOW);
        let offer = tick(&mut world, NOW).handoffs[0].offer.clone();
        assert_eq!(offer.health, TEST_PLAYER_HEALTH - SWORD_HIT);
        let mut next = world_with_spawns(Vec::new());
        next.take(&offer, NOW, SERVER_TIME).expect("take");
        assert_eq!(
            health_of(&mut next, 1).current(),
            TEST_PLAYER_HEALTH - SWORD_HIT
        );
    }

    #[test]
    fn food_in_the_quick_slot_is_eaten_as_from_the_bag() {
        // Live 2026-10-29: the light ration (`FoodHealthRecoveryT1`, `MannequinTag` `Eat`, no
        // heal) in quick slot 1 gave no buff and stayed. Here flint stands in for the food.
        use nw_content::item_rules::{
            ConsumableRow, EffectRow, ItemRuleRow, ItemRuleSource, ItemRules,
        };
        const FOOD: &str = gear::tests::FLINT;
        const RATIONS: u32 = 2;
        let mut world = fight_at(MOB_X);
        Arc::make_mut(&mut world.content).item_rules = ItemRules::build(ItemRuleSource {
            items: vec![ItemRuleRow {
                item_id: FOOD.to_owned(),
                stats_ref: None,
                consume_on_use: true,
                not_droppable: false,
                nonremovable: false,
            }],
            consumables: vec![ConsumableRow {
                id: FOOD.to_owned(),
                add_status_effects: Some("FoodRecoveryT1".to_owned()),
                potency: Some(1.0),
                duration_override_s: Some(0.0),
                cooldown_id: None,
                cooldown_s: None,
                disabled_in_combat: false,
                use_tag: Some("Eat".to_owned()),
                mount_only: false,
                required_inactive_limit: None,
                remove_categories: None,
            }],
            effects: vec![EffectRow {
                status_id: "FoodRecoveryT1".to_owned(),
                base_duration_s: Some(1_200.0),
                tick_s: Some(2.0),
                delay_s: None,
                health: Some(10.0),
                health_share: Some(0.0),
                stamina: None,
                remove_on_death: true,
                has_fx: false,
            }],
        });
        let kits = gear::tests::kits();
        let mut gear = Gear::starter(&kits, gear::tests::CHARACTER, Some(gear::tests::BACKSTORY))
            .expect("gear");
        gear.renew(
            kits.item(FOOD).expect("food"),
            (RATIONS, slot::QUICK_SLOT_1),
            0,
            ItemReason::GmGive,
        );
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").gear = Some(gear);
        world.drink(1, slot::QUICK_SLOT_1, NOW, SERVER_TIME);
        let rations: u32 = world
            .world
            .get::<Player>(entity)
            .and_then(|player| player.gear.as_ref())
            .map(Gear::carried)
            .unwrap_or_default()
            .iter()
            .filter(|stack| stack.item_id == FOOD)
            .map(|stack| stack.quantity)
            .sum();
        assert_eq!(rations, RATIONS - 1, "one ration eaten");
    }

    /// The test potions in quick slot 1 of player 1.
    const POTIONS: u32 = 2;

    /// A fight whose player 1 has [`POTIONS`] healing potions in quick slot 1, their class
    /// `disabled` or not.
    fn potion_world(disabled: bool) -> (SimWorld, Entity) {
        const HEAL_EFFECT: &str = "TestHeal";
        let mut source = crate::combat::test_support::test_source();
        source.consumables.push(nw_content::combat::ConsumableRow {
            id: gear::tests::POTION.to_owned(),
            cooldown_s: 1,
            cooldown_id: gear::tests::POTION.to_owned(),
            status_effects: HEAL_EFFECT.to_owned(),
            use_tag: String::new(),
        });
        source.heals.push((HEAL_EFFECT.to_owned(), 1.0, 0.0));
        let mut world = fight_at(MOB_X);
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        );
        if disabled {
            Arc::make_mut(&mut world.content)
                .disabled_items
                .insert(gear::tests::POTION.to_lowercase());
        }
        let kits = gear::tests::kits();
        let mut gear = Gear::starter(&kits, gear::tests::CHARACTER, Some(gear::tests::BACKSTORY))
            .expect("gear");
        gear.renew(
            kits.item(gear::tests::POTION).expect("potion"),
            (POTIONS, slot::QUICK_SLOT_1),
            0,
            ItemReason::GmGive,
        );
        let entity = world.by_connection[&connection(1)];
        world.world.get_mut::<Player>(entity).expect("player").gear = Some(gear);
        (world, entity)
    }

    #[test]
    fn a_potion_of_a_disabled_class_is_not_drunk() {
        for (disabled, left) in [(false, POTIONS - 1), (true, POTIONS)] {
            let (mut world, entity) = potion_world(disabled);
            world.drink(1, slot::QUICK_SLOT_1, NOW, SERVER_TIME);
            let potions: u32 = world
                .world
                .get::<Player>(entity)
                .and_then(|player| player.gear.as_ref())
                .map(Gear::carried)
                .unwrap_or_default()
                .iter()
                .filter(|stack| stack.item_id == gear::tests::POTION)
                .map(|stack| stack.quantity)
                .sum();
            assert_eq!(potions, left, "disabled: {disabled}");
        }
    }

    /// Retail `newchar-linux-2026-09-12`: the potion's 608 at 517.215 s, the health 548.35 to
    /// 865.59 at 517.231 s, and no 4298 in the whole ledger.
    #[test]
    fn a_drunk_potion_heals_with_its_visual_script_and_no_heal_number() {
        const HURT: u32 = 500;
        let (mut world, entity) = potion_world(false);
        let health = |world: &SimWorld| {
            world
                .world
                .get::<Vitals>(entity)
                .expect("vitals")
                .health
                .current()
        };
        let max = health(&world);
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .health
            .take(HURT);
        let _ = world.take_messages();
        world.drink(1, slot::QUICK_SLOT_1, NOW, SERVER_TIME);
        assert!(health(&world) > max - HURT, "healed");
        let messages = messages_to(&world.take_messages(), 1);
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, ServerMessage::AdjustFxScripts(_)))
        );
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, ServerMessage::OnHealed(_))),
            "no heal number"
        );
    }
}
