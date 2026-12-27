// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player attack table (`combat/player-attacks.json`, made by `content-tool player-attacks`
//! from the game paks; combat audit, 2026-09-18).
//!
//! A player's weapon puts its `MannequinTag` tags on the character (its stance). The stance picks
//! the Mannequin fragments of the basic attacks: `Attack_Start_Charge` starts at the attack key's
//! press and holds the transitions to the light attack (the key let go), the heavy attack (let
//! go after the heavy hold) and the charged attack (held to the end of the charge). Each attack's
//! fragment holds when it hits: a melee attack's `CAGE-Damage` window, a ranged
//! attack's `CAGE-RangedAttack`, a magic attack's `CAGE-CastSpell` (the projectile of its
//! `SpellData` row). The ranged attack database (`rangedattackdatabase.radb`) gives a
//! projectile's range and radius, its slice how it flies. When an attack starts, how it moves its
//! player and when it goes on to the next is the player's script's (`player_script`), not here.
//!
//! Melee shapes (build 25810808, 2026-09-18): each `CAGE-Damage` clip casts its shape on the
//! weapon (the attach database's clips play in the weapon's context): the weapon's joint, its
//! offset and rotation, sampled at each clip frame of the attack's animation over the clip's
//! window, as a transform in the character's root (`Xform`) space ([`MeleeShape`]). Combos: the
//! later charge actions that an attack's `CAGE-Transition*` clips lead to are the steps of the
//! stance's chain ([`ChargeStep`]). A stance tag that a status effect sets (`SetMannequinTag` of an
//! action active while the effect is on, `GenericTagA` for `Greatsword_Stance_Offense`) gives a
//! variant of the stance ([`Stance::variants`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nw_formats::mannequin::Condition;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::Rigid;
use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, PLAYER_ATTACKS, write_atomic};
use crate::player_abilities::{FormNumber, SpellRow};

/// The separator of a weapon row's `MannequinTag` cell (`2H_Melee,GreatSword`).
const MANNEQUIN_TAG_SEPARATOR: char = ',';
/// The separator of a stance's tags in its key text.
const KEY_SEPARATOR: &str = "+";
/// Milliseconds per second.
const MS_PER_SECOND: f32 = 1_000.0;
/// Half, for the distance of a constant acceleration.
const HALF: f32 = 0.5;

/// The tags of a weapon row's `MannequinTag` cell, trimmed, in order.
pub fn stance_tags(mannequin_tag: &str) -> Vec<String> {
    mannequin_tag
        .split(MANNEQUIN_TAG_SEPARATOR)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The Mannequin tags the items in the hands give, each once, in order: the main hand's `tags`,
/// then the off hand's `off_hand` tags (its `MannequinTag` and `OffHandMannequinTag` tags).
/// The Mannequin of a creature (the undead hunter's torch: `Torch_OH`) and of a player (a
/// shield: `Shield_OH`, a tower shield's `TowerShield`; the block sequences
/// `Block_UpperBody_Shield_OH` and `..._TowerShield` of build 25810808 need them) takes both.
pub fn hand_tags<'a>(
    tags: impl IntoIterator<Item = &'a String>,
    off_hand: impl IntoIterator<Item = &'a String>,
) -> Vec<String> {
    let mut held: Vec<String> = Vec::new();
    for tag in tags.into_iter().chain(off_hand) {
        if !held.contains(tag) {
            held.push(tag.clone());
        }
    }
    held
}

/// The key of the stance of a weapon whose `MannequinTag` cell is `mannequin_tag`: the CRC-32 of
/// its tags, lower case, sorted, joined by `+` (the tags of the empty cell: no weapon).
pub fn stance_key(mannequin_tag: &str) -> u32 {
    let mut tags: Vec<String> = stance_tags(mannequin_tag)
        .into_iter()
        .map(|tag| tag.to_lowercase())
        .collect();
    tags.sort();
    lowercase_crc32(&tags.join(KEY_SEPARATOR))
}

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerAttacksError {
    /// The file cannot be read or written.
    #[error("player attack table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("player attack table: {0}")]
    Json(#[from] serde_json::Error),
    /// The file has the form of another version.
    #[error(
        "player attack table: form {found} in place of {TABLE_VERSION}: run `content-tool \
         player-attacks`"
    )]
    Version {
        /// The number of its form; 0 for a file with none.
        found: u32,
    },
}

/// The number of the table's form. Form 1 holds the name of each shot ([`HitCase::shot_name`]);
/// the files before it were a bare list.
const TABLE_VERSION: u32 = 1;

/// The table file.
#[derive(Serialize, Deserialize)]
struct TableFile<S> {
    /// The number of its form (`TABLE_VERSION`).
    version: u32,
    stances: S,
}

/// How a projectile flies (its slice's projectile component, Observed fields).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Flight {
    /// `m_baseSpeed`: its speed when it leaves the weapon.
    pub base_speed_mps: f32,
    /// `m_extraSpeed`: the speed it gains...
    pub extra_speed_mps: f32,
    /// ...over `m_timeForMaxSpeed` (Inferred: evenly).
    pub time_for_max_speed_s: f32,
    /// The downward part of `m_accel` (Inferred: gravity).
    pub gravity_mps2: f32,
    /// `m_flyingLifetime`: how long it flies before it is gone.
    pub lifetime_s: f32,
    /// Where it leaves the shooter, when its ranged attack fires from the character
    /// ([`ShotLaunch`]); `None`: from the middle of the shooter's body. Always written: the AI
    /// data file holds flights in a postcard body, which has no field names.
    #[serde(default)]
    pub launch: Option<ShotLaunch>,
}

/// Where a projectile leaves its shooter when its ranged attack sets
/// `m_fireFromCharacterOffset`: the attack's `m_characterOffset` from the shooter's place, turned
/// with its look, and its line raised by `m_projectileFireAngleOffsetPitchDeg`. Observed (the
/// projectiles of the own player in 1252 retail ledgers): the spawns of 22 such player attacks
/// stand at their offset (median within 0.02 m up and to the side), the Sticky Bomb's
/// (`Musket/StickyBomb`, 18 throws) at 0.40 m right, 0.11 m ahead and 1.73 m up, its velocity
/// 9.5 degrees above the look for a 10 degree offset.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShotLaunch {
    /// `m_characterOffset`: right, ahead and up of the shooter's place along its look, m.
    pub offset_m: [f32; 3],
    /// `m_projectileFireAngleOffsetPitchDeg`: how far its line climbs above the aim, degrees.
    pub pitch_deg: f32,
}

/// The bounce of a ranged attack: `m_bounceCountMax` above 0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounce {
    /// `m_bounceCountMax`
    pub count: u32,
    /// `m_bounceFrictionPerpendicular`: the share of the speed across the surface it keeps,
    /// turned back
    pub perpendicular: f32,
    /// `m_bounceFrictionParallel`: the share of the speed along the surface it keeps
    pub parallel: f32,
}

/// how a shot loses damage over distance: the three cells of its row in the client's
/// `rangedattackdatabase.radb`, read by `content-tool player-attacks`. Observed (retail bow shots
/// at mobs): straight from `m_projectileDamageFalloffDist`, and the second cell is the length of
/// the fall, not its end. of 58 shots over 32 m 42 to 43 fit the bow's 30 and 80 over the way
/// through the air
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DamageFalloff {
    /// `m_projectileDamageFalloffDist`: full damage up to here, m
    pub start_m: f32,
    /// `m_distForProjectileDamageFalloffMax`: over how far it falls, m
    pub length_m: f32,
    /// `m_projectileDamageMaxFalloff`: the share it loses at the end of the fall
    pub most: f32,
}

