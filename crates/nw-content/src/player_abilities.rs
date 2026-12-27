// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player ability table (`combat/player-abilities.json`, written by `content-tool
//! player-abilities`, read here): what the player's Slayer script names but its code does not
//! hold. The client's input action names in input-number order, the hits and shots of the
//! ability fragments, the rows of the spells they cast, the cooldowns of each weapon, and the
//! weapon accuracy of the fragments.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use nw_formats::mannequin::AccuracyActivity;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::{Rigid, ZERO};
use serde::{Deserialize, Serialize};

use crate::generated::SpellData;
use crate::layout::{ContentLayout, PLAYER_ABILITIES, write_atomic};
use crate::player_attacks::{BasicAttack, Bounce, DamageFalloff, Flight, ShapeKind, pose_between};
use crate::slice_signals::SignalArea;
use crate::spell_throws::SpellThrow;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerAbilitiesError {
    /// The file cannot be read or written.
    #[error("player ability table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("player ability table: {0}")]
    Json(#[from] serde_json::Error),
    /// The file has the form of another version.
    #[error(
        "player ability table: form {found} in place of {TABLE_VERSION}: run `content-tool \
         player-abilities`"
    )]
    Version {
        /// The number of its form; 0 for a file with none.
        found: u32,
    },
}

/// The number of the table's form. Form 2 holds the hits, spells, cooldowns and accuracy by
/// themselves; the files before it had no number. Form 3 holds the damage volumes of the
/// [`OWN_VOLUME_SPELLS`]: without them a blast would hit at the death and not 1.7 s later. It
/// also holds the damage fall of the bow's shots ([`DamageFalloff`]). Form 4 says which spells tie
/// one target ([`SpellRow::siphon`]) and which blasts come where a shot lands: without it the Claw
/// Shot pulls everybody in 100 m. Form 6 holds each volume with a beat, its times and its way
/// ([`SpellRow::pulses`]). Form 7 says which volumes leave a downed player be
/// ([`PulseVolume::spares_downed`]). Form 8 holds the volumes that take their targets in the box
/// around their shape ([`PulseShape::Boxed`]). Form 9 holds the name of each shot
/// ([`crate::player_attacks::HitCase::shot_name`]). Form 11 holds the volumes that give effects
/// ([`SpellRow::gifts`]), what a spell leaves on its way ([`SpellRow::trail`]) and what it casts by
/// itself ([`SpellRow::casts`]).
const TABLE_VERSION: u32 = 11;

/// The number of a file's form.
#[derive(Deserialize)]
pub(crate) struct FormNumber {
    #[serde(default)]
    pub(crate) version: u32,
}

/// A `SpellData` row, as far as the server reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpellRow {
    /// `SpellID`.
    pub id: String,
    /// `SpellTypes` (`Ability`, `Celestial`, ...).
    pub types: Option<String>,
    /// `ShapeTypes` (`Sphere`, `Cone`, ...); `None`: no area.
    pub shape: Option<String>,
    /// `Radius`, m.
    pub radius_m: Option<f32>,
    /// `CastDistance`, m.
    pub cast_distance_m: Option<f32>,
    /// `Duration`, ms; -1 lasts until its projectile ends.
    pub duration_ms: Option<i64>,
    /// `DamageTableRow`.
    pub damage_row: Option<String>,
    /// `StatusEffects`, in order.
    pub status_effects: Vec<String>,
    /// `TargetTypes` (`Enemy`, `Friend`, `Self`, `All`, `Group`).
    pub target_types: Option<String>,
    /// The mana its `ManaCost` id costs.
    pub mana_cost: Option<f32>,
    /// Its projectile, when it flies; `None`: it is where it is cast.
    #[serde(default)]
    pub projectile: Option<SpellProjectile>,
    /// `ClearOnExit`: a target that leaves its area loses its status effects.
    #[serde(default)]
    pub clear_on_exit: bool,
    /// `ClearOnEnd`: the targets in its area lose its status effects when it ends.
    #[serde(default)]
    pub clear_on_end: bool,
    /// `SecondarySpellId`: the spell its projectile casts where it ends, or its area casts in
    /// itself (its own secondary and tertiary left out).
    #[serde(default)]
    pub secondary: Option<Box<SpellRow>>,
    /// how the shots of its secondary leave it where its projectile goes off
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SpellLaunch>,
    /// `TertiarySpellId`: the spell it casts with its secondary, in the same place (its own
    /// secondary and tertiary left out).
    #[serde(default)]
    pub tertiary: Option<Box<SpellRow>>,
    /// How long the slice of its `SpellPrefabPath` keeps its area, ms: the first timed event of
    /// the slice that turns off its detection volume ([`SpellRow::lasting_ms`]); for a spell its
    /// parent casts in the parent's area, the parent's lasting ([`SpellRow::inner_spells`]).
    #[serde(default)]
    pub slice_lasting_ms: Option<u64>,
    /// `AttachToOwner`: its area moves with its caster.
    #[serde(default)]
    pub attach_to_owner: bool,
    /// `Siphon`: it ties its caster to the one target its shot met, at most its radius away; it
    /// takes no other target in that radius. Observed in 24 retail ledgers (both
    /// `VoidGauntlet_DrainingTether`, 20 m, and `Blunderbuss_ClawShot_Tether`, 100 m): 659 own
    /// hits on a tied target, 2 of them with a second tied target within 1 s, 113 with a hit on
    /// a target that was not tied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub siphon: bool,
    /// The one-shot damage volumes of the slice of its `SpellPrefabPath`
    /// ([`SpellBlast`]), in slice order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blasts: Vec<SpellBlast>,
    /// The box its area is, when it stands ahead of its caster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead_box: Option<AheadBox>,
    /// when its slice removes itself, ms: it ends its area ([`SpellRow::lasting_ms`]), its
    /// entity and its volumes with a beat ([`SpellRow::pulses_end_ms`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_life_ms: Option<u64>,
    /// no retail recording shows its new life: its slice does not cut its `Duration`, and its
    /// entity stays a moment at least
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keeps_old_life: bool,
    /// the volumes of its slice that hit at a beat, in slice order
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulses: Vec<PulseVolume>,
    /// the volumes of its slice that give status effects, in slice order
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gifts: Vec<GiftVolume>,
    /// when the first volume comes on that only the effect areas of its slice give to players, ms
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub areas_from_ms: Option<u64>,
    /// the volume of its slice meets the structures of a fort too, by its collision filter
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub structures: bool,
    /// the hit of its own row does not end a player at death's door, by the volume of its slice
    /// that has that row
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spares_downed: bool,
    /// what it throws while it stands
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rain: Option<Box<SpellRain>>,
    /// what it leaves on the way of the one that it goes with
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trail: Option<Box<SpellTrail>>,
    /// what it casts by itself while it stands
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casts: Vec<SliceCast>,
    /// what a player that steps into it sets off
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touch: Option<Box<SliceTouch>>,
    /// how a mob throws it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thrown: Option<Box<SpellThrow>>,
}

/// a volume of a slice that ends it as a player steps in. Observed (retail): the ball of
/// `ai_mammoth_permafrost_ball` went 1.6 and 1.9 s after its card, 0.5 s after it met a player,
/// and else after 4.5 s
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceTouch {
    /// when it comes on, ms after the slice starts
    #[serde(default)]
    pub from_ms: u64,
    /// its shape
    pub shape: PulseShape,
    /// where it is
    #[serde(default)]
    pub path: PulsePath,
    /// the volumes that the touch turns on, their times from the touch
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulses: Vec<PulseVolume>,
    /// those that give effects
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gifts: Vec<GiftVolume>,
    /// from the touch until the slice goes, ms
    pub gone_ms: u64,
}

