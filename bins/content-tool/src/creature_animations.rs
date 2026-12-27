// SPDX-License-Identifier: AGPL-3.0-or-later
//! `creature-animations`: builds the creature animation table (`mobs/creature-animations.json`,
//! read by `nw_content::creature_animations`) from the game paks (creature-animation note,
//! 2026-09-18).
//!
//! The creatures are the slice assets of the mob prefab table: the ones a sim can show. The asset
//! catalog gives each asset's slice. The slice's Mannequin component names the controller
//! definitions, the CAGE grid and the default tags; its paperdoll names the main-hand weapon,
//! whose `MannequinTag` adds tags (retail: the sailor's `1H_Melee` and `Club` come from its
//! `1hClubT2FTUE`). The controller definitions name the tag definition.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use nw_ai::data::FragmentLength;
use nw_content::Tables;
use nw_content::creature_animations::{
    CreatureRow, HitVolume, NamedBody, ReactionPace, Repulsor, TagRow, VolumeForm, tag_row,
};
use nw_content::creature_poses::PoseTable;
use nw_content::mob_prefabs::{ASSET_ID_LEN, MobPrefabs};
use nw_content::player_attacks;
use nw_content::spell_slices::SpellSlices;
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, SLICE_SUB_ID, paths_of};
use nw_formats::character::CharacterDefinition;
use nw_formats::mannequin::{
    ActionList, AnimDatabase, CageGrid, ControllerDef, Fragment, GridList, TagDefinition,
};
use nw_formats::objectstream::{Element, lowercase_crc32, parse_object_stream};
use nw_formats::rigid::{Rigid, Vec3, add, rotate, scale, sub};
use nw_formats::skeleton::Skeleton;

use crate::ai_data::{
    ClipLengths, base_clip_names, collision_filters, fragment_length, read_clip_files,
};
use crate::collision::types::{
    QUERY_SHAPE_BOX, QUERY_SHAPE_CAPSULE, QUERY_SHAPE_CYLINDER, QUERY_SHAPE_SPHERE,
};
use crate::collision::{PLAYER_FILTER, unit_axis};
use crate::creature_poses::{PosedSlice, pose_table};
use crate::creature_reactions::ReactionTables;
use crate::error::ToolError;
use crate::source::GameSource;
use nw_formats::azcs::{decode_azcs, is_azcs};
use nw_world::level_script::{
    AssetRef, ENCOUNTER_STAGE_TYPE, LevelScriptError, alias_slices, slice_script,
};
use nw_world::prefab_slices::paperdoll_items;
use nw_world::spawner_slices::SpawnerCreature;

/// The Mannequin component's fields (Observed names: their CRCs are those of these names).
const DEFAULT_TAGS_FIELD: &str = "m_defaulttags";
const CONTROLLER_FIELD: &str = "m_controllerdefinition";
const ANIMATION_DATABASE_FIELD: &str = "m_animationdatabase";
const ASSET_PATH_FIELD: &str = "assetpath";
/// The CAGE grid field of the same component: its name is Unknown, its CRC Observed in every
/// creature slice read (a value holding an asset reference whose hint ends in `.grid`).
const GRID_FIELD_CRC: u32 = 0x0d58_32e9;
/// An asset reference value: GUID (16), sub id and padding (16), asset type (16), then the hint's
/// length (`u64` big-endian) and the hint (Observed).
const ASSET_HINT_LENGTH_AT: usize = 48;
const ASSET_HINT_AT: usize = ASSET_HINT_LENGTH_AT + size_of::<u64>();
const GRID_SUFFIX: &str = ".grid";
/// The main hand's paperdoll slot (`MAIN_HAND_OPTION_1`).
const MAIN_HAND_SLOT: u32 = 24;
/// The off hand's paperdoll slot (Observed: the dryad soldier slices hold `Npc_Dryad_Kite_Shield`
/// in slot 27 beside `Weapon_AI_Dryad_Soldier` in slot 24). Its weapon row's `MannequinTag` is a
/// tag of the creature as the main hand's (Inferred: the mob block action lists raise the block
/// on `Shield_OH` with `Alerted`, and no other source gives `Shield_OH`; retail
/// `Dryad_Soldier_32` raised its block 90 times, all-capture sweep 2026-11-09).
const OFF_HAND_SLOT: u32 = 27;
/// The paperdoll slot of a creature's natural weapon (Observed: all 340 creature slices that
/// hold an item there hold none in the main hand; the shipwrecked ghost's `Ghost_Shipwrecked_Weapon`
/// is `EquippableMouth` with the `AI_Ghost` ranged profile its `LightningBolt` clip fires,
/// game data sweep 2026-11-17; wolves hold `Wolf_Teeth` there).
const MOUTH_SLOT: u32 = 21;
/// the `AmmoSlot` of a ranged clip and its paperdoll slot. Observed in the slices: the skeleton archer
/// has `Arrow_AI` in 12 and `Arcane_AI_Arrow` in 14, riflemen have `ShotT2` in 13, the swamp archer
/// has its trap in 15, and retail shot each of them with the clip of that slot
const AMMO_SLOTS: [(&str, u32); 4] = [
    ("PaperdollSlotTypes::ARROW_AMMO_SLOT", 12),
    ("PaperdollSlotTypes::CARTRIDGE_AMMO_SLOT", 13),
    ("PaperdollSlotTypes::QUICK_SLOT_1", 14),
    ("PaperdollSlotTypes::QUICK_SLOT_2", 15),
];
/// The separator of a `MannequinTag` cell (retail `1H_Melee,Club`).
const MANNEQUIN_TAG_SEPARATOR: char = ',';
/// A creature's body collider component's fields: the filter and the radius by name (their CRCs
/// are those of these names), the shape list `m_shape` by its CRC.
const FILTER_FIELD: &str = "m_strFilter";
const SHAPES_FIELD_CRC: u32 = 0x91c7_40bc;
const RADIUS_FIELD: &str = "m_radius";
/// A capsule's middle line, m, and the way it points (x right, y forward, z up); the hit
/// volumes' capsules (`QueryShapeCapsule`) use the same fields.
const HEIGHT_FIELD: &str = "m_height";
const AXIS_FIELD: &str = "m_axis";
const BOX_FIELD: &str = "m_box";
/// The offset of a shape from the entity's place (x right, y forward, z up).
const SHAPE_OFFSET_FIELD: &str = "m_shapeOffset";
/// The component's collider configs; each holds a shape and an offset as the component does, and
/// its name.
const COLLIDER_CONFIGS_FIELD: &str = "m_characterColliderConfigs";
const COLLIDER_CONFIG_NAME_FIELD: &str = "m_configId";
/// how far each part of two axes that count as one may be apart. Inferred: the client's limit is
/// set at its start, not read
const SAME_AXIS: f32 = 1e-3;
/// The balls of a `CharacterComponent` that push a player off, and the fields of each: its middle
/// from the entity's place (x right, y forward, z up), its radius and the bone it is on.
const REPULSORS_FIELD: &str = "m_repulsors";
const REPULSOR_OFFSET_FIELD: &str = "RelativeOffset";
const REPULSOR_RADIUS_FIELD: &str = "Radius";
const REPULSOR_BONE_FIELD: &str = "AttachedToBoneName";
/// Millimetres per metre.
const MM_PER_M: f32 = 1_000.0;
/// The filter of a creature's hit volume components (Observed: `m_strFilter` `HitVolume` on the
/// ten volume components of the damned berserker's slice, beside its one `AICharacterCollider`).
pub(crate) const HIT_VOLUME_FILTER: &str = "HitVolume";
/// A hit volume's fields: its name, by name (Observed: the names `Torso`, `Head`,
/// `Leg_L_Shin`, ... whose lowercase CRC-32 the retail hits name), and its head shot flag.
const VOLUME_NAME_FIELD: &str = "m_volumeName";
const HEADSHOT_FIELD: &str = "m_isHeadshot";
/// Its leg shot flag (Observed: the client's `FUN_1468eac40` reads it for `OnLegShot`).
const LEGSHOT_FIELD: &str = "m_isLegshot";
/// The bone a hit volume is on (field name Unknown; Observed: joint names of the creature's
/// skeleton, `Spine1`, `head`, `L_Knee`, ...).
const VOLUME_BONE_FIELD_CRC: u32 = 0xfe63_f15b;
/// The offset of a hit volume from its bone, in the bone's frame (field name Unknown; Observed:
/// 0.1 to 0.25 m along one axis on the berserker's limbs, zero on its torso).
const VOLUME_OFFSET_FIELD_CRC: u32 = 0x0a63_b9da;
/// The extension of a character definition.
pub(crate) const CHARACTER_DEFINITION_SUFFIX: &str = ".cdf";
/// Half of a whole.
const HALF: f32 = 0.5;
/// The entity name field, and the name of the entity that holds a skinnable corpse's gatherable
/// states (Observed: in the boar, wolf, turkey, alligator and rat slices, not in the sailor and
/// risen ones).
const ENTITY_NAME_FIELD: &str = "Name";
const GATHERABLE_STATES_ENTITY: &str = "Gatherable_States";
/// The type of the component that makes the remains gatherable (type id
/// `{B52D0D52-99CD-41BE-B6F7-D2519C15BF14}`, a client type, `FUN_142d1b4b0`; Observed: missing
/// from the `disabledgatherablevariants` rat, present on every other creature slice read).
const GATHERABLE_REMAINS_TYPE: [u8; 16] = [
    0xb5, 0x2d, 0x0d, 0x52, 0x99, 0xcd, 0x41, 0xbe, 0xb6, 0xf7, 0xd2, 0x51, 0x9c, 0x15, 0xbf, 0x14,
];
/// Scope time ticks per second (`DAT_14807f948` = 1/30 s).
const SCOPE_TICKS_PER_SECOND: f64 = 30.0;
/// The `Procedural` type of the clip at whose start a reaction takes the speed that ends it with
/// the hit's stun (`HitStunContext`; Observed: the boar's `r_R2_F` has it at 0.18714666 s and
/// retail switched the boar's speed at 5.61 frames of the reaction).
const HIT_STUN_CLIP: &str = "HitStun";
/// Microseconds per second.
const US_PER_SECOND: f64 = 1_000_000.0;
/// Microseconds per millisecond.
const US_PER_MS: u32 = 1_000;
/// The procedural clip that turns a creature's grit on, its parameter and the value that does.
const GRIT_CLIP: &str = "ActivateGrit";
const GRIT_ON_ENTER: &str = "OptionOnEnter";
const GRIT_ACTIVATE: &str = "ActivateGritOptions::Activate";
/// The `GritComponent` field (client reflection `FUN_1468e90f0`) that makes its grit value its
/// stamina.
const GRIT_USES_STAMINA: &str = "m_useStaminaAsValue";
/// The `ReactionTrackingComponent` field that says how long after a reaction its count falls to 0
/// (Observed: 2.0 s in 467 of 1,011 character slices with it, 1.0 in 191, 3.0 in 189, 10.0 in 129).
const EXIT_REACTION_DELAY: &str = "m_exitReactionDelaySeconds";

