// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status effect areas of the levels and of the spell slices (affliction helper C10,
//! findings `2026-11-13-catacomb-erosion.md`, section C10): each `PersistentAreaStatusEffect`
//! component ([`crate::level_script::AREA_STATUS_EFFECT_TYPE`]) gives its `m_addStatusEffects`
//! to the characters in the detection volume of its `m_detectionEntity`.
//!
//! **Observed** (build 25810808, the game paks; client `FUN_143ff0820`, the component's field
//! list): `m_detectionEntity`, `m_addStatusEffects` (each `m_effectId`), `m_removeStatusEffects`,
//! `m_removeOnExit`, `m_initialDelaySeconds`, `m_reapplicationDelaySeconds`,
//! `m_inheritStatusEffects`, `m_detectedTargetType`.
//!
//! - The level areas stand in the static chunk slices that a level's chunk lists place
//!   (`coatgen/<hash>/<layer>_<n>x<n>_static_chunk_*`): `ApplyBlight` (2 a second) in
//!   `14ac14_props` (Edengrove), `ApplyCurse` in `16bs08_hedetetcanyon_props`,
//!   `Env_SulfurPool_DoT` in `16bs04_deadwater_props`, `Fatigue` and `Breath` in the
//!   `persistence` chunks of the coasts (retail `Breath`: Cutlass Keys, 282.831 s of
//!   `c10a_q4_spectralartifacts`). Their entity `CorruptionComponent` (`14ac14_props_32x32_static_chunk_26_40_6`)
//!   detects itself, with a 2 m sphere and `OnlyPlayerTarget`; `m_removeOnExit` on, both delays 0.
//! - The Fulgoris gas: the spell `AI_Fulgoris_Blight_Self_Destruct_Catacombs` spawns
//!   `catacombs_fulgoris_tissue_gas`, whose entity `AreaStatusEffect` gives `AI_Fulgoris_Gas`
//!   (`AfflictionBlight=5`, 1 s ticks) in a 1 m sphere, `m_removeOnExit` off, both delays 0.5 s.
//!   Retail `CATACOMBS6` applies it again about every 0.5 s while the player stands in it
//!   (applications 1 to 9, 1310.975 s to 1316.506 s, each one back to a 19.8 s rest), and the
//!   effect stays after the player leaves (it ends 20 s after its last application: a new
//!   application 1 at 1336.306 s). The spew pools (`AI_Fulgoris_Blight_Spew*`, 3 m) give
//!   `AI_Fulgoris_Gas_Catacombs` in the catacombs and `AI_Fulgoris_Gas` in the open world.
//!
//! - The areas an encounter stage spawns ([`StageAreas`]; findings section C13): the fort slice
//!   `coatgen/bfbb7d6d/siege_fort_dunwood_3407430195` has nine encounter stage entities,
//!   `Setup` and `Stage_1` to `Stage_8`; the spawn timeline of `Setup` spawns
//!   `Invasion_CorruptionArea.slice` (entity `CorruptionArea`: `ApplyCurseL4`, remove on exit,
//!   delays 0) at its four spawn locations `CorruptionArea1` to `CorruptionArea4`. Of the 774
//!   static chunk slices that name a slice, no other stage spawns an affliction area.
//!
//! - The areas of the encounter slices and of the slices their stages spawn ([`EffectAreas::slices`];
//!   findings section E2), in the slice's own space: the darkness hazards
//!   (`darkness_hazard_corruption_minor_l1` to `_major_l4`: `ApplyCurseL1` to `L4`, remove on exit,
//!   delays 0, a 30 m by 25 m `CylinderShapeComponent` beside a `DetectionVolumeComponent` with no
//!   query shape) that every corrupted breach's setup stage spawns, and the Myrkgard portal's
//!   own `Darkness_Hazard_Corruption_Minor_L4` entity (`enc_darkness_major_portal_sm_01`:
//!   `ApplyCurseL4` in a `PolygonPrismShapeComponent` of 17 corners, 13 m high). **Observed**
//!   (`Playthrough_Part_18`, the portal at 9766.9, 9616.5): other players held `ApplyCurseL4` from
//!   1175.7 s, 9 s after the portal's manager showed its run; the own player from 1270.6 s, as it
//!   came near, to 1427.3 s, 10.2 s after the manager's success (1417.1 s).
//!
//! - The areas of a level script's own slice ([`EffectAreas::scripts`]) are there while that script
//!   runs, and it turns them on and off by the name of their entity. **Observed** (compiled
//!   scripts): `DungeonShatterMtn00` switches its 13 corrupted portals, which are off at the start.
//!   `TrialBrimstoneSandworm` turns the four lethal plates off as its intro ends
//!   (`FUN_1461d49d0`) and on for the wrong use of a plate (`FUN_1461d55b0`); retail players stood
//!   on them for up to 200 s and lived. So they are off until the script turns them on.
//! - A slice that a spawner spawns has its areas at the spawner's place with its scale, and its
//!   root's own place does not count. **Observed** (retail): 78 starts of `ApplyCurseL1` and 21 of
//!   `Env_FireBrazier_DoT` lie in areas that spawners of the levels' slices bring at the start; the
//!   icy water of the Great Cleave took the player in its volume at the spawner's scale, 0.467.
//! - A gate's change of state can turn an area of its slice on ([`AreaTurn`]): a conduit of the
//!   ancient naga leaves `Healthy` and its ground gives `AI_Naga_AncientGuardian_Vuln` for a time.
//! - An area gives its effects only while its entity and its detection entity are on. **Observed**
//!   (retail, 8 recordings): 120 of the 128 `Env_SulfurPool_DoT_Weak` areas of the open world are
//!   off as they load, and players stood in one for 191 samples without the effect; in those that
//!   are on, all 116 samples have it. A pit (`Dungeon_FallToDeath`) kills whom it holds: in no
//!   recording did a player live on in one.
//!
//! **Inferred**: a detection volume stands where its entity stands in the placed slice, as the
//! encounter detectors do (without the entity's scale); a polygon prism stands on its entity, its
//! corners in the entity's plane and its height up (the engine's `PolygonPrismShape`); a slice a
//! stage spawns stands at its spawn location's place in the placed slice, as the encounter mobs
//! do.
//!
//! - A creature carries the areas of its own slice while it lives ([`EffectAreas::creatures`]).
//!   **Observed** (retail): players who stood in the 7.5 m high capsule of a cursed totem held
//!   `Totem_Player_Defense_Debuff` in 504 of 509 samples, in the ball of a withered, dryad or
//!   scorpion nest its effect in 217 of 217. Those balls do not grow with their entity (the dryad
//!   nest: 2 of 165 samples between its 4.5 m and 3.42 times that). An earth wolf gives
//!   `AI_Poison_55` within 1.7 m. The effect ends 0.02 to 0.52 s after the death of its carrier (46
//!   of 52), whose body lies on for seconds.
//! - Retail tells the client nothing of the marks among them, yet they work: the spell of
//!   `AI_Ice_Torso_Boss_Targeting` came out 157 times in four fights on the bridges that give it,
//!   and the broodmother's `AI_Hercyne_Broodmother_GunkWatcherAbility` took the gunk off a player
//!   as the cleansing water came.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, EFFECT_AREAS, write_atomic};
use nw_content::player_abilities::PulsePath;
use nw_formats::objectstream::{Element, ObjectStreamError, UUID_SIZE, lowercase_crc32};
use nw_formats::rigid::{Rigid, Vec3};
use serde::{Deserialize, Serialize};

