// SPDX-License-Identifier: AGPL-3.0-or-later
//! The path of a melee attack's hit shapes over their damage windows (build 25810808,
//! 2026-09-18), for `player-attacks`.
//!
//! - **Inferred** (code and retail fit): a `CAGE-Damage` clip of a weapon's attach database
//!   (`PlayerMaleAnims_*Attach.adb`, the weapon's Mannequin context) casts its shape on the weapon:
//!   its `JointName` is a joint of the weapon's skeleton (`master_root`, `Head_0_jnt`, ...; the
//!   clip finds the joint by name on its own character, `FUN_14460cfc0`), and a name the skeleton
//!   does not have, or none, is the weapon's root. The weapon's root sits on the player's
//!   attachment of the weapon's equip type (`equiptypesdatabase.equipdb`: `Greatsword` and
//!   `RSword_LeftHolster` on `righthandattach`, the identity on `right_hand_attach` in
//!   `player_male.cdf`). Over the retail capture of 2026-09-18 (84 melee hits) this frame puts the
//!   greatsword's box on the blade (its tip `vfx_Tip_01` is 1.2 m up the root's z) through the
//!   horizontal swing of `grtswrd_prim_c1`, and a root on the player instead could not reach the
//!   retail targets 2.5 m away. A clip of the player's own database is cast on the player's joint,
//!   or its root.
//! - **Observed** (`FUN_144612ff0`, `FUN_1446050d0`, `FUN_144837220`): the cast moves the shape by
//!   `Offset{X,Y,Z}` in the joint's frame and turns it by `{x,y,z}RotationOffset` degrees
//!   (`FUN_1463347d0`); `UseEndAsCenter` moves it half its length further along its z. The server
//!   code applies the offset only on a joint it found; the retail fit needs it on the weapon root
//!   too (the sword's three hits on targets 1.6 to 2.1 m to the side, 95141 to 97221 ms), so it is
//!   applied on every shape (**Inferred**).
//! - The body: the attack's animation (the player fragment's first shown animation clip) at the
//!   point `StartTime + (t - clip start) x speed` of its clip, each joint's track relative to its
//!   parent ([`Skeleton::pose`]), taken relative to the skeleton's root (`Xform`, which carries the
//!   clip's root motion: the server's body moves with the client's input, so the shape follows the
//!   root rather than the attack's start). A weapon animation of the attach fragment moves the
//!   weapon's joints the same way. Blends between fragments are left out (**Inferred**: the
//!   damage windows start after the blend-ins of the basic attacks, 0.2 to 0.24 s).
//! - Samples: one pose per frame of the clip at its speed, from the window's start to its end.

use std::collections::{BTreeSet, HashMap};
use std::f32::consts::{PI, TAU};

use nw_content::player_attacks::{MeleeShape, ShapeKind, ShapePath};
use nw_formats::blend_space::BlendSpace;
use nw_formats::caf::Caf;
use nw_formats::character::CharacterDefinition;
use nw_formats::mannequin::{AnimClip, AnimationList, AnimationSource, Fragment, ProcClip};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_formats::rigid::{Quat, Rigid, quat_from_euler_deg, rotate};
use nw_formats::skeleton::Skeleton;
/// Seconds as whole milliseconds: the runner's one rule for the times of the lists.
pub use nw_sim_core::tick::nearest_ms as ms;

/// The player's skeleton.
pub const PLAYER_SKELETON: &str = "objects/characters/player/male/player_male.chr";
/// The player's character definition.
pub const PLAYER_DEFINITION: &str = "objects/characters/player/male/player_male.cdf";
/// The equip types database.
pub const EQUIP_TYPES: &str = "sharedassets/genericassets/items/equiptypesdatabase.equipdb";
/// The player's animation list: the folders its databases' animation names find their clips in
/// ([`clip_folders`]).
pub const PLAYER_ANIMATION_LIST: &str = "objects/characters/player/male/player_male.chrparams";
/// The folder of the player's animation list and of the lists it takes in
/// (`objects/characters/player/player_shared.chrparams`).
pub const PLAYER_ANIMATION_LIST_FOLDER: &str = "objects/characters/player/";
/// The suffix of an animation list.
pub const ANIMATION_LIST_SUFFIX: &str = ".chrparams";
/// The folder of the weapons' own clips: the weapon skeletons' animation lists name folders
/// below it (Observed: `lh_weapon_skel.chrparams`, `animations/Gameplay/Prop/Weapons/Bow/...`).
pub const PROP_CLIP_FOLDER: &str = "animations/gameplay/prop/";
/// The suffix of a clip file.
pub const CLIP_SUFFIX: &str = ".caf";
/// The file suffix of a blend space ([`BlendSpace`]): the database names it like a clip.
pub const BLEND_SPACE_SUFFIX: &str = ".bspace";
/// The suffix of a character definition.
pub const DEFINITION_SUFFIX: &str = ".cdf";

/// The equip types database's fields: ObjectStream names are the lower-case CRC-32 of the field's
/// display name (Observed: the names in the client's strings give every CRC of the file).
const EQUIP_TYPES_FIELD: &str = "Equip Types";
const ELEMENT_FIELD: &str = "Element";
const NAME_FIELD: &str = "Name";
const ATTACHMENT_FIELD: &str = "Attachment";

/// `CAGE-Damage` parameters.
const SHAPE_TYPE: &str = "MeleeAttackShapeCastType";
const SHAPE_SPHERE: &str = "MeleeAttackShapeCastTypeSphere";
const SHAPE_CAPSULE: &str = "MeleeAttackShapeCastTypeCapsule";
const SHAPE_BOX: &str = "MeleeAttackShapeCastTypeBox";
const SHAPE_CYLINDER: &str = "MeleeAttackShapeCastTypeCylinder";
const SHAPE_NONE: &str = "MeleeAttackShapeCastTypeNone";
const RADIUS: &str = "MeleeAttackShapeRadius";
const HALF_HEIGHT: &str = "MeleeAttackCapsuleHalfHeight";
const BOX_DIMENSIONS: [&str; 3] = [
    "MeleeAttackBoxDimensionsX",
    "MeleeAttackBoxDimensionsY",
    "MeleeAttackBoxDimensionsZ",
];
const OFFSETS: [&str; 3] = ["OffsetX", "OffsetY", "OffsetZ"];
const ROTATIONS: [&str; 3] = ["xRotationOffset", "yRotationOffset", "zRotationOffset"];
pub(crate) const JOINT_NAME: &str = "JointName";
const END_AS_CENTER: &str = "UseEndAsCenter";
/// The clip's hit key: a target takes one hit per key of an attack (`MeleeShape::damage_key`).
const DAMAGE_KEY: &str = "DamageKey";
const TRUE_TEXT: &str = "true";
/// Half, for half extents and half lengths.
const HALF: f32 = 0.5;
/// The character's forward in its own space (x right, y forward, z up).
pub(crate) const FORWARD: [f32; 3] = [0.0, 1.0, 0.0];
/// Milliseconds per second.
pub const MS_PER_SECOND: f64 = 1_000.0;