/// A failure of the creature animation build.
#[derive(Debug, thiserror::Error)]
pub enum CreatureAnimationsError {
    /// The asset catalog cannot be read.
    #[error("asset catalog: {0}")]
    Catalog(#[from] nw_formats::asset_catalog::AssetCatalogError),
    /// The game install has no asset catalog.
    #[error("the game install has no {ASSET_CATALOG_ENTRY}")]
    NoCatalog,
    /// The mob prefab table or the output cannot be read or written.
    #[error(transparent)]
    Table(#[from] nw_content::creature_animations::CreatureAnimationsError),
    /// The mob prefab table cannot be read.
    #[error(transparent)]
    Prefabs(#[from] nw_content::mob_prefabs::MobPrefabsError),
    /// the spell slice table cannot be read
    #[error(transparent)]
    Spells(#[from] nw_content::spell_slices::SpellSlicesError),
    /// An encounter slice has a part of a wrong form.
    #[error("{path}: {source}")]
    Script {
        /// The slice.
        path: String,
        /// Why.
        source: LevelScriptError,
    },
}

/// What the build did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatureAnimationsReport {
    /// Creature assets in the mob prefab table.
    pub assets: usize,
    /// Creatures written.
    pub creatures: usize,
    /// Assets with a problem, and what it was.
    pub skipped: Vec<(String, String)>,
    /// Vitals rows whose spawners spawn one creature slice ([`SpawnerSlices::by_vitals`]).
    pub spawned_vitals: usize,
}

/// The extension of a dynamic slice in the paks.
pub(crate) const DYNAMIC_SLICE_PAK_SUFFIX: &str = ".dynamicslice";

/// The spawners of the dynamic slices of the paks (level spawner slices, world event and
/// encounter slices) and the spawns of their encounter stages, each with the vitals row it names,
/// and the entries of the aliases they spawn ([`SpawnerCreature`]).
#[derive(Debug, Clone, Default)]
pub struct SpawnerSlices {
    spawners: Vec<SpawnerCreature>,
    aliases: HashMap<String, Vec<AssetId>>,
}

impl SpawnerSlices {
    /// The spawners of the dynamic slices of `source` and the entries of their aliases.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] when the paks cannot be read.
    pub fn read(source: &GameSource) -> Result<Self, ToolError> {
        let mut spawners = Vec::new();
        source.for_each_entry(
            |path| path.ends_with(DYNAMIC_SLICE_PAK_SUFFIX),
            |path, bytes| {
                if let Some(root) = object_root(&bytes) {
                    spawners.extend(SpawnerCreature::all_of(&root));
                    if has_stage(&root) {
                        let script = slice_script(&root).map_err(|source| {
                            CreatureAnimationsError::Script {
                                path: path.to_owned(),
                                source,
                            }
                        })?;
                        spawners.extend(SpawnerCreature::of_stages(&script));
                    }
                }
                Ok::<(), ToolError>(())
            },
        )?;
        let aliases = alias_entries(
            source,
            spawners
                .iter()
                .filter(|spawner| spawner.slice.is_none())
                .filter_map(|spawner| spawner.alias.as_ref()),
        )?;
        Ok(Self { spawners, aliases })
    }

    /// The vitals rows the spawners give the one creature slice each spawns, by slice asset,
    /// sorted: by its `m_sliceAsset` or as the one entry of its `m_aliasAsset`; a spawner whose
    /// alias holds more than one slice is left out, and a row that spawners spawn as several
    /// slices goes to the slice most of them spawn ([`slices_by_vitals`]). Observed: the
    /// `Barbary_Lion_61` spawner spawns `slices/characters/barbary_lion.dynamicslice` through
    /// `alias_base_barbary_lion`, and retail sent that slice's asset (`0b7ea009...`) with
    /// `Barbary_Lion_60`, `_62`, `_63` and `_66` (mob prefab table).
    pub fn by_vitals(&self) -> HashMap<AssetId, Vec<String>> {
        slices_by_vitals(&self.spawners, &self.aliases)
    }

    /// Every vitals row a spawner gives each slice it may spawn, by slice asset, with the number
    /// of these spawners: its
    /// `m_sliceAsset`, else every entry of its `m_aliasAsset`. Observed: the open world's
    /// `Damned_Rifleman_M-F_62` spawners spawn `alias_base_damned_rifleman_m-f`, a male and a
    /// female slice, and the alias spawner picks one of them at each spawn.
    pub fn every_row(&self) -> HashMap<AssetId, BTreeMap<String, u32>> {
        let mut rows: HashMap<AssetId, BTreeMap<String, u32>> = HashMap::new();
        for spawner in &self.spawners {
            for slice in slices_of(&spawner.slice, &spawner.alias, &self.aliases) {
                *rows
                    .entry(slice)
                    .or_default()
                    .entry(spawner.vitals_id.clone())
                    .or_default() += 1;
            }
        }
        rows
    }
}

/// Whether the slice whose root element is `root` holds an encounter stage.
fn has_stage(root: &Element) -> bool {
    let mut all = Vec::new();
    descendants(root, &mut all);
    all.iter()
        .any(|element| element.type_id == ENCOUNTER_STAGE_TYPE)
}

/// The slice assets of the entries of each of `aliases` in `source`, sorted, each once, by alias
/// path.
pub(crate) fn alias_entries<'a>(
    source: &GameSource,
    aliases: impl IntoIterator<Item = &'a AssetRef>,
) -> Result<HashMap<String, Vec<AssetId>>, ToolError> {
    let paths = aliases
        .into_iter()
        .map(|alias| alias.path.clone())
        .collect();
    Ok(read_entries(source, &paths)?
        .into_iter()
        .filter_map(|(path, bytes)| {
            let entries = alias_slices(&object_root(&bytes)?).ok()?;
            let mut slices: Vec<AssetId> = entries.iter().map(|entry| entry.slice.guid).collect();
            slices.sort_unstable();
            slices.dedup();
            Some((path, slices))
        })
        .collect())
}

/// The slice assets a spawner of `slice` or `alias` may spawn: its slice, else every entry of its
/// alias in `aliases`.
pub(crate) fn slices_of(
    slice: &Option<AssetRef>,
    alias: &Option<AssetRef>,
    aliases: &HashMap<String, Vec<AssetId>>,
) -> Vec<AssetId> {
    match (slice, alias) {
        (Some(slice), _) => vec![slice.guid],
        (None, Some(alias)) => aliases.get(&alias.path).cloned().unwrap_or_default(),
        (None, None) => Vec::new(),
    }
}

/// The vitals rows of `spawners` by the one slice each spawns (its `m_sliceAsset`, else the one
/// entry of its alias in `aliases`, by alias path), sorted; a row goes to the slice most of its
/// spawners spawn (on a tie the lower asset), and a spawner whose alias holds several slices is
/// left out ([`SpawnerSlices::by_vitals`]).
fn slices_by_vitals(
    spawners: &[SpawnerCreature],
    aliases: &HashMap<String, Vec<AssetId>>,
) -> HashMap<AssetId, Vec<String>> {
    let mut counts: HashMap<String, HashMap<AssetId, u32>> = HashMap::new();
    for spawner in spawners {
        if let [slice] = slices_of(&spawner.slice, &spawner.alias, aliases)[..] {
            *counts
                .entry(spawner.vitals_id.clone())
                .or_default()
                .entry(slice)
                .or_default() += 1;
        }
    }
    let mut by_slice: HashMap<AssetId, Vec<String>> = HashMap::new();
    for (vitals_id, slices) in counts {
        if let Some((slice, _)) = slices
            .into_iter()
            .max_by(|(a, a_count), (b, b_count)| a_count.cmp(b_count).then_with(|| b.cmp(a)))
        {
            by_slice.entry(slice).or_default().push(vitals_id);
        }
    }
    for vitals in by_slice.values_mut() {
        vitals.sort();
    }
    by_slice
}

/// The ObjectStream root of pak entry `bytes` (AZCS compressed or not); `None` when it does not
/// parse.
pub(crate) fn object_root(bytes: &[u8]) -> Option<Element> {
    let stream = if is_azcs(bytes) {
        decode_azcs(bytes).ok()?
    } else {
        bytes.to_vec()
    };
    parse_object_stream(&stream).ok()
}

/// What a creature slice says of its animations.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SliceMannequin {
    /// The controller definitions (lowercase pak path).
    pub controller: String,
    /// The CAGE grid (lowercase pak path).
    pub grid: String,
    /// The animation database (lowercase pak path), when the slice names one.
    pub animation_database: Option<String>,
    /// Its default tags.
    pub default_tags: Vec<String>,
    /// The item in its main hand, when it has one.
    pub main_hand: Option<String>,
    /// The item in its off hand, when it has one.
    pub off_hand: Option<String>,
    /// the collision filter of its body ([`body_collider`])
    pub collider_filter: Option<String>,
    /// The radius of its body's capsule, mm ([`collider_radius_mm`]).
    pub collider_radius_mm: Option<u32>,
    /// The ground-plane offset of its body's capsule, mm ([`collider_offset_mm`]).
    pub collider_offset_mm: Option<[i32; 2]>,
    /// Half the ground-plane middle line of its body's capsule, mm ([`collider_line_mm`]).
    pub collider_line_mm: Option<[i32; 2]>,
    /// The lowest and the highest point of its body's capsule, mm ([`collider_heights_mm`]).
    pub collider_heights_mm: Option<[i32; 2]>,
    /// The bodies that its clips put in its body's place ([`named_bodies`]).
    pub named_bodies: Vec<NamedBody>,
    /// The balls that push a player off its body ([`repulsors`]).
    pub repulsors: Vec<Repulsor>,
    /// The gatherable of its skinnable corpse ([`skin_gatherable`]).
    pub skin_gatherable: Option<String>,
    /// Its character definition (lowercase pak path, [`shown_character`]).
    pub character: Option<String>,
    /// Its hit volume components ([`slice_hit_volumes`]).
    pub hit_volumes: Vec<SliceHitVolume>,
    /// Its grit value is its stamina ([`GRIT_USES_STAMINA`]).
    pub grit_uses_stamina: bool,
    /// Its [`EXIT_REACTION_DELAY`], ms; `None` without a `ReactionTrackingComponent`.
    pub exit_reaction_delay_ms: Option<u32>,
}

/// The query shape of a hit volume component, m.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SliceShape {
    /// A sphere or a capsule.
    Round {
        /// Its core, along its axis: the capsule's `m_height`; zero for a sphere.
        core_m: f32,
        /// Its axis in the joint's frame.
        axis: Vec3,
        /// Its radius.
        radius_m: f32,
    },
    /// A cylinder from its place up its own z.
    Cylinder {
        /// Its height.
        height_m: f32,
        /// Its radius.
        radius_m: f32,
    },
    /// A box with its middle at its place.
    Box {
        /// Half its size along each of its axes.
        half_m: Vec3,
    },
}

/// One hit volume component of a creature slice, on a bone.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceHitVolume {
    /// Its name.
    pub name: String,
    /// The joint it is on.
    pub bone: String,
    /// Its offset from the joint, in the joint's frame, m.
    pub offset: Vec3,
    /// Its shape.
    pub shape: SliceShape,
    /// A hit on it is a head shot.
    pub headshot: bool,
    /// A hit on it is a leg shot.
    pub legshot: bool,
}

pub(crate) fn descendants<'a>(element: &'a Element, found: &mut Vec<&'a Element>) {
    for child in &element.children {
        found.push(child);
        descendants(child, found);
    }
}

fn string_of(element: &Element) -> Option<String> {
    element.as_string().ok().map(str::to_owned)
}

/// The hint path of an asset reference value.
pub(crate) fn asset_hint(value: &[u8]) -> Option<String> {
    let length = value.get(ASSET_HINT_LENGTH_AT..ASSET_HINT_AT)?;
    let length = usize::try_from(u64::from_be_bytes(length.try_into().ok()?)).ok()?;
    let hint = value.get(ASSET_HINT_AT..ASSET_HINT_AT.checked_add(length)?)?;
    std::str::from_utf8(hint).ok().map(str::to_lowercase)
}

/// What the creature slice `bytes` (a binary ObjectStream) says of its animations; `None` when
/// it has no Mannequin component with a controller and a grid.
pub fn slice_mannequin(bytes: &[u8]) -> Option<SliceMannequin> {
    let root = parse_object_stream(bytes).ok()?;
    let mut all = Vec::new();
    descendants(&root, &mut all);
    let controller_crc = lowercase_crc32(CONTROLLER_FIELD);
    let component = all.iter().find(|element| {
        element
            .children
            .iter()
            .any(|child| child.name_crc == Some(controller_crc))
    })?;
    let field = |crc: u32| {
        component
            .children
            .iter()
            .find(|child| child.name_crc == Some(crc))
    };
    let controller = asset_path_below(field(controller_crc)?)?;
    let database_crc = lowercase_crc32(ANIMATION_DATABASE_FIELD);
    let animation_database = all
        .iter()
        .find(|element| element.name_crc == Some(database_crc))
        .and_then(|element| asset_path_below(element));
    let grid =
        asset_hint(&field(GRID_FIELD_CRC)?.value).filter(|grid| grid.ends_with(GRID_SUFFIX))?;
    let default_tags = field(lowercase_crc32(DEFAULT_TAGS_FIELD))
        .map(|tags| tags.children.iter().filter_map(string_of).collect())
        .unwrap_or_default();
    let body = body_collider(&all);
    Some(SliceMannequin {
        controller,
        grid,
        animation_database,
        default_tags,
        main_hand: hand_item_in(&all, MAIN_HAND_SLOT),
        off_hand: hand_item_in(&all, OFF_HAND_SLOT),
        collider_filter: body
            .and_then(|body| child_named(body, FILTER_FIELD))
            .and_then(string_of),
        collider_radius_mm: body.and_then(collider_radius_mm),
        collider_offset_mm: body.and_then(collider_offset_mm),
        collider_line_mm: body.and_then(collider_line_mm),
        collider_heights_mm: body.and_then(collider_heights_mm),
        named_bodies: body.map(named_bodies).unwrap_or_default(),
        repulsors: repulsors(&all),
        skin_gatherable: skin_gatherable(&all),
        character: shown_character(&all),
        hit_volumes: slice_hit_volumes(&all, HIT_VOLUME_FILTER),
        grit_uses_stamina: all
            .iter()
            .find(|element| element.name_crc == Some(lowercase_crc32(GRIT_USES_STAMINA)))
            .is_some_and(|element| element.as_bool().unwrap_or_default()),
        exit_reaction_delay_ms: all
            .iter()
            .find(|element| element.name_crc == Some(lowercase_crc32(EXIT_REACTION_DELAY)))
            .and_then(|element| Some(micros(f64::from(element.as_f32().ok()?))? / US_PER_MS)),
    })
}

/// The character definition (lowercase pak path) that the slice elements `all` show: the one an
/// asset reference names. A character path in plain text beside it may be that of the creature's
/// template (Observed: the text of `desert_scorpion_medium_nogatherable` names the boar, its
/// asset reference the scorpion).
pub(crate) fn shown_character(all: &[&Element]) -> Option<String> {
    all.iter()
        .filter_map(|element| asset_hint(&element.value))
        .find(|hint| hint.ends_with(CHARACTER_DEFINITION_SUFFIX))
}

/// The shape of a hit volume component's query shape element; `None` for another kind. The client
/// makes a box of half sizes `m_box` with its middle at the part's place (`FUN_14169e770`,
/// `FUN_14109da60`) and a cylinder from that place up its own z by `m_height` (`FUN_14169ea40`,
/// `FUN_1410a1bf0`), as [`crate::collision`] reads both.
fn slice_shape(shape: &Element) -> Option<SliceShape> {
    let field = |name: &str| {
        let crc = lowercase_crc32(name);
        shape
            .children
            .iter()
            .find(|child| child.name_crc == Some(crc))
    };
    let metres = |name: &str| field(name).and_then(|value| value.as_f32().ok());
    let vector = |name: &str| field(name).and_then(|value| value.as_vec3().ok());
    match shape.type_id {
        QUERY_SHAPE_SPHERE | QUERY_SHAPE_CAPSULE => Some(SliceShape::Round {
            core_m: metres(HEIGHT_FIELD).unwrap_or_default(),
            axis: vector(AXIS_FIELD).unwrap_or_default(),
            radius_m: metres(RADIUS_FIELD)?,
        }),
        QUERY_SHAPE_CYLINDER => Some(SliceShape::Cylinder {
            height_m: metres(HEIGHT_FIELD)?,
            radius_m: metres(RADIUS_FIELD)?,
        }),
        QUERY_SHAPE_BOX => Some(SliceShape::Box {
            half_m: vector(BOX_FIELD)?,
        }),
        _ => None,
    }
}

/// The hit volume components among the slice elements `all`: those whose filter is
/// `filter`, with a name, a bone and a shape of [`SliceShape`]. A capsule's `m_height` is
/// its core, as the build's other capsules read ([`crate::collision`]).
pub(crate) fn slice_hit_volumes(all: &[&Element], filter: &str) -> Vec<SliceHitVolume> {
    let filter_crc = lowercase_crc32(FILTER_FIELD);
    all.iter()
        .filter(|element| {
            element.children.iter().any(|child| {
                child.name_crc == Some(filter_crc)
                    && child.as_string().is_ok_and(|named| named == filter)
            })
        })
        .filter_map(|component| {
            let field = |crc: u32| {
                component
                    .children
                    .iter()
                    .find(|child| child.name_crc == Some(crc))
            };
            let flag = |name: &str| {
                field(lowercase_crc32(name))
                    .and_then(|flag| flag.as_bool().ok())
                    .unwrap_or_default()
            };
            Some(SliceHitVolume {
                name: string_of(field(lowercase_crc32(VOLUME_NAME_FIELD))?)?,
                bone: string_of(field(VOLUME_BONE_FIELD_CRC)?)?,
                offset: field(VOLUME_OFFSET_FIELD_CRC)
                    .and_then(|offset| offset.as_vec3().ok())
                    .unwrap_or_default(),
                shape: field(SHAPES_FIELD_CRC)?
                    .children
                    .iter()
                    .find_map(slice_shape)?,
                headshot: flag(HEADSHOT_FIELD),
                legshot: flag(LEGSHOT_FIELD),
            })
        })
        .collect()
}