use crate::collision::{Affine, Geometry, compose};
use crate::collision_index::{Bounds, shape_bounds};
use crate::dungeon_scripts::Detector;
use crate::level_script::{AREA_STATUS_EFFECT_TYPE, FIELD_DEPTH, SHAPE_HEIGHT_NAME, find};

/// Milliseconds in a second.
const MS_PER_S: f32 = 1_000.0;
/// The column of an affine place that holds its translation.
const TRANSLATION_COLUMN: usize = 3;
/// `{AD882674-1D5D-4E40-B079-449B47D2492C}` the engine's `PolygonPrismShapeComponent`
/// (`Configuration`, `PolygonPrism`: `Height` and `VertexContainer`'s `Vertices`).
pub const POLYGON_PRISM_TYPE: [u8; UUID_SIZE] = [
    0xad, 0x88, 0x26, 0x74, 0x1d, 0x5d, 0x4e, 0x40, 0xb0, 0x79, 0x44, 0x9b, 0x47, 0xd2, 0x49, 0x2c,
];
/// `{3D80F623-C85C-4741-90D0-E4E66164E6BF}` `AZ::Vector2`: one corner of a polygon prism.
pub const VECTOR2_TYPE: [u8; UUID_SIZE] = [
    0x3d, 0x80, 0xf6, 0x23, 0xc8, 0x5c, 0x47, 0x41, 0x90, 0xd0, 0xe4, 0xe6, 0x61, 0x64, 0xe6, 0xbf,
];
/// The bytes of one big-endian `f32`.
const F32_LEN: usize = 4;
/// The corner list field of a polygon prism.
const VERTICES_NAME: &str = "Vertices";
/// The fewest corners of a polygon.
pub const MIN_CORNERS: usize = 3;
/// How deep a polygon prism component keeps its fields (Observed in
/// `enc_darkness_major_portal_sm_01`: `Configuration`, `PolygonPrism`, its base, then `Height`
/// and `VertexContainer`'s `Vertices`, 4 and 5 levels down).
const PRISM_DEPTH: usize = 5;

/// A bad effect areas file or slice.
#[derive(Debug, thiserror::Error)]
pub enum EffectAreasError {
    /// The file cannot be read or written.
    #[error("effect areas file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("effect areas file: {0}")]
    Json(#[from] serde_json::Error),
    /// A slice field has the wrong form.
    #[error("effect area field: {0}")]
    Field(#[from] ObjectStreamError),
}

/// When an area gives its effects and takes them back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaRules {
    /// `m_removeOnExit`: a character that leaves loses the effects.
    pub remove_on_exit: bool,
    /// `m_initialDelaySeconds`, in ms: the time from a character's entry to the first effects.
    pub initial_delay_ms: u64,
    /// `m_reapplicationDelaySeconds`, in ms: the time between two applications to a character
    /// that stays; 0 applies them once per entry.
    pub reapply_ms: u64,
}

/// Whom of the characters in its volume an area takes (`m_detectedTargetType`, client enum
/// `DetectedTargetTypes`: `All` 0, `Friendlies` 1, `Enemies` 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AreaTargets {
    /// everyone
    #[default]
    All,
    /// its owner and the owner's friends
    Friends,
    /// the owner's enemies
    Foes,
}

impl AreaTargets {
    /// `Friendlies`
    const FRIENDS: u32 = 1;
    /// `Enemies`
    const FOES: u32 = 2;

    /// the targets of the value `kind`
    const fn of(kind: u32) -> Self {
        match kind {
            Self::FRIENDS => Self::Friends,
            Self::FOES => Self::Foes,
            _ => Self::All,
        }
    }
}

/// When an area of a slice that something casts or spawns is on, and where it goes: the slice's own
/// events and timelines turn it on and move it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AreaPlay {
    /// it comes on so long after its slice, ms
    pub from_ms: u64,
    /// it goes off so long after its slice came; `None`: with the slice
    pub until_ms: Option<u64>,
    /// the way of its entity in the slice from the time it comes on; `None` for one that stands
    pub path: Option<PulsePath>,
}

impl AreaPlay {
    /// that of one that its slice does not turn on by itself: a script or a gate's state does
    pub const WAITS: Self = Self {
        from_ms: u64::MAX,
        until_ms: None,
        path: None,
    };

    /// where its entity is `since_ms` after its slice came; `None` while it is off
    pub fn place_at(&self, since_ms: u64) -> Option<Rigid> {
        let on = since_ms >= self.from_ms && self.until_ms.is_none_or(|until| since_ms < until);
        on.then(|| match &self.path {
            Some(path) => path.pose_at(since_ms - self.from_ms),
            None => Some(Rigid::IDENTITY),
        })
        .flatten()
    }
}