impl DamageFalloff {
    /// the share of its damage a shot keeps that hits `distance_m` away
    pub fn kept(&self, distance_m: f32) -> f32 {
        if self.length_m <= 0.0 {
            return 1.0;
        }
        let fallen = ((distance_m - self.start_m) / self.length_m).clamp(0.0, 1.0);
        (1.0 - self.most * fallen).clamp(0.0, 1.0)
    }
}

impl Flight {
    /// How far it flies in `time_s`.
    pub fn distance_at(&self, time_s: f32) -> f32 {
        let ramp_s = time_s.min(self.time_for_max_speed_s);
        let ramp_share = if self.time_for_max_speed_s > 0.0 {
            ramp_s / self.time_for_max_speed_s
        } else {
            1.0
        };
        let ramp = self.base_speed_mps * ramp_s + HALF * self.extra_speed_mps * ramp_share * ramp_s;
        let after_s = (time_s - ramp_s).max(0.0);
        ramp + (self.base_speed_mps + self.extra_speed_mps) * after_s
    }

    /// How long it takes to fly `distance_m`; `None` when it is gone before.
    pub fn time_to(&self, distance_m: f32) -> Option<f32> {
        if self.distance_at(self.lifetime_s) < distance_m {
            return None;
        }
        // The distance grows with the time: halve the lifetime down to a millisecond.
        let (mut low, mut high) = (0.0_f32, self.lifetime_s);
        while (high - low) * MS_PER_SECOND > 1.0 {
            let middle = (low + high) * HALF;
            if self.distance_at(middle) < distance_m {
                low = middle;
            } else {
                high = middle;
            }
        }
        Some(high)
    }

    /// How far it fell after `time_s`.
    pub fn drop_at(&self, time_s: f32) -> f32 {
        HALF * self.gravity_mps2 * time_s * time_s
    }
}

/// When and how a basic attack hits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum AttackHit {
    /// A melee attack.
    Melee {
        /// Each clip's shape and its path over the clip's window.
        #[serde(default)]
        shapes: Vec<MeleeShape>,
    },
    /// A projectile that leaves the weapon `fire_ms` after the attack starts.
    Projectile {
        /// When it leaves the weapon, ms.
        fire_ms: u64,
        /// `m_maxRange`.
        range_m: f32,
        /// `m_projectileRadius`.
        radius_m: f32,
        /// `m_projectileAccelDelayDist`: gravity starts once it flew so far.
        drop_after_m: f32,
        /// How it flies.
        flight: Flight,
        /// how it loses damage over distance; `None`: it does not
        #[serde(default, skip_serializing_if = "Option::is_none")]
        falloff: Option<DamageFalloff>,
    },
    /// A hit scan `fire_ms` after the attack starts (`m_isHitScan`).
    HitScan {
        /// When it fires, ms.
        fire_ms: u64,
        /// `m_maxRange`.
        range_m: f32,
    },
}

/// One basic attack of a stance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BasicAttack {
    /// The CAGE action (`Attack_Primary_C1`).
    pub action: String,
    /// Its fragment (`Attack_Primary`).
    pub fragment: String,
    /// The `DamageData` row of its hit.
    pub damage_row: String,
    /// When and how it hits.
    pub hit: AttackHit,
    /// How long its fragment plays: its first animation layer, ms; 0 when it has none.
    #[serde(default)]
    pub length_ms: u64,
    /// The start of its fragment's `CAGE-Named` `CanTransition` clip, ms: the action list's
    /// "Disable AttackAction on CanTransition" unsets `AttackAction` there, and an attack action
    /// starts only without it (`playeractions_firearms.actionlist`,
    /// `Firearm_Shoot_HipFire_FullBody`). `None`: the fragment has no such clip.
    #[serde(default)]
    pub can_transition_ms: Option<u64>,
    /// The ranged clips, else the cast clips, of its fragment when one has a named `Condition`
    /// that reads the character's state or they say different hits, in file order (a clip without
    /// a condition is a `True` case): it hits as the first whose condition holds as it starts,
    /// and not at all when none holds ([`BasicAttack::pick_case`]); its own row, hit and shot are
    /// the first case's. A script's shot takes the case of the shot and the row it names
    /// ([`crate::script_hits::ScriptHits::shot`]). Empty: it always hits as its row and hit say.
    /// Observed (`player_bow.adb`, build 25810808):
    /// `Ability_Bow_ExplosiveArrow` casts `Spell_Ability_Bow_Explosive_Base` on
    /// `Bow_ExplosiveArrow_NoUpgrade` (`Ability_Bow_SplinterShot` active, not
    /// `Upgrade_Bow_SplinterShot_FiveA`) and `Spell_Ability_Bow_Explosive_Upgrade` on
    /// `Bow_ExplosiveArrow_Upgraded`; read with tags alone neither held, and Splinter Shot fired
    /// no shot (live 2026-11-19). The blunderbuss's Azoth Shrapnel Blast fires
    /// `BlunderbussASB_Spreadshot` (12 m) on `NoMods` and `BlunderbussASB_Spreadshot_mod1` and
    /// `_mod2v2` (16 m) on its upgrades (`player_blunderbuss.adb`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hit_cases: Vec<HitCase>,
    /// The shot of its ranged or cast clip, its case's when it has cases
    /// ([`BasicAttack::pick_case`]): the shot's flat index in the ranged attack database (the
    /// clip's `RangedAttackName`, or the ranged attack of its spell; the projectile state's
    /// `rangedAttackIndex`), which the answer to a spread shot names as its config. `None`: a
    /// melee hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranged_attack: Option<u64>,
    /// The flying spell its cast clip casts, its case's when it has cases
    /// ([`BasicAttack::pick_case`]): the shot puts the spell's status effects on the mob it
    /// hurts, and its secondary and tertiary spells open where it ends. `None`: a melee hit or a
    /// ranged clip. Observed (`javelindata_spelltable_musket`, build 25810808): the Sticky Bomb's
    /// `Musket_StickyBomb` holds `Musket_Sticky_Slow` and opens `Musket_StickyBomb_Explosion`;
    /// with the row and the shot alone, every bomb of the live sets of 2026-12-13 to 2026-12-18
    /// (26 throws) hurt only by its projectile row and never exploded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell: Option<Box<SpellRow>>,
}

/// One ranged or cast clip of an attack's fragment ([`BasicAttack::hit_cases`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitCase {
    /// The clip's named `Condition`, resolved; `True` for a clip without one.
    pub condition: Condition,
    /// The `DamageData` row of its clip or its spell.
    pub damage_row: String,
    /// When and how its shot or its spell hits.
    pub hit: AttackHit,
    /// Its shot's flat index in the ranged attack database ([`BasicAttack::ranged_attack`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranged_attack: Option<u64>,
    /// that shot's name in the database, which a script's shot names; empty for a spell's
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shot_name: String,
    /// The flying spell of its cast clip ([`BasicAttack::spell`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell: Option<Box<SpellRow>>,
}