/// Metres to whole millimetres.
fn mm_of(metres: Vec3) -> [i32; 3] {
    // A point a few metres from the root.
    #[allow(clippy::cast_possible_truncation)]
    metres.map(|value| (value * MM_PER_M).round() as i32)
}

/// A radius in whole millimetres.
fn radius_mm(metres: f32) -> u32 {
    // A radius of a few metres.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = (metres * MM_PER_M).round().max(0.0) as u32;
    whole
}

/// `volume` placed on its joint of `skeleton` in the bind pose, in the creature's root space.
/// A bone that the skeleton does not have leaves it at the root, as the client does
/// (`FUN_1467fe640`, a joint index below 0).
pub(crate) fn placed_volume(volume: &SliceHitVolume, skeleton: &Skeleton) -> HitVolume {
    let joint = skeleton
        .joint(&volume.bone)
        .map_or(Rigid::IDENTITY, |index| skeleton.bind_from_root(index));
    let place = joint.apply(volume.offset);
    let (from, to, radius_m, form) = match volume.shape {
        SliceShape::Round {
            core_m,
            axis,
            radius_m,
        } => {
            let half = scale(rotate(joint.rotation, unit_axis(axis)), core_m * HALF);
            (
                sub(place, half),
                add(place, half),
                radius_m,
                VolumeForm::Round,
            )
        }
        SliceShape::Cylinder { height_m, radius_m } => {
            let up = rotate(joint.rotation, [0.0, 0.0, height_m]);
            (place, add(place, up), radius_m, VolumeForm::Cylinder)
        }
        SliceShape::Box { half_m: [x, y, z] } => {
            let half_axes_mm = [[x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]]
                .map(|edge| mm_of(rotate(joint.rotation, edge)));
            (place, place, 0.0, VolumeForm::Box { half_axes_mm })
        }
    };
    HitVolume {
        name: volume.name.clone(),
        from_mm: mm_of(from),
        to_mm: mm_of(to),
        radius_mm: radius_mm(radius_m),
        form,
        headshot: volume.headshot,
        legshot: volume.legshot,
    }
}

/// The skeleton of each character definition of `mannequins`, by definition path.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub(crate) fn character_skeletons<'a>(
    source: &GameSource,
    mannequins: impl Iterator<Item = &'a SliceMannequin>,
) -> Result<HashMap<String, Skeleton>, ToolError> {
    let paths = mannequins
        .filter_map(|mannequin| mannequin.character.clone())
        .collect();
    Ok(characters(source, &paths)?
        .into_iter()
        .map(|(path, (_, skeleton))| (path, skeleton))
        .collect())
}

/// The character definitions `paths` (lowercase pak paths) with their skeletons, by path; one
/// that does not read, or whose model is no skeleton, is left out.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub(crate) fn characters(
    source: &GameSource,
    paths: &HashSet<String>,
) -> Result<HashMap<String, (CharacterDefinition, Skeleton)>, ToolError> {
    let definitions: HashMap<String, CharacterDefinition> = read_entries(source, paths)?
        .into_iter()
        .filter_map(|(path, bytes)| {
            Some((
                path,
                CharacterDefinition::parse(text_of(Some(&bytes))?).ok()?,
            ))
        })
        .collect();
    let model =
        |definition: &CharacterDefinition| crate::melee_shapes::normalized(&definition.model);
    let skeletons: HashMap<String, Skeleton> =
        read_entries(source, &definitions.values().map(model).collect())?
            .into_iter()
            .filter_map(|(path, bytes)| Some((path, Skeleton::parse(&bytes).ok()?)))
            .collect();
    Ok(definitions
        .into_iter()
        .filter_map(|(path, definition)| {
            let skeleton = skeletons.get(&model(&definition))?.clone();
            Some((path, (definition, skeleton)))
        })
        .collect())
}

/// The gatherable of the skinnable corpse of the creature among the slice elements `all`: the
/// `m_gatherableEntryId` of its gatherable controller (`PigDomestic` in
/// `slices/characters/pig_domestic.dynamicslice`); `None` when the corpse is not skinnable.
fn skin_gatherable(all: &[&Element]) -> Option<String> {
    if !skinnable(all) {
        return None;
    }
    all.iter()
        .filter(|element| element.name_crc == Some(nw_world::level_script::GATHERABLE_ENTRY_NAME))
        .find_map(|element| string_of(element).filter(|id| !id.is_empty()))
}

/// Whether the corpse of the creature among the slice elements `all` can be skinned: the slice has
/// the gatherable states entity and the gatherable remains component (Observed over the 155
/// creature slices of 150 retail ledgers whose dead stayed at least 5 times: the 18 of them with
/// both stayed until skinned or 1.7 to 96 s, every other but one a fixed time per creature).
fn skinnable(all: &[&Element]) -> bool {
    let name_crc = lowercase_crc32(ENTITY_NAME_FIELD);
    let states = all.iter().any(|element| {
        element.name_crc == Some(name_crc)
            && element
                .as_string()
                .is_ok_and(|name| name == GATHERABLE_STATES_ENTITY)
    });
    states
        && all
            .iter()
            .any(|element| element.type_id == GATHERABLE_REMAINS_TYPE)
}

/// The capsule query shape of `body`: a body collider or one of its configs.
fn body_capsule(body: &Element) -> Option<&Element> {
    body.children
        .iter()
        .filter(|child| child.name_crc == Some(SHAPES_FIELD_CRC))
        .flat_map(|shape| &shape.children)
        .find(|shape| shape.type_id == QUERY_SHAPE_CAPSULE)
}

/// The field `name` of the element `element`.
fn child_named<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    let crc = lowercase_crc32(name);
    element
        .children
        .iter()
        .find(|field| field.name_crc == Some(crc))
}

/// Metres in whole millimetres (a body is a few metres).
#[allow(clippy::cast_possible_truncation)]
fn whole_mm(metres: f32) -> i32 {
    (metres * MM_PER_M).round() as i32
}

/// The radius of the capsule of `body` ([`body_capsule`]), mm. Observed in the build's creature
/// slices: one body collider each, a capsule of 0.5 m for the Lost, 0.7 m for an Ancient
/// Guardian, 1.5 m for a large Angry Earth; its filter blocks the player's
/// (`default.collisionfilters`).
fn collider_radius_mm(body: &Element) -> Option<u32> {
    let radius = child_named(body_capsule(body)?, RADIUS_FIELD)?
        .as_f32()
        .ok()?;
    u32::try_from(whole_mm(radius).max(0)).ok()
}

/// Half the middle line of the capsule of `body` ([`body_capsule`]) on the ground plane, mm
/// (right, forward): its `m_height` along its `m_axis`, halved, of the axis's share on
/// the ground plane; `None` for an upright capsule, or one without a height or an axis.
///
/// Observed: 150 of the build's 925 creature slices lay their body along the ground (the earth
/// wolf: radius 0.7 m, `m_height` 0.9 m, `m_axis` (0, 1, 0)). Live 2026-12-12 03:09:33.6, the
/// client stopped a player's mount 1.91 m from a standing earth wolf of scale 1.25 that faced
/// it (the client trace), where such a line ends (0.125 m offset, 0.56 m half line, 0.875 m
/// radius and the player's 0.41 m: 1.97 m), and not at its upright circle (1.41 m), where the
/// server's body went on to; `m_height` is the middle line, as the player's capsule's is
/// ([`nw_sim_core::character::PLAYER_CAPSULE_LINE_M`]).
fn collider_line_mm(body: &Element) -> Option<[i32; 2]> {
    let capsule = body_capsule(body)?;
    let height = child_named(capsule, HEIGHT_FIELD)?.as_f32().ok()?;
    let axis = unit_axis(child_named(capsule, AXIS_FIELD)?.as_vec3().ok()?);
    let half = height * HALF;
    let mm = [whole_mm(axis[0] * half), whole_mm(axis[1] * half)];
    (mm != [0, 0]).then_some(mm)
}

/// The balls that push a player off the body among the slice elements `all` (`m_repulsors` of the
/// `CharacterComponent`), without those on a bone. Observed: the client makes one sphere of each
/// (`FUN_1416ad030`, `FUN_14169fe60`: `Radius` times a factor), 65 of the build's 1,292 creature
/// slices have some, and in a client trace of 2026-12-26 a player touched a goat of scale 1.3 at
/// 1.45 m: (0.15 + 0.65) m of its ball times 1.3, and the player's 0.41 m.
fn repulsors(all: &[&Element]) -> Vec<Repulsor> {
    let on_a_bone = |ball: &Element| {
        child_named(ball, REPULSOR_BONE_FIELD)
            .and_then(string_of)
            .is_some_and(|bone| !bone.is_empty())
    };
    all.iter()
        .find_map(|element| child_named(element, REPULSORS_FIELD))
        .into_iter()
        .flat_map(|balls| &balls.children)
        .filter(|ball| !on_a_bone(ball))
        .filter_map(|ball| {
            let middle = child_named(ball, REPULSOR_OFFSET_FIELD)?.as_vec3().ok()?;
            let radius = child_named(ball, REPULSOR_RADIUS_FIELD)?.as_f32().ok()?;
            Some(Repulsor {
                middle_mm: middle.map(whole_mm),
                radius_mm: u32::try_from(whole_mm(radius)).ok()?,
            })
        })
        .collect()
}

/// The body collider component among the slice elements `all`: the one with a list of configs,
/// also an empty one. Observed: 1,290 of the build's 1,292 creature slices have one such component,
/// for 1,186 of them the one with an `AICharacterCollider` filter; the others name `Prey` (a goat),
/// `AngryEarth`, `Corrupted`, ... Retail players stood up to the radius of these too: 1,328 places
/// of 20 `ancientguardian_swordsman_holdout` between 0.67 and 0.94 m, 20 places nearer
fn body_collider<'a>(all: &[&'a Element]) -> Option<&'a Element> {
    all.iter()
        .copied()
        .find(|element| child_named(element, COLLIDER_CONFIGS_FIELD).is_some())
}

/// The bodies that the clips of the creature with body collider `component` put in the place of
/// its own: its configs, by `m_configId`. Observed: with no config named `Default` the client adds
/// one of the component's own shape and offset and starts with it (`FUN_14172ff40`); a
/// `ChangeCharacterCollider` clip changes to the config it names (`FUN_142551580`,
/// `FUN_141682930`). no slice of the build names one `Default`. Observed: 32 slices have one
/// config; a player's middle stood inside a bear's own capsule in 41% of 1,105 retail places on
/// two legs, and 0.41 m beyond it, the player's radius, in the lowest quarter of 1,492 on four
/// (findings 2026-12-26, creature body by clip)
fn named_bodies(component: &Element) -> Vec<NamedBody> {
    child_named(component, COLLIDER_CONFIGS_FIELD)
        .into_iter()
        .flat_map(|configs| &configs.children)
        .filter_map(|config| {
            Some(NamedBody {
                name: string_of(child_named(config, COLLIDER_CONFIG_NAME_FIELD)?)?,
                radius_mm: collider_radius_mm(config)?,
                offset_mm: collider_offset_mm(config),
                line_mm: collider_line_mm(config),
                heights_mm: collider_heights_mm(config)?,
            })
        })
        .collect()
}

/// the lowest and the highest point of the capsule of `body` above the creature's place, mm.
/// Observed: the client stands the capsule on the place and then adds the offset to it
/// (`FUN_141698a30`: its middle is its radius and half its `m_height` up, its radius alone when its
/// axis is x or y; `FUN_1416888e0` adds the offset). so the mammoth's `Staggered` body, whose axis
/// leans a little, has its middle at the ground
fn collider_heights_mm(body: &Element) -> Option<[i32; 2]> {
    let capsule = body_capsule(body)?;
    let metres = |field: &str| child_named(capsule, field)?.as_f32().ok();
    let (radius, height) = (metres(RADIUS_FIELD)?, metres(HEIGHT_FIELD)?);
    let half = height * HALF;
    let axis = child_named(capsule, AXIS_FIELD).and_then(|axis| axis.as_vec3().ok());
    let axis = unit_axis(axis.unwrap_or_default());
    let lies = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]].iter().any(|flat| {
        flat.iter()
            .zip(&axis)
            .all(|(flat, part)| (flat - part).abs() <= SAME_AXIS)
    });
    let [_, _, up] = child_named(body, SHAPE_OFFSET_FIELD)
        .and_then(|offset| offset.as_vec3().ok())
        .unwrap_or_default();
    let middle = up + radius + if lies { 0.0 } else { half };
    let reach = radius + half * axis[2].abs();
    Some([middle - reach, middle + reach].map(whole_mm))
}

/// The ground-plane offset of the capsule of `body` from the creature's place, mm (right,
/// forward): the `m_shapeOffset` beside its shape (Observed in the build's creature slices: 0.2 m
/// forward for the stag, 0.1 m for the grey wolf, -0.2 m for the lion; 185 slices set one). `None`
/// without an offset on the ground plane.
fn collider_offset_mm(body: &Element) -> Option<[i32; 2]> {
    let [right, forward, _] = child_named(body, SHAPE_OFFSET_FIELD)?.as_vec3().ok()?;
    // An offset of a few metres.
    #[allow(clippy::cast_possible_truncation)]
    let mm = [right, forward].map(|metres| (metres * MM_PER_M).round() as i32);
    (mm != [0, 0]).then_some(mm)
}

/// The `AssetPath` (lowercase) below the asset field `field`.
fn asset_path_below(field: &Element) -> Option<String> {
    let mut below = Vec::new();
    descendants(field, &mut below);
    let asset_path_crc = lowercase_crc32(ASSET_PATH_FIELD);
    below
        .iter()
        .find(|element| element.name_crc == Some(asset_path_crc))
        .and_then(|element| string_of(element))
        .filter(|path| !path.is_empty())
        .map(|path| path.to_lowercase())
}