/// a volume of a spell's slice that gives status effects (`PersistentAreaStatusEffect`).
///
/// Observed (client code, `FUN_143fe6ca0`): who steps in waits the first delay, loses what it
/// removes, then gets what it gives; its collision filter alone says who, and they come from the
/// caster of the spell
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GiftVolume {
    /// when it comes on, ms after the slice starts
    #[serde(default)]
    pub from_ms: u64,
    /// when it goes off; `None`: with the spell
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// what it gives, to whom and where
    pub area: SignalArea,
}

impl GiftVolume {
    /// whether it is on `since_ms` after its slice started
    pub fn is_on(&self, since_ms: u64) -> bool {
        is_between(since_ms, (self.from_ms, self.until_ms))
    }

    /// this volume in the slice of the spell `row`, without the effects that the row gives by itself;
    /// `None` for one that then does nothing, or with no shape in a spell with no radius
    pub fn for_spell(self, row: &SpellData) -> Option<Self> {
        let own = effects_of(row);
        let is_own = |effect: &String| own.iter().any(|own| own.eq_ignore_ascii_case(effect));
        let mut area = self.area;
        area.effects.retain(|effect| !is_own(effect));
        if area.effects.is_empty() && area.removes.is_empty() {
            return None;
        }
        area.shape = area.shape.in_spell(row)?;
        Some(Self { area, ..self })
    }
}

/// a spell that a thing of a spell's slice casts by itself (`AutoSpellComponent`), at its own place
/// and from the caster of that one.
///
/// Observed (retail): Typhon's thorns 2.53 to 2.60 s after their thing and then each 2.0 s (58 in two
/// recordings), Thorpe's puddle at 2.2 to 2.3 s (198), the blade of the heiress at 3.1 to 3.3 s (36)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceCast {
    /// the spell
    pub spell: String,
    /// the first one, ms after the slice starts
    pub from_ms: u64,
    /// when it stops; `None`: with the slice
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// the time from one to the next, ms; `None`: one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<u64>,
    /// the place of the thing that casts it, in the slice
    pub place: Rigid,
    /// it waits for a player in here
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<CastNear>,
}

/// the volume in which a thing looks for a player to cast at. Observed (retail, 962 and 967): a sun
/// of the lotus scarab with nobody in its 20 m cast nothing until one came in, and then each 7 s
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CastNear {
    /// its shape
    pub shape: PulseShape,
    /// its place in the slice
    pub place: Rigid,
}

/// what a spell of `CastingTypes` `Burnout` leaves behind the one that it goes with: its
/// `SecondarySpellID`, as it opens and then each `CastDistance` metres of that one.
///
/// Observed (retail, 503 such spells of 14 kinds): the rush of the gorilla left one with its card and
/// the next 6.00 m on, in a straight line; the fire of Thorpe 1.00 m, the slime 3 m
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellTrail {
    /// the way from one to the next, m
    pub step_m: f32,
    /// one of them
    pub dropped: Box<SpellRow>,
}

/// the `CastingTypes` of a spell with a trail
const TRAIL_CASTING: &str = "Burnout";

impl SpellTrail {
    /// the step of the trail of the spell `row`, whose `SecondarySpellID` is `dropped`; `None` for no
    /// trail
    pub fn step_of(row: &SpellData, dropped: &SpellData) -> Option<f32> {
        let leaves = row.casting_types.as_deref() == Some(TRAIL_CASTING);
        // some metres
        let step_m = dropped.cast_distance.map(|distance| distance as f32);
        step_m.filter(|step_m| leaves && *step_m > 0.0)
    }
}

/// the shots of a spell of `CastingTypes` `Meteor`: one each `SpawnRate`, a thing of its own of
/// the `SecondaryPrefabPath`.
///
/// Observed (retail, 1,401 rains of 45 spells): `Duration` over `SpawnRate` shots, or `NumToSpawn`
/// if that is fewer, and with the last of those the rain goes (`Werewolf_Lord_Rock_Meteor_Player`:
/// three, 0.5 s apart, gone at 1.1 s)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellRain {
    /// the time from one shot to the next, ms
    pub every_ms: u64,
    /// how many there are at most; `None`: as long as it stands
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shots: Option<u32>,
    /// it goes with its last shot
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ends_with_last: bool,
    /// where they come
    pub spread: RainSpread,
    /// each stands on the ground (a `CastHeight`), else as high as the rain
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_ground: bool,
    /// each lies on the slope of that ground (`ProjRaycastOrientation`), else it is turned as the
    /// rain
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_slope: bool,
    /// one shot
    pub shot: Box<SpellRow>,
}

/// where the shots of a rain come
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum RainSpread {
    /// anywhere, as many in each metre from the middle to this one (`CastRadius`). Observed
    /// (retail, `Trial_Quest_Dracula_Starfall` and others): even in the distance, not in the area
    Chance(f32),
    /// one on each place of a sunflower (`EvenlyDistributeMeteorSpawns`)
    Even {
        /// how many places it has
        points: u32,
        /// how far out the last ones are, m (`Radius`)
        radius_m: f32,
        /// none is nearer to the middle, m (`InnerRadius`)
        inner_m: f32,
    },
}

/// the turn from one place of a sunflower to the next, degrees
const GOLDEN_ANGLE_DEG: f32 = 137.508;

/// the places of a sunflower of `points` places in `radius_m` whose turns start `shift` places on;
/// those under `inner_m` are left out. Observed (retail, `AI_Adiana_EruptionShot`, 20 places in
/// 20 m): one in the middle, then 3.59, 6.23, 8.03 to 17.23 m, and 7 at 20 m
pub fn sunflower((points, radius_m, inner_m): (u32, f32, f32), shift: u32) -> Vec<[f32; 2]> {
    // some tens of places
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let edge = (2.0 * (points as f32).sqrt()).floor() as u32;
    #[allow(clippy::cast_precision_loss)]
    let away_m = |place: u32| {
        if place == 0 {
            0.0
        } else if place + edge > points {
            radius_m
        } else {
            let share = (place as f32 - HALF) / (points as f32 - (edge + 1) as f32 * HALF);
            radius_m * share.sqrt()
        }
    };
    let places = (0..points).map(|place| (away_m(place), (place + shift) % points));
    places
        .filter(|(away_m, _)| *away_m >= inner_m)
        .map(|(away_m, turn)| {
            #[allow(clippy::cast_precision_loss)]
            let (sin, cos) = (turn as f32 * GOLDEN_ANGLE_DEG).to_radians().sin_cos();
            [away_m * cos, away_m * sin]
        })
        .collect()
}

/// the `CastingTypes` of a rain
const RAIN_CASTING: &str = "Meteor";

/// the id and the prefab of the shots of the spell `row`; `None` for no rain
pub fn rain_shot(row: &SpellData) -> Option<(String, &str)> {
    let rains = row.casting_types.as_deref() == Some(RAIN_CASTING);
    let prefab = row.secondary_prefab_path.as_deref().map(str::trim);
    let prefab = prefab.filter(|prefab| rains && !prefab.is_empty())?;
    Some((format!("{}/shot", row.spell_id), prefab))
}

