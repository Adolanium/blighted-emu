// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's animations that the script names ([`PlayerScript::animations`]), from the game
//! paks: the client's script asks the character's animation set for the length and the flags of
//! each clip of a sequence, by the CRC of its name (`FUN_146082de0`), and makes the sequence's
//! length and its clips' times of them.
//!
//! **Observed** (build 25810808): the length is the clip's (`FUN_146ed0550`), and the flags are
//! additive `0x1`, cycle `0x2`, blend space `0x8` (`FUN_146eeb0f0` sets it as it reads the
//! blend spaces) and directional pose `0x4000` (`FUN_146edb880`). **Inferred**: a directional
//! pose is a clip whose name has a pose word of the character's list, in any case.
//!
//! [`PlayerScript::animations`]: nw_content::player_script::PlayerScript::animations

use std::collections::{HashMap, HashSet};

use nw_content::player_script::{AnimationKind, ClipRoot, Function, Node, ScriptAnimation};
use nw_formats::caf::{ASSET_ADDITIVE, ASSET_CYCLE};
use nw_formats::mannequin::{AnimClip, AnimationList};
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::skeleton::Skeleton;

use super::PlayerScriptError;
use crate::melee_shapes::{
    ANIMATION_LIST_SUFFIX, Bodies, PLAYER_ANIMATION_LIST, PLAYER_ANIMATION_LIST_FOLDER,
    PLAYER_SKELETON, PROP_CLIP_FOLDER, clip_folders, root_steps,
};
use crate::player_abilities::STILL_ROOT_YAW_RAD;
use crate::player_attacks::{STILL_ROOT_M, read_clips};
use crate::source::{GameSource, SourceError};

/// The animations of the player's character whose name's CRC one of `functions` holds, by that
/// CRC. A prop's clip is not the character's, so its name has none.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the paks cannot be read, the player has no animation list
/// or an animation's file is bad.
pub(super) fn script_animations(
    source: &GameSource,
    functions: &[Function],
) -> Result<Vec<ScriptAnimation>, PlayerScriptError> {
    let mut lists = HashMap::new();
    source.for_each_entry(
        |path| {
            path.starts_with(PLAYER_ANIMATION_LIST_FOLDER) && path.ends_with(ANIMATION_LIST_SUFFIX)
        },
        |path, bytes| {
            if let Some(list) = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| AnimationList::parse(text).ok())
            {
                lists.insert(path.to_owned(), list);
            }
            Ok::<(), SourceError>(())
        },
    )?;
    let pose_tokens: Vec<String> = lists
        .get(PLAYER_ANIMATION_LIST)
        .ok_or_else(|| PlayerScriptError::Animation(PLAYER_ANIMATION_LIST.to_owned()))?
        .pose_tokens
        .iter()
        .map(|token| token.to_lowercase())
        .collect();
    let mut folders = clip_folders(&lists, PLAYER_ANIMATION_LIST);
    folders.retain(|folder| folder != PROP_CLIP_FOLDER);
    let named: HashSet<u32> = functions
        .iter()
        .flat_map(|function| &function.nodes)
        .filter_map(|node| match node {
            Node::Const(bits) => u32::try_from(*bits).ok(),
            _ => None,
        })
        .collect();
    let is_named = |name: &str| named.contains(&lowercase_crc32(name));
    let mut bodies = Bodies::default();
    source.for_each_entry(
        |path| path == PLAYER_SKELETON,
        |path, bytes| {
            bodies.player = Skeleton::parse(&bytes)
                .map_err(|_| PlayerScriptError::Animation(path.to_owned()))?;
            Ok::<(), PlayerScriptError>(())
        },
    )?;
    read_clips(source, &mut bodies, &folders, is_named)?;
    let mut animations = bodies
        .clips
        .keys()
        .chain(bodies.blend_spaces.keys())
        .filter(|name| is_named(name))
        .map(|name| {
            script_animation(&bodies, name, &pose_tokens)
                .ok_or_else(|| PlayerScriptError::Animation(name.clone()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    animations.sort_unstable_by_key(|animation| animation.name);
    if let Some(pair) = animations
        .windows(2)
        .find(|pair| pair[0].name == pair[1].name)
    {
        return Err(PlayerScriptError::Animation(format!(
            "two animations with the CRC {:#x}",
            pair[0].name
        )));
    }
    Ok(animations)
}

/// Animation `name` of `bodies`; `None` when its file, or one of its examples, is bad.
fn script_animation(
    bodies: &Bodies,
    name: &str,
    pose_tokens: &[String],
) -> Option<ScriptAnimation> {
    let clip = bodies.clip(name).ok();
    let kind = match clip {
        None => AnimationKind::BlendSpace,
        Some(_) if pose_tokens.iter().any(|token| name.contains(token)) => {
            AnimationKind::DirectionalPose
        }
        Some(_) => AnimationKind::Clip,
    };
    let has = |flag: u32| clip.is_some_and(|clip| clip.asset_flags & flag != 0);
    // A clip's length is an f32; a blend space's average loses nothing that matters.
    #[allow(clippy::cast_possible_truncation)]
    let length_s = bodies.animation_length_s(name)? as f32;
    Some(ScriptAnimation {
        name: lowercase_crc32(name),
        length_s,
        kind,
        additive: has(ASSET_ADDITIVE),
        cycle: has(ASSET_CYCLE),
        root: clip_root(bodies, name, length_s).filter(|_| !has(ASSET_ADDITIVE)),
    })
}

/// The root of one play of animation `name`, `length_s` long; `None` for one that stays, and for
/// a blend space with no example at rest.
fn clip_root(bodies: &Bodies, name: &str, length_s: f32) -> Option<ClipRoot> {
    let clip = AnimClip {
        name: name.to_owned(),
        speed: 1.0,
        ..AnimClip::default()
    };
    let (step_s, steps) = root_steps(bodies, &clip, f64::from(length_s)).ok()?;
    let moves = steps.iter().any(|step| {
        step.offset.iter().any(|axis| axis.abs() >= STILL_ROOT_M)
            || step.yaw_rad.abs() >= STILL_ROOT_YAW_RAD
    });
    // A frame time is a few tens of milliseconds.
    #[allow(clippy::cast_possible_truncation)]
    let step_s = step_s as f32;
    moves.then(|| ClipRoot {
        step_s,
        places: steps
            .into_iter()
            .map(|step| (step.offset, step.yaw_rad))
            .collect(),
    })
}