/// A length in whole scope ticks: the last tick the fragment plays, the last whole tick before
/// its end (0 for a length of 0); `None` for a loop, an Unknown length or one beyond `u32`.
/// Observed: the damned `1H_Melee` `POI_Patrol_Fidget` options of `ExitTime` 6.6999998 and 5 s
/// stopped at retail scope times 200 and 149, not 201 and 150; a clip end of 56 frames at the clip's f32 1/30 s (a hair past 56 ticks) at 56, as the sailor's and
/// the risen's `r_Death` and the great axeman's `POI_Patrol_Fidget` (235) did.
fn whole_ticks(length: FragmentLength) -> Option<u32> {
    let FragmentLength::Seconds(seconds) = length else {
        return None;
    };
    let ticks = (f64::from(seconds) * SCOPE_TICKS_PER_SECOND).ceil() - 1.0;
    let ticks = ticks.max(0.0);
    if !(0.0..=f64::from(u32::MAX)).contains(&ticks) {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be within u32 above"
    )]
    let whole = ticks as u32;
    Some(whole)
}

/// The whole scope ticks of each option of each fragment of `fragments` in `database` for
/// `tags` (Mannequin's options, [`AnimDatabase::options`]), by `lengths`; a fragment without an
/// option of known length is left out.
fn fragment_ticks(
    database: &AnimDatabase,
    fragments: &[String],
    tags: &[String],
    lengths: &ClipLengths,
) -> BTreeMap<String, Vec<Option<u32>>> {
    option_values(database, fragments, tags, |option| {
        whole_ticks(fragment_length(option, lengths).ok()?)
    })
}

/// The pace of each option of each fragment of `fragments` in `database` for `tags` that has a
/// [`HIT_STUN_CLIP`] and a length by `lengths` ([`CreatureRow::reaction_paces`]); a fragment
/// without such an option is left out.
fn reaction_paces(
    database: &AnimDatabase,
    fragments: &[String],
    tags: &[String],
    lengths: &ClipLengths,
) -> BTreeMap<String, Vec<Option<ReactionPace>>> {
    option_values(database, fragments, tags, |option| {
        let clip = option
            .clips
            .iter()
            .find(|clip| clip.kind == HIT_STUN_CLIP)?;
        let FragmentLength::Seconds(length_s) = fragment_length(option, lengths).ok()? else {
            return None;
        };
        Some(ReactionPace {
            length_us: micros(f64::from(length_s))?,
            hit_stun_us: micros(clip.start_s)?,
        })
    })
}

/// When the grit is on in each option of each fragment of `fragments` in `database` for `tags`,
/// ms after the option starts ([`CreatureRow::grit_windows`]): its first [`GRIT_CLIP`] that turns
/// it on, to that clip's end; a fragment without such an option is left out.
fn grit_windows(
    database: &AnimDatabase,
    fragments: &[String],
    tags: &[String],
) -> BTreeMap<String, Vec<Option<[u32; 2]>>> {
    let millis = |seconds: f64| Some(micros(seconds)? / US_PER_MS);
    option_values(database, fragments, tags, |option| {
        let clip = option.clips.iter().find(|clip| {
            clip.kind == GRIT_CLIP && clip.param(GRIT_ON_ENTER) == Some(GRIT_ACTIVATE)
        })?;
        let until_ms = clip.end_s.map_or(Some(u32::MAX), millis)?;
        Some([millis(clip.start_s)?, until_ms])
    })
}

/// `seconds` in whole microseconds (rounded); `None` below 0 or beyond `u32`.
fn micros(seconds: f64) -> Option<u32> {
    let micros = (seconds * US_PER_SECOND).round();
    if !(0.0..=f64::from(u32::MAX)).contains(&micros) {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be within u32 above"
    )]
    let whole = micros as u32;
    Some(whole)
}

/// `value` of each option (Mannequin's options, [`AnimDatabase::options`]) of each fragment of
/// `fragments` in `database` for `tags`; a fragment without an option of a value is left out.
fn option_values<T>(
    database: &AnimDatabase,
    fragments: &[String],
    tags: &[String],
    value: impl Fn(&Fragment) -> Option<T>,
) -> BTreeMap<String, Vec<Option<T>>> {
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    fragments
        .iter()
        .filter_map(|name| {
            let values: Vec<Option<T>> = database
                .options(name, &tags)
                .into_iter()
                .map(&value)
                .collect();
            values
                .iter()
                .any(Option::is_some)
                .then(|| (name.clone(), values))
        })
        .collect()
}

/// The weapon item of the creature slice `root`'s paperdoll: its main hand, else its mouth slot
/// ([`MOUTH_SLOT`]).
pub fn weapon_item(root: &Element) -> Option<String> {
    let mut all = Vec::new();
    descendants(root, &mut all);
    hand_item_in(&all, MAIN_HAND_SLOT).or_else(|| hand_item_in(&all, MOUTH_SLOT))
}

/// The character definition the creature slice `root` shows ([`shown_character`]).
pub fn slice_character(root: &Element) -> Option<String> {
    let mut all = Vec::new();
    descendants(root, &mut all);
    shown_character(&all)
}

/// the ammo items of the creature slice `root`'s paperdoll, each with the `AmmoSlot` that takes it
pub fn ammo_items(root: &Element) -> Vec<(&'static str, String)> {
    let mut all = Vec::new();
    descendants(root, &mut all);
    AMMO_SLOTS
        .into_iter()
        .filter_map(|(name, slot)| Some((name, hand_item_in(&all, slot)?)))
        .collect()
}

/// The item of paperdoll slot `hand` among the elements `all` of a slice.
fn hand_item_in(all: &[&Element], hand: u32) -> Option<String> {
    paperdoll_items(all)
        .into_iter()
        .find(|(slot, _)| *slot == hand)
        .map(|(_, item)| item)
}

/// What a creature's main-hand weapon gives its Mannequin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeaponLook {
    /// The weapon row's `MannequinTag` tags.
    pub tags: Vec<String>,
    /// The weapon row's `OffHandMannequinTag` tags: what the item gives the Mannequin in the
    /// off hand (the undead hunter's torch: `Torch_OH`, with `MannequinTag` `1H_Melee,Sword`).
    pub off_hand_tags: Vec<String>,
    /// The weapon row's `AnimDbPath` (lowercase): the animation database its `WeaponContext`
    /// scope plays the creature's fragments from.
    pub animation_database: Option<String>,
    /// The weapon row's `EquipType` (lowercase): the attachment the weapon sits on
    /// ([`crate::melee_shapes::equip_attachments`]).
    pub equip_type: Option<String>,
    /// The character definitions of the weapon row's `MeshOverride`.
    pub definitions: BTreeSet<String>,
}

/// The tags of a weapon row's Mannequin tag column `column`.
fn mannequin_tags(column: Option<&str>) -> Vec<String> {
    column
        .unwrap_or_default()
        .split(MANNEQUIN_TAG_SEPARATOR)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The Mannequin tags the items in a creature's hands add: the main hand's `MannequinTag`
/// tags, and the off hand's `MannequinTag` and `OffHandMannequinTag` tags, each once
/// ([`player_attacks::hand_tags`]). Every throw and crossbow fragment of the undead animation
/// database needs `Torch_OH`, which only the torch's `OffHandMannequinTag` holds: without it a
/// grenadier's throw task found no fragment and ended at once (live 2026-11-26 00:20:26, and
/// 2026-11-24 06:12:13).
fn hand_tags(main_hand: Option<&WeaponLook>, off_hand: Option<&WeaponLook>) -> Vec<String> {
    player_attacks::hand_tags(
        main_hand.into_iter().flat_map(|hand| &hand.tags),
        off_hand
            .into_iter()
            .flat_map(|hand| hand.tags.iter().chain(&hand.off_hand_tags)),
    )
}

/// The weapon look of each item's weapon row (by lowercase item id): the master item's
/// `ItemStatsRef` names its weapon row.
pub fn item_weapons(tables: &Tables) -> HashMap<String, WeaponLook> {
    let looks: HashMap<String, WeaponLook> = tables
        .weapon_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| {
            let tags = mannequin_tags(row.mannequin_tag.as_deref());
            let off_hand_tags = mannequin_tags(row.off_hand_mannequin_tag.as_deref());
            let animation_database = row
                .anim_db_path
                .as_deref()
                .filter(|path| !path.is_empty())
                .map(str::to_lowercase);
            (
                row.weapon_id.to_lowercase(),
                WeaponLook {
                    tags,
                    off_hand_tags,
                    animation_database,
                    equip_type: row.equip_type.as_deref().map(str::to_lowercase),
                    definitions: crate::player_attacks::mesh_definitions(
                        row.mesh_override.as_deref(),
                    )
                    .collect(),
                },
            )
        })
        .collect();
    tables
        .master_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let stats = row.item_stats_ref.as_deref()?.to_lowercase();
            Some((row.item_id.to_lowercase(), looks.get(&stats)?.clone()))
        })
        .collect()
}

/// Reads the pak entries `paths` (lowercase) of `source`, by path.
pub(crate) fn read_entries(
    source: &GameSource,
    paths: &HashSet<String>,
) -> Result<HashMap<String, Vec<u8>>, ToolError> {
    let mut read = HashMap::new();
    source.for_each_entry(
        |path| paths.contains(path),
        |path, bytes| {
            read.insert(path.to_owned(), bytes);
            Ok::<(), ToolError>(())
        },
    )?;
    Ok(read)
}

/// One animation database as read with its fragments, or why it could not be read.
pub(crate) type ReadDatabase = Result<AnimDatabase, String>;

/// The animation databases `paths` of the paks, each with the fragments of its sub databases
/// ([`AnimDatabase::sub_databases`], to any depth): its entries' base layers and its fragments,
/// in the same order, or why it could not be read.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub(crate) fn read_databases(
    source: &GameSource,
    paths: &HashSet<String>,
) -> Result<HashMap<String, ReadDatabase>, ToolError> {
    let mut bytes = read_entries(source, paths)?;
    let mut wanted = paths.clone();
    loop {
        let subs: HashSet<String> = bytes
            .values()
            .filter_map(|bytes| std::str::from_utf8(bytes).ok())
            .filter_map(|text| AnimDatabase::sub_databases(text).ok())
            .flatten()
            .map(|sub| sub.file)
            .filter(|file| !wanted.contains(file))
            .collect();
        if subs.is_empty() {
            break;
        }
        bytes.extend(read_entries(source, &subs)?);
        wanted.extend(subs);
    }
    Ok(paths
        .iter()
        .map(|path| (path.clone(), database_of(path, &bytes)))
        .collect())
}

/// The database `path` of `bytes` with the fragments of its sub databases.
fn database_of(path: &str, bytes: &HashMap<String, Vec<u8>>) -> ReadDatabase {
    let text = text_of(bytes.get(path))
        .ok_or_else(|| "animation database missing or not UTF-8".to_owned())?;
    let mut database = AnimDatabase::parse(text).map_err(|error| error.to_string())?;
    for sub in AnimDatabase::sub_databases(text).map_err(|error| error.to_string())? {
        let sub_database =
            database_of(&sub.file, bytes).map_err(|why| format!("{}: {why}", sub.file))?;
        database.adopt(sub_database, &sub.tags);
    }
    Ok(database)
}

pub(crate) fn text_of(bytes: Option<&Vec<u8>>) -> Option<&str> {
    std::str::from_utf8(bytes?).ok()
}

/// A creature asset id.
pub type AssetId = [u8; ASSET_ID_LEN];

/// The slice of each creature asset, and the Mannequin component of each slice.
pub type SliceMannequins = (HashMap<AssetId, String>, HashMap<AssetId, SliceMannequin>);

/// The slice (by the asset catalog) of each of the creature `assets` that has one, and the
/// Mannequin component of each slice that has one.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks or the asset catalog cannot be read.
pub fn slice_mannequins(
    source: &GameSource,
    assets: &HashSet<AssetId>,
) -> Result<SliceMannequins, ToolError> {
    let wanted = assets.iter().map(|asset| (*asset, SLICE_SUB_ID)).collect();
    let mut catalog = None;
    source.for_each_entry(
        |path| path == ASSET_CATALOG_ENTRY,
        |_, bytes| {
            catalog = Some(paths_of(&bytes, &wanted).map_err(CreatureAnimationsError::from)?);
            Ok::<(), ToolError>(())
        },
    )?;
    let slices: HashMap<AssetId, String> = catalog
        .ok_or(CreatureAnimationsError::NoCatalog)?
        .into_iter()
        .map(|((asset, _), slice)| (asset, slice))
        .collect();
    let slice_bytes = read_entries(source, &slices.values().cloned().collect())?;
    let mannequins = slices
        .iter()
        .filter_map(|(asset, slice)| Some((*asset, slice_mannequin(slice_bytes.get(slice)?)?)))
        .collect();
    Ok((slices, mannequins))
}

/// The action lists that the grids `grids` (pak path, text) name, read from `source` and
/// parsed, by pak path; a list that is missing or unreadable is left out.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub fn grid_action_lists<'a>(
    source: &GameSource,
    grids: impl IntoIterator<Item = &'a [GridList]>,
) -> Result<HashMap<String, ActionList>, ToolError> {
    let paths = grids
        .into_iter()
        .flatten()
        .map(GridList::pak_path)
        .collect();
    Ok(read_entries(source, &paths)?
        .into_iter()
        .filter_map(|(path, bytes)| {
            let list = ActionList::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
            Some((path, list))
        })
        .collect())
}

/// The Mannequin files of creatures.
pub(crate) struct CreatureFiles {
    /// The slice of each creature asset.
    slices: HashMap<AssetId, String>,
    /// The Mannequin component of each creature asset that has one.
    pub(crate) mannequins: HashMap<AssetId, SliceMannequin>,
    controllers: HashMap<String, ControllerDef>,
    grids: HashMap<String, Vec<GridList>>,
    action_lists: HashMap<String, ActionList>,
    databases: HashMap<String, AnimDatabase>,
    weapons: HashMap<String, WeaponLook>,
}

impl CreatureFiles {
    /// The files of the creature `assets` in `source`, with the weapon tags of `tables`.
    pub(crate) fn read(
        source: &GameSource,
        tables: &Tables,
        assets: &HashSet<AssetId>,
    ) -> Result<Self, ToolError> {
        let (slices, mannequins) = slice_mannequins(source, assets)?;
        let files: HashSet<String> = mannequins
            .values()
            .flat_map(|mannequin| [mannequin.controller.clone(), mannequin.grid.clone()])
            .collect();
        let file_bytes = read_entries(source, &files)?;
        let controllers = mannequins
            .values()
            .filter_map(|mannequin| {
                let def =
                    ControllerDef::parse(text_of(file_bytes.get(&mannequin.controller))?).ok()?;
                Some((mannequin.controller.clone(), def))
            })
            .collect();
        let grids: HashMap<String, Vec<GridList>> = mannequins
            .values()
            .filter_map(|mannequin| {
                let lists = CageGrid::lists(text_of(file_bytes.get(&mannequin.grid))?).ok()?;
                Some((mannequin.grid.clone(), lists))
            })
            .collect();
        let action_lists = grid_action_lists(source, grids.values().map(Vec::as_slice))?;
        let database_paths: HashSet<String> = mannequins
            .values()
            .filter_map(|mannequin| mannequin.animation_database.clone())
            .collect();
        let databases = read_databases(source, &database_paths)?
            .into_iter()
            .filter_map(|(path, parsed)| Some((path, parsed.ok()?)))
            .collect();
        Ok(Self {
            slices,
            mannequins,
            controllers,
            grids,
            action_lists,
            databases,
            weapons: item_weapons(tables),
        })
    }