/// How an attack moves its body: the root motion of its animation (the fragment's first shown
/// clip, the `Xform` joint), and the velocity it keeps from the attack's start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttackMotion {
    /// The time between two offsets, ms: one frame of the animation at its speed.
    pub step_ms: f32,
    /// The body's offset from its place at the attack's start, in its frame then (right and
    /// forward, m), one per step from the start to the fragment's end.
    pub offsets: Vec<[f32; 2]>,
    /// It keeps the body's velocity at the start (`InheritVelocity`).
    #[serde(default)]
    pub inherit_velocity: bool,
    /// The most speed it keeps, m/s (`InheritVelocityMaxSpeed`); `None`: no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherit_max_mps: Option<f32>,
    /// How fast the kept velocity falls, right and forward, m/s² (`Decel`).
    pub decel_mps2: [f32; 2],
}

/// The value of `values` (one per step of `step_ms`) `since_start_ms` after their start: `blend`
/// of the two values around it, the last after them (and for a step of no time), `None` without
/// values.
pub fn sampled_at<T: Copy>(
    values: &[T],
    step_ms: f32,
    since_start_ms: f32,
    blend: impl Fn(T, T, f32) -> T,
) -> Option<T> {
    let last = *values.last()?;
    if step_ms <= 0.0 {
        return Some(last);
    }
    let steps = (since_start_ms / step_ms).max(0.0);
    // `steps` is at least 0 and a value count is small.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = steps.floor() as usize;
    Some(match (values.get(index), values.get(index + 1)) {
        (Some(from), Some(to)) => blend(*from, *to, steps - steps.floor()),
        _ => last,
    })
}

impl AttackMotion {
    /// The offset `since_start_ms` after the attack starts, between the two offsets around it;
    /// the last after them, none without them.
    pub fn offset_at(&self, since_start_ms: f32) -> [f32; 2] {
        sampled_at(
            &self.offsets,
            self.step_ms,
            since_start_ms,
            |from, to, share| {
                [
                    from[0] + (to[0] - from[0]) * share,
                    from[1] + (to[1] - from[1]) * share,
                ]
            },
        )
        .unwrap_or([0.0; 2])
    }
}

impl BasicAttack {
    /// How long after its start the next attack action may start: at its `CanTransition`
    /// marker, else when its fragment ends (the action holds `AttackAction` until it ends).
    pub fn next_attack_from_ms(&self) -> u64 {
        self.can_transition_ms.unwrap_or(self.length_ms)
    }

    /// Takes the row, the hit and the shot of its first case whose condition `holds`
    /// ([`BasicAttack::hit_cases`]); gives whether it hits: always for an attack without cases,
    /// never when no case holds.
    pub fn pick_case(&mut self, holds: impl Fn(&Condition) -> bool) -> bool {
        if self.hit_cases.is_empty() {
            return true;
        }
        let case = self.hit_cases.iter().find(|case| holds(&case.condition));
        let Some(case) = case.cloned() else {
            return false;
        };
        self.take_case(case);
        true
    }

    /// it hits as `case`
    pub(crate) fn take_case(&mut self, case: HitCase) {
        self.damage_row = case.damage_row;
        self.hit = case.hit;
        self.ranged_attack = case.ranged_attack;
        self.spell = case.spell;
    }
}

/// A melee hit shape (`MeleeAttackShapeCastType`, numbered as the client's enum in
/// `FUN_1400b3890`), centred on its pose; the long axis of a capsule or cylinder is the pose's z
/// (the server's cast puts the ends at plus and minus half the height on z: `FUN_144860cd0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ShapeKind {
    /// `MeleeAttackShapeCastTypeSphere`.
    Sphere {
        /// `MeleeAttackShapeRadius`.
        radius_m: f32,
    },
    /// `MeleeAttackShapeCastTypeCapsule`.
    Capsule {
        /// `MeleeAttackShapeRadius`.
        radius_m: f32,
        /// `MeleeAttackCapsuleHalfHeight`: from the middle to each round end's centre.
        half_height_m: f32,
    },
    /// `MeleeAttackShapeCastTypeBox`.
    Box {
        /// Half of `MeleeAttackBoxDimensions{X,Y,Z}` (the server's cast halves them).
        half_extents_m: [f32; 3],
    },
    /// `MeleeAttackShapeCastTypeCylinder`.
    Cylinder {
        /// `MeleeAttackShapeRadius`.
        radius_m: f32,
        /// `MeleeAttackCapsuleHalfHeight`: from the middle to each flat end.
        half_height_m: f32,
    },
}

/// One `CAGE-Damage` clip's shape and where it is over the clip's window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeleeShape {
    /// The clip's start and end, ms after the attack starts.
    pub window_ms: [u64; 2],
    /// The shape.
    pub shape: ShapeKind,
    /// The time between two poses, ms: one frame of the animation at its speed.
    pub step_ms: f32,
    /// The shape's pose in the character's root space from the window's start, one per step,
    /// the last at or after the window's end.
    pub poses: Vec<Rigid>,
    /// The clip's own `DamageTableRow` when it is not the attack's (Observed: the flail's
    /// `Ability_Flail_Slam` holds a `1H_Flail_Ability_Slam` and a `1H_Flail_Ability_Slam_Stagger`
    /// clip, `playermaleanims_1h_meleeattach.adb`).
    #[serde(default)]
    pub damage_row: Option<String>,
    /// The clip's `DamageKey`: the shapes of one key are one hit, and a target takes one hit
    /// per key of an attack ([`MeleeShape::same_hit`]). Empty in an older table: all its shapes
    /// are then one hit.
    #[serde(default)]
    pub damage_key: String,
}

impl MeleeShape {
    /// Whether this shape and `other` are the same hit: their `DamageKey`s match, in any case
    /// (Inferred: the databases write `atk1` and `Atk1` for the same kind of key).
    ///
    /// Observed (build 25810808, retail hits per own attack start in 1,223 ledgers): the
    /// rapier's second light attack, two clips `atk1` and `atk2` 233 ms apart, hit one target
    /// twice in 108 of 171 starts (sequence 483, `Playthrough_Part_07` from 96 s), 210 to 230 ms
    /// apart with equal amounts; the flail's light attacks, two overlapping clips both `atk1`,
    /// and the sword's three-clip ender (`atk1` each) hit once. The ice gauntlet's Wind Chill
    /// aim has a 4 m and a far capsule of the same key at each 0.2 s step
    /// (`player_magicgauntlet_ice.adb`, `Atk1` to `Atk11`): retail gave one hit per step and
    /// target in 89 presses of four ledgers.
    pub fn same_hit(&self, other: &str) -> bool {
        self.damage_key.eq_ignore_ascii_case(other)
    }

    /// The shape's pose `since_start_ms` after the attack starts ([`pose_between`]).
    pub fn pose_at(&self, since_start_ms: u64) -> Option<Rigid> {
        // Attack times are a few seconds of milliseconds: exact in an f32.
        #[allow(clippy::cast_precision_loss)]
        let into_ms = since_start_ms.saturating_sub(self.window_ms[0]) as f32;
        pose_between(&self.poses, self.step_ms, into_ms)
    }
}

/// The pose `into_ms` after the first of `poses`, one per `step_ms`: between the two poses
/// around it; the first pose before the first, the last after the last; `None` without poses.
pub(crate) fn pose_between(poses: &[Rigid], step_ms: f32, into_ms: f32) -> Option<Rigid> {
    let first = poses.first()?;
    if step_ms <= 0.0 {
        return Some(*first);
    }
    let steps = (into_ms / step_ms).max(0.0);
    // `steps` is at least 0 and a pose count is small.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = steps.floor() as usize;
    match (poses.get(index), poses.get(index + 1)) {
        (Some(from), Some(to)) => Some(from.blend(to, steps - steps.floor())),
        (Some(only), None) => Some(*only),
        (None, _) => poses.last().copied(),
    }
}