/// Where a damage clip plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipContext {
    /// In the weapon's attach database: cast on the weapon.
    Weapon,
    /// In the player's database: cast on the player.
    Character,
}

/// The skeletons, attachments and clips the shapes need.
#[derive(Debug, Clone, Default)]
pub struct Bodies {
    /// The player's skeleton.
    pub player: Skeleton,
    /// The player's character definition.
    pub player_definition: CharacterDefinition,
    /// The weapons' character definitions, by lower-case path.
    pub weapon_definitions: HashMap<String, CharacterDefinition>,
    /// Skeletons by lower-case path.
    pub skeletons: HashMap<String, Skeleton>,
    /// Clips by lower-case animation name; `None` for a name two files share.
    pub clips: HashMap<String, Option<Caf>>,
    /// Blend spaces by lower-case animation name; `None` for a name two files share.
    pub blend_spaces: HashMap<String, Option<BlendSpace>>,
    /// The main-hand attachment of each equip type, by lower-case equip type.
    pub equip_attachments: HashMap<String, String>,
}

/// The weapon a stance's attacks are cast on: its attachment and its skeletons.
#[derive(Debug, Clone)]
pub struct WeaponBody<'a> {
    /// The player's attachment the weapon sits on.
    pub attachment: &'a str,
    /// The skeletons of the stance's weapons.
    pub skeletons: Vec<&'a Skeleton>,
}