    /// The weapon look of the item `item` of a creature's hand.
    fn weapon(&self, item: Option<&String>) -> Option<&WeaponLook> {
        self.weapons.get(&item?.to_lowercase())
    }

    /// The tags of a creature at rest: its default ones and those of the items in its hands.
    pub(crate) fn tags_of(&self, mannequin: &SliceMannequin) -> Vec<String> {
        let mut tags = mannequin.default_tags.clone();
        tags.extend(hand_tags(
            self.weapon(mannequin.main_hand.as_ref()),
            self.weapon(mannequin.off_hand.as_ref()),
        ));
        tags
    }

    /// The animation database of a creature.
    pub(crate) fn database(&self, mannequin: &SliceMannequin) -> Option<&AnimDatabase> {
        self.databases.get(mannequin.animation_database.as_ref()?)
    }

    /// The lists of a creature's grid, each with its actions.
    pub(crate) fn lists(
        &self,
        mannequin: &SliceMannequin,
    ) -> impl Iterator<Item = (&GridList, &ActionList)> {
        self.grids
            .get(&mannequin.grid)
            .into_iter()
            .flatten()
            .filter_map(|list| Some((list, self.action_lists.get(&list.pak_path())?)))
    }
}

/// Builds the rows of the creatures of `prefabs` and of the things of `spells` that walk as they do
/// from `source`, with the weapon tags of `tables`, and the pose table of those with hit volumes.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks or the asset catalog cannot be read.
pub fn build_rows(
    source: &GameSource,
    game_dir: &Path,
    (prefabs, spells): (&MobPrefabs, &SpellSlices),
    tables: &Tables,
) -> Result<(Vec<CreatureRow>, PoseTable, CreatureAnimationsReport), ToolError> {
    let assets: HashSet<AssetId> = prefabs
        .iter()
        .map(|((_, asset), _)| asset)
        .chain(spells.walkers())
        .collect();
    let mut report = CreatureAnimationsReport {
        assets: assets.len(),
        ..CreatureAnimationsReport::default()
    };
    let files = CreatureFiles::read(source, tables, &assets)?;
    let tag_files: HashSet<String> = files
        .controllers
        .values()
        .map(|def| def.tags_file.to_lowercase())
        .collect();
    let tag_bytes = read_entries(source, &tag_files)?;
    let clip_names = base_clip_names(files.databases.values());
    let clips = read_clip_files(source, game_dir, &clip_names)?;
    let lengths = ClipLengths::resolved(&clips);
    let skeletons = character_skeletons(source, files.mannequins.values())?;
    let reaction_tables = ReactionTables::read(source, &files.action_lists)?;
    let spawned = SpawnerSlices::read(source)?.by_vitals();
    let filters = collision_filters(source)?;
    let mut rows = Vec::new();
    let mut posed = Vec::new();
    for asset in &assets {
        let name = hex::encode(asset);
        let mut skip = |why: &str| report.skipped.push((name.clone(), why.to_owned()));
        let Some(slice) = files.slices.get(asset) else {
            skip("no slice in the asset catalog");
            continue;
        };
        let Some(mannequin) = files.mannequins.get(asset) else {
            skip("no Mannequin component with a controller and a grid in its slice");
            continue;
        };
        let Some(controller) = files.controllers.get(&mannequin.controller) else {
            skip("controller definitions missing or unreadable");
            continue;
        };
        let Some(tags) = text_of(tag_bytes.get(&controller.tags_file.to_lowercase()))
            .and_then(|text| TagDefinition::parse(text).ok())
        else {
            skip("tag definition missing or unreadable");
            continue;
        };
        let Some(lists) = files.grids.get(&mannequin.grid) else {
            skip("grid missing or unreadable");
            continue;
        };
        let grid = match CageGrid::number(lists, |path| files.action_lists.get(path)) {
            Ok(grid) => grid,
            Err(error) => {
                skip(&error.to_string());
                continue;
            }
        };
        let default_tags = files.tags_of(mannequin);
        let tags: BTreeMap<String, TagRow> = tags
            .iter()
            .map(|(tag, bits)| (tag.clone(), tag_row(bits)))
            .collect();
        let weapon = files.weapon(mannequin.main_hand.as_ref());
        let database = files.database(mannequin);
        let fragment_ticks = database
            .map(|database| {
                fragment_ticks(database, &controller.fragments, &default_tags, &lengths)
            })
            .unwrap_or_default();
        let reaction_paces = database
            .map(|database| {
                reaction_paces(database, &controller.fragments, &default_tags, &lengths)
            })
            .unwrap_or_default();
        // Retail: 25 of 36 hits in the grit clip of a creature whose grit is its stamina reeled it.
        let grit_windows = database
            .filter(|_| !mannequin.grit_uses_stamina)
            .map(|database| grit_windows(database, &controller.fragments, &default_tags))
            .unwrap_or_default();
        let reactions = reaction_tables.of_lists(
            files.lists(mannequin),
            &default_tags,
            mannequin.exit_reaction_delay_ms,
        );
        let character = mannequin
            .character
            .as_ref()
            .and_then(|path| Some((path.as_str(), skeletons.get(path)?)));
        if let Some(character) = character
            && !mannequin.hit_volumes.is_empty()
        {
            let path = mannequin.animation_database.as_deref();
            posed.push(PosedSlice {
                asset: name.clone(),
                character,
                database: path.zip(database),
                tags: tags.clone(),
                fragments: &controller.fragments,
                bones: mannequin
                    .hit_volumes
                    .iter()
                    .map(|volume| volume.bone.as_str())
                    .collect(),
            });
        }
        rows.push(CreatureRow {
            asset: name,
            slice: slice.clone(),
            fragments: controller.fragments.clone(),
            scopes: controller.scopes.clone(),
            actions: grid.actions,
            tags,
            default_tags,
            fragment_ticks,
            reaction_paces,
            grit_windows,
            reactions,
            falls: reaction_tables.falls_of(files.lists(mannequin)),
            passes_players: mannequin
                .collider_filter
                .as_ref()
                .is_some_and(|filter| !filters.blocks(filter, PLAYER_FILTER)),
            collider_radius_mm: mannequin.collider_radius_mm,
            collider_offset_mm: mannequin.collider_offset_mm,
            collider_line_mm: mannequin.collider_line_mm,
            collider_heights_mm: mannequin.collider_heights_mm,
            named_bodies: mannequin.named_bodies.clone(),
            repulsors: mannequin.repulsors.clone(),
            hit_volumes: character
                .map(|(_, skeleton)| {
                    mannequin
                        .hit_volumes
                        .iter()
                        .map(|volume| placed_volume(volume, skeleton))
                        .collect()
                })
                .unwrap_or_default(),
            skin_gatherable: mannequin.skin_gatherable.clone(),
            spawned_vitals: Vec::new(),
            weapon_animation_database: weapon.and_then(|weapon| weapon.animation_database.clone()),
        });
    }
    report.spawned_vitals = spawned.values().map(Vec::len).sum();
    let mut spawned: HashMap<String, Vec<String>> = spawned
        .into_iter()
        .map(|(asset, vitals)| (hex::encode(asset), vitals))
        .collect();
    for row in &mut rows {
        row.spawned_vitals = spawned.remove(&row.asset).unwrap_or_default();
    }
    rows.sort_by(|left, right| left.asset.cmp(&right.asset));
    report.creatures = rows.len();
    report.skipped.sort();
    posed.sort_by(|left, right| left.asset.cmp(&right.asset));
    let poses = pose_table(&posed, &clips, &lengths);
    Ok((rows, poses, report))
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_formats::objectstream::write_object_stream;
    use nw_world::prefab_slices::{ITEM_NAME_FIELD, ITEM_SLOT_FIELD_CRC};

    use super::*;

    /// The database `text` without sub databases.
    fn parsed_database(text: &str) -> Option<AnimDatabase> {
        AnimDatabase::parse(text).ok()
    }

    fn named(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn text(name: &str, value: &str) -> Element {
        Element::with_value(lowercase_crc32(name), value.as_bytes().to_vec())
    }

    fn grid_reference(hint: &str) -> Element {
        asset_reference(GRID_FIELD_CRC, hint)
    }

    /// The asset reference field `field` that names the asset path `hint`.
    fn asset_reference(field: u32, hint: &str) -> Element {
        let mut value = vec![0; ASSET_HINT_LENGTH_AT];
        value.extend_from_slice(&u64::try_from(hint.len()).expect("short").to_be_bytes());
        value.extend_from_slice(hint.as_bytes());
        Element::with_value(field, value)
    }

    #[test]
    fn a_slice_shows_the_character_of_its_asset_reference() {
        const SCORPION_CHARACTER: &str = "Objects/Characters/Scorpion/Scorpion.cdf";
        let template = text(ASSET_PATH_FIELD, BOAR_CHARACTER);
        let shown = asset_reference(lowercase_crc32(ASSET_PATH_FIELD), SCORPION_CHARACTER);
        assert_eq!(
            shown_character(&[&template, &shown]),
            Some(SCORPION_CHARACTER.to_lowercase()),
            "not the template's boar"
        );
        assert_eq!(shown_character(&[&template]), None, "no asset reference");
    }

    #[test]
    fn a_repulsor_at_the_root_is_read_and_one_on_a_bone_is_not() {
        let ball = |bone: &str, offset: Vec3, radius: f32| {
            Element::with_children(
                0,
                vec![
                    vec3_value(REPULSOR_OFFSET_FIELD, offset),
                    Element::with_value(
                        lowercase_crc32(REPULSOR_RADIUS_FIELD),
                        radius.to_be_bytes().to_vec(),
                    ),
                    text(REPULSOR_BONE_FIELD, bone),
                ],
            )
        };
        // the goat's ball, and one of the fox's
        let component = Element::with_children(
            0,
            vec![Element::with_children(
                lowercase_crc32(REPULSORS_FIELD),
                vec![
                    ball("", [0.0, 0.15, 0.5], 0.65),
                    ball("bind_spine_jnt", [0.0; 3], 0.4),
                ],
            )],
        );
        assert_eq!(
            repulsors(&[&component]),
            [Repulsor {
                middle_mm: [0, 150, 500],
                radius_mm: 650,
            }]
        );
        let body = body_of("AICharacterCollider", 0.5, 0.0);
        assert_eq!(repulsors(&[&body]), [], "a body without one");
    }

    /// A body collider keeps its own shape and offset beside its configs (the bear's: its own
    /// capsule 0.55 m ahead, its `Biped` config 1 m at its place).
    #[test]
    fn a_body_collider_keeps_its_own_shape_beside_its_configs() {
        const OWN_RADIUS_M: f32 = 1.0;
        const OWN_AHEAD_M: f32 = 0.55;
        const CONFIG_RADIUS_M: f32 = 0.8;
        const CONFIG_AHEAD_M: f32 = -0.2;
        const CONFIG_HEIGHT_M: f32 = 1.0;
        let own = collider("AICharacterCollider", OWN_RADIUS_M, OWN_AHEAD_M);
        assert_eq!(named_bodies(&own), []);
        let config = |name: &str, radius_m, ahead_m| {
            let mut config = collider("", radius_m, ahead_m);
            config.children.push(text(COLLIDER_CONFIG_NAME_FIELD, name));
            config.children[1].children[0]
                .children
                .push(Element::with_value(
                    lowercase_crc32(HEIGHT_FIELD),
                    CONFIG_HEIGHT_M.to_be_bytes().to_vec(),
                ));
            config
        };
        let mut configured = own.clone();
        configured.children.push(Element::with_children(
            lowercase_crc32(COLLIDER_CONFIGS_FIELD),
            vec![
                config("Biped", CONFIG_RADIUS_M, CONFIG_AHEAD_M),
                config("Second", OWN_RADIUS_M, 0.0),
            ],
        ));
        assert_eq!(collider_radius_mm(&configured), Some(1_000));
        assert_eq!(collider_offset_mm(&configured), Some([0, 550]));
        let body = |name: &str, radius_mm, offset_mm, top_mm| NamedBody {
            name: name.to_owned(),
            radius_mm,
            offset_mm,
            line_mm: None,
            heights_mm: [0, top_mm],
        };
        assert_eq!(
            named_bodies(&configured),
            [
                body("Biped", 800, Some([0, -200]), 2_600),
                body("Second", 1_000, None, 3_000),
            ]
        );
    }

    /// a capsule stands on the creature's place and its offset lifts it: the echidna's pounce body,
    /// a lying one, and the mammoth's `Staggered` one, which leans a little
    #[test]
    fn a_body_capsule_stands_on_the_place_and_its_offset_lifts_it() {
        for (radius_m, height_m, axis, up_m, heights_mm) in [
            (1.0_f32, 1.0_f32, [0.0, 0.0, 1.0], 3.0, [3_000, 6_000]),
            (1.1, 2.0, [0.0, 90.0, 0.0], -0.5, [-500, 1_700]),
            (1.5, 1.0, [0.0, 80.0, 1.0], -2.0, [-1_506, 1_506]),
        ] {
            let vec3 = |value: [f32; 3]| value.iter().flat_map(|part| part.to_be_bytes()).collect();
            let mut body = collider("AICharacterCollider", radius_m, 0.0);
            body.children[1].children[0].children.extend([
                Element::with_value(
                    lowercase_crc32(HEIGHT_FIELD),
                    height_m.to_be_bytes().to_vec(),
                ),
                Element::with_value(lowercase_crc32(AXIS_FIELD), vec3(axis)),
            ]);
            body.children[2] =
                Element::with_value(lowercase_crc32(SHAPE_OFFSET_FIELD), vec3([0.0, 0.0, up_m]));
            assert_eq!(collider_heights_mm(&body), Some(heights_mm));
        }
    }

    /// A body capsule laid along the creature gives half its middle line on the ground plane;
    /// an upright one, or one with no axis, gives none (the earth wolf's: radius 0.7 m,
    /// `m_height` 0.9 m along (0, 1, 0)).
    #[test]
    fn a_lying_body_capsule_gives_half_its_line_on_the_ground() {
        const RADIUS_M: f32 = 0.7;
        const HEIGHT_M: f32 = 0.9;
        const AHEAD_M: f32 = 0.1;
        let with_axis = |axis: Option<[f32; 3]>| {
            let mut body = collider("AICharacterCollider", RADIUS_M, AHEAD_M);
            let capsule = &mut body.children[1].children[0];
            capsule.children.push(Element::with_value(
                lowercase_crc32(HEIGHT_FIELD),
                HEIGHT_M.to_be_bytes().to_vec(),
            ));
            if let Some(axis) = axis {
                capsule.children.push(Element::with_value(
                    lowercase_crc32(AXIS_FIELD),
                    axis.iter().flat_map(|part| part.to_be_bytes()).collect(),
                ));
            }
            body
        };
        assert_eq!(
            collider_line_mm(&with_axis(Some([0.0, 1.0, 0.0]))),
            Some([0, 450])
        );
        assert_eq!(
            collider_line_mm(&with_axis(Some([0.0, 90.0, 0.0]))),
            Some([0, 450]),
            "an axis of any length"
        );
        assert_eq!(collider_line_mm(&with_axis(Some([0.0, 0.0, 1.0]))), None);
        assert_eq!(collider_line_mm(&with_axis(None)), None);
        assert_eq!(collider_radius_mm(&with_axis(None)), Some(700));
    }

    /// The body collider's offset ahead of the place, and the hit volume's.
    const BODY_AHEAD_M: f32 = 0.3;
    const HIT_VOLUME_AHEAD_M: f32 = 0.9;

    /// A collider component of filter `filter` whose shape is a capsule of `radius` m, `ahead`
    /// m in front of the entity's place.
    fn collider(filter: &str, radius: f32, ahead: f32) -> Element {
        let capsule = Element {
            type_id: QUERY_SHAPE_CAPSULE,
            ..named(
                "element",
                vec![Element::with_value(
                    lowercase_crc32(RADIUS_FIELD),
                    radius.to_be_bytes().to_vec(),
                )],
            )
        };
        Element::with_children(
            0,
            vec![
                text(FILTER_FIELD, filter),
                Element::with_children(SHAPES_FIELD_CRC, vec![capsule]),
                Element::with_value(
                    lowercase_crc32(SHAPE_OFFSET_FIELD),
                    [0.0, ahead, 0.0]
                        .iter()
                        .flat_map(|metres: &f32| metres.to_be_bytes())
                        .collect(),
                ),
            ],
        )
    }

    /// a body collider: [`collider`] with a list of configs, here an empty one
    fn body_of(filter: &str, radius: f32, ahead: f32) -> Element {
        let mut body = collider(filter, radius, ahead);
        body.children.push(Element::with_children(
            lowercase_crc32(COLLIDER_CONFIGS_FIELD),
            Vec::new(),
        ));
        body
    }

    /// the goat's body names `Prey`, and not an `AICharacterCollider` filter
    #[test]
    fn a_body_collider_is_the_one_with_configs() {
        const GOAT_RADIUS_M: f32 = 0.25;
        let volume = collider(HIT_VOLUME_FILTER, 0.1, HIT_VOLUME_AHEAD_M);
        let goat = body_of("Prey", GOAT_RADIUS_M, 0.0);
        let found = body_collider(&[&volume, &goat]).expect("a body");
        assert_eq!(collider_radius_mm(found), Some(250));
        assert_eq!(body_collider(&[&volume]), None, "a hit part is no body");
    }

    /// A slice with the boar's Mannequin component, a paperdoll of a main-hand item, a hit
    /// volume and its body collider.
    fn boar_slice() -> Vec<u8> {
        let component = Element::with_children(
            0,
            vec![
                grid_reference("SharedAssets/Characters/Predator/CAGE/Boar/Boar.grid"),
                named(DEFAULT_TAGS_FIELD, vec![text("element", "Boar")]),
                named(
                    CONTROLLER_FIELD,
                    vec![text(ASSET_PATH_FIELD, "Animations/Boar_ControllerDefs.xml")],
                ),
            ],
        );
        let database = named(
            ANIMATION_DATABASE_FIELD,
            vec![text(
                ASSET_PATH_FIELD,
                "Animations/Mannequin/ADB/NPC_Boar_Anims.adb",
            )],
        );
        let item = Element::with_children(
            0,
            vec![
                Element::with_value(ITEM_SLOT_FIELD_CRC, MAIN_HAND_SLOT.to_be_bytes().to_vec()),
                text(ITEM_NAME_FIELD, "Wolf_Teeth"),
            ],
        );
        write_object_stream(&Element::with_children(
            0,
            vec![
                component,
                database,
                item,
                collider("HitVolume", 0.1, HIT_VOLUME_AHEAD_M),
                body_of("AICharacterCollider_Predator", 0.6, BODY_AHEAD_M),
                Element::with_value(lowercase_crc32(GRIT_USES_STAMINA), vec![1]),
                Element::with_value(
                    lowercase_crc32(EXIT_REACTION_DELAY),
                    2.0_f32.to_be_bytes().to_vec(),
                ),
                asset_reference(lowercase_crc32(ASSET_PATH_FIELD), BOAR_CHARACTER),
                text(ENTITY_NAME_FIELD, GATHERABLE_STATES_ENTITY),
                gatherable_remains(),
                Element::with_value(
                    nw_world::level_script::GATHERABLE_ENTRY_NAME,
                    b"Boar".to_vec(),
                ),
            ],
        ))
        .expect("stream")
    }

    /// The boar slice's character definition.
    const BOAR_CHARACTER: &str = "Objects/Characters/Boar/Boar.cdf";

    fn vec3_value(name: &str, value: Vec3) -> Element {
        Element::with_value(
            lowercase_crc32(name),
            value.iter().flat_map(|part| part.to_be_bytes()).collect(),
        )
    }

    /// A hit volume component named `name` on joint `bone`: a capsule of core `core_m` along y
    /// when `core_m` is not zero, else a sphere, `offset` from the joint, with `flag` set.
    pub(crate) fn hit_volume(
        name: &str,
        bone: &str,
        offset: Vec3,
        core_m: f32,
        flag: &str,
    ) -> Element {
        let mut fields = vec![Element::with_value(
            lowercase_crc32(RADIUS_FIELD),
            VOLUME_RADIUS_M.to_be_bytes().to_vec(),
        )];
        let mut type_id = QUERY_SHAPE_SPHERE;
        if core_m != 0.0 {
            type_id = QUERY_SHAPE_CAPSULE;
            fields.push(Element::with_value(
                lowercase_crc32(HEIGHT_FIELD),
                core_m.to_be_bytes().to_vec(),
            ));
            fields.push(vec3_value(AXIS_FIELD, Y_AXIS));
        }
        let shape = Element {
            type_id,
            ..named("element", fields)
        };
        let mut offset_field = vec3_value("offset", offset);
        offset_field.name_crc = Some(VOLUME_OFFSET_FIELD_CRC);
        Element::with_children(
            0,
            vec![
                text(FILTER_FIELD, HIT_VOLUME_FILTER),
                text(VOLUME_NAME_FIELD, name),
                Element::with_value(VOLUME_BONE_FIELD_CRC, bone.as_bytes().to_vec()),
                offset_field,
                Element::with_children(SHAPES_FIELD_CRC, vec![shape]),
                Element::with_value(lowercase_crc32(flag), vec![u8::from(true)]),
            ],
        )
    }

    pub(crate) const VOLUME_RADIUS_M: f32 = 0.2;
    const TORSO_CORE_M: f32 = 0.5;
    const Y_AXIS: Vec3 = [0.0, 1.0, 0.0];
    const LONG_AXIS: f32 = 10.0;
    const LIMB_OFFSET: Vec3 = [0.1, 0.0, 0.0];

    #[test]
    fn a_hit_volume_component_reads_its_name_bone_shape_and_shots() {
        let root = Element::with_children(
            0,
            vec![
                hit_volume(
                    "Leg_L_Thigh",
                    "Spine1",
                    [0.0; 3],
                    TORSO_CORE_M,
                    LEGSHOT_FIELD,
                ),
                hit_volume("Head", "head", LIMB_OFFSET, 0.0, HEADSHOT_FIELD),
                body_of("AICharacterCollider_Lost", 0.5, 0.0),
            ],
        );
        let mut all = Vec::new();
        descendants(&root, &mut all);
        let volumes = slice_hit_volumes(&all, HIT_VOLUME_FILTER);
        assert_eq!(
            volumes,
            [
                SliceHitVolume {
                    name: "Leg_L_Thigh".to_owned(),
                    bone: "Spine1".to_owned(),
                    offset: [0.0; 3],
                    shape: SliceShape::Round {
                        core_m: TORSO_CORE_M,
                        axis: Y_AXIS,
                        radius_m: VOLUME_RADIUS_M,
                    },
                    headshot: false,
                    legshot: true,
                },
                SliceHitVolume {
                    name: "Head".to_owned(),
                    bone: "head".to_owned(),
                    offset: LIMB_OFFSET,
                    shape: SliceShape::Round {
                        core_m: 0.0,
                        axis: [0.0; 3],
                        radius_m: VOLUME_RADIUS_M,
                    },
                    headshot: true,
                    legshot: false,
                },
            ],
            "the body collider is no hit volume"
        );
        let mannequin = slice_mannequin(&boar_slice()).expect("mannequin");
        assert_eq!(
            mannequin.character.as_deref(),
            Some(BOAR_CHARACTER.to_lowercase().as_str())
        );
        assert!(
            mannequin.hit_volumes.is_empty(),
            "a hit volume filter without a name or a bone is left out"
        );
    }

    #[test]
    fn a_hit_volume_sits_on_its_joint_in_the_bind_pose() {
        use nw_formats::rigid::{Rigid, quat_about_z};
        use nw_formats::skeleton::Joint;
        const SPINE_HEIGHT_M: f32 = 1.0;
        const ROOT_SHIFT_M: f32 = -0.65;
        let spine = Rigid {
            rotation: quat_about_z(std::f32::consts::FRAC_PI_2),
            translation: [0.0, 0.0, SPINE_HEIGHT_M],
        };
        let joint = |name: &str, parent, bind_model: Rigid| Joint {
            name: name.to_owned(),
            controller_id: 0,
            parent,
            bind_model,
            bind_local: bind_model,
        };
        let skeleton = Skeleton {
            joints: vec![
                joint("Bip01", None, Rigid::IDENTITY),
                joint("Spine1", Some(0), spine),
            ],
        };
        let capsule = |axis| SliceShape::Round {
            core_m: TORSO_CORE_M,
            axis,
            radius_m: VOLUME_RADIUS_M,
        };
        let volume = SliceHitVolume {
            name: "Torso".to_owned(),
            bone: "spine1".to_owned(),
            offset: LIMB_OFFSET,
            shape: capsule(Y_AXIS),
            headshot: false,
            legshot: false,
        };
        assert_eq!(
            placed_volume(&volume, &skeleton),
            HitVolume {
                name: "Torso".to_owned(),
                from_mm: [250, 100, 1_000],
                to_mm: [-250, 100, 1_000],
                radius_mm: 200,
                form: VolumeForm::Round,
                headshot: false,
                legshot: false,
            },
            "the joint turns the offset and the axis a quarter turn to the left"
        );
        let shifted = |bind: Rigid| {
            Rigid {
                translation: [0.0, ROOT_SHIFT_M, 0.0],
                ..Rigid::IDENTITY
            }
            .then_local(&bind)
        };
        let off_the_origin = Skeleton {
            joints: vec![
                joint("Bip01", None, shifted(Rigid::IDENTITY)),
                joint("Spine1", Some(0), shifted(spine)),
            ],
        };
        assert_eq!(
            placed_volume(&volume, &off_the_origin),
            placed_volume(&volume, &skeleton),
            "a volume stands from the root"
        );
        let shaped = |shape| {
            let volume = SliceHitVolume {
                shape,
                ..volume.clone()
            };
            placed_volume(&volume, &skeleton)
        };
        let with_axis = |axis| {
            let placed = shaped(capsule(axis));
            (placed.from_mm, placed.to_mm)
        };
        assert_eq!(
            with_axis(Y_AXIS.map(|part| part * LONG_AXIS)),
            with_axis(Y_AXIS),
            "a wolf's axis is 10 long, its body is not"
        );
        assert_eq!(
            with_axis([0.0; 3]),
            ([0, 100, 750], [0, 100, 1_250]),
            "no axis is up"
        );
        let cylinder = shaped(SliceShape::Cylinder {
            height_m: TORSO_CORE_M,
            radius_m: VOLUME_RADIUS_M,
        });
        assert_eq!(
            (cylinder.form, cylinder.from_mm, cylinder.to_mm),
            (VolumeForm::Cylinder, [0, 100, 1_000], [0, 100, 1_500]),
            "a cylinder stands up from its place"
        );
        let boxed = shaped(SliceShape::Box {
            half_m: [0.3, 0.2, 0.1],
        });
        assert_eq!(
            (boxed.form, boxed.from_mm, boxed.to_mm, boxed.radius_mm),
            (
                VolumeForm::Box {
                    half_axes_mm: [[0, 300, 0], [-200, 0, 0], [0, 0, 100]],
                },
                [0, 100, 1_000],
                [0, 100, 1_000],
                0,
            ),
            "a box has its middle at its place and turns with its joint"
        );
        let lost = SliceHitVolume {
            bone: "tail".to_owned(),
            ..volume
        };
        assert_eq!(
            placed_volume(&lost, &skeleton).from_mm,
            [100, -250, 0],
            "no such joint: the part is at the root"
        );
    }

    /// The component that makes a creature's remains gatherable.
    fn gatherable_remains() -> Element {
        Element {
            type_id: GATHERABLE_REMAINS_TYPE,
            ..named("element", Vec::new())
        }
    }

    #[test]
    fn a_corpse_is_skinnable_with_its_gatherable_states_and_remains() {
        let skinnable = |elements: Vec<Element>| {
            let root = Element::with_children(0, elements);
            let mut all = Vec::new();
            descendants(&root, &mut all);
            skinnable(&all)
        };
        let states = || text(ENTITY_NAME_FIELD, GATHERABLE_STATES_ENTITY);
        assert!(skinnable(vec![states(), gatherable_remains()]), "a boar");
        assert!(!skinnable(vec![gatherable_remains()]), "a sailor");
        assert!(!skinnable(vec![states()]), "the rat without gatherable");
    }

    #[test]
    fn a_vitals_row_goes_to_the_one_slice_its_spawners_spawn() {
        use nw_world::level_script::AssetRef;
        const LION: AssetId = [0x0b; ASSET_ID_LEN];
        const CUB: AssetId = [0x0c; ASSET_ID_LEN];
        const LION_ALIAS: &str = "alias_base_barbary_lion.aliasasset";
        const MIXED_ALIAS: &str = "alias_mixed.aliasasset";
        let reference = |guid, path: &str| AssetRef {
            guid,
            path: path.to_owned(),
        };
        let spawner =
            |vitals: &str, slice: Option<AssetRef>, alias: Option<AssetRef>| SpawnerCreature {
                buckets: None,
                vitals_id: vitals.to_owned(),
                slice,
                alias,
            };
        let aliases = HashMap::from([
            (LION_ALIAS.to_owned(), vec![LION]),
            (MIXED_ALIAS.to_owned(), vec![LION, CUB]),
        ]);
        let spawners = [
            spawner(
                "Barbary_Lion_61",
                None,
                Some(reference([1; 16], LION_ALIAS)),
            ),
            spawner(
                "Barbary_Lion_61",
                None,
                Some(reference([1; 16], LION_ALIAS)),
            ),
            spawner(
                "Barbary_Lion_61",
                Some(reference(CUB, "cub.dynamicslice")),
                None,
            ),
            spawner("Lion_Cub", Some(reference(CUB, "cub.dynamicslice")), None),
            spawner("Pride", None, Some(reference([2; 16], MIXED_ALIAS))),
        ];
        let found = slices_by_vitals(&spawners, &aliases);
        assert_eq!(found.get(&LION), Some(&vec!["Barbary_Lion_61".to_owned()]));
        assert_eq!(found.get(&CUB), Some(&vec!["Lion_Cub".to_owned()]));
        assert_eq!(found.len(), 2, "the mixed alias names no one slice");
        let every = SpawnerSlices {
            spawners: spawners.to_vec(),
            aliases,
        }
        .every_row();
        let rows = |asset| {
            every
                .get(&asset)
                .map(|rows| rows.keys().map(String::as_str).collect::<Vec<_>>())
        };
        assert_eq!(
            rows(LION),
            Some(vec!["Barbary_Lion_61", "Pride"]),
            "each entry of the mixed alias"
        );
        assert_eq!(
            rows(CUB),
            Some(vec!["Barbary_Lion_61", "Lion_Cub", "Pride"])
        );
    }

    #[test]
    fn a_skinnable_corpse_names_its_gatherable() {
        // `slices/characters/pig_domestic.dynamicslice` names `PigDomestic` in its gatherable
        // controller's `m_gatherableEntryId`.
        let entry = || {
            Element::with_value(
                nw_world::level_script::GATHERABLE_ENTRY_NAME,
                b"PigDomestic".to_vec(),
            )
        };
        let gatherable = |elements: Vec<Element>| {
            let root = Element::with_children(0, elements);
            let mut all = Vec::new();
            descendants(&root, &mut all);
            skin_gatherable(&all)
        };
        let states = || text(ENTITY_NAME_FIELD, GATHERABLE_STATES_ENTITY);
        assert_eq!(
            gatherable(vec![states(), gatherable_remains(), entry()]),
            Some("PigDomestic".to_owned())
        );
        assert_eq!(gatherable(vec![entry()]), None, "not skinnable");
        assert_eq!(
            slice_mannequin(&boar_slice())
                .expect("mannequin")
                .skin_gatherable,
            Some("Boar".to_owned())
        );
    }

    /// The dryad soldier's paperdoll: its sword in slot 24 and its kite shield in slot 27.
    #[test]
    fn an_off_hand_item_gives_its_off_hand_tags() {
        let look = |tags: &[&str], off_hand_tags: &[&str]| WeaponLook {
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            off_hand_tags: off_hand_tags.iter().map(|tag| (*tag).to_owned()).collect(),
            animation_database: None,
            equip_type: None,
            definitions: BTreeSet::new(),
        };
        let weapon = look(&["1H_Ranged"], &["Unused_OH"]);
        let torch = look(&["1H_Melee", "Sword"], &["Torch_OH"]);
        let shield = look(&["Shield_OH"], &["Shield_OH"]);
        assert_eq!(
            hand_tags(Some(&weapon), Some(&torch)),
            ["1H_Ranged", "1H_Melee", "Sword", "Torch_OH"]
        );
        assert_eq!(
            hand_tags(Some(&weapon), Some(&shield)),
            ["1H_Ranged", "Shield_OH"]
        );
        assert_eq!(hand_tags(Some(&weapon), None), ["1H_Ranged"]);
    }

    #[test]
    fn a_slice_names_its_off_hand_item() {
        let hand = |slot: u32, item: &str| {
            Element::with_children(
                0,
                vec![
                    Element::with_value(ITEM_SLOT_FIELD_CRC, slot.to_be_bytes().to_vec()),
                    text(ITEM_NAME_FIELD, item),
                ],
            )
        };
        let root = Element::with_children(
            0,
            vec![
                hand(MAIN_HAND_SLOT, "Weapon_AI_Dryad_Soldier"),
                hand(OFF_HAND_SLOT, "Npc_Dryad_Kite_Shield"),
            ],
        );
        let mut all = Vec::new();
        descendants(&root, &mut all);
        assert_eq!(
            hand_item_in(&all, MAIN_HAND_SLOT).as_deref(),
            Some("Weapon_AI_Dryad_Soldier")
        );
        assert_eq!(
            hand_item_in(&all, OFF_HAND_SLOT).as_deref(),
            Some("Npc_Dryad_Kite_Shield")
        );
    }

    /// The shipwrecked ghost's paperdoll: its weapon in the mouth slot and its ammo in slot 13.
    #[test]
    fn a_creature_without_a_main_hand_fights_with_its_mouth_weapon() {
        let slot = |slot: u32, item: &str| {
            Element::with_children(
                0,
                vec![
                    Element::with_value(ITEM_SLOT_FIELD_CRC, slot.to_be_bytes().to_vec()),
                    text(ITEM_NAME_FIELD, item),
                ],
            )
        };
        let ghost = Element::with_children(
            0,
            vec![
                slot(MOUTH_SLOT, "Ghost_Shipwrecked_Weapon"),
                slot(13, "ShotT2"),
            ],
        );
        assert_eq!(
            weapon_item(&ghost).as_deref(),
            Some("Ghost_Shipwrecked_Weapon")
        );
        let shot = "PaperdollSlotTypes::CARTRIDGE_AMMO_SLOT";
        assert_eq!(ammo_items(&ghost), [(shot, "ShotT2".to_owned())]);
        let soldier = Element::with_children(
            0,
            vec![
                slot(MOUTH_SLOT, "Wolf_Teeth"),
                slot(MAIN_HAND_SLOT, "Weapon_AI_Dryad_Soldier"),
            ],
        );
        assert_eq!(
            weapon_item(&soldier).as_deref(),
            Some("Weapon_AI_Dryad_Soldier"),
            "the main hand first"
        );
        assert_eq!(ammo_items(&soldier), []);
    }

    #[test]
    fn a_slice_names_its_controller_grid_tags_and_main_hand() {
        let mannequin = slice_mannequin(&boar_slice()).expect("mannequin");
        assert_eq!(mannequin.controller, "animations/boar_controllerdefs.xml");
        assert_eq!(
            mannequin.grid,
            "sharedassets/characters/predator/cage/boar/boar.grid"
        );
        assert_eq!(mannequin.default_tags, ["Boar"]);
        assert_eq!(mannequin.main_hand.as_deref(), Some("Wolf_Teeth"));
        assert_eq!(
            mannequin.collider_radius_mm,
            Some(600),
            "the body, not the hit volume"
        );
        assert_eq!(
            mannequin.collider_offset_mm,
            Some([0, 300]),
            "the body's own offset"
        );
        assert_eq!(
            mannequin.collider_filter.as_deref(),
            Some("AICharacterCollider_Predator")
        );
        assert!(mannequin.grit_uses_stamina);
        assert_eq!(mannequin.exit_reaction_delay_ms, Some(2_000));
        assert_eq!(
            mannequin.animation_database.as_deref(),
            Some("animations/mannequin/adb/npc_boar_anims.adb")
        );
    }

    /// A cut of `npc_boar_anims.adb` (build 25810808): its death's armadillo and plain entries
    /// and a looping idle.
    const BOAR_DATABASE: &str = r#"<AnimDB><FragmentList>
 <r_Death>
  <Fragment Tags="Armadillo+CurledBall"><AnimLayer><Blend ExitTime="0" StartTime="0"/><Animation name="armadillo_death"/></AnimLayer></Fragment>
  <Fragment Tags=""><AnimLayer><Blend ExitTime="0" StartTime="0"/><Animation name="boar_death"/></AnimLayer></Fragment>
 </r_Death>
 <Idle><Fragment Tags=""><AnimLayer><Blend ExitTime="0" StartTime="0"/><Animation name="boar_idle" flags="Loop"/></AnimLayer></Fragment></Idle>
</FragmentList></AnimDB>"#;

    #[test]
    fn a_fragment_lasts_the_whole_ticks_of_the_entry_the_creature_plays() {
        let parsed = parsed_database(BOAR_DATABASE).expect("database");
        // The boar's death clip: 2.963 s (89 frames at 1/30 s, 88.89 ticks); retail's dead boar
        // states ended at tick 0x58 (glide note).
        let lengths = ClipLengths::of(&[
            ("armadillo_death", Ok(3.363)),
            ("boar_death", Ok(2.963)),
            ("boar_idle", Ok(1.0)),
        ]);
        let fragments = ["r_Death".to_owned(), "Idle".to_owned(), "Spawn".to_owned()];
        let ticks = fragment_ticks(&parsed, &fragments, &["Boar".to_owned()], &lengths);
        assert_eq!(
            ticks,
            BTreeMap::from([("r_Death".to_owned(), vec![Some(0x58)])]),
            "the plain entry; a loop and a fragment with no entry have no length"
        );
    }

    #[test]
    fn each_option_of_a_fragment_has_its_ticks_in_file_order() {
        // `npc_risen_anims.adb`: two plain `r_Death` entries of 56 and 73 frames; retail's dead
        // risen ended at tick 0x49 (option 1, its tail 0x8f).
        let parsed = parsed_database(
            r#"<AnimDB><FragmentList><r_Death>
 <Fragment Tags="BlightFiend"><AnimLayer><Blend ExitTime="0"/><Animation name="fiend_death"/></AnimLayer></Fragment>
 <Fragment Tags=""><AnimLayer><Blend ExitTime="0"/><Animation name="risen_death_a"/></AnimLayer></Fragment>
 <Fragment Tags=""><AnimLayer><Blend ExitTime="0"/><Animation name="risen_death_b"/></AnimLayer></Fragment>
</r_Death></FragmentList></AnimDB>"#,
        )
        .expect("database");
        let lengths = ClipLengths::of(&[
            ("fiend_death", Ok(4.6)),
            ("risen_death_a", Ok(1.866_666_7)),
            ("risen_death_b", Ok(2.433_333_4)),
        ]);
        let ticks = fragment_ticks(
            &parsed,
            &["r_Death".to_owned()],
            &["Base".to_owned(), "DT5".to_owned()],
            &lengths,
        );
        assert_eq!(ticks["r_Death"], [Some(56), Some(0x49)]);
    }

    /// `npc_boar_anims.adb` build 25810808: the plain `r_R2_F` plays `boar_r_r2_f` (25 frames)
    /// and has its `HitStun` clip at 0.18714666 s; the death has no such clip.
    #[test]
    fn a_reaction_option_with_a_hit_stun_clip_has_its_pace() {
        let parsed = parsed_database(
            r#"<AnimDB><FragmentList><r_R2_F>
 <Fragment BlendOutDuration="0.2" Tags="Armadillo+CurledBall"><AnimLayer><Blend ExitTime="0"/><Animation name="boar_r_r2_f"/></AnimLayer></Fragment>
 <Fragment BlendOutDuration="0.2" Tags=""><AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="boar_r_r2_f"/></AnimLayer>
  <ProcLayer><Blend ExitTime="0"/><Procedural type="Audio" contextType="AudioContext"/></ProcLayer>
  <ProcLayer><Blend ExitTime="0.18714666"/><Procedural type="HitStun" contextType="HitStunContext"/></ProcLayer>
 </Fragment>
</r_R2_F>
 <r_Death><Fragment Tags=""><AnimLayer><Blend ExitTime="0"/><Animation name="boar_death"/></AnimLayer></Fragment></r_Death>
</FragmentList></AnimDB>"#,
        )
        .expect("database");
        let lengths =
            ClipLengths::of(&[("boar_r_r2_f", Ok(0.833_333_3)), ("boar_death", Ok(2.963))]);
        let fragments = ["r_R2_F".to_owned(), "r_Death".to_owned()];
        let paces = reaction_paces(&parsed, &fragments, &["Boar".to_owned()], &lengths);
        let pace = ReactionPace {
            length_us: 833_333,
            hit_stun_us: 187_147,
        };
        assert_eq!(
            paces,
            BTreeMap::from([("r_R2_F".to_owned(), vec![Some(pace)])])
        );
    }

    /// `npc_broken_anims.adb` (build 25810808), cut: an `ActivateGrit` clip from 0 to 1 s, and one
    /// that never ends (the layer's last clip).
    #[test]
    fn a_grit_clip_gives_the_window_of_its_option() {
        let parsed = parsed_database(
            r#"<AnimDB><FragmentList>
 <Attack_Pound><Fragment Tags=""><ProcLayer><Blend ExitTime="0"/>
  <Procedural type="ActivateGrit"><ProceduralParams><OptionOnEnter value="ActivateGritOptions::Activate"/></ProceduralParams></Procedural>
  <Blend ExitTime="1"/><Procedural type=""/></ProcLayer></Fragment></Attack_Pound>
 <Attack_Charge><Fragment Tags=""><ProcLayer><Blend ExitTime="0.5"/>
  <Procedural type="ActivateGrit"><ProceduralParams><OptionOnEnter value="ActivateGritOptions::Activate"/></ProceduralParams></Procedural></ProcLayer></Fragment></Attack_Charge>
 <Attack_Quick><Fragment Tags=""><ProcLayer><Blend ExitTime="0"/>
  <Procedural type="ActivateGrit"><ProceduralParams><OptionOnEnter value="ActivateGritOptions::NoEffect"/></ProceduralParams></Procedural></ProcLayer></Fragment></Attack_Quick>
</FragmentList></AnimDB>"#,
        )
        .expect("database");
        let fragments = ["Attack_Pound", "Attack_Charge", "Attack_Quick"].map(str::to_owned);
        assert_eq!(
            grit_windows(&parsed, &fragments, &[]),
            BTreeMap::from([
                ("Attack_Pound".to_owned(), vec![Some([0, 1_000])]),
                ("Attack_Charge".to_owned(), vec![Some([500, u32::MAX])]),
            ])
        );
    }

    #[test]
    fn whole_ticks_count_the_last_tick_the_fragment_plays() {
        // The sailor's `r_Death_F`: 56 frames of the clip's f32 1/30 s (retail 0x38).
        const SECONDS_PER_FRAME: f32 = 1.0 / 30.0;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "as the clip reader's f32 length"
        )]
        let death_s = (56.0 * f64::from(SECONDS_PER_FRAME)) as f32;
        assert_eq!(whole_ticks(FragmentLength::Seconds(death_s)), Some(0x38));
        assert_eq!(whole_ticks(FragmentLength::Seconds(2.963)), Some(88));
        // The damned `POI_Patrol_Fidget` options that an empty clip ends at `ExitTime` 6.6999998
        // and 5 s: retail stopped at 200 and 149.
        assert_eq!(whole_ticks(FragmentLength::Seconds(6.7)), Some(200));
        assert_eq!(whole_ticks(FragmentLength::Seconds(5.0)), Some(149));
        assert_eq!(whole_ticks(FragmentLength::Seconds(0.0)), Some(0));
        assert_eq!(whole_ticks(FragmentLength::Loops), None);
        assert_eq!(whole_ticks(FragmentLength::Unknown), None);
    }
}