impl SpellRain {
    /// the rain of the spell `row`, whose shots are `shot`; `None` for one with no `SpawnRate`
    pub fn of_data(row: &SpellData, shot: SpellRow) -> Option<Self> {
        let above_0 = |cell: Option<i64>| {
            cell.and_then(|cell| u64::try_from(cell).ok())
                .filter(|cell| *cell > 0)
        };
        // lengths of metres
        let metres = |cell: Option<f64>| cell.unwrap_or_default() as f32;
        let every_ms = above_0(row.spawn_rate)?;
        let in_time = above_0(row.duration)
            .and_then(|lasting_ms| u32::try_from(lasting_ms / every_ms).ok())
            .map(|shots| shots.max(1));
        let most = above_0(row.num_to_spawn).and_then(|most| u32::try_from(most).ok());
        let even = row.evenly_distribute_meteor_spawns == Some(true);
        let on_ground = metres(row.cast_height) > 0.0;
        Some(Self {
            every_ms,
            shots: in_time.into_iter().chain(most).min(),
            ends_with_last: most.is_some_and(|most| in_time.is_none_or(|shots| most <= shots)),
            spread: match in_time.filter(|_| even) {
                Some(points) => RainSpread::Even {
                    points,
                    radius_m: metres(row.radius),
                    inner_m: metres(row.inner_radius),
                },
                None => RainSpread::Chance(metres(row.cast_radius)),
            },
            on_ground,
            on_slope: on_ground && row.proj_raycast_orientation.is_some(),
            shot: Box::new(shot),
        })
    }
}

/// a damage volume of a spell's slice that hits the targets in it, at a beat or one time. Observed in the
/// client data: 103 spells have one or more with a beat, as `undead_gravedigger_siphon` (0.35 s,
/// `Undead_GraveDigger_Siphon`, a wedge from 0.5 m to 3.0 m ahead)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulseVolume {
    /// the time between two hits on a target, ms; `None`: one hit, as it comes on.
    ///
    /// Observed (retail, one hit per cast): `AI_Naga_AngryEarth_MassiveAOE` 7.1 s after its card,
    /// `AI_Swamp_Archer_Volley` 1.2 s (16 hits), `Upyr_Thrall_SoulHunter_SoulRip` 1.95 s
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<u64>,
    /// its damage table; `None`: that of the caster
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_table: Option<String>,
    /// its damage row
    pub damage_row: String,
    /// whose base damage it hits with
    #[serde(default)]
    pub base: PulseBase,
    /// when it comes on, ms after the slice starts
    #[serde(default)]
    pub from_ms: u64,
    /// when it goes off; `None`: with the spell
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// who it hits
    #[serde(default)]
    pub hits: PulseTargets,
    /// a wall or a boulder between it and a target keeps it from that one
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_sight: bool,
    /// a block does not stop it, whatever its row says
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unblockable: bool,
    /// it does not end a player at death's door (`m_doNotKillOnDeathsDoor`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spares_downed: bool,
    /// its shape
    pub shape: PulseShape,
    /// where it is
    #[serde(default)]
    pub path: PulsePath,
    /// its entity in a slice whose signals open it without an end: one of them can close it
    /// ([`crate::slice_signals::SignalDeeds::turns`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<u64>,
}

/// whose base damage a volume hits with.
///
/// Observed (retail, a hit over the share that the armor let through): the 6,000 of
/// `Dungeon_CutlassKeys00_TornadoTrap` times its row's 0.2 is 1,200.0; the eruption (4,650) and
/// the tick (10,000 times 0.25) of `AI_IoN_Lost_Thorpe_DomainOverlord_Puddle` stand as 1.86 to 1
/// in two recordings; `AI_IoN_Lost_Thorpe_HungerOfVoid` hits for 3,458, by its own row
/// `Dryad_Siren` 3,580 and by its boss 10,788.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PulseBase {
    /// its caster's (`m_inheritSourceBaseDamage`)
    #[default]
    Caster,
    /// that of its slice's vitals row (`m_inheritVitalsBaseDamage`)
    Vitals,
    /// this one (`m_baseDamage`)
    Fixed(u32),
}

/// who a volume hits, by its collision filter (`default.collisionfilters`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PulseTargets {
    /// players (`OnlyPlayerTarget`, `PlayerOnly`)
    #[default]
    Players,
    /// players and mobs that are foes of the caster (`CharacterTarget`)
    Foes,
    /// mobs of this category, foe or not (`AngryEarthAggroShareCast`: `AngryEarth`; `AI`: all), and
    /// the things that count among them
    Mobs(String),
    /// the things of foes that a swing breaks (`IceGauntlet_Entomb`, the ice around a player)
    Things,
}

/// the shape of a volume with a beat
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PulseShape {
    /// that of its spell: the row's `Radius` and `Height`
    OfItsSpell,
    /// an upright prism
    Prism {
        /// the corners of its ground plan, m: to the right of the look and along it
        corners: Vec<[f32; 2]>,
        /// how high it goes up, m
        height_m: f32,
    },
    /// a sphere, a capsule, a box or a cylinder
    Solid(ShapeKind),
    /// the box along the world's axes around the turned own box of this shape: for a prism or a
    /// cylinder that its slice does not mark as exact.
    ///
    /// Observed (retail, 46 siphons of the grave digger): a player outside the wedge and in the
    /// box around it was hit in 20 of 26 samples, one outside both in 26 of 447.
    /// Observed (retail, the core of the seraph's extinguishing pyre, a cylinder of 2 m turned by
    /// 26 degrees): 2 of its 5 hits took a player beside the circle, 0.66 m off it in one, and in
    /// this box.
    /// Unknown: a box or a capsule. No recording has a player in the box around a long one
    /// (`AI_Mordred_Ritual`, `AI_Gorilla_Boss_FlamingRush_Spawn`) and beside it when it hits, and
    /// nobody cast `AI_LostHeiress_WitheringWave` or `AI_Thorpe_MistShockwave_*` in one. They keep
    /// their own shape
    Boxed(Box<PulseShape>),
}

/// where a volume is in the frame of its slice
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulsePath {
    /// the time between two poses, ms; 0 for a volume that stands
    pub step_ms: u64,
    /// its poses from the time that it comes on
    pub poses: Vec<Rigid>,
    /// after its last pose it goes on from this one again and again; `None`: it stays
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lap_from: Option<u32>,
}

impl Default for PulsePath {
    fn default() -> Self {
        Self {
            step_ms: 0,
            poses: vec![Rigid::IDENTITY],
            lap_from: None,
        }
    }
}

impl PulsePath {
    /// the pose `on_ms` after the volume came on
    pub fn pose_at(&self, on_ms: u64) -> Option<Rigid> {
        let last_ms = self.step_ms * (self.poses.len() as u64).saturating_sub(1);
        let into_ms = match self.lap_from.map(|from| u64::from(from) * self.step_ms) {
            Some(from_ms) if on_ms > last_ms && from_ms < last_ms => {
                from_ms + (on_ms - from_ms) % (last_ms - from_ms)
            }
            _ => on_ms,
        };
        // times of seconds
        #[allow(clippy::cast_precision_loss)]
        pose_between(&self.poses, self.step_ms as f32, into_ms as f32)
    }
}

/// whether `since_ms` is in the time from `from_ms` until `until_ms`
fn is_between(since_ms: u64, (from_ms, until_ms): (u64, Option<u64>)) -> bool {
    since_ms >= from_ms && until_ms.is_none_or(|until_ms| since_ms < until_ms)
}

/// the `Radius` of the spell `row`, m, when it has one
fn radius_of(row: &SpellData) -> Option<f32> {
    // lengths of metres
    let radius_m = row.radius.map(|radius| radius as f32);
    radius_m.filter(|radius_m| *radius_m > 0.0)
}

