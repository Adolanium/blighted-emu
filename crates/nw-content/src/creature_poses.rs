// SPDX-License-Identifier: AGPL-3.0-or-later
//! The creature pose table (`mobs/creature-poses.bin`, made by `content-tool
//! creature-animations` with the creature animation table): where the joints that carry hit
//! volumes are in every clip a creature's fragments play.
//!
//! The file holds [`MAGIC`], the length of its index (u32 LE), the index as JSON and the samples
//! as i16 LE. A sample of one joint is its move from the bind pose in the creature's root space:
//! a quaternion and a translation ([`JOINT_VALUES`] values). Applied to a volume of the bind
//! pose it gives the volume of the animated pose. A quaternion is kept as its three smallest
//! parts: the largest follows from their length. A clip is sampled [`STEPS_PER_S`] times a
//! second and shared by every creature of its skeleton. A joint that stays still in a clip has
//! one sample, and joints with equal samples share them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nw_formats::rigid::{Rigid, quat_normalize};
use serde::{Deserialize, Serialize};

use crate::creature_animations::TagRow;
use crate::layout::write_atomic;

/// The first bytes of the file; the digits count its format.
pub const MAGIC: &[u8; 8] = b"NWPOSE05";
/// Samples of a clip per second.
pub const STEPS_PER_S: f32 = 15.0;
/// The values of one joint in one sample: the three smallest parts of its rotation and
/// translation x, y, z.
pub const JOINT_VALUES: usize = 6;
/// The rotation values of a sample.
const ROTATION_VALUES: usize = 3;
/// A rotation part of 1. Each of the three smallest parts of a unit quaternion is at most
/// 1 / sqrt(2), so it takes 15 bits and the low bit of its value holds a bit of the place of the
/// largest part.
const ROTATION_ONE: f32 = 16_383.0 * std::f32::consts::SQRT_2;
/// The metres of one translation value: a root move of up to 65 m.
const TRANSLATION_STEP_M: f32 = 0.002;
/// Bytes of the index length.
const LENGTH_BYTES: usize = 4;
/// Bytes of one value.
const VALUE_BYTES: usize = 2;
const MS_PER_S: f32 = 1_000.0;
const MILLI: f32 = 1_000.0;

/// A bad pose table file.
#[derive(Debug, thiserror::Error)]
pub enum CreaturePosesError {
    /// The file cannot be read or written.
    #[error(
        "creature pose table {path}: {source} (make it again: content-tool creature-animations)"
    )]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is of another format.
    #[error(
        "creature pose table: not a table of this build (make it again: content-tool \
         creature-animations)"
    )]
    Format,
    /// The index does not read or write.
    #[error("creature pose table: {0} (make it again: content-tool creature-animations)")]
    Json(#[from] serde_json::Error),
}

/// The samples of one joint in one clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct PoseCurve(
    /// Its first sample, counted in samples of [`JOINT_VALUES`] values.
    pub u32,
    /// The joint moves in the clip: a sample each step, else one for all.
    pub bool,
);

/// One sampled clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct PoseTrack {
    /// Its samples: one each step, and one at its end.
    pub steps: u32,
    /// The samples of each joint.
    pub joints: Vec<PoseCurve>,
    /// Its length.
    pub duration_ms: u32,
}

/// One clip a clip name can play: a `.caf` itself, or one example of a blend space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct PoseChoice {
    /// Its track.
    pub track: u32,
    /// How fast its root goes over the ground, mm/s.
    pub pace_mm_s: u32,
}

/// One clip of the first animation layer of a fragment option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct PoseClip {
    /// When it starts, after the fragment starts.
    pub start_ms: u32,
    /// The point of the clip it starts at.
    pub from_ms: u32,
    /// Its speed, thousandths.
    pub speed_milli: u32,
    /// It plays in a loop.
    pub looped: bool,
    /// The clips it can play; none when it was not read.
    pub choices: Vec<PoseChoice>,
}

/// The bits of the tag state that one tag of an entry needs: the byte, the mask of its group and
/// the value in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct TagNeed(pub u8, pub u8, pub u8);