/// The capture check of the action numbers: in the retail capture, every full-body scope entry
/// of every creature names an action that its grid lets play the entry's fragment.
#[cfg(all(test, feature = "local-data"))]
mod capture_check {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use nw_content::layout::{CREATURE_ANIMATIONS, repo_layout};
    use nw_formats::local_data::game_dir;
    use nw_formats::mannequin::{Node, pak_path, parse_tree};

    use super::*;
    use crate::ai_trace::{read_creatures, trace_ledger};

    /// The retail capture of a new character's tutorial and beach (2026-09-18).
    const LEDGER: &str = "local-data/captures/own/newchar-retail-2026-09-18/ledger.bin";
    /// The creature slices with full-body scope entries in it (Observed: boar, aggressive
    /// boar, club, sword, axe and miner sailors, FTUE club sailor, legionnaire, signifier,
    /// swarmer, risen, Thorpe, beach first mate).
    const CAPTURE_CREATURES: usize = 13;
    /// Action list XML (Observed in `baseai_idle.actionlist`, `baseai_poi.actionlist`,
    /// `baseai_death.actionlist` and the reaction tables they name).
    const ACTION_ELEMENT: &str = "Action";
    const NAME_ATTRIBUTE: &str = "Name";
    const FRAGMENT_NAME_ATTRIBUTE: &str = "FragmentName";
    /// An activity that swaps the action's fragment for one of its `Default` / `Conditional`
    /// children (`Idle_No_Task` plays `Combat_Idle` when alerted).
    const CHANGE_FRAGMENT_ELEMENT: &str = "ChangeActionFragment";
    const CHANGE_FRAGMENT_ATTRIBUTES: [&str; 2] = ["FragmentName", "Fragment"];
    /// A `ChangeActionFragment` child that takes the fragment from the blackboard (the POI
    /// actions: the waypoint's task names it, so any fragment can play).
    const BLACKBOARD_FRAGMENT_ATTRIBUTE: &str = "FragmentBlackboardKeyName";
    /// An activity that plays a fragment of a reaction table (reactions and deaths).
    const SET_REACTION_ELEMENT: &str = "SetReactionFragment";
    const REACTION_TABLE_ATTRIBUTE: &str = "ReactionTablePath";
    const REACTION_ROW_ELEMENT: &str = "ReactionTableData";
    const REACTION_ATTRIBUTE: &str = "Reaction";

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn below<'a>(node: &'a Node, name: &'a str) -> Vec<&'a Node> {
        let mut found = Vec::new();
        node.descendants(name, &mut found);
        found
    }

