// SPDX-License-Identifier: AGPL-3.0-or-later
//! The hit shapes of the creatures' damage clips ([`ProcWindow::shapes`]), by the rules of the
//! player's attacks ([`crate::melee_shapes`]).
//!
//! Observed (52,674 attack actions of retail mobs near the own player, 833 ledgers): of the
//! 3,004 hits of clips that hang on the creature's root, the shape at its place touched the
//! player's body within 0.2 m in 74 %, a wedge as deep as the shape's radius and length in 34 %.
//! A box has neither.
//!
//! [`ProcWindow::shapes`]: nw_ai::data::ProcWindow::shapes

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use nw_ai::data::FragmentLength;
use nw_content::player_attacks::ShapePath;
use nw_formats::caf::Caf;
use nw_formats::character::CharacterDefinition;
use nw_formats::mannequin::{AnimClip, AnimDatabase, Fragment, ProcClip};
use nw_formats::rigid::{Rigid, Vec3};
use nw_formats::skeleton::Skeleton;

use super::{ClipLengths, RootClips};
use crate::creature_animations::{WeaponLook, characters, read_entries};
use crate::error::ToolError;
use crate::melee_shapes::{
    Caster, ClipContext, EQUIP_TYPES, PlayedClip, WeaponBody, equip_attachments, joint_clip,
    shape_of, shape_path,
};
use crate::player_attacks::DAMAGE_CLIP;
use crate::source::GameSource;

/// Poses closer than this in each number are one pose.
const SAME_POSE: f32 = 1e-4;

/// the size of the sphere that stands for a point: its middle is all that is read
const POINT_M: f32 = 0.01;

/// What a creature's hit shapes hang on: its character definition, the attachment its weapon
/// sits on and the weapon's character definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(super) struct BodyKey {
    character: Option<String>,
    attachment: Option<String>,
    weapon: BTreeSet<String>,
}

/// The characters of the creatures and of their weapons, with their skeletons.
#[derive(Debug, Default)]
pub(super) struct HitBodies {
    characters: HashMap<String, (CharacterDefinition, Skeleton)>,
}

impl HitBodies {
    /// The bodies of creatures of character definition `character` with the main weapon
    /// `weapon`, one per entry of `creatures`, and the characters they name.
    pub(super) fn read<'a>(
        source: &GameSource,
        creatures: impl Iterator<Item = (&'a str, Option<&'a str>, Option<&'a WeaponLook>)>,
    ) -> Result<(HashMap<String, BodyKey>, Self), ToolError> {
        let entry = HashSet::from([EQUIP_TYPES.to_owned()]);
        let attachments = read_entries(source, &entry)?
            .get(EQUIP_TYPES)
            .and_then(|bytes| super::slice_root(bytes).ok())
            .map(|root| equip_attachments(&root))
            .unwrap_or_default();
        let keys: HashMap<String, BodyKey> = creatures
            .map(|(slice, character, weapon)| {
                let key = BodyKey {
                    character: character.map(str::to_lowercase),
                    attachment: weapon
                        .and_then(|look| attachments.get(look.equip_type.as_ref()?).cloned()),
                    weapon: weapon
                        .map(|look| look.definitions.clone())
                        .unwrap_or_default(),
                };
                (slice.to_owned(), key)
            })
            .collect();
        let paths = keys
            .values()
            .flat_map(|key| key.character.iter().chain(&key.weapon).cloned())
            .collect();
        let characters = characters(source, &paths)?;
        Ok((keys, Self { characters }))
    }

    /// The body of `key`; `None` when its character does not read.
    pub(super) fn body<'a>(&'a self, key: &'a BodyKey) -> Option<HitBody<'a>> {
        let (definition, skeleton) = self.characters.get(key.character.as_ref()?)?;
        Some(HitBody {
            caster: Caster {
                skeleton,
                definition,
            },
            weapon: key.attachment.as_ref().map(|attachment| WeaponBody {
                attachment,
                skeletons: key
                    .weapon
                    .iter()
                    .filter_map(|path| self.characters.get(path))
                    .map(|(_, skeleton)| skeleton)
                    .collect(),
            }),
        })
    }
}

