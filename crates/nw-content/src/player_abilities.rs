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
use serde::{Deserialize, Serialize};

use crate::generated::SpellData;
use crate::layout::{ContentLayout, PLAYER_ABILITIES, write_atomic};
use crate::player_attacks::{BasicAttack, DamageFalloff, Flight};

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
/// Shot pulls everybody in 100 m.
const TABLE_VERSION: u32 = 5;

/// The number of a file's form.
#[derive(Deserialize)]
struct FormNumber {
    #[serde(default)]
    version: u32,
}

/// A `SpellData` row, as far as the server reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// The volume of its slice that hits again and again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulse: Option<PulseVolume>,
    /// the volume of its slice meets the structures of a fort too, by its collision filter
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub structures: bool,
}

/// A damage volume of a spell's slice that hits the targets in it at a beat: a prism ahead of its
/// caster. Observed in the client data (`undead_gravedigger_siphon`): 0.35 s,
/// `Undead_GraveDigger_Siphon`, a wedge from 0.5 m to 3.0 m ahead, 0.5 m to 2.5 m wide and 3.25 m
/// high.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulseVolume {
    /// The time between two hits on a target, ms.
    pub every_ms: u64,
    /// Its damage row.
    pub damage_row: String,
    /// The corners of its ground plan, m: to the right of the caster's look and along it.
    pub corners: Vec<[f32; 2]>,
    /// How high it goes up from the caster's feet, m.
    pub height_m: f32,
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

impl SpellRow {
    /// The spell of the `SpellData` row `row`: its `ManaCost` id costs `mana_cost`, it flies as
    /// `projectile`, it casts `secondary` and `tertiary` (`inner`) where it ends, and its slice
    /// keeps its area `slice_lasting_ms` and holds the damage volumes `blasts` and `pulse`.
    pub fn of_data(
        row: &SpellData,
        mana_cost: Option<f32>,
        projectile: Option<SpellProjectile>,
        [secondary, tertiary]: [Option<SpellRow>; 2],
        (slice_lasting_ms, blasts, pulse): (Option<u64>, Vec<SpellBlast>, Option<PulseVolume>),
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
            status_effects: row
                .status_effects
                .iter()
                .flat_map(|effects| effects.split(SPELL_EFFECT_SEPARATOR))
                .map(str::trim)
                .filter(|effect| !effect.is_empty())
                .map(str::to_owned)
                .collect(),
            target_types: row.target_types.clone(),
            mana_cost,
            projectile,
            clear_on_exit: row.clear_on_exit.as_deref() == Some(CELL_TRUE),
            clear_on_end: row.clear_on_end == Some(true),
            secondary: secondary.map(Box::new),
            tertiary: tertiary.map(Box::new),
            slice_lasting_ms,
            attach_to_owner: row.attach_to_owner == Some(true),
            siphon: row.siphon == Some(true),
            blasts,
            ahead_box: AheadBox::of(row),
            pulse,
            structures: false,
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

    /// How long its area lasts: a `Duration` above 0; else, when it does not fly, as long as its
    /// slice keeps it ([`SpellRow::slice_lasting_ms`]); else one pass (`None`). Observed in the
    /// client data: `VoidGauntlet_NullChamber_AoE` (Oblivion, `Duration` -1) turns off its
    /// detection volume 6 s after its slice starts and removes the slice at 7 s.
    pub fn lasting_ms(&self) -> Option<u64> {
        self.duration_ms
            .and_then(|duration| u64::try_from(duration).ok())
            .filter(|duration| *duration > 0)
            .or(self.slice_lasting_ms.filter(|_| self.projectile.is_none()))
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
    /// How it flies; `None` for a hit scan (`m_isHitScan`).
    pub flight: Option<Flight>,
    /// how it loses damage over distance; `None`: it does not
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falloff: Option<DamageFalloff>,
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
        SpellRow::of_data(&row, None, None, [None, None], (None, Vec::new(), None))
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
            })
        );
        assert_eq!(bare.for_spell(&row("Dryad_Bomb")), None);
        let own = SpellBlast {
            after_ms: 0,
            until_ms: None,
            radius_m: 4.0,
            damage_row: "GreatAxe_GravityWell_Vortex".to_owned(),
            on_impact: false,
        };
        for id in ["AI_Explosion", "Dryad_Bomb"] {
            assert_eq!(own.clone().for_spell(&row(id)), Some(own.clone()));
        }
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
                flight: None,
                falloff: None,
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