/// A melee shape and where it is over the time of its damage clip.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapePath {
    /// The shape.
    pub shape: ShapeKind,
    /// The time between two poses, ms: one frame of the animation at its speed; 0 for a shape
    /// that does not move on its body.
    pub step_ms: f32,
    /// The shape's pose in the character's root space from the clip's start, one per step.
    pub poses: Vec<Rigid>,
}

impl ShapePath {
    /// The shape's pose `into_ms` after its clip starts ([`pose_between`]).
    pub fn pose_at(&self, into_ms: f32) -> Option<Rigid> {
        pose_between(&self.poses, self.step_ms, into_ms)
    }
}

/// A later step of a stance's combo: its charge action's attacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChargeStep {
    /// The charge action (`Attack_Start_Charge_C2`).
    pub action: String,
    /// The light attack.
    pub light: Option<BasicAttack>,
    /// The heavy attack.
    pub heavy: Option<BasicAttack>,
    /// The charged attack.
    pub charged: Option<BasicAttack>,
}

/// A stance of another tag set: the stance with the tag that a status effect sets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StanceVariant {
    /// The status effect (`Greatsword_Stance_Offense`).
    pub status_effect: String,
    /// The Mannequin tag it sets (`GenericTagA`).
    pub tag: String,
    /// The stance with the tag.
    pub stance: Stance,
}

/// One stance: the basic attacks of a weapon's tags and its reactions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stance {
    /// The weapon rows' `MannequinTag` cell (empty: no weapon).
    pub tags: String,
    /// The light attack: the key let go before the heavy hold.
    pub light: Option<BasicAttack>,
    /// The heavy attack: the key let go after it.
    pub heavy: Option<BasicAttack>,
    /// The charged attack: the key held to the end of the charge.
    pub charged: Option<BasicAttack>,
    /// The later steps of its combo, in chain order.
    #[serde(default)]
    pub combo: Vec<ChargeStep>,
    /// The stance while a status effect sets one more Mannequin tag.
    #[serde(default)]
    pub variants: Vec<StanceVariant>,
    /// The shot an attack fires while the character aims (the right-click held with a gun or a
    /// bow): the fragment with a ranged attack that the aim action's fragment changes to
    /// (`Firearm_AimShoot_SubState`: `Firearm_Shoot_Primary_UpperBody`, row `MusketAttack1`;
    /// `Bow_AimChargeShoot_SubState`: `Bow_Shoot_UpperBody`, row `BowAttack1`); `None` for a
    /// stance that does not aim.
    #[serde(default)]
    pub aimed: Option<BasicAttack>,
    /// The shot of a drawn charge while it aims, through a charge fragment of the aim
    /// (`Bow_Charge_UpperBody` to `Bow_Shoot_Charged`, row `BowAttack2`).
    #[serde(default)]
    pub aimed_charged: Option<BasicAttack>,
    /// The player reaction table's rows (`playerreactiontableharness.actionlist`), in order,
    /// each with this stance's entry of its fragment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<HitReaction>,
}

impl Stance {
    /// Its own basic attacks and its combo steps'.
    pub fn own_attacks(&self) -> impl Iterator<Item = &BasicAttack> {
        let own = [
            &self.light,
            &self.heavy,
            &self.charged,
            &self.aimed,
            &self.aimed_charged,
        ];
        let combo = self
            .combo
            .iter()
            .flat_map(|step| [&step.light, &step.heavy, &step.charged]);
        own.into_iter().chain(combo).flatten()
    }

    /// Every basic attack of it: its own and its variants' stances'.
    pub fn attacks(&self) -> Vec<&BasicAttack> {
        let variants = self
            .variants
            .iter()
            .flat_map(|variant| variant.stance.attacks());
        self.own_attacks().chain(variants).collect()
    }
}

/// One row of the player reaction table with a stance's entry of its fragment: the engine's
/// `SetReactionFragment` plays the fragment of the first row whose power level and tests hold for
/// the hit ([`Stance::reaction`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitReaction {
    /// The hit's power level the row is for; `None`: every level (`*`).
    pub power_level: Option<u32>,
    /// The fragment it plays (`r_R2_F`).
    pub fragment: String,
    /// Its tests of the hit, each named condition of the table put in its place (`blocked`:
    /// `IfDamaged RequireDamageWasBlocked`; `damaged_front`: `IfDamagedByAngle`).
    pub condition: Condition,
    /// The stance's entry of the fragment; `None`: no player database has one for the stance,
    /// so the row plays nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<ReactionEntry>,
}

/// A stance's entry of a reaction fragment: how long it holds the player.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReactionEntry {
    /// Its first animation layer, ms, a clip that a negative blend `ExitTime` chains after the
    /// clip before counted from that clip's end (the knockdowns' `unarmed_prn_idle_to_idle`:
    /// 2,467 ms, its `CanTransition` at 1,667 ms).
    pub length_ms: u64,
    /// The start of its `CAGE-Named` `CanTransition` clip, ms: from there the grid lets the
    /// movement, the attacks, the dodge and the block start (`player.grid`, `From="Reaction"`).
    /// `None`: only its end does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_transition_ms: Option<u64>,
}

/// One frame of a damage row's `HitStun`, ms (30 frames a second).
const HIT_STUN_FRAME_MS: f64 = 1_000.0 / 30.0;

impl ReactionEntry {
    /// How long it stuns the player for a hit of `HitStun` `hit_stun` frames, ms: to its
    /// `CanTransition` marker, else the hit's stun, else (a stun of 0) its length. Observed
    /// (mined reactions, the time from the reaction state to the end `16=2d` in 1/30 s against
    /// the creature's row): the great sword's `2960` (`r_R2_F`) ended after 10-11 frames for
    /// `HitStun` 10, 13-14 for 15, 16-17 for 18, 18-20 for 20 and 30-31 for 30; `3446`
    /// (`r_R1_F`) after 14 for 15; `3528` (`r_R3_F`, 1 s) after 29 for 30 and for 0; the
    /// knockdown `3486` after 50 (its marker at 1,667 ms) for every stun from 10 to 44.
    pub fn stun_ms(&self, hit_stun: u32) -> u64 {
        self.can_transition_ms.unwrap_or_else(|| {
            if hit_stun == 0 {
                self.length_ms
            } else {
                hit_stun_ms(hit_stun)
            }
        })
    }
}

/// The time of a damage row's `HitStun` of `hit_stun` frames, ms (30 frames a second).
#[must_use]
pub fn hit_stun_ms(hit_stun: u32) -> u64 {
    // A stun of a few dozen frames.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let stun_ms = (f64::from(hit_stun) * HIT_STUN_FRAME_MS).round() as u64;
    stun_ms
}

/// Which basic attack a press and a hold of the attack key make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttackKind {
    /// The light attack.
    Light,
    /// The heavy attack.
    Heavy,
    /// The charged attack.
    Charged,
}

impl Stance {
    /// The attack of `kind` of the first combo step.
    pub const fn attack(&self, kind: AttackKind) -> Option<&BasicAttack> {
        match kind {
            AttackKind::Light => self.light.as_ref(),
            AttackKind::Heavy => self.heavy.as_ref(),
            AttackKind::Charged => self.charged.as_ref(),
        }
    }

    /// The shot an attack of `kind` fires while the character aims: the charged attack fires
    /// the drawn charge's shot when the stance has one; `None` for a stance that does not aim.
    pub fn aimed_attack(&self, kind: AttackKind) -> Option<&BasicAttack> {
        match kind {
            AttackKind::Charged => self.aimed_charged.as_ref().or(self.aimed.as_ref()),
            AttackKind::Light | AttackKind::Heavy => self.aimed.as_ref(),
        }
    }