impl PulseShape {
    /// this shape in the slice of the spell `row`: one of its spell takes the row's `Radius` and
    /// `Height`; `None` for that one in a spell with no radius
    fn in_spell(self, row: &SpellData) -> Option<Self> {
        if self != Self::OfItsSpell {
            return Some(self);
        }
        let radius_m = radius_of(row)?;
        let half_height_m = row.height.map(|height| height as f32 * HALF);
        Some(Self::Solid(match half_height_m {
            Some(half_height_m)
                if row.shape_types.as_deref() == Some(CYLINDER_SHAPE) && half_height_m > 0.0 =>
            {
                ShapeKind::Cylinder {
                    radius_m,
                    half_height_m,
                }
            }
            _ => ShapeKind::Sphere { radius_m },
        }))
    }
}

impl PulseVolume {
    /// whether it is on `since_ms` after its slice started
    pub fn is_on(&self, since_ms: u64) -> bool {
        is_between(since_ms, (self.from_ms, self.until_ms))
    }

    /// this volume in the slice of the spell `row`, which is its only one when `alone`; `None`
    /// for one with no shape in a spell with no radius.
    ///
    /// Observed (retail): a lone round volume on the middle of its slice takes the row's
    /// `Radius`: `AnubianGuardian_Horus_Boss_Explosion` hit at 7.2 m (row 7, volume 4.5),
    /// `AI_Evil_Knight_Flamekeeper_Incinerate` at 6.3 m (row 6, volume 5) and the first hits of
    /// `AI_Trial_Quest_Seraphim_Boss_Mute_Seraph_Cataclysm_FireAOE` came at 3.5 to 3.9 m
    /// (row 3.5, volume 6).
    pub fn for_spell(self, row: &SpellData, alone: bool) -> Option<Self> {
        let radius_m = radius_of(row);
        // the filter of a volume for mobs is no proof for it
        let alone = alone && self.every_ms.is_some() && self.hits == PulseTargets::Players;
        let stands_on_middle =
            self.path.step_ms == 0 && self.path.poses.iter().all(|pose| pose.translation == ZERO);
        let (shape, boxed) = match self.shape {
            PulseShape::Boxed(shape) => (*shape, true),
            shape => (shape, false),
        };
        let shape = match (shape, radius_m) {
            (PulseShape::Solid(ShapeKind::Sphere { .. }), Some(radius_m))
                if alone && stands_on_middle =>
            {
                PulseShape::Solid(ShapeKind::Sphere { radius_m })
            }
            (PulseShape::Solid(ShapeKind::Cylinder { half_height_m, .. }), Some(radius_m))
                if alone && stands_on_middle =>
            {
                PulseShape::Solid(ShapeKind::Cylinder {
                    radius_m,
                    half_height_m,
                })
            }
            (shape, _) => shape.in_spell(row)?,
        };
        let shape = if boxed {
            PulseShape::Boxed(Box::new(shape))
        } else {
            shape
        };
        Some(Self { shape, ..self })
    }
}

/// The area of a `Box` spell with a `CharRelPosOffsetY` and no `CastDistance`
/// (`Blunderbuss_LingeringFlow`): a box around its place, turned as the caster looked. Observed
/// (retail, 6 casts of the own player in 3 captures): the spell stood 2.99 to 3.01 m from the
/// caster along its look, turned the same way, for an offset of 3. The caster stood still 3 m
/// behind that place and got the effect; it lost it on its way out about 5 m along the box and
/// about 3 m to the side, for `Length` 5 and `Radius` 3. Its height is not read: Unknown.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AheadBox {
    /// How far ahead of the caster its middle is, m (`CharRelPosOffsetY`).
    pub ahead_m: f32,
    /// How far it goes to each side of its middle, m (`Radius`).
    pub half_width_m: f32,
    /// How far it goes ahead of and behind its middle, m (`Length`).
    pub half_length_m: f32,
}

impl AheadBox {
    /// The box of the `SpellData` row `row`.
    fn of(row: &SpellData) -> Option<Self> {
        let is_ahead = row.shape_types.as_deref() == Some(BOX_SHAPE) && row.cast_distance.is_none();
        let ahead = row.char_rel_pos_offset_y.filter(|ahead| *ahead > 0.0);
        // Lengths of metres.
        let of = |ahead: f64, radius: f64, length: f64| Self {
            ahead_m: ahead as f32,
            half_width_m: radius as f32,
            half_length_m: length as f32,
        };
        ahead
            .filter(|_| is_ahead)
            .and_then(|ahead| Some(of(ahead, row.radius?, row.length?)))
    }
}

/// A damage volume of a spell's slice: from `after_ms` after its area opens until `until_ms`, it
/// hits each target inside its radius once with its damage row, and a pull of that row goes
/// toward the area's centre. Observed in the client data (`greataxe_gravitywell_vortex`):
/// Gravity Well's vortex pulls with `GreatAxe_GravityWell_Vortex` in 4 m from 0 to 3.5 s, roots
/// with `GreatAxe_GravityWell_Vortex_Root` in 0.5 m from 0 to 1.0 s, and bursts with
/// `GreatAxe_GravityWell_Burst` in 4 m from 3.0 s; the spell row names none of these rows.
/// Inferred: a target is taken once while the volume is active (the root's volume is a
/// detection capsule that the slice turns off at 1.0 s).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellBlast {
    /// When it starts to hit, ms after its area opens.
    pub after_ms: u64,
    /// When it stops, ms after its area opens; `None`: when its area ends.
    pub until_ms: Option<u64>,
    /// Its radius, m.
    pub radius_m: f32,
    /// Its damage row.
    pub damage_row: String,
    /// The projectile of its slice turns it on where it hits: `after_ms` counts from there, and
    /// it hits one time. Observed: `mortar_shot`'s 3 m `Explosion` (`Blunderbuss_Mortar_Charge`).
    /// In 303 retail shots the shell's own hit is 0 (`Blunderbuss_ZeroDamage_Mortar`) and the
    /// blast's hit comes with it; 790 of 820 hits on others come in that moment, though the
    /// slice stays for 3 s.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_impact: bool,
    /// [`PulseVolume::spares_downed`]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spares_downed: bool,
}

/// The spells whose slice turns a volume on for a moment that has no shape and no damage row: it
/// hits in the spell's `Radius` with the spell's `DamageTableRow`. Observed: `Elite_Explosion` and
/// `Elite_Corruption_Explosion` turn theirs on at 1.7 s and off at 1.9 s, and in 111 retail blasts
/// the one hit came 1.68 s after the object. A spell that is not here keeps its hit as its area
/// opens.
pub const OWN_VOLUME_SPELLS: [&str; 2] = ["AI_Explosion", "AI_Corruption_Explosion"];

/// Whether spell `id` is one of [`OWN_VOLUME_SPELLS`].
pub fn hits_in_own_volume(id: &str) -> bool {
    OWN_VOLUME_SPELLS
        .iter()
        .any(|spell| spell.eq_ignore_ascii_case(id))
}

impl SpellBlast {
    /// A slice's volume with no reach and no damage row of its own ([`SpellBlast::for_spell`]).
    pub const fn of_its_spell(after_ms: u64, until_ms: Option<u64>) -> Self {
        Self {
            after_ms,
            until_ms,
            radius_m: 0.0,
            damage_row: String::new(),
            on_impact: false,
            spares_downed: false,
        }
    }