/// One creature's body and its weapon.
pub(super) struct HitBody<'a> {
    caster: Caster<'a>,
    weapon: Option<WeaponBody<'a>>,
}

impl HitBody<'_> {
    /// Where the shape of `clip` starts in the bind pose, in the creature's root space.
    pub(super) fn at_rest(&self, clip: &ProcClip) -> Option<Rigid> {
        self.starts(clip, &[])
    }

    /// where the attachment `name` of the character is as the body starts to play `played`, in the
    /// creature's root space, metres. a name of no attachment is that of a joint: the flower of the
    /// hercyne broodmother hangs on `flower_c0_0_jnt`
    pub(super) fn attachment_at(&self, name: &str, played: PlayedClip<'_>) -> Option<Vec3> {
        let (joint, offset) = match self.caster.definition.bone_attachment(name) {
            Some(hook) => (hook.bone.as_deref()?, hook.relative.translation),
            None => (name, [0.0; 3]),
        };
        self.caster.skeleton.joint(joint)?;
        let clip = joint_clip(joint, offset, [0.0; 3], POINT_M);
        Some(self.starts(&clip, &[played])?.translation)
    }

    /// Where the shape of `clip` starts while the body plays `body`, in the creature's root space.
    fn starts(&self, clip: &ProcClip, body: &[PlayedClip<'_>]) -> Option<Rigid> {
        let moment = (clip, clip.start_s);
        shape_path(
            self.caster,
            None,
            body,
            None,
            moment,
            ClipContext::Character,
        )
        .ok()??
        .poses
        .first()
        .copied()
    }
}

/// the first clip of the fragment `name` of `database`, with its file
pub(super) fn fragment_start<'a>(
    database: &AnimDatabase,
    name: &str,
    lengths: &ClipLengths,
    roots: &'a RootClips,
) -> Option<(AnimClip, &'a Caf)> {
    let mut fragments = database.fragments.iter();
    let fragment = fragments.find(|fragment| fragment.name == name)?;
    let clip = RootClips::main_layer(fragment, lengths)?
        .into_iter()
        .next()?;
    let file = roots.clips.get(&clip.name.to_lowercase())?;
    Some((clip, file))
}

/// The names of the fragments that hold a damage clip in one of `databases`.
pub(super) fn damage_fragments<'a>(
    databases: impl Iterator<Item = &'a AnimDatabase>,
) -> impl Iterator<Item = &'a str> {
    databases
        .flat_map(|database| &database.fragments)
        .filter(|fragment| fragment.clips.iter().any(is_damage))
        .map(|fragment| fragment.name.as_str())
}

fn is_damage(clip: &ProcClip) -> bool {
    clip.kind == DAMAGE_CLIP
}

/// Builds the shape paths, and counts what it could not build.
pub(super) struct HitShapes<'a> {
    pub(super) roots: &'a RootClips,
    pub(super) lengths: &'a ClipLengths,
    /// Damage clips without a path, by the reason.
    pub(super) faults: BTreeMap<String, usize>,
    /// Paths of a joint whose animation is not read (a blend space): in the bind pose.
    pub(super) bind_posed: usize,
}