    /// The shot of this stance that the fragment which fired `fired` plays: its aimed shot
    /// ([`Stance::aimed`]), its drawn charge's aimed shot ([`Stance::aimed_charged`]) or its hip
    /// shot ([`Stance::light`]) whose fragment is `fired`'s (`2H_Ranged,Rifle`:
    /// `Firearm_Shoot_Primary_UpperBody` and `Firearm_Shoot_HipFire`); `None` for a fragment that
    /// plays none of them. A fired hit names the list action that plays its fragment
    /// (`Firearm_ReadyWeapon`), not the aim state that names the stance's shot
    /// (`Firearm_AimShoot_SubState`), and the hip and aimed shots of a blunderbuss share one
    /// damage row: only the fragment tells the shots apart. The shot keeps `fired`'s damage row
    /// and hit: the fragment row of the tags that fired it (`player_rifle.adb`, build 25810808:
    /// the `GenericTagC` rows of `Firearm_Shoot_HipFire` and `Firearm_Shoot_Primary_UpperBody`
    /// that Powder Burn's load arms hit with `Musket_Damage_PowderBurn`, the plain rows with
    /// `MusketAttack_Hipfire` and `MusketAttack1`).
    pub fn fired_shot(&self, fired: &BasicAttack) -> Option<BasicAttack> {
        [&self.aimed, &self.aimed_charged, &self.light]
            .into_iter()
            .flatten()
            .find(|shot| shot.fragment.eq_ignore_ascii_case(&fired.fragment))
            .map(|shot| BasicAttack {
                damage_row: fired.damage_row.clone(),
                hit: fired.hit.clone(),
                ..shot.clone()
            })
    }

    /// The reaction of a hit of power level `power_level` whose facts `holds` tells: the first
    /// row of the table for that level (or every level) whose tests hold.
    pub fn reaction(
        &self,
        power_level: u32,
        holds: impl Fn(&Condition) -> bool,
    ) -> Option<&HitReaction> {
        self.reactions.iter().find(|row| {
            row.power_level.is_none_or(|level| level == power_level) && holds(&row.condition)
        })
    }
}

/// Every stance in the table, by key ([`stance_key`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerAttacks {
    by_key: HashMap<u32, Stance>,
}

impl PlayerAttacks {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerAttacksError`] when the file is missing, bad or of another form.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerAttacksError> {
        let path = layout.file(PLAYER_ATTACKS);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| PlayerAttacksError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerAttacksError`] when the text is not the table or has another form.
    pub fn parse(text: &str) -> Result<Self, PlayerAttacksError> {
        // a bare list has no number
        let found = serde_json::from_str(text).map_or(0, |FormNumber { version }| version);
        if found != TABLE_VERSION {
            return Err(PlayerAttacksError::Version { found });
        }
        let file: TableFile<Vec<Stance>> = serde_json::from_str(text)?;
        Ok(Self::of_stances(file.stances))
    }

    /// The table of `stances`.
    pub fn of_stances(stances: Vec<Stance>) -> Self {
        Self {
            by_key: stances
                .into_iter()
                .map(|stance| (stance_key(&stance.tags), stance))
                .collect(),
        }
    }

    /// The stance of key `key`.
    pub fn stance(&self, key: u32) -> Option<&Stance> {
        self.by_key.get(&key)
    }

    /// Every stance with its key, in no set order.
    pub fn stances(&self) -> impl Iterator<Item = (u32, &Stance)> {
        self.by_key.iter().map(|(key, stance)| (*key, stance))
    }

    /// Stances in the table.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