impl TagNeed {
    /// The bits of the tag of row `[byte, shift, value]` among the tag rows `rows` of its
    /// definition: a group holds the values 1 to the count of its tags.
    pub fn of([byte, shift, value]: TagRow, rows: impl Iterator<Item = TagRow>) -> Self {
        let most = rows
            .filter(|row| row[0] == byte && row[1] == shift)
            .map(|row| row[2])
            .fold(value, u8::max);
        let mask = u8::MAX >> most.leading_zeros();
        Self(byte, mask << shift, value << shift)
    }

    fn holds(self, state: &[u8]) -> bool {
        let Self(byte, mask, bits) = self;
        state
            .get(usize::from(byte))
            .is_some_and(|value| value & mask == bits)
    }
}

/// One entry of a fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct PoseEntry {
    /// The tags it needs.
    pub needs: Vec<TagNeed>,
    /// Its clips, as a place in [`PoseIndex::clips`]; `None` for an entry without one.
    pub clips: Option<u32>,
}

/// The clips ([`PoseEntry::clips`]) of the option of `entries` that an entry of last byte `tail`
/// plays for the tag state `tags`: Mannequin picks among the entries whose every tag is on, those
/// with the most tags.
fn option_for(entries: &[PoseEntry], tail: u8, tags: &[u8]) -> Option<u32> {
    let fits = |entry: &&PoseEntry| entry.needs.iter().all(|need| need.holds(tags));
    let most = entries
        .iter()
        .filter(fits)
        .map(|entry| entry.needs.len())
        .max()?;
    let options = || {
        entries
            .iter()
            .filter(fits)
            .filter(|entry| entry.needs.len() == most)
    };
    let option = usize::from(tail).checked_rem(options().count())?;
    options().nth(option)?.clips
}

/// The fragments that creatures of one skeleton, database and tag definition play.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoseSet {
    /// The fragments (numbers in the controller definitions) that stand in for one without a
    /// clip, the first that has one.
    pub fallbacks: Vec<u16>,
    /// The entries of each fragment number, as a place in [`PoseIndex::entries`].
    pub fragments: BTreeMap<u16, u32>,
}

/// The pose data of one creature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PosedCreature {
    /// The creature slice asset, hex.
    pub asset: String,
    /// Its set.
    pub set: u32,
    /// The joint of each of its hit volumes, as a place in the joints of a track; `None` for a
    /// volume on a joint its skeleton does not have, which stays at the root.
    pub joints: Vec<Option<u16>>,
}

/// The index of the table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoseIndex {
    /// The sampled clips.
    pub tracks: Vec<PoseTrack>,
    /// The clip lists of the entries: many entries play the same one.
    pub clips: Vec<Vec<PoseClip>>,
    /// The entry lists of the fragments, each in file order: many sets share one.
    pub entries: Vec<Vec<PoseEntry>>,
    /// The fragment sets.
    pub sets: Vec<PoseSet>,
    /// The creatures.
    pub creatures: Vec<PosedCreature>,
}

/// The pose table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoseTable {
    /// Its index.
    pub index: PoseIndex,
    /// The samples of every track.
    pub values: Vec<i16>,
}

impl PoseTable {
    /// The longest translation of each joint of each track, m.
    fn track_moves_m(&self) -> Vec<Vec<f32>> {
        let joint_m = |track: &PoseTrack, &PoseCurve(at, moves): &PoseCurve| {
            let at = at as usize * JOINT_VALUES;
            let samples = if moves { track.steps as usize } else { 1 };
            self.values
                .get(at..at + samples * JOINT_VALUES)
                .unwrap_or_default()
                .chunks_exact(JOINT_VALUES)
                .map(|values| {
                    let [x, y, z] = moved(values).translation;
                    (x * x + y * y + z * z).sqrt()
                })
                .fold(0.0, f32::max)
        };
        let track_m = |track: &PoseTrack| {
            let joints = track.joints.iter();
            joints.map(|curve| joint_m(track, curve)).collect()
        };
        self.index.tracks.iter().map(track_m).collect()
    }

    /// The longest of `track_moves_m` over the clips of creature `creature` and the joints of its
    /// hit volumes, m.
    fn farthest_move_m(&self, creature: usize, track_moves_m: &[Vec<f32>]) -> f32 {
        let index = &self.index;
        let creature = &index.creatures[creature];
        index.sets[creature.set as usize]
            .fragments
            .values()
            .filter_map(|&entries| index.entries.get(entries as usize))
            .flatten()
            .filter_map(|entry| index.clips.get(entry.clips? as usize))
            .flatten()
            .flat_map(|clip| &clip.choices)
            .filter_map(|choice| track_moves_m.get(choice.track as usize))
            .flat_map(|joints| {
                let of_volumes = creature.joints.iter().flatten();
                of_volumes.filter_map(|&joint| joints.get(usize::from(joint)))
            })
            .copied()
            .fold(0.0, f32::max)
    }
}