impl HitShapes<'_> {
    /// The path of the shape of `clip`, a clip of the body's entry `fragment` of length
    /// `length`, on `body`.
    pub(super) fn of_body(
        &mut self,
        body: Option<&HitBody<'_>>,
        (fragment, length): (&Fragment, &FragmentLength),
        clip: &ProcClip,
    ) -> Vec<Option<Arc<ShapePath>>> {
        if !is_damage(clip) {
            return Vec::new();
        }
        let context = ClipContext::Character;
        vec![self.path(body, Some((fragment, length)), None, clip, context)]
    }

    /// The path of a beam's bone, `clip` ([`crate::melee_shapes::joint_clip`]), over the body's
    /// entry `fragment` of length `length`, on `body`.
    pub(super) fn of_bone(
        &mut self,
        body: Option<&HitBody<'_>>,
        entry: (&Fragment, &FragmentLength),
        clip: &ProcClip,
    ) -> Vec<Option<Arc<ShapePath>>> {
        vec![self.path(body, Some(entry), None, clip, ClipContext::Character)]
    }

    /// The paths of the shape of `clip`, a clip of the weapon's entry `fragment`, on `body`: one
    /// per entry of `body_entries` that plays beside it.
    pub(super) fn of_weapon(
        &mut self,
        body: Option<&HitBody<'_>>,
        body_entries: &[(&Fragment, &FragmentLength)],
        fragment: &Fragment,
        clip: &ProcClip,
    ) -> Vec<Option<Arc<ShapePath>>> {
        if !is_damage(clip) {
            return Vec::new();
        }
        let context = ClipContext::Weapon;
        if body_entries.is_empty() {
            return vec![self.path(body, None, Some(fragment), clip, context)];
        }
        body_entries
            .iter()
            .map(|entry| self.path(body, Some(*entry), Some(fragment), clip, context))
            .collect()
    }

    fn path(
        &mut self,
        body: Option<&HitBody<'_>>,
        entry: Option<(&Fragment, &FragmentLength)>,
        weapon_entry: Option<&Fragment>,
        clip: &ProcClip,
        context: ClipContext,
    ) -> Option<Arc<ShapePath>> {
        let layer: Vec<AnimClip> = entry
            .and_then(|(fragment, _)| RootClips::main_layer(fragment, self.lengths))
            .unwrap_or_default();
        let played = |clip: &'_ AnimClip| self.roots.clips.get(&clip.name.to_lowercase());
        let clips: Vec<PlayedClip<'_>> = layer
            .iter()
            .filter_map(|clip| Some((clip, played(clip)?)))
            .collect();
        let weapon_clip = weapon_entry
            .and_then(Fragment::main_animation)
            .and_then(|clip| Some((clip, played(clip)?)));
        let end_s = clip
            .end_s
            .unwrap_or_else(|| lasting_end_s(clip, entry.map(|(_, length)| length), &clips));
        let path = match (shape_of(clip), body) {
            (Ok(None), _) => return None,
            (Err(why), _) => Err(why),
            (Ok(Some(_)), None) => Err("no character definition".to_owned()),
            (Ok(Some(_)), Some(body)) => shape_path(
                body.caster,
                body.weapon.as_ref(),
                &clips,
                weapon_clip,
                (clip, end_s),
                context,
            ),
        };
        match path {
            Ok(path) => {
                if clips.is_empty() && !on_root(clip, body, context) {
                    self.bind_posed += 1;
                }
                path.map(|path| Arc::new(still(path)))
            }
            Err(why) => {
                *self.faults.entry(why).or_default() += 1;
                None
            }
        }
    }
}

/// Whether `clip` hangs on the root of its creature, which no animation moves.
fn on_root(clip: &ProcClip, body: Option<&HitBody<'_>>, context: ClipContext) -> bool {
    context == ClipContext::Character
        && body
            .and_then(|body| {
                let name = clip.param(crate::melee_shapes::JOINT_NAME)?;
                body.caster.skeleton.joint(name)
            })
            .is_none_or(|joint| joint == 0)
}

/// When damage clip `clip`, which has no end, ends for its path: with its entry of length
/// `length`, and after one turn of the last of `clips` in an entry that loops.
fn lasting_end_s(
    clip: &ProcClip,
    length: Option<&FragmentLength>,
    clips: &[PlayedClip<'_>],
) -> f64 {
    match length {
        Some(FragmentLength::Seconds(seconds)) => f64::from(*seconds).max(clip.start_s),
        _ => clips.last().map_or(clip.start_s, |(played, caf)| {
            clip.start_s + f64::from(caf.duration_s()) / played.speed
        }),
    }
}

/// `path` with one pose when its shape does not move on its body.
fn still(path: ShapePath) -> ShapePath {
    let numbers = |index: usize| {
        let pose = path.poses[index];
        pose.rotation.into_iter().chain(pose.translation)
    };
    let stays = (1..path.poses.len()).all(|index| {
        numbers(index)
            .zip(numbers(0))
            .all(|(a, b)| (a - b).abs() <= SAME_POSE)
    });
    if stays {
        ShapePath {
            step_ms: 0.0,
            poses: path.poses[..1].to_vec(),
            ..path
        }
    } else {
        path
    }
}