/// Writes `stances` as the table file at `path`, creating parent folders.
///
/// # Errors
///
/// Returns [`PlayerAttacksError`] when the file cannot be written.
pub fn write_stances(path: &Path, stances: &[Stance]) -> Result<(), PlayerAttacksError> {
    let io = |source| PlayerAttacksError::Io {
        path: path.to_path_buf(),
        source,
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(io)?;
    }
    let file = TableFile {
        version: TABLE_VERSION,
        stances,
    };
    write_atomic(path, &serde_json::to_vec_pretty(&file)?).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hand_tags_take_the_main_hand_then_the_off_hand_each_once() {
        let tags =
            |list: &[&str]| -> Vec<String> { list.iter().map(|tag| (*tag).to_owned()).collect() };
        assert_eq!(
            hand_tags(
                &tags(&["1H_Melee", "Sword"]),
                &tags(&["Shield_OH", "1H_Melee", "TowerShield"])
            ),
            ["1H_Melee", "Sword", "Shield_OH", "TowerShield"]
        );
    }

    /// `Bow/Basic` of build 25810808. retail pairs of one state: 44.8 m keeps 0.8148 of the near
    /// hit, 44.6 m 0.8174, 53.4 m 0.7080
    #[test]
    fn a_bow_shot_loses_damage_from_30_m_on_over_80_m() {
        const BOW: DamageFalloff = DamageFalloff {
            start_m: 30.0,
            length_m: 80.0,
            most: 1.0,
        };
        let same = |distance_m: f32, share: f32| {
            let kept = BOW.kept(distance_m);
            assert!((kept - share).abs() < 1e-3, "{distance_m} m: {kept}");
        };
        same(0.0, 1.0);
        same(30.0, 1.0);
        same(50.0, 0.75);
        same(70.0, 0.5);
        same(110.0, 0.0);
        same(500.0, 0.0);
        same(44.8, 0.8148);
        same(44.6, 0.8174);
        same(53.4, 0.7080);
        let none = DamageFalloff { most: 0.0, ..BOW };
        assert_eq!(none.kept(500.0), 1.0);
        let no_length = DamageFalloff {
            length_m: 0.0,
            ..BOW
        };
        assert_eq!(no_length.kept(500.0), 1.0);
    }

    /// a table from before the fall reads as none
    #[test]
    fn a_projectile_without_a_damage_fall_reads_as_none() {
        let hit: AttackHit = serde_json::from_value(serde_json::json!({
            "kind": "Projectile", "fire_ms": 400, "range_m": 100.0, "radius_m": 0.15,
            "drop_after_m": 0.0,
            "flight": ARROW,
        }))
        .expect("the old form");
        assert_eq!(
            hit,
            AttackHit::Projectile {
                fire_ms: 400,
                range_m: 100.0,
                radius_m: 0.15,
                drop_after_m: 0.0,
                flight: ARROW,
                falloff: None,
            }
        );
    }

    /// The retail arrow (`basic_arrow.dynamicslice`, build 25810808): 100 m/s, 25 more over
    /// 1 s, `m_accel` z -9.8, 10 s.
    const ARROW: Flight = Flight {
        base_speed_mps: 100.0,
        extra_speed_mps: 25.0,
        time_for_max_speed_s: 1.0,
        gravity_mps2: 9.8,
        lifetime_s: 10.0,
        launch: None,
    };
    const CLOSE: f32 = 0.01;

    #[test]
    fn a_flight_without_a_launch_reads_back_from_a_postcard_body() {
        let body = postcard::to_allocvec(&ARROW).unwrap();
        assert_eq!(postcard::from_bytes::<Flight>(&body).unwrap(), ARROW);
    }

    fn melee(action: &str) -> BasicAttack {
        BasicAttack {
            action: action.to_owned(),
            fragment: action.to_owned(),
            damage_row: action.to_owned(),
            hit: AttackHit::Melee { shapes: Vec::new() },
            length_ms: 0,
            can_transition_ms: None,
            hit_cases: Vec::new(),
            ranged_attack: None,
            spell: None,
        }
    }

    /// Splinter Shot's two cast clips (`Ability_Bow_ExplosiveArrow`): a holder without the
    /// upgrade shoots the base spell (its row and its shot), one with it the upgrade's, one
    /// without the ability nothing; an attack without cases always hits.
    #[test]
    fn an_attack_hits_as_its_first_case_that_holds() {
        const ABILITY: &str = "Ability_Bow_SplinterShot";
        const UPGRADE: &str = "Upgrade_Bow_SplinterShot_FiveA";
        const SHOT: AttackHit = AttackHit::HitScan {
            fire_ms: 467,
            range_m: 100.0,
        };
        /// The test spells' shots: their flat indexes in the ranged attack database.
        const BASE_SHOT: u64 = 1;
        const UPGRADE_SHOT: u64 = 2;
        let active = |ability: &str| Condition::AbilityActive(ability.to_owned());
        let case = |condition, row: &str, shot: u64| HitCase {
            condition,
            damage_row: row.to_owned(),
            hit: SHOT,
            ranged_attack: Some(shot),
            shot_name: String::new(),
            spell: None,
        };
        let mut attack = melee("Bow_SpreadShot");
        assert!(attack.clone().pick_case(|_| false), "no cases: it hits");
        attack.hit_cases = vec![
            case(
                Condition::All(vec![
                    active(ABILITY),
                    Condition::Not(Box::new(active(UPGRADE))),
                ]),
                "Base",
                BASE_SHOT,
            ),
            case(
                Condition::All(vec![active(ABILITY), active(UPGRADE)]),
                "Upgrade",
                UPGRADE_SHOT,
            ),
        ];
        fn holds(condition: &Condition, on: &[&str]) -> bool {
            match condition {
                Condition::All(parts) => parts.iter().all(|part| holds(part, on)),
                Condition::Not(part) => !holds(part, on),
                Condition::AbilityActive(ability) => on.contains(&ability.as_str()),
                _ => false,
            }
        }
        let picked = |on: &'static [&'static str]| {
            let mut own = attack.clone();
            own.pick_case(|condition| holds(condition, on))
                .then_some((own.damage_row, own.ranged_attack))
        };
        assert_eq!(
            picked(&[ABILITY]),
            Some(("Base".to_owned(), Some(BASE_SHOT)))
        );
        assert_eq!(
            picked(&[ABILITY, UPGRADE]),
            Some(("Upgrade".to_owned(), Some(UPGRADE_SHOT)))
        );
        assert_eq!(picked(&[]), None, "without the ability, no shot");
        assert_eq!(attack.hit, melee("x").hit, "picking works on a copy");
    }

    /// The greatsword's basic attacks (`player_greatsword.adb`), with its second combo step.
    fn greatsword() -> Stance {
        Stance {
            tags: "2H_Melee,GreatSword".to_owned(),
            light: Some(melee("Attack_Primary_C1")),
            heavy: Some(melee("Attack_Heavy")),
            charged: Some(melee("Attack_Heavy_Charged")),
            combo: vec![ChargeStep {
                action: "Attack_Start_Charge_C2".to_owned(),
                light: Some(melee("Attack_Primary_C2")),
                heavy: Some(melee("Attack_Heavy_C2")),
                charged: None,
            }],
            variants: Vec::new(),
            aimed: None,
            aimed_charged: None,
            reactions: Vec::new(),
        }
    }

    #[test]
    fn a_stance_key_does_not_care_for_case_order_or_spaces() {
        assert_eq!(
            stance_key("2H_Melee,GreatSword"),
            stance_key(" greatsword , 2H_MELEE")
        );
        assert_ne!(stance_key("2H_Melee,GreatSword"), stance_key("2H_Melee"));
        assert_eq!(
            stance_tags("1H_Melee, Axe,Throwable"),
            ["1H_Melee", "Axe", "Throwable"]
        );
    }

    #[test]
    fn a_table_finds_a_stance_by_its_key() {
        let file = TableFile {
            version: TABLE_VERSION,
            stances: [greatsword()],
        };
        let text = serde_json::to_string(&file).expect("json");
        let table = PlayerAttacks::parse(&text).expect("table");
        assert_eq!(
            table.stance(stance_key("2H_Melee,GreatSword")),
            Some(&greatsword())
        );
        assert_eq!(table.stance(stance_key("Bow")), None);
        assert_eq!(table.len(), 1);
    }

    /// A fired shot plays the stance's shot of its fragment, whatever its list action: the
    /// blunderbuss's hip and aimed shots share `Blunderbuss_Primary_Attack`, and the row of
    /// its aimed fragment names the aim's ready action. It keeps its own damage row (the musket's
    /// hip shot armed by Powder Burn).
    #[test]
    fn a_fired_shot_plays_the_stance_shot_of_its_fragment() {
        const ROW: &str = "Blunderbuss_Primary_Attack";
        const HIP_FRAGMENT: &str = "Firearm_Shoot_HipFire";
        const AIMED_FRAGMENT: &str = "Firearm_Shoot_Primary_UpperBody";
        let shot = |action: &str, fragment: &str| BasicAttack {
            fragment: fragment.to_owned(),
            damage_row: ROW.to_owned(),
            ..melee(action)
        };
        let hip = shot("Firearm_Shoot_HipFire_FullBody", HIP_FRAGMENT);
        let aimed = shot("Firearm_AimShoot_SubState", AIMED_FRAGMENT);
        let gun = Stance {
            light: Some(hip.clone()),
            aimed: Some(aimed.clone()),
            ..greatsword()
        };
        assert_eq!(
            gun.fired_shot(&shot("Firearm_ReadyWeapon", AIMED_FRAGMENT)),
            Some(aimed),
            "the aimed fragment"
        );
        assert_eq!(
            gun.fired_shot(&shot(
                "Firearm_Shoot_HipFire_FullBody",
                &HIP_FRAGMENT.to_ascii_lowercase()
            )),
            Some(hip.clone()),
            "the hip fragment, in any case"
        );
        const ARMED_ROW: &str = "Musket_Damage_PowderBurn";
        let armed = BasicAttack {
            damage_row: ARMED_ROW.to_owned(),
            ..shot("Firearm_Shoot_HipFire_FullBody", HIP_FRAGMENT)
        };
        assert_eq!(
            gun.fired_shot(&armed),
            Some(BasicAttack {
                damage_row: ARMED_ROW.to_owned(),
                ..hip
            }),
            "the damage row of the fired row"
        );
        assert_eq!(
            gun.fired_shot(&shot("Firearm_Gunbutt", "Firearm_Gunbutt")),
            None,
            "a fragment of no shot of the stance"
        );
    }

    #[test]
    fn an_aiming_stance_fires_its_aimed_shots_and_an_old_file_has_none() {
        /// The bow's aimed rows (`player_bow.adb`: `Bow_Shoot_UpperBody`, `Bow_Shoot_Charged`).
        const SHOT_ROW: &str = "BowAttack1";
        const CHARGED_ROW: &str = "BowAttack2";
        let shot = |row: &str| BasicAttack {
            damage_row: row.to_owned(),
            ..melee("Bow_AimChargeShoot_SubState")
        };
        let bow = Stance {
            aimed: Some(shot(SHOT_ROW)),
            aimed_charged: Some(shot(CHARGED_ROW)),
            ..greatsword()
        };
        let row = |kind| {
            bow.aimed_attack(kind)
                .map(|attack| attack.damage_row.as_str())
        };
        assert_eq!(row(AttackKind::Light), Some(SHOT_ROW));
        assert_eq!(row(AttackKind::Heavy), Some(SHOT_ROW));
        assert_eq!(row(AttackKind::Charged), Some(CHARGED_ROW));
        let gun = Stance {
            aimed_charged: None,
            ..bow.clone()
        };
        assert_eq!(
            gun.aimed_attack(AttackKind::Charged)
                .map(|attack| attack.damage_row.as_str()),
            Some(SHOT_ROW),
            "no charge: the charged attack fires the shot"
        );
        assert_eq!(greatsword().aimed_attack(AttackKind::Light), None);
        let mut json = serde_json::to_value(greatsword()).expect("json");
        let fields = json.as_object_mut().expect("an object");
        fields.remove("aimed");
        fields.remove("aimed_charged");
        let old: Stance = serde_json::from_value(json).expect("a file from before the aim");
        assert_eq!(old, greatsword());
    }

    #[test]
    fn a_shape_pose_blends_between_its_frames() {
        let shape = MeleeShape {
            window_ms: [400, 500],
            shape: ShapeKind::Box {
                half_extents_m: [0.6, 0.25, 1.0],
            },
            step_ms: 50.0,
            poses: vec![
                Rigid::translation([0.0, 0.0, 0.0]),
                Rigid::translation([1.0, 0.0, 0.0]),
                Rigid::translation([3.0, 0.0, 0.0]),
            ],
            damage_row: None,
            damage_key: "atk1".to_owned(),
        };
        let at = |ms| shape.pose_at(ms).expect("pose").translation[0];
        assert!((at(425) - 0.5).abs() < 1e-5);
        assert!((at(475) - 2.0).abs() < 1e-5);
        assert_eq!(at(300), 0.0, "before the window: the first pose");
        assert_eq!(at(600), 3.0, "after it: the last");
        let empty = MeleeShape {
            poses: Vec::new(),
            ..shape
        };
        assert_eq!(empty.pose_at(450), None);
    }

    /// Shapes of one `DamageKey` are one hit whatever the key's case; another key is another hit.
    #[test]
    fn shapes_of_one_damage_key_are_one_hit_in_any_case() {
        let shape = MeleeShape {
            window_ms: [100, 233],
            shape: ShapeKind::Sphere { radius_m: 1.0 },
            step_ms: 0.0,
            poses: Vec::new(),
            damage_row: None,
            damage_key: "Atk1".to_owned(),
        };
        assert!(shape.same_hit("atk1"));
        assert!(!shape.same_hit("atk2"));
    }

    #[test]
    fn a_stance_without_shapes_or_combos_still_reads() {
        let text = r#"{"version":1,"stances":[{"tags":"1H_Melee,Sword","light":{"action":"Attack_Primary_C1","fragment":"Attack_Primary","damage_row":"1H_Sword_Attack1","hit":{"kind":"Melee","window_ms":[333,433],"homing":null}},"light_from_ms":0,"heavy_from_ms":null,"heavy":null,"charged_at_ms":null,"charged":null,"dodge_invulnerable_ms":null,"uses":[]}]}"#;
        let table = PlayerAttacks::parse(text).expect("table");
        let stance = table.stance(stance_key("1H_Melee,Sword")).expect("stance");
        assert!(stance.combo.is_empty() && stance.variants.is_empty());
        let light = stance.attack(AttackKind::Light).expect("light");
        assert!(matches!(&light.hit, AttackHit::Melee { shapes } if shapes.is_empty()));
        assert_eq!(light.can_transition_ms, None, "it has no marker");
    }

    #[test]
    fn an_attack_moves_its_body_between_its_offsets_and_stops_at_the_last() {
        let motion = AttackMotion {
            step_ms: 100.0,
            offsets: vec![[0.0, 0.0], [0.0, 0.4], [0.2, 1.0]],
            inherit_velocity: false,
            inherit_max_mps: None,
            decel_mps2: [9.0, 9.0],
        };
        let close = |at: [f32; 2], expected: [f32; 2]| {
            (at[0] - expected[0]).abs() < CLOSE && (at[1] - expected[1]).abs() < CLOSE
        };
        assert!(close(motion.offset_at(0.0), [0.0, 0.0]));
        assert!(close(motion.offset_at(50.0), [0.0, 0.2]));
        assert!(close(motion.offset_at(150.0), [0.1, 0.7]));
        assert!(close(motion.offset_at(900.0), [0.2, 1.0]), "the last");
    }

    #[test]
    fn the_next_attack_starts_at_the_can_transition_marker_else_at_the_end() {
        // The blunderbuss hip fire (`player_blunderbuss.adb`, `2H_Ranged+Blunderbuss`): fragment
        // 900 ms, `CanTransition` at 0.76666665 s.
        let hip_fire = BasicAttack {
            length_ms: 900,
            can_transition_ms: Some(767),
            ..melee("Firearm_Shoot_HipFire_FullBody")
        };
        assert_eq!(hip_fire.next_attack_from_ms(), 767);
        let without_marker = BasicAttack {
            can_transition_ms: None,
            ..hip_fire
        };
        assert_eq!(without_marker.next_attack_from_ms(), 900);
    }

    #[test]
    fn an_arrow_gains_speed_then_flies_on_and_falls() {
        // 1 s: 100 + 12.5; then 125 m/s.
        assert!((ARROW.distance_at(1.0) - 112.5).abs() < CLOSE);
        assert!((ARROW.distance_at(2.0) - 237.5).abs() < CLOSE);
        let time = ARROW.time_to(50.0).expect("in flight");
        assert!((ARROW.distance_at(time) - 50.0).abs() < 0.2);
        assert!((ARROW.drop_at(1.0) - 4.9).abs() < CLOSE);
        let gone = Flight {
            lifetime_s: 0.5,
            ..ARROW
        };
        assert_eq!(gone.time_to(100.0), None, "gone before 100 m");
    }

    /// A reaction table row of `fragment` for `power_level` that holds when `facts` hold.
    fn reaction_row(power_level: Option<u32>, fragment: &str, facts: &[&str]) -> HitReaction {
        HitReaction {
            power_level,
            fragment: fragment.to_owned(),
            condition: Condition::All(
                facts
                    .iter()
                    .map(|fact| Condition::External((*fact).to_owned()))
                    .collect(),
            ),
            entry: None,
        }
    }

    #[test]
    fn the_first_row_of_the_hits_level_whose_facts_hold_is_the_reaction() {
        // The order of `playerreactiontableharness.actionlist`: the break before the block,
        // the block before the side rows.
        let stance = Stance {
            reactions: vec![
                reaction_row(
                    None,
                    "r_B0_Break",
                    &["blocked", "last_hit_depleted_stamina"],
                ),
                reaction_row(None, "r_B0", &["blocked"]),
                reaction_row(Some(2), "r_R2_F", &["damaged_front"]),
                reaction_row(Some(2), "r_R2_B", &["damaged_back"]),
            ],
            ..greatsword()
        };
        let reaction = |level, facts: &[&str]| {
            stance
                .reaction(level, |condition| {
                    match condition {
                    Condition::All(parts) => parts.iter().all(|part| {
                        matches!(part, Condition::External(name) if facts.contains(&name.as_str()))
                    }),
                    _ => false,
                }
                })
                .map(|row| row.fragment.as_str())
        };
        assert_eq!(reaction(2, &["damaged_back"]), Some("r_R2_B"));
        assert_eq!(reaction(2, &["blocked", "damaged_front"]), Some("r_B0"));
        assert_eq!(
            reaction(1, &["blocked", "last_hit_depleted_stamina"]),
            Some("r_B0_Break")
        );
        assert_eq!(reaction(3, &["damaged_front"]), None, "no row of level 3");
    }

    #[test]
    fn a_reaction_stuns_to_its_marker_else_for_the_hits_stun_else_its_length() {
        let stagger = ReactionEntry {
            length_ms: 800,
            can_transition_ms: None,
        };
        assert_eq!(stagger.stun_ms(18), 600, "18 frames");
        assert_eq!(stagger.stun_ms(0), 800, "no stun: the fragment");
        let knockdown = ReactionEntry {
            can_transition_ms: Some(1_667),
            ..stagger
        };
        assert_eq!(knockdown.stun_ms(18), 1_667);
    }

    /// Retail input records (frames) per second.
    const RECORDS_PER_SECOND: u64 = 30;
    const MS_PER_SECOND_U64: u64 = 1_000;

    /// `ms` in whole records, rounded.
    fn records(ms: u64) -> u64 {
        (ms * RECORDS_PER_SECOND + MS_PER_SECOND_U64 / 2) / MS_PER_SECOND_U64
    }

    /// The stances of the player attack table of the repository's content layout.
    fn built_stances() -> Vec<Stance> {
        let table = PlayerAttacks::load(&crate::layout::repo_layout()).expect("the table");
        table.by_key.into_values().collect()
    }

    #[test]
    fn a_table_of_an_older_form_names_the_command_to_run() {
        for old in ["[]", r#"[{"tags":"Bow"}]"#, r#"{"stances":[]}"#] {
            let error = PlayerAttacks::parse(old).expect_err("an old form");
            assert!(matches!(error, PlayerAttacksError::Version { found: 0 }));
            assert!(error.to_string().contains("content-tool player-attacks"));
        }
    }

    #[test]
    fn a_written_table_reads_back() {
        let path = std::env::temp_dir().join(format!("stances-{}.json", std::process::id()));
        write_stances(&path, &[]).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        std::fs::remove_file(&path).expect("the test file");
        assert!(PlayerAttacks::parse(&text).expect("the table").is_empty());
    }

    #[test]
    #[ignore = "needs the build 25810808 content in NW_CONTENT_DIR"]
    fn every_built_attack_lasts_and_a_clip_an_empty_clip_ends_plays_to_its_end() {
        // Observed (client data, `player_dagger.adb` and `player_blunderbuss.adb`): these
        // fragments hold one clip and then an empty clip whose blend has `ExitTime -1`, which
        // ends the layer when the clip ends. Before `AnimClip::chained_end` the empty clip ended
        // the clip at 0 s, and the three attacks lasted 0 ms. The dagger's light attack is
        // `dual_daggers_prim_1` (1.867 s long), its third charged heavy
        // `dual_daggers_hvy_3` (1.233 s); the Mortar Shot aim of the blunderbuss
        // (`TEMP_WeaponMaster`, under `Blunderbuss_MortarShotActiveTimer`) is
        // `blunderbuss_a6_mortarcharge_fire` (0.967 s) at speed 0.6. Retail: no capture holds a
        // player dagger attack or a Mortar Shot aim (Unknown); the rule itself is Observed on
        // the retail mobs (`creature_animations` test of the built fragment ticks).
        const DAGGER: &str = "1H_Melee,Dagger";
        const DAGGER_LIGHT_MS: u64 = 1_867;
        const DAGGER_CHARGED_C3_MS: u64 = 1_233;
        const DAGGER_CHARGED_C3: &str = "Attack_Heavy_Charged_C3";
        const MORTAR_TAG: &str = "TEMP_WeaponMaster";
        const MORTAR_AIMED_MS: u64 = 1_611;
        let stances = built_stances();
        for stance in &stances {
            for attack in stance.attacks() {
                assert!(
                    attack.length_ms > 0,
                    "{} {}: {attack:?}",
                    stance.tags,
                    attack.action
                );
            }
        }
        let dagger = stances
            .iter()
            .find(|stance| stance.tags == DAGGER)
            .expect("dagger");
        assert_eq!(
            dagger.light.as_ref().map(|light| light.length_ms),
            Some(DAGGER_LIGHT_MS)
        );
        let charged_c3: Vec<u64> = dagger
            .combo
            .iter()
            .filter_map(|step| step.charged.as_ref())
            .filter(|charged| charged.action == DAGGER_CHARGED_C3)
            .map(|charged| charged.length_ms)
            .collect();
        assert!(
            !charged_c3.is_empty() && charged_c3.iter().all(|ms| *ms == DAGGER_CHARGED_C3_MS),
            "{charged_c3:?}"
        );
        let mortar = stances
            .iter()
            .flat_map(|stance| &stance.variants)
            .find(|variant| variant.tag == MORTAR_TAG)
            .and_then(|variant| variant.stance.aimed.as_ref())
            .expect("the Mortar Shot aim");
        assert_eq!(mortar.length_ms, MORTAR_AIMED_MS);
    }

    #[test]
    #[ignore = "needs the build 25810808 content in NW_CONTENT_DIR"]
    fn the_built_reactions_end_at_their_retail_times_and_no_marker_lies_past_its_fragment() {
        // Retail (mined reactions, 2026-11-12): the knockdown `3486` (`r_R4_F`) ends 50 records
        // after its start for every stun, `3463` (`r_R4_F_Overhead`) at a median of 1.5 s, and
        // the great sword's `3528` (`r_R3_F`, no marker) after 29 for a stun of 0. Before the
        // chained clips were timed (`ExitTime -1` summed as -1 s) the knockdowns were 67 ms long,
        // 1.6 s short of their own `CanTransition` marker.
        const KNOCKDOWN_RECORDS: u64 = 50;
        const OVERHEAD_MS: u64 = 1_500;
        const GREATSWORD_R3_RECORDS: u64 = 29;
        let stances = built_stances();
        let entry = |tags: &str, fragment: &str| -> ReactionEntry {
            stances
                .iter()
                .find(|stance| stance.tags == tags)
                .and_then(|stance| stance.reactions.iter().find(|row| row.fragment == fragment))
                .and_then(|row| row.entry.clone())
                .expect("entry")
        };
        let knockdown = entry("", "r_R4_F");
        assert_eq!(
            records(knockdown.stun_ms(0)),
            KNOCKDOWN_RECORDS,
            "{knockdown:?}"
        );
        assert!(knockdown.length_ms > knockdown.stun_ms(0), "{knockdown:?}");
        assert_eq!(entry("", "r_R4_F_Overhead").stun_ms(0), OVERHEAD_MS);
        let greatsword = entry("2H_Melee,GreatSword", "r_R3_F");
        assert_eq!(greatsword.can_transition_ms, None);
        assert_eq!(
            records(greatsword.stun_ms(0)) - 1,
            GREATSWORD_R3_RECORDS,
            "it ends a record before its stun is over"
        );
        for stance in &stances {
            for row in &stance.reactions {
                if let Some(entry) = &row.entry {
                    assert!(
                        entry
                            .can_transition_ms
                            .is_none_or(|at| at <= entry.length_ms),
                        "{} {}: {entry:?}",
                        stance.tags,
                        row.fragment
                    );
                }
            }
        }
    }
}