    /// This volume in the slice of the spell `row`: one of [`SpellBlast::of_its_spell`] takes the
    /// radius and the row of an [`OWN_VOLUME_SPELLS`] spell and is none of another spell's.
    pub fn for_spell(self, row: &SpellData) -> Option<Self> {
        if self.radius_m > 0.0 || !self.damage_row.is_empty() {
            return Some(self);
        }
        if !hits_in_own_volume(&row.spell_id) {
            return None;
        }
        Some(Self {
            // A length of metres.
            radius_m: row.radius? as f32,
            damage_row: row.damage_table_row.clone()?,
            ..self
        })
    }
}

/// The separator of a spell row's status effects (`A,B`).
const SPELL_EFFECT_SEPARATOR: char = ',';
/// A text cell that is on (`ClearOnExit`).
const CELL_TRUE: &str = "1";
/// The `ShapeTypes` of a box.
const BOX_SHAPE: &str = "Box";
/// The `ShapeTypes` of a cylinder.
const CYLINDER_SHAPE: &str = "Cylinder";
/// Half, for the half height of a cylinder.
const HALF: f32 = 0.5;

/// the `StatusEffects` of the spell `row`, in order
fn effects_of(row: &SpellData) -> Vec<String> {
    let cells = row.status_effects.iter();
    cells
        .flat_map(|effects| effects.split(SPELL_EFFECT_SEPARATOR))
        .map(str::trim)
        .filter(|effect| !effect.is_empty())
        .map(str::to_owned)
        .collect()
}

impl SpellRow {
    /// The spell of the `SpellData` row `row`: its `ManaCost` id costs `mana_cost`, it flies as
    /// `projectile`, it casts `secondary` and `tertiary` (`inner`) where it ends, and its slice
    /// keeps its area `slice_lasting_ms` and holds the damage volumes `blasts` and `pulses`.
    pub fn of_data(
        row: &SpellData,
        mana_cost: Option<f32>,
        projectile: Option<SpellProjectile>,
        [secondary, tertiary]: [Option<SpellRow>; 2],
        (slice_lasting_ms, blasts, pulses): (Option<u64>, Vec<SpellBlast>, Vec<PulseVolume>),
    ) -> Self {
        Self {
            id: row.spell_id.clone(),
            types: row.spell_types.clone(),
            shape: row.shape_types.clone(),
            // Lengths of metres.
            radius_m: row.radius.map(|radius| radius as f32),
            cast_distance_m: row.cast_distance.map(|distance| distance as f32),
            duration_ms: row.duration,
            damage_row: row.damage_table_row.clone(),
            status_effects: effects_of(row),
            target_types: row.target_types.clone(),
            mana_cost,
            projectile,
            clear_on_exit: row.clear_on_exit.as_deref() == Some(CELL_TRUE),
            clear_on_end: row.clear_on_end == Some(true),
            secondary: secondary.map(Box::new),
            split: SpellLaunch::of(row),
            tertiary: tertiary.map(Box::new),
            slice_lasting_ms,
            attach_to_owner: row.attach_to_owner == Some(true),
            siphon: row.siphon == Some(true),
            blasts,
            ahead_box: AheadBox::of(row),
            slice_life_ms: None,
            keeps_old_life: false,
            pulses,
            gifts: Vec::new(),
            areas_from_ms: None,
            structures: false,
            spares_downed: false,
            rain: None,
            trail: None,
            casts: Vec::new(),
            touch: None,
            thrown: None,
        }
    }

    /// a shot of a rain: it stands `life_ms`, and its slice holds `pulses` and `gifts`
    pub fn of_shot(
        id: String,
        life_ms: Option<u64>,
        (pulses, gifts): (Vec<PulseVolume>, Vec<GiftVolume>),
    ) -> Self {
        Self {
            id,
            types: None,
            shape: None,
            radius_m: None,
            cast_distance_m: None,
            duration_ms: life_ms.and_then(|life_ms| i64::try_from(life_ms).ok()),
            damage_row: None,
            status_effects: Vec::new(),
            target_types: None,
            mana_cost: None,
            projectile: None,
            clear_on_exit: false,
            clear_on_end: false,
            secondary: None,
            split: None,
            tertiary: None,
            slice_lasting_ms: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            slice_life_ms: life_ms,
            keeps_old_life: false,
            pulses,
            gifts,
            areas_from_ms: None,
            structures: false,
            spares_downed: false,
            rain: None,
            trail: None,
            casts: Vec::new(),
            touch: None,
            thrown: None,
        }
    }

    /// Its blasts where its projectile lands ([`SpellBlast::on_impact`]): when each comes, ms
    /// after that, and a spell that is that blast alone.
    pub fn impacts(&self) -> impl Iterator<Item = (u64, Self)> + '_ {
        self.blasts
            .iter()
            .filter(|blast| blast.on_impact)
            .map(|blast| {
                let alone = Self {
                    damage_row: None,
                    status_effects: Vec::new(),
                    duration_ms: None,
                    slice_lasting_ms: None,
                    projectile: None,
                    secondary: None,
                    split: None,
                    tertiary: None,
                    blasts: vec![SpellBlast {
                        after_ms: 0,
                        ..blast.clone()
                    }],
                    ..self.clone()
                };
                (blast.after_ms, alone)
            })
    }

    /// a `Duration` above 0, ms
    pub fn timed_ms(&self) -> Option<u64> {
        self.duration_ms
            .and_then(|duration| u64::try_from(duration).ok())
            .filter(|duration| *duration > 0)
    }

    /// whether its row says that it has no end (`Duration` -1)
    pub fn has_no_time(&self) -> bool {
        self.duration_ms.is_some_and(|duration_ms| duration_ms < 0)
    }

    /// How long its area lasts: a `Duration` above 0, at most until its slice removes itself;
    /// else, when it does not fly, as long as its slice keeps it
    /// ([`SpellRow::slice_lasting_ms`]); else one pass (`None`). Observed (retail, the entities
    /// of 34 spells): `AI_Staggered_Telegraph` went at 2.0 s (`Duration` 6.0, slice 2.0),
    /// `AI_Fulgoris_Blight_Spew` at 10.0 s (1000, 10.0). Observed in the
    /// client data: `VoidGauntlet_NullChamber_AoE` (Oblivion, `Duration` -1) turns off its
    /// detection volume 6 s after its slice starts and removes the slice at 7 s.
    pub fn lasting_ms(&self) -> Option<u64> {
        self.timed_ms()
            .map(|timed_ms| {
                self.slice_life_ms
                    .filter(|_| !self.keeps_old_life)
                    .map_or(timed_ms, |life| life.min(timed_ms))
            })
            .or(self.slice_lasting_ms.filter(|_| self.projectile.is_none()))
    }

    /// whether its slice has a volume that hits or gives effects
    pub fn has_volumes(&self) -> bool {
        !(self.pulses.is_empty() && self.gifts.is_empty() && self.areas_from_ms.is_none())
    }

    /// when its volumes end, ms after its slice starts: at its `Duration` or as its
    /// slice goes, whichever is first; `None` for neither.
    ///
    /// Observed (retail, the entities of 45 spells): `AI_Evil_Knight_Flamekeeper_Incinerate` went at
    /// 2.5 s (`Duration` 2.5, slice 4.0), `AnubianGuardian_Horus_Boss_Explosion` at 1.0 s
    /// (6.0, 1.0). Inferred: a `Duration` that is over before the first volume comes on
    /// (`AI_Thorpe_MistShockwave_Projectile_Base`, 1 ms) is no end of them.
    pub fn pulses_end_ms(&self) -> Option<u64> {
        let starts = self.pulses.iter().map(|pulse| pulse.from_ms);
        let first_ms = starts
            .chain(self.gifts.iter().map(|gift| gift.from_ms))
            .chain(self.areas_from_ms)
            .min()?;
        let duration_ms = self
            .duration_ms
            .and_then(|duration| u64::try_from(duration).ok())
            .filter(|duration_ms| *duration_ms > first_ms.max(1));
        [duration_ms, self.slice_life_ms]
            .into_iter()
            .flatten()
            .min()
    }

    /// The spells it casts in its own area where it ends: its secondary and its tertiary, each
    /// with this spell's shape, radius and lasting where the row has none. Observed in the data:
    /// Oblivion's `VoidGauntlet_NullChamber_DoT` and `_Empower`, the Slam upgrade's
    /// `Spell_Flail_Slam_AOE_DoT` and `_Support`, and Ice Shower's `IceMagic_Spell_Shower_Frostbite`
    /// and `_Quick` have no `Radius` and no `Duration` above 0, and only their parent's area
    /// holds the targets they apply to. One without a lasting of its own clears as this spell
    /// does. Observed (retail, one recording, two walls): the haste of `_Quick`, whose row clears
    /// nothing, went off as its holder left the wall, whose row clears on exit.
    pub fn inner_spells(&self) -> impl Iterator<Item = Self> + '_ {
        [&self.secondary, &self.tertiary]
            .into_iter()
            .flatten()
            .map(|inner| {
                let own_ms = inner.lasting_ms();
                let as_parent = own_ms.is_none();
                Self {
                    shape: inner.shape.clone().or_else(|| self.shape.clone()),
                    radius_m: inner.radius_m.or(self.radius_m),
                    slice_lasting_ms: own_ms.or_else(|| self.lasting_ms()),
                    clear_on_exit: inner.clear_on_exit || (as_parent && self.clear_on_exit),
                    clear_on_end: inner.clear_on_end || (as_parent && self.clear_on_end),
                    ..(**inner).clone()
                }
            })
    }
}