/// One status effect area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectArea {
    /// The status effects it gives (`m_addStatusEffects`), in order.
    pub effects: Vec<String>,
    /// The status effects it takes from a character that enters (`m_removeStatusEffects`), in
    /// order; see [`SliceArea::removes`].
    #[serde(default)]
    pub removes: Vec<String>,
    /// Its volume: in the world for a level area, in the slice's own space for one of a slice, and
    /// in the space of its entity for one that goes a way ([`AreaPlay::path`]).
    pub volume: Detector,
    /// The box around its volume along the world's axes counts, not the volume itself: a slice
    /// that stands turned has another box, so it is made where the area stands.
    #[serde(default)]
    pub boxed: bool,
    /// When it gives them.
    pub rules: AreaRules,
    /// Whom it takes.
    #[serde(default)]
    pub targets: AreaTargets,
    /// When it is on and where it goes; `None` for one that is on and stands all the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plays: Option<AreaPlay>,
}

impl EffectArea {
    /// Whether point `point` (in the volume's space, which is the world's for a boxed one) is
    /// inside it: a boxed one by its box, any other as a detector.
    pub fn contains(&self, point: [f32; 3]) -> bool {
        if self.boxed {
            return self.bounds().holds(point);
        }
        self.volume.contains(point)
    }

    /// The box around its volume (in the volume's space): a point outside it is not inside.
    /// Its corners are far cheaper than [`EffectArea::contains`] (an inverted place and every
    /// triangle), so a caller with many points asks the box first.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        shape_bounds(&self.volume.shape, &self.volume.place)
    }

    /// The box around its volume placed by `place` (the world from the volume's space).
    #[must_use]
    pub fn bounds_at(&self, place: &Affine) -> Bounds {
        shape_bounds(&self.volume.shape, &compose(place, &self.volume.place))
    }

    /// The area placed by `place` (the world from the area's slice space).
    #[must_use]
    pub fn placed(&self, place: &Affine) -> Self {
        Self {
            volume: Detector {
                shape: self.volume.shape.clone(),
                place: compose(place, &self.volume.place),
            },
            ..self.clone()
        }
    }

    /// Where its volume stands (in the volume's space).
    pub fn centre(&self) -> [f32; 3] {
        let [x, y, z] = &self.volume.place;
        [
            x[TRANSLATION_COLUMN],
            y[TRANSLATION_COLUMN],
            z[TRANSLATION_COLUMN],
        ]
    }
}

/// The areas that one encounter stage of a placed slice spawns, in the world: they stand while
/// the stage runs (module text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageAreas {
    /// The `Name` of the stage's entity in its slice (`Setup`).
    pub stage: String,
    /// The areas.
    pub areas: Vec<EffectArea>,
}

/// an area of a level script's own slice, in the world
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptArea {
    /// the name of its entity, by which the script turns it on and off
    pub name: String,
    /// the area; one that is off at the start [`AreaPlay::WAITS`]
    pub area: EffectArea,
}

/// what a change of state of a gate does to an area of its slice
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaTurn {
    /// the gatherable state the gate leaves
    pub from: u8,
    /// the one it takes
    pub to: u8,
    /// the area, by its place in [`EffectAreas::slices`]
    pub area: usize,
    /// so long after the change, ms
    pub at_ms: u64,
    /// it goes on; otherwise off
    pub on: bool,
}

/// what a named trigger of a gate's slice does to an area of the slice
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerTurn {
    /// the name of the trigger (`m_triggerName`)
    pub trigger: String,
    /// the area, by its place in [`EffectAreas::slices`]
    pub area: usize,
    /// so long after the trigger, ms
    pub at_ms: u64,
    /// it goes on; otherwise off
    pub on: bool,
}

/// the asset of a creature's slice
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CreatureSlice(#[serde(with = "hex::serde")] pub [u8; UUID_SIZE]);

/// The effect areas of the levels and of the spell slices.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EffectAreas {
    /// What made the file.
    pub source: String,
    /// The areas of each level folder, in the world.
    pub levels: BTreeMap<String, Vec<EffectArea>>,
    /// The areas of the slice of each spell (lowercase `SpellID`), in the slice's own space:
    /// its origin is the spell's centre.
    pub spells: BTreeMap<String, Vec<EffectArea>>,
    /// The areas the encounter stages of each level folder's placed slices spawn, in the world.
    #[serde(default)]
    pub stages: BTreeMap<String, Vec<StageAreas>>,
    /// The areas of each encounter slice, of each slice an encounter's stage spawns and of each
    /// gate's slice, by pak path, in the slice's own space (module text).
    #[serde(default)]
    pub slices: BTreeMap<String, Vec<EffectArea>>,
    /// what the changes of state of a gate do to the areas of its slice, by the slice's pak path
    #[serde(default)]
    pub turns: BTreeMap<String, Vec<AreaTurn>>,
    /// what the named triggers of a gate's slice do to its areas, by the slice's pak path
    #[serde(default)]
    pub trigger_turns: BTreeMap<String, Vec<TriggerTurn>>,
    /// the areas of each level script's slice, by its lower-case pak path
    #[serde(default)]
    pub scripts: BTreeMap<String, Vec<ScriptArea>>,
    /// the areas that a creature carries, by its slice, in the slice's own space
    #[serde(default)]
    pub creatures: BTreeMap<CreatureSlice, Vec<EffectArea>>,
}