/// The sample values of the move `delta`.
pub fn sample_values(delta: &Rigid) -> [i16; JOINT_VALUES] {
    // A float cast to i16 saturates at its ends.
    #[allow(clippy::cast_possible_truncation)]
    let whole = |value: f32| value.round() as i16;
    let rotation = delta.rotation;
    let largest = (1..rotation.len()).fold(0, |at, i| {
        if rotation[i].abs() > rotation[at].abs() {
            i
        } else {
            at
        }
    });
    // a quaternion and its negation are one rotation: keep the one with a positive largest part
    let sign = 1.0_f32.copysign(rotation[largest]);
    let mut values = [0; JOINT_VALUES];
    let kept = (0..rotation.len()).filter(|&i| i != largest);
    for (place, i) in kept.enumerate() {
        let bit = i16::from((largest >> place) & 1 == 1);
        values[place] = whole(sign * rotation[i] * ROTATION_ONE) * 2 + bit;
    }
    for (value, metres) in values[ROTATION_VALUES..].iter_mut().zip(delta.translation) {
        *value = whole(metres / TRANSLATION_STEP_M);
    }
    values
}

/// The move of the sample values `values`.
fn moved(values: &[i16]) -> Rigid {
    let largest = usize::from(values[0] & 1 != 0) | usize::from(values[1] & 1 != 0) << 1;
    let kept: [f32; ROTATION_VALUES] =
        std::array::from_fn(|i| f32::from(values[i] >> 1) / ROTATION_ONE);
    let rest = kept.iter().map(|part| part * part).sum::<f32>();
    let mut kept = kept.into_iter();
    let rotation = std::array::from_fn(|i| {
        if i == largest {
            (1.0 - rest).max(0.0).sqrt()
        } else {
            kept.next().unwrap_or_default()
        }
    });
    Rigid {
        rotation: quat_normalize(rotation),
        translation: std::array::from_fn(|i| {
            f32::from(values[ROTATION_VALUES + i]) * TRANSLATION_STEP_M
        }),
    }
}

/// The time of sample `step` of a clip of `duration_s`.
pub fn step_time_s(step: u32, duration_s: f32) -> f32 {
    // A clip holds some hundred samples.
    #[allow(clippy::cast_precision_loss)]
    let time_s = step as f32 / STEPS_PER_S;
    time_s.min(duration_s)
}

/// The samples a clip of `duration_s` has: one each step, and one at its end.
pub fn step_count(duration_s: f32) -> u32 {
    // A clip holds some hundred samples.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = (duration_s.max(0.0) * STEPS_PER_S).ceil() as u32;
    steps + 1
}

fn seconds(ms: u32) -> f32 {
    // A clip is seconds long.
    #[allow(clippy::cast_precision_loss)]
    let ms = ms as f32;
    ms / MS_PER_S
}

impl PoseTable {
    /// The bytes of the file.
    ///
    /// # Errors
    ///
    /// Returns [`CreaturePosesError::Json`] when the index does not serialize.
    pub fn bytes(&self) -> Result<Vec<u8>, CreaturePosesError> {
        let index = serde_json::to_vec(&self.index)?;
        let length = u32::try_from(index.len()).map_err(|_| CreaturePosesError::Format)?;
        let mut bytes =
            Vec::with_capacity(MAGIC.len() + LENGTH_BYTES + index.len() + self.values.len() * 2);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(&index);
        bytes.extend(self.values.iter().flat_map(|value| value.to_le_bytes()));
        Ok(bytes)
    }