/// The main-hand attachment of each equip type of the equip types database `root`.
pub fn equip_attachments(root: &Element) -> HashMap<String, String> {
    let crc = lowercase_crc32;
    let string = |element: &Element, field: &str| {
        element
            .child(crc(field))
            .and_then(|value| value.as_string().ok())
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    root.child(crc(EQUIP_TYPES_FIELD))
        .map(|types| {
            types
                .children_named(crc(ELEMENT_FIELD))
                .filter_map(|element| {
                    Some((
                        string(element, NAME_FIELD)?.to_lowercase(),
                        string(element, ATTACHMENT_FIELD)?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Bodies {
    /// The clip of animation `name`.
    ///
    /// # Errors
    ///
    /// Returns why when no file or two files have the name.
    pub fn clip(&self, name: &str) -> Result<&Caf, String> {
        match self.clips.get(&name.to_lowercase()) {
            Some(Some(clip)) => Ok(clip),
            Some(None) => Err(format!("animation {name}: two clip files")),
            None => Err(format!("animation {name}: no clip file")),
        }
    }

    /// The clip that moves the root of animation `name`: its clip, else the rest example of
    /// its blend space ([`BlendSpace::rest_example`]: level ground, no angle).
    ///
    /// # Errors
    ///
    /// Returns why when neither a clip nor a blend space with a rest example clip has the name.
    pub fn root_clip(&self, name: &str) -> Result<&Caf, String> {
        self.clip(name)
            .or_else(|why| match self.blend_spaces.get(&name.to_lowercase()) {
                Some(Some(space)) => {
                    let rest = space
                        .rest_example
                        .as_deref()
                        .ok_or_else(|| format!("blend space {name}: no example at rest"))?;
                    self.clip(rest)
                }
                Some(None) => Err(format!("blend space {name}: two files")),
                None => Err(why),
            })
    }

    /// The skeletons of the weapon definitions `definitions` (lower-case paths).
    ///
    /// # Errors
    ///
    /// Returns why when a definition or its skeleton is missing.
    pub fn weapon_skeletons<'a>(
        &'a self,
        definitions: &BTreeSet<String>,
    ) -> Result<Vec<&'a Skeleton>, String> {
        definitions
            .iter()
            .map(|path| {
                let definition = self
                    .weapon_definitions
                    .get(path)
                    .ok_or_else(|| format!("weapon definition {path}: not read"))?;
                let model = normalized(&definition.model);
                self.skeletons
                    .get(&model)
                    .ok_or_else(|| format!("weapon skeleton {model}: not read"))
            })
            .collect()
    }

    /// The length in seconds of animation `name`: its clip's, or its blend space's
    /// ([`BlendSpace::length_s`], over the clips of its examples); `None` when no file or two
    /// files have the name, or an example's clip is not known for sure.
    pub fn animation_length_s(&self, name: &str) -> Option<f64> {
        let clip_length_s = |name: &str| {
            self.clip(name)
                .ok()
                .map(|clip| f64::from(clip.duration_s()))
        };
        clip_length_s(name).or_else(|| {
            self.blend_spaces
                .get(&name.to_lowercase())?
                .as_ref()?
                .length_s(&clip_length_s)
        })
    }

    /// The fragment's length: its first animation layer, the last clip played to its
    /// animation's end (a loop to its next clip only; an empty clip, which ends the layer, at
    /// its start); `None` when an animation's length is not known
    /// ([`Bodies::animation_length_s`]) or a chained clip has no start
    /// ([`Fragment::awaits_clip_lengths`]). A later layer does not count: the client reads layer 0
    /// alone (`FUN_146d86ce0`), and so does [`crate::ai_data::fragment_length`] for the creatures.
    pub fn fragment_length_s(&self, fragment: &Fragment) -> Option<f64> {
        if fragment.awaits_clip_lengths {
            return None;
        }
        let mut length: f64 = 0.0;
        for clip in fragment.anim_layers.first().into_iter().flatten() {
            let end = match clip.end_s {
                Some(end) => end,
                None if clip.looped || clip.name.is_empty() => clip.start_s,
                None => clip.natural_end_s(self.animation_length_s(&clip.name)?),
            };
            length = length.max(end);
        }
        Some(length)
    }
}

/// Whether the first animation layer of `fragment` ends in a looping clip: its last clip has
/// `flags` `Loop` and no clip after it (an empty clip after it ends it). Such a fragment never
/// finishes by itself; [`Bodies::fragment_length_s`] gives the start of the loop (Observed: the
/// fire staff's `Ability_Fire_Staff_FlameThrower` plays `elm_fire_stf_idle_to_spc_3_aim_idle_ub`,
/// then the looping `elm_fire_stf_spc_3_aim_idle_ub` from 0.633 s; its procedural clips run to
/// 25.09 s).
///
/// A loop on a later layer (an additive pose, a hand pose) does not make the fragment loop.
/// Observed (retail, 1,221 own ledgers, 2026-12-07; the record the server stamped a `Nav_Stop`
/// to the record of the next body state): the rows that loop only on a later layer end as the
/// rows with no loop. The 0.733 s rows end in 16 records:
/// `Nav_Stop_MagicGauntlet_Stand_Run_VoidGauntlet` (layers 1 and 2 loop) 44 of 49,
/// `Nav_Stop_1H_Melee_Axe_Stand_Run` (layer 1 loops) 188 of 300, `Nav_Stop_Stand_Run` (no loop)
/// 1,349 of 2,555. Inferred: the client's one-shot (the fragment query's byte `+0x30`, which
/// `QueueFragment` `FUN_146dc23a0` keeps at scope `+0x140`) reads the first layer only; the
/// query's own code was not read.
pub fn ends_in_loop(fragment: &Fragment) -> bool {
    fragment
        .anim_layers
        .first()
        .and_then(|layer| layer.last())
        .is_some_and(|clip| clip.looped && clip.end_s.is_none() && !clip.chained_end)
}

/// A path as the paks name it: lower case, forward slashes.
pub fn normalized(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

/// The clip folders of the animation list at `path` (a pak path) among `lists` (by pak path):
/// its `#filepath` folders, with the folders of each list it takes in (`$Include`) at the
/// include's place, as pak paths with a trailing `/`, and then the weapons' prop folder
/// ([`PROP_CLIP_FOLDER`]). A list taken in twice counts once. Observed: the player's list
/// takes in `player_shared.chrparams` first, so its first folder is the beast archetype's
/// (`animations/gameplay/character/npc/supernatural/archetypes/`), whose
/// `archetype_beast_combat_taunt_01` the heart rune's `Ability_Rune_BeastMode_Activate` plays.
pub fn clip_folders(lists: &HashMap<String, AnimationList>, path: &str) -> Vec<String> {
    fn walk(
        lists: &HashMap<String, AnimationList>,
        path: &str,
        seen: &mut BTreeSet<String>,
        folders: &mut Vec<String>,
    ) {
        let path = normalized(path);
        let Some(list) = lists.get(&path) else {
            return;
        };
        if !seen.insert(path) {
            return;
        }
        for source in &list.sources {
            match source {
                AnimationSource::Include(included) => walk(lists, included, seen, folders),
                AnimationSource::Folder(folder) => {
                    let folder = format!("{}/", normalized(folder).trim_end_matches('/'));
                    if !folders.contains(&folder) {
                        folders.push(folder);
                    }
                }
            }
        }
    }
    let mut folders = Vec::new();
    walk(lists, path, &mut BTreeSet::new(), &mut folders);
    folders.push(PROP_CLIP_FOLDER.to_owned());
    folders
}

fn number(clip: &ProcClip, key: &str) -> Result<f32, String> {
    clip.param(key)
        .and_then(|text| text.trim().parse().ok())
        .ok_or_else(|| format!("damage clip without {key}"))
}

fn numbers(clip: &ProcClip, keys: [&str; 3]) -> Result<[f32; 3], String> {
    Ok([
        number(clip, keys[0])?,
        number(clip, keys[1])?,
        number(clip, keys[2])?,
    ])
}

/// A clip of a sphere of `radius_m` that hangs on `joint` of the character from the start of its
/// entry to the end, moved by `offset_m` and turned by `turn_deg` in the joint's space.
pub(crate) fn joint_clip(
    joint: &str,
    offset_m: [f32; 3],
    turn_deg: [f32; 3],
    radius_m: f32,
) -> ProcClip {
    let numbers = |keys: [&'static str; 3], values: [f32; 3]| {
        keys.into_iter()
            .zip(values)
            .map(|(key, value)| (key.to_owned(), value.to_string()))
    };
    ProcClip {
        kind: String::new(),
        start_s: 0.0,
        end_s: None,
        params: [
            (JOINT_NAME.to_owned(), joint.to_owned()),
            (SHAPE_TYPE.to_owned(), SHAPE_SPHERE.to_owned()),
            (RADIUS.to_owned(), radius_m.to_string()),
        ]
        .into_iter()
        .chain(numbers(OFFSETS, offset_m))
        .chain(numbers(ROTATIONS, turn_deg))
        .collect(),
        layer: 0,
    }
}

/// The shape of damage clip `clip`; `None` for `MeleeAttackShapeCastTypeNone`.
///
/// # Errors
///
/// Returns why when its type or a size is missing.
pub fn shape_of(clip: &ProcClip) -> Result<Option<ShapeKind>, String> {
    let shape = match clip.param(SHAPE_TYPE).unwrap_or_default() {
        SHAPE_SPHERE => ShapeKind::Sphere {
            radius_m: number(clip, RADIUS)?,
        },
        SHAPE_CAPSULE => ShapeKind::Capsule {
            radius_m: number(clip, RADIUS)?,
            half_height_m: number(clip, HALF_HEIGHT)?,
        },
        SHAPE_BOX => ShapeKind::Box {
            half_extents_m: numbers(clip, BOX_DIMENSIONS)?.map(|size| size * HALF),
        },
        SHAPE_CYLINDER => ShapeKind::Cylinder {
            radius_m: number(clip, RADIUS)?,
            half_height_m: number(clip, HALF_HEIGHT)?,
        },
        SHAPE_NONE => return Ok(None),
        other => return Err(format!("damage clip of shape type {other:?}")),
    };
    Ok(Some(shape))
}

/// Half the length of `shape` along its z.
fn half_length(shape: ShapeKind) -> f32 {
    match shape {
        ShapeKind::Sphere { .. } => 0.0,
        ShapeKind::Capsule { half_height_m, .. } | ShapeKind::Cylinder { half_height_m, .. } => {
            half_height_m
        }
        ShapeKind::Box { half_extents_m } => half_extents_m[2],
    }
}

/// The frame of `clip` (an animation clip of a fragment) `fragment_s` after the fragment starts.
fn frame_of(clip: &AnimClip, caf: &Caf, fragment_s: f64) -> f32 {
    let duration = f64::from(caf.duration_s());
    let mut at = clip.anim_start_s() + (fragment_s - clip.start_s).max(0.0) * clip.speed;
    if clip.looped && duration > 0.0 {
        at = at.rem_euclid(duration);
    }
    // A clip time of a few seconds fits an f32.
    #[allow(clippy::cast_possible_truncation)]
    let at = at.clamp(0.0, duration) as f32;
    caf.frame_at(at)
}

/// The joint `name` of the weapon skeletons `skeletons`: its index in the first; `None` when no
/// skeleton has it (the weapon's root).
///
/// # Errors
///
/// Returns why when only some skeletons have it or their bind poses differ.
fn weapon_joint(skeletons: &[&Skeleton], name: &str) -> Result<Option<usize>, String> {
    if name.is_empty() {
        return Ok(None);
    }
    let found: Vec<Option<Rigid>> = skeletons
        .iter()
        .map(|skeleton| {
            skeleton
                .joint(name)
                .map(|joint| skeleton.joints[joint].bind_model)
        })
        .collect();
    if found.iter().all(Option::is_none) {
        return Ok(None);
    }
    let first = found
        .first()
        .copied()
        .flatten()
        .ok_or_else(|| format!("joint {name}: not in every weapon skeleton"))?;
    if found.iter().any(|pose| *pose != Some(first)) {
        return Err(format!(
            "joint {name}: not the same in every weapon skeleton"
        ));
    }
    Ok(skeletons.first().and_then(|skeleton| skeleton.joint(name)))
}

/// A root path: per step, the fragment time, s, and the root's ground-plane offset, m.
pub type RootPath = Vec<(f64, [f32; 2])>;

/// The root path of an attack whose body plays `body_clip` over a fragment of `length_s`: the
/// seconds between two steps (one frame of the clip at its speed) and, per step from the
/// fragment's start to its end, the fragment time and the ground-plane offset of the skeleton's
/// root (`Xform`, which carries the clip's root motion) from where it stood at the start, in the
/// character's space (x right, y forward). A looping clip goes on from where each turn of it
/// ended: each finished turn adds the root's move over the whole clip (Observed: the fire staff's
/// `Ability_Fire_Staff_Speed_Loop` loops `elm_fire_stf_dash_loop` and the client moved 18 m/s
/// through it, live 2026-12-03 21:54:19 UTC).
///
/// # Errors
///
/// Returns why when the clip file is missing or has no frame time. A blend space moves the
/// root as its rest example does ([`Bodies::root_clip`]).
pub fn root_path(
    bodies: &Bodies,
    body_clip: &AnimClip,
    length_s: f64,
) -> Result<(f64, RootPath), String> {
    root_path_on(
        &bodies.player,
        bodies.root_clip(&body_clip.name)?,
        body_clip,
        length_s,
    )
}

/// The root path ([`root_path`]) of `body_clip`, whose clip file is `body`, on `skeleton`.
///
/// # Errors
///
/// Returns why when the clip has no frame time.
pub fn root_path_on(
    skeleton: &Skeleton,
    body: &Caf,
    body_clip: &AnimClip,
    length_s: f64,
) -> Result<(f64, RootPath), String> {
    let (step_s, steps) = root_steps_on(skeleton, body, body_clip, length_s)?;
    Ok((
        step_s,
        steps
            .into_iter()
            .map(|step| (step.time_s, [step.offset[0], step.offset[1]]))
            .collect(),
    ))
}

/// The yaw of the root of `body_clip` per step of its root path ([`root_path`]), rad from where
/// it faced at the fragment's start, counter-clockwise seen from above (the body's yaw
/// convention): how the clip turns the body. A looping clip goes on from where each turn of it
/// ended, as its path does.
///
/// # Errors
///
/// Returns why when the clip file is missing or has no frame time.
pub fn root_yaws(bodies: &Bodies, body_clip: &AnimClip, length_s: f64) -> Result<Vec<f32>, String> {
    let (_, steps) = root_steps(bodies, body_clip, length_s)?;
    Ok(steps.into_iter().map(|step| step.yaw_rad).collect())
}

/// The seconds between two steps of the root of `body_clip` over a fragment of `length_s`, and
/// the steps ([`root_path`], [`root_yaws`]), with how the clip lifts the body.
///
/// # Errors
///
/// Returns why when the clip file is missing or has no frame time.
pub fn root_steps(
    bodies: &Bodies,
    body_clip: &AnimClip,
    length_s: f64,
) -> Result<(f64, Vec<RootStep>), String> {
    root_steps_on(
        &bodies.player,
        bodies.root_clip(&body_clip.name)?,
        body_clip,
        length_s,
    )
}

/// One step of a clip's root ([`root_steps`]).
pub struct RootStep {
    /// The fragment time, s.
    time_s: f64,
    /// The offset from the root's place at the fragment's start, m (x right, y forward, z up).
    pub offset: [f32; 3],
    /// The yaw turned from the root's facing at the fragment's start, rad, counter-clockwise
    /// seen from above; steps go on without a jump at a half turn.
    pub yaw_rad: f32,
}

/// The steps of the root of `body_clip`, whose clip file is `body`, on `skeleton`, over a
/// fragment of `length_s`: the seconds between two steps (one frame of the clip at its speed)
/// and each step from the fragment's start to its end ([`RootStep`]). A looping clip goes on from
/// where each turn of it ended: each finished turn adds the root's move and yaw over the whole
/// clip.
///
/// # Errors
///
/// Returns why when the clip has no frame time.
fn root_steps_on(
    skeleton: &Skeleton,
    body: &Caf,
    body_clip: &AnimClip,
    length_s: f64,
) -> Result<(f64, Vec<RootStep>), String> {
    let step_s = f64::from(body.frame_seconds()) / body_clip.speed;
    if step_s <= 0.0 {
        return Err(format!("animation {}: no frame time", body_clip.name));
    }
    let root_of_frame = |frame: f32| {
        let root = skeleton
            .pose(body, frame)
            .first()
            .copied()
            .unwrap_or_default();
        (root.translation, yaw_of(root.rotation))
    };
    let duration_s = f64::from(body.duration_s());
    // The root's move and yaw over one whole turn of a looping clip.
    let lap = (body_clip.looped && duration_s > 0.0).then(|| {
        let (first, last) = (
            root_of_frame(body.frame_at(0.0)),
            root_of_frame(body.frame_at(body.duration_s())),
        );
        (
            std::array::from_fn(|axis| last.0[axis] - first.0[axis]),
            half_turn_wrapped(last.1 - first.1),
        )
    });
    let root_at = |time_s: f64| {
        let (at, yaw) = root_of_frame(frame_of(body_clip, body, time_s));
        lap.map_or((at, yaw), |(moved, turned): ([f32; 3], f32)| {
            let clip_s =
                body_clip.anim_start_s() + (time_s - body_clip.start_s).max(0.0) * body_clip.speed;
            // A few turns of a clip of a second or two.
            #[allow(clippy::cast_possible_truncation)]
            let laps = (clip_s / duration_s).floor() as f32;
            (
                std::array::from_fn(|axis| at[axis] + moved[axis] * laps),
                yaw + turned * laps,
            )
        })
    };
    let (start, start_yaw) = root_at(0.0);
    let mut steps: Vec<RootStep> = Vec::new();
    let mut time_s = 0.0;
    loop {
        let (at, yaw) = root_at(time_s);
        let yaw_rad = steps.last().map_or(0.0, |before| {
            before.yaw_rad + half_turn_wrapped(yaw - start_yaw - before.yaw_rad)
        });
        steps.push(RootStep {
            time_s,
            offset: std::array::from_fn(|axis| at[axis] - start[axis]),
            yaw_rad,
        });
        if time_s >= length_s {
            break;
        }
        time_s += step_s;
    }
    Ok((step_s, steps))
}

/// The yaw of `rotation`: the angle its character's forward (+y) turns to, rad, counter-clockwise
/// seen from above.
fn yaw_of(rotation: Quat) -> f32 {
    let forward = rotate(rotation, FORWARD);
    (-forward[0]).atan2(forward[1])
}

/// `angle_rad` brought into a half turn either way, rad.
fn half_turn_wrapped(angle_rad: f32) -> f32 {
    (angle_rad + PI).rem_euclid(TAU) - PI
}

/// The character an attack's shapes are cast on.
#[derive(Debug, Clone, Copy)]
pub struct Caster<'a> {
    /// Its skeleton.
    pub skeleton: &'a Skeleton,
    /// Its character definition, with the attachments its weapons sit on.
    pub definition: &'a CharacterDefinition,
}

/// An animation clip of a fragment with its clip file.
pub type PlayedClip<'a> = (&'a AnimClip, &'a Caf);

/// The clip of `clips` (in time order) that plays `fragment_s` after the fragment starts: the
/// last that started by then, else the first.
fn playing<'a>(clips: &[PlayedClip<'a>], fragment_s: f64) -> Option<PlayedClip<'a>> {
    clips
        .iter()
        .rev()
        .find(|(clip, _)| clip.start_s <= fragment_s)
        .or(clips.first())
        .copied()
}

/// The shape path of damage clip `clip` playing in `context` of a player's attack whose body
/// plays `body_clip` and whose weapon plays `weapon_clip`, on `weapon`; `None` for a clip
/// without a shape ([`shape_path`]).
///
/// # Errors
///
/// Returns why when a clip file, the attachment, a joint or a parameter is missing.
pub fn melee_shape(
    bodies: &Bodies,
    weapon: Option<&WeaponBody<'_>>,
    body_clip: &AnimClip,
    weapon_clip: Option<&AnimClip>,
    clip: &ProcClip,
    context: ClipContext,
) -> Result<Option<MeleeShape>, String> {
    if shape_of(clip)?.is_none() {
        return Ok(None);
    }
    let end_s = clip
        .end_s
        .ok_or_else(|| "damage clip lasts to the fragment's end".to_owned())?;
    let caster = Caster {
        skeleton: &bodies.player,
        definition: &bodies.player_definition,
    };
    let body = [(body_clip, bodies.clip(&body_clip.name)?)];
    let weapon_clip = match (context, weapon_clip) {
        (ClipContext::Weapon, Some(clip)) => Some((clip, bodies.clip(&clip.name)?)),
        _ => None,
    };
    let path = shape_path(caster, weapon, &body, weapon_clip, (clip, end_s), context)?;
    Ok(path.map(|path| MeleeShape {
        window_ms: [ms(clip.start_s), ms(end_s)],
        shape: path.shape,
        step_ms: path.step_ms,
        poses: path.poses,
        damage_row: None,
        damage_key: clip.param(DAMAGE_KEY).unwrap_or_default().to_owned(),
    }))
}

/// The path, from its start to `end_s`, of the shape of damage clip `clip` playing in `context`
/// of an attack of `caster` whose body plays `body` (in time order; in the bind pose without a
/// clip) and whose weapon plays `weapon_clip`, on `weapon`; `None` for a clip without a shape.
///
/// # Errors
///
/// Returns why when the weapon, a joint or a parameter is missing.
pub fn shape_path(
    caster: Caster<'_>,
    weapon: Option<&WeaponBody<'_>>,
    body: &[PlayedClip<'_>],
    weapon_clip: Option<PlayedClip<'_>>,
    (clip, end_s): (&ProcClip, f64),
    context: ClipContext,
) -> Result<Option<ShapePath>, String> {
    let Some(shape) = shape_of(clip)? else {
        return Ok(None);
    };
    let joint_name = clip.param(JOINT_NAME).unwrap_or_default();
    let local = Rigid::translation(numbers(clip, OFFSETS)?)
        .then_local(&Rigid::rotation(quat_from_euler_deg(numbers(
            clip, ROTATIONS,
        )?)))
        .then_local(&Rigid::translation(
            if clip.param(END_AS_CENTER) == Some(TRUE_TEXT) {
                [0.0, 0.0, half_length(shape)]
            } else {
                [0.0; 3]
            },
        ));
    // A joint of the weapon's skeleton.
    struct WeaponJoint<'a> {
        skeleton: &'a Skeleton,
        joint: usize,
    }
    // What the shape hangs on, relative to the character's root, at fragment time `t`.
    enum Hang<'a> {
        Weapon {
            bone: usize,
            attachment: Rigid,
            joint: Option<WeaponJoint<'a>>,
        },
        Character(Option<usize>),
    }
    let weapon_on = match context {
        ClipContext::Weapon => {
            let weapon =
                weapon.ok_or_else(|| "weapon clip of a stance without a weapon".to_owned())?;
            // A character without the attachment holds no weapon there, and the cast starts from
            // the character itself. Observed (client, `FUN_144837220`): it starts at the
            // character's own place and moves to the attachment only when it finds one. 1,122
            // clips are so, of the models with no attachment at all (`upyr_meatbag.cdf`,
            // `isabella_t2.cdf`, `apophis.cdf`); the thrall meatbag's name joints of its own body
            // (`MidArm_left`), and its swings hit retail players 0.8 to 1.5 m in front of it.
            caster
                .definition
                .bone_attachment(weapon.attachment)
                .map(|attachment| (weapon, attachment))
        }
        ClipContext::Character => None,
    };
    let hang = match weapon_on {
        Some((weapon, attachment)) => {
            let bone_name = attachment.bone.as_deref().unwrap_or_default();
            let bone = caster
                .skeleton
                .joint(bone_name)
                .ok_or_else(|| format!("attachment bone {bone_name}: not in the character"))?;
            let joint = match weapon_joint(&weapon.skeletons, joint_name)? {
                Some(joint) => Some(WeaponJoint {
                    skeleton: weapon
                        .skeletons
                        .first()
                        .copied()
                        .ok_or_else(|| "no weapon skeleton".to_owned())?,
                    joint,
                }),
                None => None,
            };
            Hang::Weapon {
                bone,
                attachment: attachment.relative,
                joint,
            }
        }
        None => Hang::Character(
            caster
                .skeleton
                .joint(joint_name)
                .filter(|_| !joint_name.is_empty()),
        ),
    };
    let step_s = playing(body, clip.start_s).map_or(Ok(None), |(played, caf)| {
        let step_s = f64::from(caf.frame_seconds()) / played.speed;
        if step_s > 0.0 {
            Ok(Some(step_s))
        } else {
            Err(format!("animation {}: no frame time", played.name))
        }
    })?;
    let mut poses = Vec::new();
    let mut time_s = clip.start_s;
    loop {
        let pose: Vec<Rigid> = match playing(body, time_s) {
            Some((played, caf)) => caster.skeleton.pose(caf, frame_of(played, caf, time_s)),
            None => caster
                .skeleton
                .joints
                .iter()
                .map(|joint| joint.bind_model)
                .collect(),
        };
        let root = pose.first().copied().unwrap_or_default().inverse();
        let hung = match &hang {
            Hang::Weapon {
                bone,
                attachment,
                joint,
            } => {
                let on = pose[*bone].then_local(attachment);
                match (joint, weapon_clip) {
                    (Some(WeaponJoint { skeleton, joint }), Some((clip, caf))) => {
                        on.then_local(&skeleton.pose(caf, frame_of(clip, caf, time_s))[*joint])
                    }
                    (Some(WeaponJoint { skeleton, joint }), None) => {
                        on.then_local(&skeleton.joints[*joint].bind_model)
                    }
                    (None, _) => on,
                }
            }
            Hang::Character(Some(joint)) => pose[*joint],
            Hang::Character(None) => pose.first().copied().unwrap_or_default(),
        };
        poses.push(root.then_local(&hung).then_local(&local));
        match step_s {
            Some(step_s) if time_s < end_s => time_s += step_s,
            _ => break,
        }
    }
    Ok(Some(ShapePath {
        shape,
        // A frame time of a clip at its speed is a few tens of milliseconds.
        #[allow(clippy::cast_possible_truncation)]
        step_ms: (step_s.unwrap_or_default() * MS_PER_SECOND) as f32,
        poses,
    }))
}

/// Bodies for tests: a player and a blade.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use nw_formats::caf::Track;
    use nw_formats::rigid::{IDENTITY_QUAT, quat_about_z};
    use nw_formats::skeleton::Joint;

    /// The equip type of the test sword (`RSword_LeftHolster`, lower case).
    pub(crate) const SWORD_EQUIP_TYPE: &str = "rsword_leftholster";
    /// The test sword's character definition and skeleton.
    pub(crate) const SWORD_DEFINITION: &str = "objects/weapons/sword.cdf";
    pub(crate) const SWORD_SKELETON: &str = "objects/weapons/sword_skel.chr";
    /// The test clip: 30 frames of 1/30 s.
    pub(crate) const SWING: &str = "swing";

    fn joint(name: &str, parent: Option<usize>, local: Rigid) -> Joint {
        Joint {
            name: name.to_owned(),
            controller_id: lowercase_crc32(name),
            parent,
            bind_model: local,
            bind_local: local,
        }
    }

    /// A player of a root and a hand 1 m up and 0.5 m to the right, whose clip `swing` turns the
    /// root a quarter turn (to the west) and moves it 1 m forward over 30 frames; a blade of one
    /// joint, `master_root`, on `righthandattach`.
    pub(crate) fn bodies() -> Bodies {
        let player = Skeleton {
            joints: vec![
                joint("Xform", None, Rigid::IDENTITY),
                joint(
                    "right_hand_attach",
                    Some(0),
                    Rigid::translation([0.5, 0.0, 1.0]),
                ),
            ],
        };
        let mut clip = Caf {
            asset_flags: 0,
            ticks_per_frame: 1,
            seconds_per_tick: 1.0 / 30.0,
            start_frame: 0,
            end_frame: 30,
            ..Caf::default()
        };
        clip.tracks.insert(
            lowercase_crc32("Xform"),
            Track {
                rotations: vec![
                    (0.0, IDENTITY_QUAT),
                    (30.0, quat_about_z(std::f32::consts::FRAC_PI_2)),
                ],
                positions: vec![(0.0, [0.0; 3]), (30.0, [0.0, 1.0, 0.0])],
            },
        );
        let blade = Skeleton {
            joints: vec![joint("master_root", None, Rigid::IDENTITY)],
        };
        let player_definition = CharacterDefinition::parse(
            r#"<CharacterDefinition><Model File="p.chr"/><AttachmentList>
            <Attachment Type="CA_BONE" AName="righthandattach" RelRotation="1,0,0,0" RelPosition="0,0,0" BoneName="right_hand_attach"/>
            </AttachmentList></CharacterDefinition>"#,
        )
        .expect("cdf");
        let sword = CharacterDefinition {
            model: SWORD_SKELETON.to_owned(),
            attachments: Vec::new(),
        };
        Bodies {
            player,
            player_definition,
            weapon_definitions: HashMap::from([(SWORD_DEFINITION.to_owned(), sword)]),
            skeletons: HashMap::from([(SWORD_SKELETON.to_owned(), blade)]),
            clips: HashMap::from([(SWING.to_owned(), Some(clip))]),
            blend_spaces: HashMap::new(),
            equip_attachments: HashMap::from([(
                SWORD_EQUIP_TYPE.to_owned(),
                "righthandattach".to_owned(),
            )]),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use super::test_support::{SWORD_SKELETON, bodies};
    use super::*;
    use nw_formats::objectstream::write_object_stream;
    use nw_formats::rigid::{length, rotate, sub};

    fn damage(params: &[(&str, &str)], start_s: f64, end_s: f64) -> ProcClip {
        ProcClip {
            kind: "CAGE-Damage".to_owned(),
            start_s,
            end_s: Some(end_s),
            params: params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            layer: 0,
        }
    }

    fn swing() -> AnimClip {
        AnimClip {
            name: "swing".to_owned(),
            start_s: 0.0,
            start_time_s: 0.0,
            speed: 1.0,
            looped: false,
            weight: 1.0,
            end_s: None,
            after_previous: false,
            chained_end: false,
        }
    }

    const CAPSULE: [(&str, &str); 10] = [
        (
            "MeleeAttackShapeCastType",
            "MeleeAttackShapeCastTypeCapsule",
        ),
        ("MeleeAttackShapeRadius", "0.3"),
        ("MeleeAttackCapsuleHalfHeight", "0.4"),
        ("OffsetX", "0"),
        ("OffsetY", "0"),
        ("OffsetZ", "0.5"),
        ("xRotationOffset", "0"),
        ("yRotationOffset", "0"),
        ("zRotationOffset", "90"),
        ("JointName", "master_root"),
    ];

    #[test]
    fn a_weapon_shape_hangs_on_the_hand_relative_to_the_moving_root() {
        let bodies = bodies();
        let weapon = WeaponBody {
            attachment: "righthandattach",
            skeletons: vec![&bodies.skeletons[SWORD_SKELETON]],
        };
        let clip = damage(&CAPSULE, 0.0, 1.0);
        let shape = melee_shape(
            &bodies,
            Some(&weapon),
            &swing(),
            None,
            &clip,
            ClipContext::Weapon,
        )
        .expect("shape")
        .expect("a capsule");
        assert_eq!(shape.window_ms, [0, 1_000]);
        assert_eq!(shape.poses.len(), 31, "a pose per frame, both ends");
        assert!((shape.step_ms - 1_000.0 / 30.0).abs() < 1e-3);
        // Relative to the root the hand never moves: root motion is the body's.
        for pose in &shape.poses {
            assert!(
                length(sub(pose.translation, [0.5, 0.0, 1.5])) < 1e-4,
                "{pose:?}"
            );
            assert!(length(sub(rotate(pose.rotation, [1.0, 0.0, 0.0]), [0.0, 1.0, 0.0])) < 1e-4);
        }
        assert_eq!(
            shape.shape,
            ShapeKind::Capsule {
                radius_m: 0.3,
                half_height_m: 0.4
            }
        );
    }

    /// the thrall meatbag: a weapon item, and a model with nothing to hold it
    #[test]
    fn a_weapon_shape_of_a_body_without_the_attachment_hangs_on_the_body() {
        const FOREARM: &str = "right_hand_attach";
        let mut bodies = bodies();
        bodies.player_definition.attachments.clear();
        let skeletons = vec![&bodies.skeletons[SWORD_SKELETON]];
        let weapon = WeaponBody {
            attachment: "righthandattach",
            skeletons,
        };
        let start_of = |joint: &str| {
            let mut params = CAPSULE;
            params[9].1 = joint;
            let clip = damage(&params, 0.0, 0.1);
            melee_shape(
                &bodies,
                Some(&weapon),
                &swing(),
                None,
                &clip,
                ClipContext::Weapon,
            )
            .expect("a path")
            .expect("a shape")
            .poses[0]
                .translation
        };
        // the offset is 0.5 m up its joint
        let near = |a: [f32; 3], b: [f32; 3]| length(sub(a, b)) < 1e-3;
        assert!(near(start_of(FOREARM), [0.5, 0.0, 1.5]), "its own joint");
        assert!(
            near(start_of("master_root"), [0.0, 0.0, 0.5]),
            "else its root"
        );
    }

    #[test]
    fn the_end_as_centre_moves_the_shape_half_its_length_and_none_has_no_shape() {
        let bodies = bodies();
        let mut params = CAPSULE.to_vec();
        params.push(("UseEndAsCenter", "true"));
        params[8] = ("zRotationOffset", "0");
        let clip = damage(&params, 0.0, 0.1);
        let shape = melee_shape(&bodies, None, &swing(), None, &clip, ClipContext::Character)
            .expect("shape")
            .expect("a capsule");
        // On the player's root (the player has no `master_root`): 0.5 offset + 0.4 half height.
        assert!(length(sub(shape.poses[0].translation, [0.0, 0.0, 0.9])) < 1e-4);
        let mut none = CAPSULE.to_vec();
        none[0] = ("MeleeAttackShapeCastType", "MeleeAttackShapeCastTypeNone");
        assert_eq!(
            melee_shape(
                &bodies,
                None,
                &swing(),
                None,
                &damage(&none, 0.0, 0.1),
                ClipContext::Character
            ),
            Ok(None)
        );
        assert!(
            melee_shape(&bodies, None, &swing(), None, &clip, ClipContext::Weapon).is_err(),
            "a weapon clip needs a weapon"
        );
    }

    #[test]
    fn a_box_has_half_its_dimensions_and_a_fragment_its_length() {
        let clip = damage(
            &[
                ("MeleeAttackShapeCastType", "MeleeAttackShapeCastTypeBox"),
                ("MeleeAttackBoxDimensionsX", "1.2"),
                ("MeleeAttackBoxDimensionsY", "0.5"),
                ("MeleeAttackBoxDimensionsZ", "2"),
            ],
            0.0,
            0.1,
        );
        assert_eq!(
            shape_of(&clip),
            Ok(Some(ShapeKind::Box {
                half_extents_m: [0.6, 0.25, 1.0]
            }))
        );
        let bodies = bodies();
        let fragment = Fragment {
            anim_layers: vec![vec![AnimClip {
                start_time_s: 0.25,
                speed: 1.25,
                ..swing()
            }]],
            ..Fragment::default()
        };
        // 1 s / 1.25 - 0.25 s
        let length = bodies.fragment_length_s(&fragment).expect("length");
        assert!((length - 0.55).abs() < 1e-6);
        // the hurt poses `r_R1_*` hold a hand on a later layer for longer
        let mut two_layers = fragment.clone();
        two_layers.anim_layers.push(vec![swing()]);
        assert_eq!(bodies.fragment_length_s(&two_layers), Some(length));
        let untimed = Fragment {
            awaits_clip_lengths: true,
            ..fragment
        };
        assert_eq!(
            bodies.fragment_length_s(&untimed),
            None,
            "a chained clip without a start gives no length"
        );
        assert_eq!(
            bodies.clip("Missing").err().as_deref(),
            Some("animation Missing: no clip file")
        );
    }

    /// `Ability_Fire_Staff_Speed_Loop` loops `elm_fire_stf_dash_loop` until its transition at
    /// 0.867 s: each finished turn of a looping clip adds its root's move.
    #[test]
    fn a_looping_clip_s_root_goes_on_from_where_each_turn_ended() {
        const CLOSE: f32 = 0.05;
        /// Two and a half turns of the one-second clip.
        const LENGTH_S: f64 = 2.5;
        let bodies = bodies();
        let looped = AnimClip {
            looped: true,
            ..swing()
        };
        let (_, path) = root_path(&bodies, &looped, LENGTH_S).expect("path");
        let [_, forward] = path.last().expect("steps").1;
        assert!((forward - 2.5).abs() < CLOSE, "2.5 turns of 1 m: {forward}");
        let (_, once) = root_path(&bodies, &swing(), LENGTH_S).expect("path");
        assert!(
            (once.last().expect("steps").1[1] - 1.0).abs() < CLOSE,
            "a clip that does not loop stops at its end"
        );
    }

    /// A clip whose root turns turns the body (`Sprint_180_Turn`, `AnimationDrivenMotion` with
    /// `RotationMultiplier` 1): the root's yaw follows the turn step by step, and a looping clip
    /// adds its turn each lap, with no jump where a lap starts again.
    #[test]
    fn a_clip_s_root_yaw_follows_its_turn_and_each_lap() {
        const CLOSE: f32 = 0.01;
        /// Two and a half laps of the one-second clip.
        const LENGTH_S: f64 = 2.5;
        /// The most yaw one step of the 30-steps-a-second clip turns, rad.
        const STEP_YAW_MAX: f32 = 0.1;
        let bodies = bodies();
        let once = root_yaws(&bodies, &swing(), 1.0).expect("yaws");
        assert!(
            once.first().is_some_and(|yaw| yaw.abs() < CLOSE),
            "{once:?}"
        );
        let end = *once.last().expect("steps");
        assert!((end - FRAC_PI_2).abs() < CLOSE, "a quarter turn: {end}");
        let looped = AnimClip {
            looped: true,
            ..swing()
        };
        let laps = root_yaws(&bodies, &looped, LENGTH_S).expect("yaws");
        let end = *laps.last().expect("steps");
        assert!((end - 2.5 * FRAC_PI_2).abs() < CLOSE, "2.5 laps: {end}");
        assert!(
            laps.windows(2)
                .all(|pair| (pair[1] - pair[0]).abs() < STEP_YAW_MAX),
            "no jump: {laps:?}"
        );
    }

    /// `MountJump` plays the blend space `rider_horse_jump_blend`, which has no clip file of its
    /// own: its root moves as the clip of its rest example, `ride_horse_forward_jump_up`.
    #[test]
    fn a_blend_space_s_root_moves_as_its_rest_example() {
        const CLOSE: f32 = 0.05;
        const BLEND: &str = "jump_blend";
        let mut bodies = bodies();
        bodies.blend_spaces.insert(
            BLEND.to_owned(),
            Some(BlendSpace {
                examples: vec!["uphill".to_owned(), "swing".to_owned()],
                rest_example: Some("swing".to_owned()),
            }),
        );
        let blend = AnimClip {
            name: BLEND.to_owned(),
            ..swing()
        };
        let (_, path) = root_path(&bodies, &blend, 1.0).expect("path");
        let [_, forward] = path.last().expect("steps").1;
        assert!(
            (forward - 1.0).abs() < CLOSE,
            "the rest clip's 1 m: {forward}"
        );
        bodies.blend_spaces.insert(
            BLEND.to_owned(),
            Some(BlendSpace {
                examples: vec!["uphill".to_owned()],
                rest_example: None,
            }),
        );
        assert_eq!(
            bodies.root_clip(BLEND).err().as_deref(),
            Some("blend space jump_blend: no example at rest")
        );
    }

    #[test]
    fn the_equip_types_name_their_attachment() {
        let crc = lowercase_crc32;
        let text =
            |name: &str, value: &str| Element::with_value(crc(name), value.as_bytes().to_vec());
        let element = |name: &str, attachment: &str| {
            Element::with_children(
                crc(ELEMENT_FIELD),
                vec![text(NAME_FIELD, name), text(ATTACHMENT_FIELD, attachment)],
            )
        };
        let root = Element::with_children(
            0,
            vec![Element::with_children(
                crc(EQUIP_TYPES_FIELD),
                vec![
                    element("Greatsword", "righthandattach"),
                    element("Shield", ""),
                ],
            )],
        );
        let bytes = write_object_stream(&root).expect("stream");
        let found = equip_attachments(
            &nw_formats::objectstream::parse_object_stream(&bytes).expect("root"),
        );
        assert_eq!(
            found.get("greatsword").map(String::as_str),
            Some("righthandattach")
        );
        assert_eq!(found.get("shield"), None, "no attachment");
        assert_eq!(
            normalized("Objects\\Weapons\\A.cdf"),
            "objects/weapons/a.cdf"
        );
        assert_eq!(ms(0.4333), 433);
    }

    /// The player's animation lists, cut (build 25810808): `player_male.chrparams` takes in
    /// `player_shared.chrparams` (whose first folder is the beast archetype's) before its own
    /// folders; a list taken in twice and a folder named twice count once; the weapons' prop
    /// folder comes last.
    #[test]
    fn the_clip_folders_follow_the_animation_list_and_its_includes_in_order() {
        const MALE: &str = "objects/characters/player/male/player_male.chrparams";
        const SHARED: &str = "objects/characters/player/player_shared.chrparams";
        let list = |sources: Vec<AnimationSource>| AnimationList {
            sources,
            pose_tokens: Vec::new(),
        };
        let lists = HashMap::from([
            (
                MALE.to_owned(),
                list(vec![
                    AnimationSource::Include(SHARED.to_owned()),
                    AnimationSource::Folder("animations/marketing".to_owned()),
                    AnimationSource::Include(
                        "Objects\\Characters\\Player\\Player_Shared.chrparams".to_owned(),
                    ),
                    AnimationSource::Folder(
                        "animations/Gameplay/Character/Npc/SuperNatural/Archetypes/".to_owned(),
                    ),
                ]),
            ),
            (
                SHARED.to_owned(),
                list(vec![
                    AnimationSource::Folder(
                        "animations/Gameplay/Character/Npc/SuperNatural/Archetypes".to_owned(),
                    ),
                    AnimationSource::Folder(
                        "animations/Gameplay/Character/Player/male/HeartGems".to_owned(),
                    ),
                ]),
            ),
        ]);
        assert_eq!(
            clip_folders(&lists, MALE),
            [
                "animations/gameplay/character/npc/supernatural/archetypes/",
                "animations/gameplay/character/player/male/heartgems/",
                "animations/marketing/",
                PROP_CLIP_FOLDER,
            ]
        );
        assert_eq!(
            clip_folders(&lists, "objects/characters/player/missing.chrparams"),
            [PROP_CLIP_FOLDER],
            "a list the paks do not hold names no folder"
        );
    }

    /// The axe's walk stop, cut (`player_axe.adb`, build 25810808): its body clip plays once on
    /// the first layer and its pose loops on the second, and retail ends it as a stop with no
    /// loop ([`ends_in_loop`]); a loop on the first layer still loops whatever the later
    /// layers play.
    #[test]
    fn only_a_loop_on_the_first_animation_layer_makes_a_fragment_loop() {
        use nw_formats::mannequin::AnimDatabase;

        const ADB: &str = r#"<AnimDB><FragmentList>
 <Nav_Stop><Fragment BlendOutDuration="0.2" Tags="1H_Melee+Axe+Stand+Run">
  <AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="cmbt_walk_stop_1h_f"/></AnimLayer>
  <AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="raxe_pose_add" flags="Loop"/></AnimLayer>
 </Fragment></Nav_Stop>
 <Speed_Loop><Fragment Tags="MagicStaff+Fire">
  <AnimLayer><Blend ExitTime="0"/><Animation name="elm_fire_stf_dash_loop" flags="Loop"/></AnimLayer>
  <AnimLayer><Blend ExitTime="0"/><Animation name="elm_fire_stf_dash_end"/></AnimLayer>
 </Fragment></Speed_Loop>
</FragmentList></AnimDB>"#;
        let adb = AnimDatabase::parse(ADB).expect("adb");
        let stop = adb
            .best("Nav_Stop", &["1H_Melee", "Axe", "Stand", "Run"])
            .expect("stop");
        assert!(!ends_in_loop(stop), "a looping pose on a later layer");
        let looped = adb
            .best("Speed_Loop", &["MagicStaff", "Fire"])
            .expect("loop");
        assert!(ends_in_loop(looped), "a loop on the first layer");
    }
}