impl EffectAreas {
    /// The file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`EffectAreasError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, EffectAreasError> {
        let path = layout.file(EFFECT_AREAS);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| EffectAreasError::Io { path, source })?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`EffectAreasError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), EffectAreasError> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes()).map_err(|source| {
            EffectAreasError::Io {
                path: path.to_owned(),
                source,
            }
        })
    }

    /// The areas of level `level`.
    pub fn of_level(&self, level: &str) -> &[EffectArea] {
        self.levels.get(level).map_or(&[], Vec::as_slice)
    }

    /// The areas of the slice of spell `spell` (any case).
    pub fn of_spell(&self, spell: &str) -> &[EffectArea] {
        self.spells
            .get(&spell.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    /// The areas of the level script slice `path` (any case).
    pub fn of_script(&self, path: &str) -> &[ScriptArea] {
        self.scripts
            .get(&path.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    /// What the changes of state of a gate do to the areas of its slice `path`.
    pub fn turns_of(&self, path: &str) -> &[AreaTurn] {
        self.turns.get(path).map_or(&[], Vec::as_slice)
    }

    /// what trigger `trigger` of the gate slice `path` does to the slice's areas: the area by its
    /// place, how long after the trigger, ms, and whether it goes on
    pub fn trigger_turns_of(&self, path: &str, trigger: &str) -> Vec<(usize, u64, bool)> {
        let turns = self.trigger_turns.get(path).into_iter().flatten();
        turns
            .filter(|turn| turn.trigger == trigger)
            .map(|turn| (turn.area, turn.at_ms, turn.on))
            .collect()
    }

    /// The areas of encounter slice, stage spawn slice or gate slice `path`, in its own space.
    pub fn of_slice(&self, path: &str) -> &[EffectArea] {
        self.slices.get(path).map_or(&[], Vec::as_slice)
    }

    /// the areas that a creature with the slice `asset` carries
    pub fn of_creature(&self, asset: [u8; UUID_SIZE]) -> &[EffectArea] {
        self.creatures
            .get(&CreatureSlice(asset))
            .map_or(&[], Vec::as_slice)
    }

    /// The areas that the stages named `stage` (any case) of the placed slices of every level
    /// spawn.
    pub fn of_stage<'a>(&'a self, stage: &'a str) -> impl Iterator<Item = &'a EffectArea> + 'a {
        self.stages
            .values()
            .flatten()
            .filter(move |spawned| spawned.stage.eq_ignore_ascii_case(stage))
            .flat_map(|spawned| &spawned.areas)
    }

    /// How many areas the file holds.
    pub fn len(&self) -> usize {
        let staged: usize = self
            .stages
            .values()
            .flatten()
            .map(|spawned| spawned.areas.len())
            .sum();
        self.levels
            .values()
            .chain(self.spells.values())
            .chain(self.slices.values())
            .chain(self.creatures.values())
            .map(Vec::len)
            .sum::<usize>()
            + self.scripts.values().map(Vec::len).sum::<usize>()
            + staged
    }

    /// Whether the file holds no area.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A `PersistentAreaStatusEffect` component of a slice, before its volume is placed.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceArea {
    /// the entity that holds the component: the area gives its effects while this one is on
    pub entity: u64,
    /// The entity of its detection volume (`m_detectionEntity`).
    pub detection_entity: u64,
    /// Its effects.
    pub effects: Vec<String>,
    /// The effects it removes (`m_removeStatusEffects`). **Observed** (client
    /// `FUN_143fe6ca0`, the server facet's entry handler, and `FUN_143ff3af0`, its
    /// `RemoveStatusEffects`): when a character enters, the area waits its initial delay, then
    /// removes these from a living character once, before it applies its own effects; the
    /// reapplications do not remove them again. Observed data: the coastal `persistence` chunks
    /// (`08queensport_persistence_256x256_static_chunk_2_0_0`, `10wshores_persistence_v2`)
    /// hold an entity `Damage` that adds `Drowning` and removes `Breath`.
    pub removes: Vec<String>,
    /// Its rules.
    pub rules: AreaRules,
    /// Whom it takes.
    pub targets: AreaTargets,
}

/// The names of the fields read, as their name CRCs.
struct Names {
    components: u32,
    entities: u32,
    id: u32,
    entity_id: u32,
    detection_entity: u32,
    add_effects: u32,
    effect_id: u32,
    remove_effects: u32,
    remove_on_exit: u32,
    initial_delay: u32,
    reapply_delay: u32,
    target_type: u32,
}

impl Names {
    fn new() -> Self {
        Self {
            components: lowercase_crc32("Components"),
            entities: lowercase_crc32("Entities"),
            id: lowercase_crc32("Id"),
            entity_id: lowercase_crc32("EntityId"),
            detection_entity: lowercase_crc32("m_detectionEntity"),
            add_effects: lowercase_crc32("m_addStatusEffects"),
            effect_id: lowercase_crc32("m_effectId"),
            remove_effects: lowercase_crc32("m_removeStatusEffects"),
            remove_on_exit: lowercase_crc32("m_removeOnExit"),
            initial_delay: lowercase_crc32("m_initialDelaySeconds"),
            reapply_delay: lowercase_crc32("m_reapplicationDelaySeconds"),
            target_type: lowercase_crc32("m_detectedTargetType"),
        }
    }
}

/// Seconds field `name` of `component` in whole ms; 0 when it is missing or negative.
fn delay_ms(component: &Element, name: u32) -> Result<u64, EffectAreasError> {
    let seconds = find(component, name, FIELD_DEPTH).map_or(Ok(0.0), Element::as_f32)?;
    // A few seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a delay of seconds"
    )]
    Ok((seconds.max(0.0) * MS_PER_S).round() as u64)
}

/// The effect ids of effect list `list` of `component` (each entry's `m_effectId`), in
/// order, without the empty ones.
fn effect_list(
    component: &Element,
    list: u32,
    names: &Names,
) -> Result<Vec<String>, EffectAreasError> {
    Ok(find(component, list, FIELD_DEPTH)
        .map(|list| {
            list.children
                .iter()
                .filter_map(|entry| find(entry, names.effect_id, FIELD_DEPTH))
                .map(|id| id.as_string().map(|id| id.trim().to_owned()))
                .filter(|id| id.as_ref().map_or(true, |id| !id.is_empty()))
                .collect::<Result<_, _>>()
        })
        .transpose()?
        .unwrap_or_default())
}

/// The closed mesh of a polygon prism with the corners `corners` (in its entity's plane) and
/// the height `height` (up from the plane): its walls ([`prism_walls`]) and a fan of triangles
/// on each cap. A fan of a simple polygon covers each inside point an odd number of times, so
/// [`mesh_contains`] holds for a polygon that is not convex too.
pub fn prism_mesh(corners: &[[f32; 2]], height: f32) -> Option<Geometry> {
    let (points, mut triangles) = prism_rings(corners, height)?;
    let count = ring_size(corners)?;
    for corner in 1..count - 1 {
        triangles.push([0, corner + 1, corner]);
        triangles.push([count, count + corner, count + corner + 1]);
    }
    Some(Geometry::Mesh { points, triangles })
}

/// The walls of a polygon prism with the corners `corners` and the height `height`, as in
/// [`prism_mesh`], with no cap at the top or the bottom: an open mesh, so a body between its
/// walls is not inside a solid. Observed (VM 2026-12-28, client trace, the house plot
/// `cityb_house_address_007` and its two prisms of `m_collisionType` 3): the client moved
/// 613 frames between the walls and was never put out of them; it went up the stairs through
/// the top of the lower prism (z 92.99) and the bottom of the upper one (z 92.89) with no
/// stop; and it stood 0.42 m (its capsule radius) off a wall of the upper prism from inside.
pub fn prism_walls(corners: &[[f32; 2]], height: f32) -> Option<Geometry> {
    let (points, triangles) = prism_rings(corners, height)?;
    Some(Geometry::Mesh { points, triangles })
}

/// The number of corners of one ring of a prism; `None` when the rings of both ends do not take
/// a `u16` index.
fn ring_size(corners: &[[f32; 2]]) -> Option<u16> {
    u16::try_from(corners.len())
        .ok()
        .filter(|count| count.checked_mul(2).is_some())
}

/// The two rings of corners of a prism (the plane's, then the top's) and the two triangles of
/// each side between them; `None` for fewer than [`MIN_CORNERS`] corners or no height.
fn prism_rings(corners: &[[f32; 2]], height: f32) -> Option<(Vec<Vec3>, Vec<[u16; 3]>)> {
    if corners.len() < MIN_CORNERS || height <= 0.0 {
        return None;
    }
    let count = ring_size(corners)?;
    let points: Vec<Vec3> = corners
        .iter()
        .map(|[x, y]| [*x, *y, 0.0])
        .chain(corners.iter().map(|[x, y]| [*x, *y, height]))
        .collect();
    let mut triangles = Vec::new();
    for corner in 0..count {
        let next = (corner + 1) % count;
        triangles.push([corner, next, count + next]);
        triangles.push([corner, count + next, count + corner]);
    }
    Some((points, triangles))
}

/// Whether `local` is inside the closed mesh of `points` and `triangles`: a ray from it straight
/// up crosses its triangles an odd number of times (triangles that stand upright are not
/// crossed).
pub fn mesh_contains(points: &[Vec3], triangles: &[[u16; 3]], local: Vec3) -> bool {
    let [x, y, z] = local;
    let crossings = triangles
        .iter()
        .filter_map(|triangle| {
            let [a, b, c] = triangle.map(|corner| points.get(usize::from(corner)).copied());
            let (a, b, c) = (a?, b?, c?);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            if area.abs() <= f32::EPSILON {
                return None;
            }
            let u = ((b[0] - x) * (c[1] - y) - (c[0] - x) * (b[1] - y)) / area;
            let v = ((c[0] - x) * (a[1] - y) - (a[0] - x) * (c[1] - y)) / area;
            let w = 1.0 - u - v;
            let inside = u >= 0.0 && v >= 0.0 && w >= 0.0;
            let height = u * a[2] + v * b[2] + w * c[2];
            (inside && height > z).then_some(())
        })
        .count();
    crossings % 2 == 1
}

/// The outline of a polygon prism: its corners in its entity's plane and its height up from it.
#[derive(Debug, Clone, PartialEq)]
pub struct PrismOutline {
    /// The corners (`Vertices`), x and y in the entity's plane, in order.
    pub corners: Vec<[f32; 2]>,
    /// `Height`, metres up from the plane.
    pub height: f32,
}

/// The outline of `component`, a [`POLYGON_PRISM_TYPE`] component; `None` when it has no
/// height.
///
/// # Errors
///
/// Returns [`ObjectStreamError`] when its height is not a float.
pub fn prism_outline(component: &Element) -> Result<Option<PrismOutline>, ObjectStreamError> {
    let Some(height) = find(component, SHAPE_HEIGHT_NAME, PRISM_DEPTH)
        .map(Element::as_f32)
        .transpose()?
    else {
        return Ok(None);
    };
    let corners = find(component, lowercase_crc32(VERTICES_NAME), PRISM_DEPTH)
        .map(|vertices| {
            vertices
                .children
                .iter()
                .filter(|corner| corner.type_id == VECTOR2_TYPE)
                .filter_map(|corner| {
                    let bytes = corner.value.as_slice();
                    let x = bytes.get(..F32_LEN)?.try_into().ok()?;
                    let y = bytes.get(F32_LEN..2 * F32_LEN)?.try_into().ok()?;
                    Some([f32::from_be_bytes(x), f32::from_be_bytes(y)])
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(Some(PrismOutline { corners, height }))
}

/// The area of `component` of entity `owner`; `None` when it neither gives nor removes an
/// effect.
fn slice_area(
    component: &Element,
    owner: u64,
    names: &Names,
) -> Result<Option<SliceArea>, EffectAreasError> {
    let effects = effect_list(component, names.add_effects, names)?;
    let removes = effect_list(component, names.remove_effects, names)?;
    if effects.is_empty() && removes.is_empty() {
        return Ok(None);
    }
    let detection_entity = find(component, names.detection_entity, FIELD_DEPTH)
        .and_then(|entity| find(entity, names.entity_id, FIELD_DEPTH))
        .and_then(|entity| entity.child(names.id))
        .map(Element::as_u64)
        .transpose()?
        .unwrap_or(owner);
    Ok(Some(SliceArea {
        entity: owner,
        detection_entity,
        effects,
        removes,
        rules: AreaRules {
            remove_on_exit: find(component, names.remove_on_exit, FIELD_DEPTH)
                .map_or(Ok(false), Element::as_bool)?,
            initial_delay_ms: delay_ms(component, names.initial_delay)?,
            reapply_ms: delay_ms(component, names.reapply_delay)?,
        },
        targets: AreaTargets::of(
            find(component, names.target_type, FIELD_DEPTH).map_or(Ok(0), Element::as_u32)?,
        ),
    }))
}

/// The `PersistentAreaStatusEffect` components with effects of the slice whose ObjectStream
/// root is `root`, in stream order; none for a root without slice entities.
///
/// # Errors
///
/// Returns [`EffectAreasError`] when a field read has the wrong form.
pub fn slice_areas(root: &Element) -> Result<Vec<SliceArea>, EffectAreasError> {
    let names = Names::new();
    let Some(entities) = root.child(names.components).and_then(|components| {
        components
            .children
            .iter()
            .find_map(|component| component.child(names.entities))
    }) else {
        return Ok(Vec::new());
    };
    let mut areas = Vec::new();
    for entity in &entities.children {
        let Some(owner) = entity
            .child(names.id)
            .and_then(|id| id.child(names.id))
            .map(Element::as_u64)
            .transpose()?
        else {
            continue;
        };
        let components = entity
            .child(names.components)
            .map(|list| list.children.as_slice())
            .unwrap_or_default();
        for component in components {
            if component.type_id == AREA_STATUS_EFFECT_TYPE {
                areas.extend(slice_area(component, owner, &names)?);
            }
        }
    }
    Ok(areas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{Geometry, IDENTITY_AFFINE};

    /// A named field of `value`'s bytes.
    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    /// A named struct of `children`.
    fn node(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    /// An effect list of `effects` (each an `m_effectId`; an empty id stays an empty entry).
    fn effect_list(name: &str, effects: &[&str]) -> Element {
        node(
            name,
            effects
                .iter()
                .map(|effect| node("element", vec![value("m_effectId", effect.as_bytes())]))
                .collect(),
        )
    }

    /// The `catacombs_fulgoris_tissue_gas` shape: its area entity `owner` detects with entity
    /// `detector`, gives `effect`, removes `removed`, does not remove on exit, and waits 0.5 s
    /// twice.
    fn gas_slice(owner: u64, detector: u64, effect: &str, removed: &[&str]) -> Element {
        let half_second = 0.5_f32.to_be_bytes();
        let data = node(
            "BaseClass1",
            vec![
                node(
                    "m_detectionEntity",
                    vec![node("EntityId", vec![value("id", &detector.to_be_bytes())])],
                ),
                effect_list("m_addStatusEffects", &[effect]),
                effect_list("m_removeStatusEffects", removed),
                value("m_removeOnExit", &[0]),
                value("m_initialDelaySeconds", &half_second),
                value("m_reapplicationDelaySeconds", &half_second),
            ],
        );
        let mut component = node("element", vec![data]);
        component.type_id = AREA_STATUS_EFFECT_TYPE;
        let entity = node(
            "element",
            vec![
                node("Id", vec![value("id", &owner.to_be_bytes())]),
                node("Components", vec![component]),
            ],
        );
        Element::with_children(
            0,
            vec![node(
                "Components",
                vec![node("element", vec![node("Entities", vec![entity])])],
            )],
        )
    }

    #[test]
    fn a_gas_area_reads_its_effect_its_detection_entity_and_its_delays() {
        const OWNER: u64 = 0xd8c5_3967_dc3d_1580;
        const DETECTOR: u64 = 0xd8c5_3b3b_e8ad_5461;
        let areas =
            slice_areas(&gas_slice(OWNER, DETECTOR, "AI_Fulgoris_Gas", &[])).expect("areas");
        assert_eq!(
            areas,
            vec![SliceArea {
                entity: OWNER,
                detection_entity: DETECTOR,
                effects: vec!["AI_Fulgoris_Gas".to_owned()],
                removes: Vec::new(),
                rules: AreaRules {
                    remove_on_exit: false,
                    initial_delay_ms: 500,
                    reapply_ms: 500,
                },
                targets: AreaTargets::All,
            }]
        );
    }

    #[test]
    fn an_area_without_effects_and_a_slice_without_entities_give_nothing() {
        assert!(
            slice_areas(&gas_slice(1, 1, "", &[]))
                .expect("areas")
                .is_empty()
        );
        assert!(
            slice_areas(&Element::with_children(0, Vec::new()))
                .expect("areas")
                .is_empty()
        );
    }

    #[test]
    fn an_area_that_only_removes_an_effect_is_kept_with_its_remove_list() {
        let areas = slice_areas(&gas_slice(3, 3, "", &["Breath", ""])).expect("areas");
        assert_eq!(areas.len(), 1);
        assert!(areas[0].effects.is_empty());
        assert_eq!(areas[0].removes, vec!["Breath".to_owned()]);
    }

    #[test]
    fn the_file_finds_the_areas_of_a_level_and_of_a_spell_in_any_case() {
        let area = EffectArea {
            effects: vec!["ApplyBlight".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: 2.0 },
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules {
                remove_on_exit: true,
                ..AreaRules::default()
            },
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        let areas = EffectAreas {
            source: String::new(),
            levels: BTreeMap::from([("newworld_vitaeeterna".to_owned(), vec![area.clone()])]),
            spells: BTreeMap::from([(
                "ai_fulgoris_blight_self_destruct_catacombs".to_owned(),
                vec![area.clone()],
            )]),
            stages: BTreeMap::from([(
                "newworld_vitaeeterna".to_owned(),
                vec![StageAreas {
                    stage: "Setup".to_owned(),
                    areas: vec![area.clone()],
                }],
            )]),
            slices: BTreeMap::from([(HAZARD.to_owned(), vec![area.clone()])]),
            turns: BTreeMap::from([(
                HAZARD.to_owned(),
                vec![AreaTurn {
                    from: 4,
                    to: 8,
                    area: 0,
                    at_ms: 400,
                    on: true,
                }],
            )]),
            scripts: BTreeMap::from([(
                "slices/dungeon/script.dynamicslice".to_owned(),
                vec![ScriptArea {
                    name: "Portal01".to_owned(),
                    area: EffectArea {
                        plays: Some(AreaPlay::WAITS),
                        ..area.clone()
                    },
                }],
            )]),
            trigger_turns: BTreeMap::from([(
                HAZARD.to_owned(),
                vec![TriggerTurn {
                    trigger: "Rise_1".to_owned(),
                    area: 0,
                    at_ms: 2_865,
                    on: true,
                }],
            )]),
            creatures: BTreeMap::from([(CreatureSlice(TOTEM), vec![area.clone()])]),
        };
        assert_eq!(
            areas.of_level("newworld_vitaeeterna"),
            std::slice::from_ref(&area)
        );
        assert!(areas.of_level("nw_catacomb_00").is_empty());
        assert_eq!(
            areas.of_spell("AI_Fulgoris_Blight_Self_Destruct_Catacombs"),
            std::slice::from_ref(&area)
        );
        assert_eq!(areas.of_stage("setup").collect::<Vec<_>>(), [&area]);
        assert_eq!(areas.of_stage("Stage_1").count(), 0);
        assert_eq!(areas.of_slice(HAZARD), std::slice::from_ref(&area));
        assert!(areas.of_slice("slices/other.dynamicslice").is_empty());
        assert_eq!(
            areas.of_script("Slices/Dungeon/Script.dynamicslice").len(),
            1
        );
        assert_eq!(areas.turns_of(HAZARD).len(), 1);
        assert!(areas.turns_of("slices/other.dynamicslice").is_empty());
        assert_eq!(areas.trigger_turns_of(HAZARD, "Rise_1"), [(0, 2_865, true)]);
        assert!(areas.trigger_turns_of(HAZARD, "Rise_2").is_empty());
        assert_eq!(areas.of_creature(TOTEM), std::slice::from_ref(&area));
        assert!(areas.of_creature([0; UUID_SIZE]).is_empty());
        assert_eq!(areas.len(), 6);
        assert!(area.contains([1.0, 1.0, 1.0]) && !area.contains([2.0, 1.0, 0.0]));
        let text = serde_json::to_string(&areas).expect("json");
        assert_eq!(
            serde_json::from_str::<EffectAreas>(&text).expect("back"),
            areas
        );
    }

    #[test]
    fn an_area_stands_at_its_volumes_place_and_an_old_file_has_no_stage_areas() {
        let mut place = IDENTITY_AFFINE;
        place[0][TRANSLATION_COLUMN] = 10.0;
        place[1][TRANSLATION_COLUMN] = 20.0;
        place[2][TRANSLATION_COLUMN] = 30.0;
        let area = EffectArea {
            effects: vec!["ApplyCurseL4".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: 2.0 },
                place,
            },
            rules: AreaRules::default(),
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        assert_eq!(area.centre(), [10.0, 20.0, 30.0]);
        let old: EffectAreas =
            serde_json::from_str(r#"{"source": "", "levels": {}, "spells": {}}"#).expect("old");
        assert!(old.stages.is_empty() && old.slices.is_empty() && old.is_empty());
        let mut turn = IDENTITY_AFFINE;
        turn[0][TRANSLATION_COLUMN] = 5.0;
        assert_eq!(area.placed(&turn).centre(), [15.0, 20.0, 30.0]);
    }

    /// the slice of a cursed totem
    const TOTEM: [u8; UUID_SIZE] = [
        0xa3, 0x6c, 0x89, 0xba, 0x51, 0x58, 0x54, 0xaa, 0x88, 0x2f, 0xf2, 0x1e, 0xfa, 0x1e, 0xaf,
        0x29,
    ];
    /// A darkness hazard's slice path.
    const HAZARD: &str =
        "slices/darkness/events/general/hazards/darkness_hazard_corruption_minor_l4.dynamicslice";

    /// An L-shaped polygon prism 13 m high (the Myrkgard portal's hazard is a polygon of 17
    /// corners that is not convex): inside in the L, outside in its notch, below and above it.
    #[test]
    fn a_polygon_prism_holds_the_points_of_its_polygon_up_to_its_height() {
        const HEIGHT_M: f32 = 13.0;
        let corners = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 4.0],
            [4.0, 4.0],
            [4.0, 10.0],
            [0.0, 10.0],
        ];
        let prism = prism_mesh(&corners, HEIGHT_M).expect("prism");
        let area = EffectArea {
            effects: vec!["ApplyCurseL4".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: prism,
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules::default(),
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        assert!(area.contains([2.0, 8.0, 1.0]), "in the upright arm");
        assert!(area.contains([8.0, 2.0, 12.0]), "in the flat arm");
        assert!(!area.contains([8.0, 8.0, 1.0]), "in the notch");
        assert!(!area.contains([2.0, 2.0, -1.0]), "below");
        assert!(!area.contains([2.0, 2.0, 14.0]), "above");
        assert!(prism_mesh(&corners[..2], HEIGHT_M).is_none(), "two corners");
        let moved = area.placed(&{
            let mut place = IDENTITY_AFFINE;
            place[2][TRANSLATION_COLUMN] = 100.0;
            place
        });
        assert!(moved.contains([2.0, 8.0, 101.0]) && !moved.contains([2.0, 8.0, 1.0]));
    }

    /// The box of an area holds every point the area holds, and not the points far outside.
    #[test]
    fn an_area_box_holds_its_points_and_follows_its_place() {
        const HEIGHT_M: f32 = 13.0;
        const LIFT_M: f32 = 100.0;
        let corners = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 4.0],
            [4.0, 4.0],
            [4.0, 10.0],
            [0.0, 10.0],
        ];
        let area = EffectArea {
            effects: vec!["ApplyCurseL4".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: prism_mesh(&corners, HEIGHT_M).expect("prism"),
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules::default(),
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        let bounds = area.bounds();
        for inside in [
            [2.0, 8.0, 1.0],
            [8.0, 2.0, 12.0],
            [0.0, 0.0, 0.0],
            [10.0, 10.0, HEIGHT_M],
        ] {
            assert!(bounds.holds(inside), "{inside:?}");
        }
        assert!(
            bounds.holds([8.0, 8.0, 1.0]),
            "the notch is in the box, not in the area"
        );
        assert!(!bounds.holds([11.0, 2.0, 1.0]) && !bounds.holds([2.0, 2.0, HEIGHT_M + 1.0]));
        let moved = area.placed(&{
            let mut place = IDENTITY_AFFINE;
            place[2][TRANSLATION_COLUMN] = LIFT_M;
            place
        });
        assert!(moved.bounds().holds([2.0, 8.0, LIFT_M + 1.0]));
        assert!(!moved.bounds().holds([2.0, 8.0, 1.0]));
    }

    /// The walls of a polygon prism are the sides of its closed mesh with no cap: a body
    /// between them is in no solid, and a line from inside out meets a wall.
    #[test]
    fn a_prism_s_walls_hold_no_inside_and_stop_a_line_out() {
        use crate::collision::{Body, LevelCollision};
        use crate::collision_index::CollisionIndex;
        const HEIGHT_M: f32 = 6.4;
        const SIDE_M: f32 = 4.0;
        const SIDES: usize = 4;
        const TRIANGLES_PER_SIDE: usize = 2;
        let corners = [[0.0, 0.0], [SIDE_M, 0.0], [SIDE_M, SIDE_M], [0.0, SIDE_M]];
        let walls = prism_walls(&corners, HEIGHT_M).expect("walls");
        let closed = prism_mesh(&corners, HEIGHT_M).expect("a prism");
        let (
            Geometry::Mesh {
                points: wall_points,
                triangles: wall_triangles,
            },
            Geometry::Mesh { points, triangles },
        ) = (&walls, &closed)
        else {
            panic!("two meshes");
        };
        assert_eq!(wall_points, points, "the same rings");
        assert_eq!(wall_triangles.len(), SIDES * TRIANGLES_PER_SIDE);
        assert_eq!(
            &triangles[..wall_triangles.len()],
            wall_triangles.as_slice(),
            "the closed mesh is the walls and its caps"
        );
        let level = |geometry: Geometry| {
            CollisionIndex::new(LevelCollision {
                geometries: vec![geometry],
                bodies: vec![Body {
                    geometry: 0,
                    place: IDENTITY_AFFINE,
                }],
                ..LevelCollision::default()
            })
        };
        let middle = [SIDE_M / 2.0, SIDE_M / 2.0, 1.0];
        let open = level(walls);
        assert!(!open.contains(middle), "between the walls");
        assert!(level(closed).contains(middle), "inside the closed prism");
        let hit = open
            .raycast(middle, [SIDE_M * 2.0, SIDE_M / 2.0, 1.0])
            .expect("a wall");
        assert!((hit.point[0] - SIDE_M).abs() < 1e-4, "{hit:?}");
        assert!(
            prism_walls(&corners[..2], HEIGHT_M).is_none(),
            "two corners"
        );
        assert!(prism_walls(&corners, 0.0).is_none(), "no height");
    }

    /// a boxed area of a slice that stands turned: the box around it where it stands
    #[test]
    fn a_boxed_area_has_its_box_where_it_stands() {
        const RADIUS_M: f32 = 5.0;
        const HALF_TURN: f32 = std::f32::consts::FRAC_PI_8;
        let area = |boxed: bool| EffectArea {
            effects: vec!["ApplyCurseL1".to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Cylinder {
                    from: [0.0, 0.0, -1.0],
                    to: [0.0, 0.0, 1.0],
                    radius: RADIUS_M,
                },
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules::default(),
            targets: AreaTargets::All,
            plays: None,
            boxed,
        };
        let turned =
            crate::collision::place_of([0.0, 0.0, HALF_TURN.sin(), HALF_TURN.cos()], 1.0, [0.0; 3]);
        let corner = [RADIUS_M - 0.1, RADIUS_M - 0.1, 0.0];
        assert!(area(true).contains(corner) && !area(false).contains(corner));
        let past = [RADIUS_M + 1.0, 0.0, 0.0];
        assert!(!area(true).contains(past) && area(true).placed(&turned).contains(past));
        assert!(area(true).bounds_at(&turned).holds(past));
        assert!(!area(false).placed(&turned).contains(past));
    }

    #[test]
    fn a_slice_area_names_whom_it_takes() {
        let of_kind = |kind: u32| {
            let mut slice = gas_slice(1, 1, "AI_Fulgoris_Gas", &[]);
            let entity = &mut slice.children[0].children[0].children[0].children[0];
            let data = &mut entity.children[1].children[0].children[0];
            data.children
                .push(value("m_detectedTargetType", &kind.to_be_bytes()));
            slice_areas(&slice).expect("areas")[0].targets
        };
        assert_eq!(of_kind(0), AreaTargets::All);
        assert_eq!(of_kind(1), AreaTargets::Friends);
        assert_eq!(of_kind(2), AreaTargets::Foes);
    }

    #[test]
    fn an_area_that_waits_is_off_until_something_turns_it_on() {
        const DAY_MS: u64 = 86_400_000;
        assert_eq!(AreaPlay::WAITS.place_at(0), None);
        assert_eq!(AreaPlay::WAITS.place_at(DAY_MS), None);
    }

    #[test]
    fn an_area_is_on_between_its_times_and_goes_its_way() {
        const FROM_MS: u64 = 1_000;
        const UNTIL_MS: u64 = 3_000;
        let still = AreaPlay {
            from_ms: FROM_MS,
            until_ms: Some(UNTIL_MS),
            path: None,
        };
        assert_eq!(still.place_at(FROM_MS - 1), None);
        assert_eq!(still.place_at(FROM_MS), Some(Rigid::IDENTITY));
        assert_eq!(still.place_at(UNTIL_MS), None);
        let ahead = |along: f32| Rigid::translation([0.0, along, 0.0]);
        let moves = AreaPlay {
            until_ms: None,
            path: Some(PulsePath {
                step_ms: FROM_MS,
                poses: vec![ahead(0.0), ahead(8.0)],
                lap_from: None,
            }),
            ..still
        };
        let along = |at_ms: u64| moves.place_at(at_ms).expect("on").translation[1];
        assert!((along(FROM_MS + 500) - 4.0).abs() < 1e-3, "half way");
        assert!((along(60_000) - 8.0).abs() < 1e-3, "it stays at the end");
        assert_eq!(AreaPlay::default().place_at(60_000), Some(Rigid::IDENTITY));
    }

    /// A polygon prism component's corners (`AZ::Vector2`, big-endian) and height.
    #[test]
    fn a_prism_component_reads_as_its_closed_mesh() {
        let corner = |x: f32, y: f32| {
            let mut element = value("element", &[x.to_be_bytes(), y.to_be_bytes()].concat());
            element.type_id = VECTOR2_TYPE;
            element
        };
        let prism = node(
            "element",
            vec![node(
                "Configuration",
                vec![node(
                    "PolygonPrism",
                    vec![node(
                        "element",
                        vec![
                            value("Height", &13.0_f32.to_be_bytes()),
                            node(
                                "VertexContainer",
                                vec![node(
                                    "Vertices",
                                    vec![corner(0.0, 0.0), corner(4.0, 0.0), corner(0.0, 4.0)],
                                )],
                            ),
                        ],
                    )],
                )],
            )],
        );
        let outline = prism_outline(&prism).expect("reads").expect("a prism");
        let Some(Geometry::Mesh { points, .. }) = prism_mesh(&outline.corners, outline.height)
        else {
            panic!("a mesh");
        };
        assert_eq!(points.len(), 6);
        assert_eq!(points[4], [4.0, 0.0, 13.0]);
    }
}