/// The projectile of a spell: its `RangedAttackProfile` / `RangedAttackName` in the ranged
/// attack database and its prefab's flight.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpellProjectile {
    /// `m_maxRange`.
    pub range_m: f32,
    /// `m_projectileRadius`.
    pub radius_m: f32,
    /// `m_projectileAccelDelayDist`: gravity starts once it flew so far.
    pub drop_after_m: f32,
    /// How it flies; `None` for a hit scan (`m_isHitScan`).
    pub flight: Option<Flight>,
    /// how it loses damage over distance; `None`: it does not
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falloff: Option<DamageFalloff>,
    /// how it bounces off the level; `None`: it stops there
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounce: Option<Bounce>,
}

/// How the shots of a spell's `SecondarySpellID` leave its projectile: each at
/// `SecondarySpellProjectileLaunchAngles` from its way, toward a point `CastDistance` ahead and
/// as high as `SecondaryProjectileLaunchMinZSpeeds` to `MaxZSpeeds`, from
/// `SecondaryProjectileLaunchZOffset` above it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellLaunch {
    /// one shot each, degrees
    pub angles_deg: Vec<f32>,
    /// `SecondaryProjectileLaunchMinZSpeeds`, by shot
    pub min_up_m: Vec<f32>,
    /// `SecondaryProjectileLaunchMaxZSpeeds`, by shot
    pub max_up_m: Vec<f32>,
    /// `SecondaryProjectileLaunchZOffset`, m
    pub z_offset_m: f32,
    /// `CastDistance`, m
    pub distance_m: f32,
}

impl SpellLaunch {
    /// the launch of the row, when it names a secondary spell and its angles
    fn of(row: &SpellData) -> Option<Self> {
        row.secondary_spell_id.as_ref()?;
        let list = |cell: &Option<String>| -> Vec<f32> {
            let cells = cell.as_deref().unwrap_or_default().split(',');
            cells.filter_map(|cell| cell.trim().parse().ok()).collect()
        };
        let angles_deg = list(&row.secondary_spell_projectile_launch_angles);
        if angles_deg.is_empty() {
            return None;
        }
        // lengths of metres
        let metres = |cell: Option<f64>| cell.unwrap_or_default() as f32;
        Some(Self {
            angles_deg,
            min_up_m: list(&row.secondary_projectile_launch_min_z_speeds),
            max_up_m: list(&row.secondary_projectile_launch_max_z_speeds),
            z_offset_m: metres(row.secondary_projectile_launch_z_offset),
            distance_m: metres(row.cast_distance),
        })
    }
}

/// The hit or the shot of an ability fragment, as a basic attack's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FragmentHit {
    /// The Mannequin tags of the fragment's entry it is of.
    pub tags: Vec<String>,
    /// The hit, with the name of its fragment.
    pub attack: BasicAttack,
}

/// The cooldowns that the abilities of a weapon start or test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponCooldowns {
    /// The item classes of the weapon; empty for the abilities of every weapon (such as the
    /// heart rune's).
    pub weapon_classes: Vec<String>,
    /// The `Cooldowns_Player` times, ms, by ability id.
    pub times_ms: BTreeMap<String, u64>,
}

/// The weapon accuracy of the stance and of the movement while some fragments play
/// (`SetWeaponAccuracyBonus`). The script's code sets neither value (**Unknown**: the client
/// code that calls the setters of its accuracy component).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FragmentAccuracy {
    /// The fragments.
    pub fragments: Vec<String>,
    /// The values, with their conditions.
    pub activity: AccuracyActivity,
}

/// The player ability table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerAbilities {
    /// The number of the table's form (`TABLE_VERSION`).
    pub version: u32,
    /// The client's input action names, in input-number order
    /// ([`nw_formats::input_profile`]).
    pub inputs: Vec<String>,
    /// The hits and shots of the ability fragments.
    pub hits: Vec<FragmentHit>,
    /// The spells of the game data, each once; a flying one only with its flight.
    pub spells: Vec<SpellRow>,
    /// The cooldowns of the weapons.
    pub cooldowns: Vec<WeaponCooldowns>,
    /// The weapon accuracy of the fragments.
    pub accuracy: Vec<FragmentAccuracy>,
}

impl Default for PlayerAbilities {
    fn default() -> Self {
        Self {
            version: TABLE_VERSION,
            inputs: Vec::new(),
            hits: Vec::new(),
            spells: Vec::new(),
            cooldowns: Vec::new(),
            accuracy: Vec::new(),
        }
    }
}