    /// The fragments that `action` can play; `None` when any can (blackboard fragment).
    fn fragments_of(action: &Node, tables: &HashMap<String, Node>) -> Option<HashSet<String>> {
        let mut fragments: HashSet<String> = action
            .attribute(FRAGMENT_NAME_ATTRIBUTE)
            .map(str::to_owned)
            .into_iter()
            .collect();
        for change in below(action, CHANGE_FRAGMENT_ELEMENT) {
            for option in &change.children {
                if option
                    .attribute(BLACKBOARD_FRAGMENT_ATTRIBUTE)
                    .is_some_and(|key| !key.is_empty())
                {
                    return None;
                }
                fragments.extend(
                    CHANGE_FRAGMENT_ATTRIBUTES
                        .iter()
                        .filter_map(|attribute| option.attribute(attribute))
                        .map(str::to_owned),
                );
            }
        }
        for table in reaction_tables(action) {
            let rows = tables
                .get(&table)
                .map(|table| below(table, REACTION_ROW_ELEMENT));
            fragments.extend(
                rows.into_iter()
                    .flatten()
                    .filter_map(|row| row.attribute(REACTION_ATTRIBUTE))
                    .map(str::to_owned),
            );
        }
        Some(fragments)
    }

    /// The reaction tables (pak paths) that `action` plays from.
    fn reaction_tables(action: &Node) -> Vec<String> {
        below(action, SET_REACTION_ELEMENT)
            .into_iter()
            .flat_map(|set| &set.children)
            .filter_map(|option| option.attribute(REACTION_TABLE_ATTRIBUTE))
            .map(pak_path)
            .collect()
    }