    /// The table of the file bytes `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`CreaturePosesError`] when they are not a table of this format.
    pub fn parse(bytes: &[u8]) -> Result<Self, CreaturePosesError> {
        let rest = bytes
            .strip_prefix(MAGIC.as_slice())
            .ok_or(CreaturePosesError::Format)?;
        let (length, rest) = rest
            .split_first_chunk::<LENGTH_BYTES>()
            .ok_or(CreaturePosesError::Format)?;
        let length = u32::from_le_bytes(*length) as usize;
        let (index, values) = rest
            .split_at_checked(length)
            .ok_or(CreaturePosesError::Format)?;
        let index: PoseIndex = serde_json::from_slice(index)?;
        let values: Vec<i16> = values
            .chunks_exact(VALUE_BYTES)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let whole = index.tracks.iter().all(|track| {
            track.steps > 0
                && track.joints.iter().all(|&PoseCurve(at, moves)| {
                    let samples = if moves { u64::from(track.steps) } else { 1 };
                    (u64::from(at) + samples) * JOINT_VALUES as u64 <= values.len() as u64
                })
        });
        let entries_known = index.entries.iter().flatten().all(|entry| {
            entry
                .clips
                .is_none_or(|clips| (clips as usize) < index.clips.len())
        });
        let known = entries_known
            && index.sets.iter().all(|set| {
                set.fragments
                    .values()
                    .all(|&entries| (entries as usize) < index.entries.len())
            })
            && index
                .creatures
                .iter()
                .all(|creature| (creature.set as usize) < index.sets.len());
        if !whole || !known {
            return Err(CreaturePosesError::Format);
        }
        Ok(Self { index, values })
    }