impl PlayerAbilities {
    /// The table of the file text `text`.
    fn parse(text: &str) -> Result<Self, PlayerAbilitiesError> {
        let FormNumber { version: found } = serde_json::from_str(text)?;
        if found != TABLE_VERSION {
            return Err(PlayerAbilitiesError::Version { found });
        }
        Ok(serde_json::from_str(text)?)
    }

    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerAbilitiesError`] when the file is missing, bad or of another form.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerAbilitiesError> {
        let path = layout.file(PLAYER_ABILITIES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| PlayerAbilitiesError::Io { path, source })?;
        Self::parse(&text)
    }

    /// Writes the table at `path`, creating parent folders.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerAbilitiesError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), PlayerAbilitiesError> {
        let io = |source| PlayerAbilitiesError::Io {
            path: path.to_path_buf(),
            source,
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        write_atomic(path, &serde_json::to_vec_pretty(self)?).map_err(io)
    }

    /// The abilities (the CRC-32 of the lower-case id) whose cooldowns belong to a weapon of the
    /// item classes `classes`; those of every weapon are left out.
    #[must_use]
    pub fn weapon_cooldowns(&self, classes: &[String]) -> HashSet<u32> {
        self.cooldowns
            .iter()
            .filter(|weapon| {
                weapon
                    .weapon_classes
                    .iter()
                    .any(|own| classes.iter().any(|class| class.eq_ignore_ascii_case(own)))
            })
            .flat_map(|weapon| weapon.times_ms.keys())
            .map(|id| lowercase_crc32(id))
            .collect()
    }

    /// The table time, ms, of the cooldown of `ability` (the CRC-32 of its lower-case id).
    #[must_use]
    pub fn cooldown_ms(&self, ability: u32) -> Option<u64> {
        self.cooldowns
            .iter()
            .flat_map(|weapon| &weapon.times_ms)
            .find(|(id, _)| lowercase_crc32(id) == ability)
            .map(|(_, time_ms)| *time_ms)
    }

    /// The weapon accuracy while `fragment` (any case) plays; `None` for a fragment that keeps
    /// the last one.
    #[must_use]
    pub fn accuracy_of(&self, fragment: &str) -> Option<&AccuracyActivity> {
        self.accuracy
            .iter()
            .find(|own| {
                own.fragments
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(fragment))
            })
            .map(|own| &own.activity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `SpellData` row of `fields`.
    fn spell_row(fields: serde_json::Value) -> SpellRow {
        let row: SpellData = serde_json::from_value(fields).expect("row");
        SpellRow::of_data(
            &row,
            None,
            None,
            [None, None],
            (None, Vec::new(), Vec::new()),
        )
    }

    /// Build 25810808 `AI_Explosion` and its slice `Elite_Explosion` (on at 1.7 s, off at 1.9 s).
    /// A volume with its own reach or row stays as it is; a spell that is not named takes none.
    #[test]
    fn a_volume_with_no_reach_takes_those_of_a_named_spell_only() {
        const ON_MS: u64 = 1_700;
        const OFF_MS: u64 = 1_900;
        let row = |id: &str| -> SpellData {
            serde_json::from_value(serde_json::json!({
                "spell_id": id,
                "radius": 5.0,
                "damage_table_row": "Explosion",
            }))
            .expect("row")
        };
        let bare = SpellBlast::of_its_spell(ON_MS, Some(OFF_MS));
        assert_eq!(
            bare.clone().for_spell(&row("AI_Explosion")),
            Some(SpellBlast {
                after_ms: ON_MS,
                until_ms: Some(OFF_MS),
                radius_m: 5.0,
                damage_row: "Explosion".to_owned(),
                on_impact: false,
                spares_downed: false,
            })
        );
        assert_eq!(bare.for_spell(&row("Dryad_Bomb")), None);
        let own = SpellBlast {
            after_ms: 0,
            until_ms: None,
            radius_m: 4.0,
            damage_row: "GreatAxe_GravityWell_Vortex".to_owned(),
            on_impact: false,
            spares_downed: false,
        };
        for id in ["AI_Explosion", "Dryad_Bomb"] {
            assert_eq!(own.clone().for_spell(&row(id)), Some(own.clone()));
        }
    }

    /// the rain of a spell of 2 s with `SpawnRate` `every_ms` and the cells `more`
    fn rain(every_ms: i64, more: serde_json::Value) -> SpellRain {
        let mut cells = serde_json::json!({
            "spell_id": "Rain", "duration": 2_000, "spawn_rate": every_ms, "cast_height": 7.5,
            "casting_types": "Meteor", "secondary_prefab_path": "Rock",
        });
        let own = cells.as_object_mut().expect("cells");
        own.extend(more.as_object().expect("cells").clone());
        let row: SpellData = serde_json::from_value(cells).expect("row");
        let (id, prefab) = rain_shot(&row).expect("a rain");
        assert_eq!((id.as_str(), prefab), ("Rain/shot", "Rock"));
        SpellRain::of_data(&row, SpellRow::of_shot(id, None, Default::default())).expect("a rain")
    }

    /// Retail: `Werewolf_Lord_Rock_Meteor_Player` (`NumToSpawn` 3) threw three and was gone,
    /// `AI_Adiana_EruptionShot` 20 in its 2 s, `Werewolf_Lord_Rock_Meteor_Large` until its death.
    #[test]
    fn a_rain_throws_for_its_duration_or_as_many_as_it_names() {
        let named = rain(500, serde_json::json!({ "num_to_spawn": 3 }));
        assert_eq!((named.shots, named.ends_with_last), (Some(3), true));
        let more = rain(500, serde_json::json!({ "num_to_spawn": 9 }));
        assert_eq!((more.shots, more.ends_with_last), (Some(4), false));
        let timed = rain(100, serde_json::json!({}));
        assert_eq!((timed.shots, timed.ends_with_last), (Some(20), false));
        let endless = rain(
            400,
            serde_json::json!({ "duration": -1, "cast_radius": 16.0 }),
        );
        assert_eq!(endless.shots, None);
        assert_eq!(endless.spread, RainSpread::Chance(16.0));
        let row: SpellData =
            serde_json::from_value(serde_json::json!({ "spell_id": "Bomb" })).expect("row");
        assert_eq!(rain_shot(&row), None);
    }

    #[test]
    fn the_shots_of_a_rain_lie_on_the_slope_when_they_come_from_above() {
        let lies = |height: f64| {
            let cells = serde_json::json!({
                "cast_height": height, "proj_raycast_orientation": "ZNegative",
            });
            let rain = rain(100, cells);
            (rain.on_ground, rain.on_slope)
        };
        assert_eq!(lies(10.0), (true, true));
        assert_eq!(lies(0.0), (false, false));
        let plain = rain(100, serde_json::json!({}));
        assert_eq!((plain.on_ground, plain.on_slope), (true, false));
    }

    /// Retail: the distances of the shots of `AI_Adiana_EruptionShot` (20 in 20 m); of the 20 places
    /// of `AI_Gorilla_Boss_EarthLeap` (10 m, `InnerRadius` 1.5) the one in the middle got none.
    #[test]
    fn an_even_rain_throws_on_the_places_of_a_sunflower() {
        const NEAR_M: f32 = 0.01;
        let away = |places: Vec<[f32; 2]>| -> Vec<f32> {
            places.iter().map(|[x, y]| x.hypot(*y)).collect()
        };
        let places = sunflower((20, 20.0, 0.0), 0);
        let distances = away(places.clone());
        assert_eq!(distances.len(), 20);
        for (at, expected) in [0.0, 3.59, 6.22, 8.03].into_iter().enumerate() {
            assert!((distances[at] - expected).abs() < NEAR_M, "{distances:?}");
        }
        assert!((distances[12] - 17.23).abs() < NEAR_M, "{distances:?}");
        let last = distances[13..].iter();
        assert!(last.clone().all(|away_m| (away_m - 20.0).abs() < NEAR_M));
        assert_eq!(away(sunflower((20, 10.0, 1.5), 0)).len(), 19);
        let turned = sunflower((20, 20.0, 0.0), 7);
        assert_eq!(away(turned.clone()).len(), 20);
        assert!((turned[1][0] - places[1][0]).abs() > NEAR_M, "it is turned");
    }

    #[test]
    fn a_slice_that_removes_itself_first_ends_its_area() {
        const DURATION_MS: u64 = 6_000;
        const LIFE_MS: u64 = 2_000;
        let lasting = |life_ms| {
            SpellRow {
                slice_life_ms: Some(life_ms),
                ..spell_row(serde_json::json!({ "spell_id": "Cut", "duration": DURATION_MS }))
            }
            .lasting_ms()
        };
        assert_eq!(lasting(LIFE_MS), Some(LIFE_MS));
        assert_eq!(lasting(DURATION_MS + LIFE_MS), Some(DURATION_MS));
        let unrecorded = SpellRow {
            slice_life_ms: Some(LIFE_MS),
            keeps_old_life: true,
            ..spell_row(serde_json::json!({ "spell_id": "Held", "duration": DURATION_MS }))
        };
        assert_eq!(unrecorded.lasting_ms(), Some(DURATION_MS));
    }

    #[test]
    fn an_area_lasts_its_duration_else_its_slice_when_it_does_not_fly() {
        const DURATION_MS: i64 = 8_000;
        const SLICE_MS: u64 = 6_000;
        let timed = spell_row(serde_json::json!({ "spell_id": "Timed", "duration": DURATION_MS }));
        assert_eq!(timed.lasting_ms(), u64::try_from(DURATION_MS).ok());
        let slice = SpellRow {
            slice_lasting_ms: Some(SLICE_MS),
            ..spell_row(serde_json::json!({ "spell_id": "Slice", "duration": -1 }))
        };
        assert_eq!(slice.lasting_ms(), Some(SLICE_MS));
        let flying = SpellRow {
            projectile: Some(SpellProjectile {
                range_m: 20.0,
                radius_m: 0.5,
                drop_after_m: 0.0,
                flight: None,
                falloff: None,
                bounce: None,
            }),
            ..slice.clone()
        };
        assert_eq!(
            flying.lasting_ms(),
            None,
            "a flying spell's -1 is its flight"
        );
        assert_eq!(
            spell_row(serde_json::json!({ "spell_id": "Once", "duration": -1 })).lasting_ms(),
            None
        );
    }

    /// Build 25810808 `Blunderbuss_LingeringFlow`. An Ice Shower wall has an offset and a cast
    /// distance, and a sphere no box.
    #[test]
    fn a_box_with_only_an_offset_stands_ahead_of_its_caster() {
        let of = |shape: &str, cast_distance: Option<f64>| {
            spell_row(serde_json::json!({
                "spell_id": "Blunderbuss_LingeringFlow",
                "shape_types": shape,
                "radius": 3.0,
                "length": 5.0,
                "height": 2.0,
                "cast_distance": cast_distance,
                "char_rel_pos_offset_y": 3.0,
            }))
            .ahead_box
        };
        assert_eq!(
            of("Box", None),
            Some(AheadBox {
                ahead_m: 3.0,
                half_width_m: 3.0,
                half_length_m: 5.0,
            })
        );
        assert_eq!(of("Box", Some(2.8)), None);
        assert_eq!(of("Sphere", None), None);
    }

    /// Oblivion's rows (client data): its area has a sphere of 5 m and its secondary and
    /// tertiary have neither shape nor radius nor a lasting of their own.
    #[test]
    fn the_inner_spells_take_the_area_lasting_shape_and_radius_they_lack() {
        const LASTING_MS: u64 = 6_000;
        const RADIUS_M: f32 = 5.0;
        const OWN_RADIUS_M: f32 = 2.0;
        let dot = spell_row(serde_json::json!({ "spell_id": "Dot", "duration": -1 }));
        let empower = spell_row(serde_json::json!({
            "spell_id": "Empower",
            "duration": -1,
            "radius": OWN_RADIUS_M,
        }));
        let area = SpellRow {
            slice_lasting_ms: Some(LASTING_MS),
            secondary: Some(Box::new(dot)),
            tertiary: Some(Box::new(empower)),
            ..spell_row(serde_json::json!({
                "spell_id": "Area",
                "duration": -1,
                "radius": RADIUS_M,
                "shape_types": "Sphere",
            }))
        };
        /// An inner spell's id, radius, shape and lasting.
        type Facts<'a> = (&'a str, Option<f32>, Option<&'a str>, Option<u64>);
        let inner: Vec<SpellRow> = area.inner_spells().collect();
        let facts: Vec<Facts<'_>> = inner
            .iter()
            .map(|spell| {
                (
                    spell.id.as_str(),
                    spell.radius_m,
                    spell.shape.as_deref(),
                    spell.lasting_ms(),
                )
            })
            .collect();
        assert_eq!(
            facts,
            [
                ("Dot", Some(RADIUS_M), Some("Sphere"), Some(LASTING_MS)),
                (
                    "Empower",
                    Some(OWN_RADIUS_M),
                    Some("Sphere"),
                    Some(LASTING_MS)
                ),
            ]
        );
    }

    /// Ice Shower's rows (client data): the wall clears on exit and on end, its haste has no
    /// lasting of its own and clears nothing. An inner spell with its own lasting keeps its row.
    #[test]
    fn an_inner_spell_without_a_lasting_clears_as_its_parent_does() {
        let inner = |duration: i64| {
            Box::new(spell_row(serde_json::json!({
                "spell_id": "Inner",
                "duration": duration,
            })))
        };
        let wall = SpellRow {
            clear_on_exit: true,
            clear_on_end: true,
            secondary: Some(inner(-1)),
            tertiary: Some(inner(6_000)),
            ..spell_row(serde_json::json!({ "spell_id": "Wall", "duration": -1 }))
        };
        let clears: Vec<(bool, bool)> = wall
            .inner_spells()
            .map(|spell| (spell.clear_on_exit, spell.clear_on_end))
            .collect();
        assert_eq!(clears, [(true, true), (false, false)]);
    }

    #[test]
    fn a_written_table_reads_back() {
        let table = PlayerAbilities {
            inputs: vec!["ability1".to_owned(), "attack_shoot".to_owned()],
            ..PlayerAbilities::default()
        };
        let text = serde_json::to_string(&table).expect("json");
        assert_eq!(PlayerAbilities::parse(&text).expect("back"), table);
    }

    /// A table of an older form does not load, and the error names the command that makes the new
    /// one.
    #[test]
    fn a_table_of_an_older_form_names_the_command_to_run() {
        let error = PlayerAbilities::parse(r#"{"inputs":["ability1"]}"#).expect_err("an old form");
        assert!(matches!(error, PlayerAbilitiesError::Version { found: 0 }));
        assert!(error.to_string().contains("content-tool player-abilities"));
    }

    /// A weapon's cooldowns are those of its class; the ones of every weapon (such as the heart
    /// rune's) are not among them, and each has its time.
    #[test]
    fn the_weapon_cooldowns_are_those_of_its_class() {
        const SWORD_CLASS: &str = "Sword";
        const SWORD_ABILITY: &str = "Sword_Ability";
        const RUNE_ABILITY: &str = "Rune_Ability";
        const COOLDOWN_MS: u64 = 1_000;
        let weapon = |classes: &[&str], ability: &str| WeaponCooldowns {
            weapon_classes: classes.iter().map(|class| (*class).to_owned()).collect(),
            times_ms: BTreeMap::from([(ability.to_owned(), COOLDOWN_MS)]),
        };
        let table = PlayerAbilities {
            cooldowns: vec![
                weapon(&[SWORD_CLASS], SWORD_ABILITY),
                weapon(&[], RUNE_ABILITY),
            ],
            ..PlayerAbilities::default()
        };
        assert_eq!(
            table.weapon_cooldowns(&["sword".to_owned()]),
            HashSet::from([lowercase_crc32(SWORD_ABILITY)])
        );
        assert!(table.weapon_cooldowns(&["Bow".to_owned()]).is_empty());
        assert_eq!(
            table.cooldown_ms(lowercase_crc32(RUNE_ABILITY)),
            Some(COOLDOWN_MS)
        );
        assert_eq!(table.cooldown_ms(0), None);
    }
}