    fn parsed(bytes: HashMap<String, Vec<u8>>) -> HashMap<String, Node> {
        bytes
            .into_iter()
            .filter_map(|(path, bytes)| {
                Some((path, parse_tree(std::str::from_utf8(&bytes).ok()?).ok()?))
            })
            .collect()
    }

    /// The damned berserker's slice (build 25810808): its ten hit volume components.
    const BERSERKER_SLICE: &str = "slices/characters/undead_berserker.dynamicslice";
    /// Its head's height in the bind pose: about a man's, mm.
    const HEAD_HEIGHT_MM: std::ops::RangeInclusive<i32> = 1_400..=2_100;

    #[test]
    fn the_berserker_s_hit_volumes_sit_on_its_bind_pose_body() {
        let source = GameSource::open(&game_dir()).expect("game install");
        let slice = BERSERKER_SLICE.to_owned();
        let bytes = read_entries(&source, &HashSet::from([slice.clone()])).expect("slice");
        let mannequin = slice_mannequin(&bytes[&slice]).expect("mannequin");
        let skeletons =
            character_skeletons(&source, std::iter::once(&mannequin)).expect("skeletons");
        let skeleton = &skeletons[mannequin.character.as_deref().expect("character")];
        let placed: Vec<_> = mannequin
            .hit_volumes
            .iter()
            .map(|volume| placed_volume(volume, skeleton))
            .collect();
        assert!(
            mannequin
                .hit_volumes
                .iter()
                .all(|volume| skeleton.joint(&volume.bone).is_some()),
            "every bone found"
        );
        let height = |name: &str| {
            let volume = placed
                .iter()
                .find(|volume| volume.name == name)
                .unwrap_or_else(|| panic!("{name}"));
            (volume.from_mm[2] + volume.to_mm[2]) / 2
        };
        assert!(HEAD_HEIGHT_MM.contains(&height("Head")), "{placed:?}");
        assert!(height("Head") > height("Torso"), "{placed:?}");
        assert!(height("Torso") > height("Leg_L_Thigh"), "{placed:?}");
        assert!(height("Leg_L_Thigh") > height("Leg_L_Shin"), "{placed:?}");
        assert!(
            placed
                .iter()
                .all(|volume| volume.headshot == (volume.name == "Head")),
            "{placed:?}"
        );
    }

    #[test]
    fn every_retail_entry_names_an_action_that_plays_its_fragment() {
        let creatures = read_creatures(&repo_layout().file(CREATURE_ANIMATIONS))
            .expect("run `content-tool creature-animations` first");
        let trace = trace_ledger(
            &std::fs::read(repo().join(LEDGER)).expect("ledger"),
            &creatures,
        );
        let entries: BTreeSet<(&str, &str, u16, String, String)> = trace
            .mobs
            .iter()
            .flat_map(|mob| {
                mob.samples.iter().filter_map(move |sample| {
                    let entry = sample.full_body.as_ref()?;
                    Some((
                        mob.asset.as_str(),
                        mob.slice.as_deref()?,
                        entry.start_id,
                        entry.fragment_name.clone()?,
                        entry.action_name.clone()?,
                    ))
                })
            })
            .collect();
        let assets: HashSet<AssetId> = entries
            .iter()
            .map(|(asset, ..)| {
                hex::decode(asset)
                    .expect("hex")
                    .try_into()
                    .expect("asset id")
            })
            .collect();
        let source = GameSource::open(&game_dir()).expect("game install");
        let (_, mannequins) = slice_mannequins(&source, &assets).expect("slices");
        let grid_paths = mannequins.values().map(|m| m.grid.clone()).collect();
        let grids: HashMap<String, Vec<GridList>> = read_entries(&source, &grid_paths)
            .expect("grids")
            .into_iter()
            .map(|(path, bytes)| {
                let text = std::str::from_utf8(&bytes).expect("grid text");
                (path, CageGrid::lists(text).expect("grid"))
            })
            .collect();
        let list_paths = grids.values().flatten().map(GridList::pak_path).collect();
        let lists = parsed(read_entries(&source, &list_paths).expect("action lists"));
        let table_paths = lists
            .values()
            .flat_map(|list| below(list, ACTION_ELEMENT))
            .flat_map(reaction_tables)
            .collect();
        let tables = parsed(read_entries(&source, &table_paths).expect("reaction tables"));
        let mut disagreements: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
        for (asset, slice, _, fragment, action) in &entries {
            let id: AssetId = hex::decode(asset).expect("hex").try_into().expect("id");
            let grid = &grids[&mannequins[&id].grid];
            let plays = grid
                .iter()
                .filter(|list| {
                    list.aliased
                        .iter()
                        .any(|named| named.name.eq_ignore_ascii_case(action))
                })
                .filter_map(|list| lists.get(&list.pak_path()))
                .flat_map(|list| below(list, ACTION_ELEMENT))
                .filter(|node| {
                    node.attribute(NAME_ATTRIBUTE)
                        .is_some_and(|name| name.eq_ignore_ascii_case(action))
                })
                .any(|node| {
                    fragments_of(node, &tables).is_none_or(|known| known.contains(fragment))
                });
            let found = disagreements.entry(slice).or_default();
            if !plays {
                found.push((action.clone(), fragment.clone()));
            }
        }
        assert_eq!(disagreements.len(), CAPTURE_CREATURES, "{disagreements:#?}");
        assert!(
            disagreements.values().all(Vec::is_empty),
            "{disagreements:#?}"
        );
    }
}

/// The bodies of creature slices of the pinned client's paks (`NW_GAME_DIR`).
#[cfg(all(test, feature = "local-data"))]
mod install_tests {
    use nw_formats::local_data::game_dir;

    use super::*;

    /// Observed, build 25810808: the earth wolf's body capsule lies along its body (radius 0.7 m,
    /// `m_height` 0.9 m along (0, 1, 0), 0.1 m ahead); the undead sailor's stands upright.
    #[test]
    fn the_install_gives_the_earth_wolf_a_lying_body_and_the_sailor_an_upright_one() {
        const WOLF: &str = "slices/characters/wolf_elemental_earth.dynamicslice";
        const SAILOR: &str = "slices/characters/undead_sailor_1h_sword_shield.dynamicslice";
        let source = GameSource::open(&game_dir()).expect("game install");
        let paths = HashSet::from([WOLF.to_owned(), SAILOR.to_owned()]);
        let entries = read_entries(&source, &paths).expect("paks");
        let mannequin = |path: &str| {
            slice_mannequin(entries.get(path).expect("slice")).expect("a creature slice")
        };
        let wolf = mannequin(WOLF);
        assert_eq!(wolf.collider_radius_mm, Some(700));
        assert_eq!(wolf.collider_offset_mm, Some([0, 100]));
        assert_eq!(wolf.collider_line_mm, Some([0, 450]));
        assert_eq!(wolf.collider_heights_mm, Some([0, 1_400]));
        assert_eq!(wolf.named_bodies, []);
        assert_eq!(mannequin(SAILOR).collider_line_mm, None);
    }

    /// Observed, build 25810808: the mammoth's own body is 1.1 m with half a line of 1 m at its
    /// place, its `Staggered` one 1.5 m, 2.5 m behind it; the bear's own is 0.55 m ahead.
    #[test]
    fn the_install_gives_the_mammoth_and_the_bear_their_own_bodies() {
        const MAMMOTH: &str = "slices/characters/mammoth.dynamicslice";
        const BEAR: &str = "slices/characters/bear.dynamicslice";
        let source = GameSource::open(&game_dir()).expect("game install");
        let paths = HashSet::from([MAMMOTH.to_owned(), BEAR.to_owned()]);
        let entries = read_entries(&source, &paths).expect("paks");
        let mannequin = |path: &str| {
            slice_mannequin(entries.get(path).expect("slice")).expect("a creature slice")
        };
        let mammoth = mannequin(MAMMOTH);
        assert_eq!(mammoth.collider_radius_mm, Some(1_100));
        assert_eq!(mammoth.collider_offset_mm, None);
        assert_eq!(mammoth.collider_line_mm, Some([0, 1_000]));
        assert_eq!(mammoth.collider_heights_mm, Some([-500, 1_700]));
        assert_eq!(
            mammoth.named_bodies,
            [NamedBody {
                name: "Staggered".to_owned(),
                radius_mm: 1_500,
                offset_mm: Some([0, -2_500]),
                line_mm: Some([0, 500]),
                heights_mm: [-1_506, 1_506],
            }]
        );
        let bear = mannequin(BEAR);
        assert_eq!(bear.collider_offset_mm, Some([0, 550]));
        assert_eq!(bear.collider_line_mm, Some([0, 1_350]));
        assert_eq!(
            bear.named_bodies,
            [NamedBody {
                name: "Biped".to_owned(),
                radius_mm: 1_000,
                offset_mm: None,
                line_mm: None,
                heights_mm: [0, 4_000],
            }]
        );
    }
}