    /// Writes the table at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CreaturePosesError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), CreaturePosesError> {
        write_atomic(path, &self.bytes()?).map_err(|source| CreaturePosesError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Reads the table at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CreaturePosesError`] when the file is missing or bad.
    pub fn load(path: &Path) -> Result<Self, CreaturePosesError> {
        let bytes = std::fs::read(path).map_err(|source| CreaturePosesError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&bytes)
    }
}

/// The pose data of one creature in its table.
#[derive(Clone, PartialEq, Eq)]
pub struct CreaturePose {
    table: Arc<PoseTable>,
    creature: usize,
    farthest_move_mm: u32,
}

// the table is tens of megabytes: a print names the creature only
impl std::fmt::Debug for CreaturePose {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CreaturePose")
            .field("asset", &self.table.index.creatures[self.creature].asset)
            .finish_non_exhaustive()
    }
}

impl CreaturePose {
    /// Every creature of `table` with its slice asset (hex).
    pub fn of_table(table: PoseTable) -> impl Iterator<Item = (String, Self)> {
        let track_moves_m = table.track_moves_m();
        let table = Arc::new(table);
        (0..table.index.creatures.len()).map(move |creature| {
            // a move of some metres, rounded up
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let farthest_move_mm =
                (table.farthest_move_m(creature, &track_moves_m) * MILLI).ceil() as u32;
            let asset = table.index.creatures[creature].asset.clone();
            (
                asset,
                Self {
                    table: Arc::clone(&table),
                    creature,
                    farthest_move_mm,
                },
            )
        })
    }

    /// The longest translation of a hit volume in any sample of the creature's clips, m: no pose
    /// takes a part farther from the root than its reach at rest and this.
    pub fn farthest_move_m(&self) -> f32 {
        // some thousand millimetres are exact in an f32
        #[allow(clippy::cast_precision_loss)]
        let farthest_mm = self.farthest_move_mm as f32;
        farthest_mm / MILLI
    }

    /// The move of each hit volume from its bind pose when fragment `fragment`, of an entry of
    /// last byte `tail`, has played for `time_s` on a mob of tag state `tags` that goes
    /// `speed_mps` over the ground. A volume of no moved joint, and every volume without a clip,
    /// stays.
    pub fn moves(
        &self,
        (fragment, tail, tags): (u16, u8, &[u8]),
        time_s: f32,
        speed_mps: f32,
    ) -> Vec<Rigid> {
        let creature = &self.table.index.creatures[self.creature];
        let set = &self.table.index.sets[creature.set as usize];
        let clips = std::iter::once(fragment)
            .chain(set.fallbacks.iter().copied())
            .find_map(|number| {
                let entries = *set.fragments.get(&number)?;
                option_for(self.table.index.entries.get(entries as usize)?, tail, tags)
            })
            .and_then(|clips| self.table.index.clips.get(clips as usize));
        let sample = clips.and_then(|clips| self.sample(clips, time_s, speed_mps));
        creature
            .joints
            .iter()
            .map(|joint| {
                joint
                    .zip(sample.as_ref())
                    .and_then(|(joint, &(track, step, next, share))| {
                        let &PoseCurve(at, moves) = track.joints.get(usize::from(joint))?;
                        let joint_at = |step: u32| {
                            let step = if moves { step } else { 0 };
                            let at = (at as usize + step as usize) * JOINT_VALUES;
                            self.table.values.get(at..at + JOINT_VALUES).map(moved)
                        };
                        Some(joint_at(step)?.blend(&joint_at(next)?, share))
                    })
                    .unwrap_or(Rigid::IDENTITY)
            })
            .collect()
    }

    /// The track of the pose of `clips` at `time_s`, its two steps around that time and how far
    /// it is between them.
    fn sample(
        &self,
        clips: &[PoseClip],
        time_s: f32,
        speed_mps: f32,
    ) -> Option<(&PoseTrack, u32, u32, f32)> {
        let clip = clips
            .iter()
            .rev()
            .find(|clip| seconds(clip.start_ms) <= time_s)
            .or_else(|| clips.first())?;
        // A pace of a few metres a second in millimetres is exact in an f32.
        #[allow(clippy::cast_precision_loss)]
        let off = |choice: &PoseChoice| (choice.pace_mm_s as f32 / MILLI - speed_mps).abs();
        let choice = clip
            .choices
            .iter()
            .min_by(|one, other| off(one).total_cmp(&off(other)))?;
        let track = self.table.index.tracks.get(choice.track as usize)?;
        let duration_s = seconds(track.duration_ms);
        #[allow(clippy::cast_precision_loss)]
        let speed = clip.speed_milli as f32 / MILLI;
        let into_s = seconds(clip.from_ms) + (time_s - seconds(clip.start_ms)).max(0.0) * speed;
        let into_s = if clip.looped && duration_s > 0.0 {
            into_s % duration_s
        } else {
            into_s.clamp(0.0, duration_s)
        };
        // A clip holds some hundred samples.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = ((into_s * STEPS_PER_S) as u32).min(track.steps - 1);
        let next = (step + 1).min(track.steps - 1);
        let (from_s, to_s) = (step_time_s(step, duration_s), step_time_s(next, duration_s));
        let share = if to_s > from_s {
            ((into_s - from_s) / (to_s - from_s)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((track, step, next, share))
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::rigid::quat_about_z;

    use super::*;

    const ASSET: &str = "db96d765b50459d98c9e04adaa9c9485";
    const IDLE: u16 = 1;
    const WALK: u16 = 2;
    const NONE: u16 = 3;
    const RISE_M: f32 = 1.0;
    const DURATION_MS: u32 = 1_000;
    const TOLERANCE_M: f32 = 0.01;
    const ALERTED: TagNeed = TagNeed(0, 0x20, 0x20);

    /// A table of one creature with one joint and one volume off it: clip 0 lifts the joint by
    /// up to [`RISE_M`] over its second, clip 1 holds it turned.
    fn table() -> PoseTable {
        let duration_s = seconds(DURATION_MS);
        let steps = step_count(duration_s);
        let mut values: Vec<i16> = (0..steps)
            .flat_map(|step| {
                sample_values(&Rigid {
                    translation: [0.0, 0.0, RISE_M * step_time_s(step, duration_s)],
                    ..Rigid::IDENTITY
                })
            })
            .collect();
        let turned = steps;
        values.extend(sample_values(&Rigid {
            rotation: quat_about_z(std::f32::consts::FRAC_PI_2),
            translation: [0.0; 3],
        }));
        let track = |curve, steps, duration_ms| PoseTrack {
            steps,
            joints: vec![curve],
            duration_ms,
        };
        let clip = |choices, looped| PoseClip {
            start_ms: 0,
            from_ms: 0,
            speed_milli: 1_000,
            looped,
            choices,
        };
        let choice = |track, pace_mm_s| PoseChoice { track, pace_mm_s };
        let entry = |needs: &[TagNeed], clips| PoseEntry {
            needs: needs.to_vec(),
            clips: Some(clips),
        };
        PoseTable {
            index: PoseIndex {
                tracks: vec![
                    track(PoseCurve(0, true), steps, DURATION_MS),
                    // still through its second: one sample
                    track(PoseCurve(turned, false), steps, DURATION_MS),
                ],
                clips: vec![
                    vec![clip(vec![choice(0, 0)], false)],
                    vec![clip(vec![choice(1, 0)], false)],
                    vec![clip(vec![choice(0, 0), choice(1, 3_000)], true)],
                ],
                entries: vec![
                    vec![entry(&[], 0), entry(&[ALERTED], 1)],
                    vec![entry(&[], 2)],
                ],
                sets: vec![PoseSet {
                    fallbacks: vec![IDLE],
                    fragments: BTreeMap::from([(IDLE, 0), (WALK, 1)]),
                }],
                creatures: vec![PosedCreature {
                    asset: ASSET.to_owned(),
                    set: 0,
                    joints: vec![Some(0), None],
                }],
            },
            values,
        }
    }

    fn height(moves: &[Rigid]) -> f32 {
        moves[0].translation[2]
    }

    #[test]
    fn a_pose_follows_the_clip_time_the_pace_and_the_fallback() {
        let (asset, pose) = CreaturePose::of_table(table()).next().expect("a creature");
        assert_eq!(asset, ASSET);
        assert!((pose.farthest_move_m() - RISE_M).abs() < TOLERANCE_M);
        let at = |fragment, time_s, speed| pose.moves((fragment, 0, &[0]), time_s, speed);
        let in_a_fight = pose.moves((IDLE, 0, &[ALERTED.2]), 0.53, 0.0);
        assert!(
            height(&in_a_fight).abs() < TOLERANCE_M,
            "the entry of the fight's tag, not the idle one"
        );
        assert!(
            (height(&at(IDLE, 0.53, 0.0)) - 0.53).abs() < TOLERANCE_M,
            "between steps"
        );
        assert!(
            (height(&at(IDLE, 9.0, 0.0)) - RISE_M).abs() < TOLERANCE_M,
            "held at its end"
        );
        assert!(
            (height(&at(WALK, 1.25, 0.0)) - 0.25).abs() < TOLERANCE_M,
            "a loop"
        );
        assert!(
            (height(&at(NONE, 0.5, 0.0)) - 0.5).abs() < TOLERANCE_M,
            "the fallback"
        );
        let fast = at(WALK, 0.5, 2.5);
        assert!(
            height(&fast).abs() < TOLERANCE_M,
            "the clip of the nearer pace"
        );
        assert!((fast[0].rotation[2] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        assert_eq!(fast[1], Rigid::IDENTITY, "a volume of a lost joint stays");
    }

    #[test]
    fn a_sample_keeps_its_move() {
        const LEVER_M: f32 = 3.0;
        const MILLIMETRE_M: f32 = 0.001;
        let turns = [
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.5, 0.5, 0.5],
            [-0.1, 0.9, 0.3, -0.2],
            [0.6, -0.1, -0.7, 0.1],
            [0.2, 0.3, -0.9, -0.1],
        ];
        for turn in turns {
            let delta = Rigid {
                rotation: quat_normalize(turn),
                translation: [1.2345, -0.5, 7.0],
            };
            let kept = moved(&sample_values(&delta));
            for axis in 0..3 {
                let point = std::array::from_fn(|i| if i == axis { LEVER_M } else { 0.0 });
                let (was, is) = (delta.apply(point), kept.apply(point));
                let off_m = (0..3).map(|i| (was[i] - is[i]).powi(2)).sum::<f32>().sqrt();
                assert!(off_m < 2.0 * MILLIMETRE_M, "{turn:?}: {off_m}");
            }
        }
    }

    #[test]
    fn a_tag_of_a_group_needs_the_bits_of_its_group() {
        let group = [[1, 2, 1], [1, 2, 2], [1, 2, 3], [1, 4, 1]];
        let need = TagNeed::of([1, 2, 1], group.into_iter());
        assert_eq!(need, TagNeed(1, 0b1100, 0b0100));
        assert!(need.holds(&[0, 0b1_0100]));
        assert!(!need.holds(&[0, 0b1100]), "another tag of the group");
    }

    #[test]
    fn the_file_reads_back_and_another_format_is_refused() {
        let table = table();
        let bytes = table.bytes().expect("bytes");
        assert_eq!(PoseTable::parse(&bytes).expect("table"), table);
        let mut old = bytes.clone();
        old[MAGIC.len() - 1] = b'0';
        assert!(matches!(
            PoseTable::parse(&old),
            Err(CreaturePosesError::Format)
        ));
        assert!(matches!(
            PoseTable::parse(&bytes[..bytes.len() - VALUE_BYTES]),
            Err(CreaturePosesError::Format)
        ));
    }
}
