// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pose table of the creatures with hit volumes ([`nw_content::creature_poses`]): every clip
//! of the first animation layer of their fragments, sampled on the joints that carry volumes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;

use nw_content::creature_animations::TagRow;
use nw_content::creature_poses::{
    JOINT_VALUES, PoseChoice, PoseClip, PoseCurve, PoseEntry, PoseSet, PoseTable, PoseTrack,
    PosedCreature, TagNeed, sample_values, step_count, step_time_s,
};
use nw_formats::caf::Caf;
use nw_formats::mannequin::{AnimClip, AnimDatabase, Fragment};
use nw_formats::skeleton::Skeleton;

use crate::ai_data::{ClipBytes, ClipLengths, straight_members, timed_layer};

/// The layer whose clip the body plays: the client takes a fragment's first animation layer
/// (`FUN_146d86ce0`).
const BODY_LAYER: usize = 0;
/// The fragments that stand in for one without a clip, the first that has one.
const FALLBACK_FRAGMENTS: [&str; 2] = ["Combat_Idle", "Idle"];
/// How deep a combined blend space names blend spaces.
const BLEND_DEPTH: usize = 3;
/// The joints whose track moves a clip's creature over the ground: the root, else its child.
const ROOT_JOINTS: usize = 2;
const MS_PER_S: f64 = 1_000.0;
const MILLI: f64 = 1_000.0;

/// A creature with hit volumes, as the pose table needs it.
pub(crate) struct PosedSlice<'a> {
    /// Its slice asset, hex.
    pub asset: String,
    /// The path of its character definition and that character's skeleton.
    pub character: (&'a str, &'a Skeleton),
    /// The path of its animation database and the database.
    pub database: Option<(&'a str, &'a AnimDatabase)>,
    /// The bits of each tag of its tag definition.
    pub tags: BTreeMap<String, TagRow>,
    /// Its fragments, in the order of their numbers.
    pub fragments: &'a [String],
    /// The bone of each of its hit volumes.
    pub bones: Vec<&'a str>,
}

/// The pose table of `slices`, with the animation files `clips` and their `lengths`.
pub(crate) fn pose_table(
    slices: &[PosedSlice<'_>],
    clips: &HashMap<String, ClipBytes>,
    lengths: &ClipLengths,
) -> PoseTable {
    // the joints of a skeleton that any of its creatures has a volume on
    let mut joints: HashMap<&str, BTreeSet<usize>> = HashMap::new();
    for slice in slices {
        let (character, skeleton) = slice.character;
        joints
            .entry(character)
            .or_default()
            .extend(slice.bones.iter().filter_map(|bone| skeleton.joint(bone)));
    }
    let mut builder = Builder {
        clips,
        lengths,
        table: PoseTable::default(),
        tracks: HashMap::new(),
        curves: HashMap::new(),
        track_places: HashMap::new(),
        clip_places: HashMap::new(),
        entry_places: HashMap::new(),
    };
    let mut sets = HashMap::new();
    for slice in slices {
        let (character, skeleton) = slice.character;
        let sampled: Vec<usize> = joints[character].iter().copied().collect();
        let key = (
            character,
            slice.database.map(|(path, _)| path),
            slice.tags.clone(),
            slice.fragments,
        );
        let set = *sets.entry(key).or_insert_with(|| {
            let set = builder.set(slice, &sampled);
            builder.table.index.sets.push(set);
            builder.table.index.sets.len() - 1
        });
        let joints = slice
            .bones
            .iter()
            .map(|bone| {
                let joint = skeleton.joint(bone)?;
                u16::try_from(sampled.binary_search(&joint).ok()?).ok()
            })
            .collect();
        builder.table.index.creatures.push(PosedCreature {
            asset: slice.asset.clone(),
            set: u32::try_from(set).unwrap_or(u32::MAX),
            joints,
        });
    }
    builder.table
}

/// A sampled track and the pace of its root, by character and clip name.
type Tracks<'a> = HashMap<(&'a str, String), Option<PoseChoice>>;

/// The place of each value of a list of the table: equal values are kept once. Many characters
/// sample a clip to the same track, and many sets play the same entries.
type Places<T> = HashMap<T, u32>;

/// The place of `value` in `list`, added to it when it has none yet.
fn place_of<T: Clone + Eq + Hash>(
    list: &mut Vec<T>,
    places: &mut Places<T>,
    value: T,
) -> Option<u32> {
    if let Some(&place) = places.get(&value) {
        return Some(place);
    }
    let place = u32::try_from(list.len()).ok()?;
    list.push(value.clone());
    places.insert(value, place);
    Some(place)
}

struct Builder<'a> {
    clips: &'a HashMap<String, ClipBytes>,
    lengths: &'a ClipLengths,
    table: PoseTable,
    tracks: Tracks<'a>,
    curves: Curves,
    track_places: Places<PoseTrack>,
    clip_places: Places<Vec<PoseClip>>,
    entry_places: Places<Vec<PoseEntry>>,
}

/// The first sample of each run of samples in the table.
type Curves = HashMap<Vec<i16>, u32>;

/// Keeps the samples `column` of one joint in `values`: one sample of a joint that stays still,
/// and equal runs once.
fn keep_curve(
    values: &mut Vec<i16>,
    curves: &mut Curves,
    mut column: Vec<i16>,
) -> Option<PoseCurve> {
    let moves = column
        .chunks_exact(JOINT_VALUES)
        .any(|sample| sample != &column[..JOINT_VALUES]);
    if !moves {
        column.truncate(JOINT_VALUES);
    }
    if let Some(&at) = curves.get(&column) {
        return Some(PoseCurve(at, moves));
    }
    let at = u32::try_from(values.len() / JOINT_VALUES).ok()?;
    values.extend_from_slice(&column);
    curves.insert(column, at);
    Some(PoseCurve(at, moves))
}

impl<'a> Builder<'a> {
    fn set(&mut self, slice: &PosedSlice<'a>, joints: &[usize]) -> PoseSet {
        let numbered = |name: &str| {
            let index = slice
                .fragments
                .iter()
                .position(|known| known.eq_ignore_ascii_case(name))?;
            u16::try_from(index + 1).ok()
        };
        let fallbacks = FALLBACK_FRAGMENTS
            .iter()
            .filter_map(|name| numbered(name))
            .collect();
        let mut fragments = BTreeMap::new();
        if let Some((_, database)) = slice.database {
            let need = |tag: &String| {
                let row = slice
                    .tags
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(tag))?;
                Some(TagNeed::of(*row.1, slice.tags.values().copied()))
            };
            for (number, name) in (1_u16..).zip(slice.fragments) {
                // an entry with a tag the definition does not have never plays
                let entries: Vec<PoseEntry> = database
                    .entries(name)
                    .filter_map(|fragment| {
                        let needs = fragment.tags.iter().map(need).collect::<Option<_>>()?;
                        let clips =
                            self.option(slice.character, joints, fragment)
                                .and_then(|clips| {
                                    let index = &mut self.table.index;
                                    place_of(&mut index.clips, &mut self.clip_places, clips)
                                });
                        Some(PoseEntry { needs, clips })
                    })
                    .collect();
                if entries.iter().any(|entry| entry.clips.is_some()) {
                    let index = &mut self.table.index;
                    if let Some(place) =
                        place_of(&mut index.entries, &mut self.entry_places, entries)
                    {
                        fragments.insert(number, place);
                    }
                }
            }
        }
        PoseSet {
            fallbacks,
            fragments,
        }
    }

    /// The clips of the body layer of `fragment`; only the first when the later ones have no
    /// start.
    fn option(
        &mut self,
        character: (&'a str, &Skeleton),
        joints: &[usize],
        fragment: &Fragment,
    ) -> Option<Vec<PoseClip>> {
        let layer = timed_layer(fragment, BODY_LAYER, self.lengths);
        let shown = |clip: &&AnimClip| !clip.name.is_empty() && clip.weight > 0.0;
        let kept = if layer.awaits_clip_lengths {
            1
        } else {
            usize::MAX
        };
        let clips: Vec<PoseClip> = layer
            .anim_layers
            .first()?
            .iter()
            .filter(shown)
            .take(kept)
            .map(|clip| self.clip(character, joints, clip))
            .collect();
        (!clips.is_empty()).then_some(clips)
    }

    fn clip(
        &mut self,
        character: (&'a str, &Skeleton),
        joints: &[usize],
        clip: &AnimClip,
    ) -> PoseClip {
        let (names, blended) = self.leaves(&clip.name.to_lowercase(), 0);
        let choices = names
            .into_iter()
            .filter_map(|name| self.track(character, joints, name))
            .collect();
        // times and speeds of a clip are seconds and small factors
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let thousandths = |value: f64, unit: f64| (value * unit).round().max(0.0) as u32;
        PoseClip {
            start_ms: thousandths(clip.start_s, MS_PER_S),
            from_ms: thousandths(clip.anim_start_s(), MS_PER_S),
            speed_milli: thousandths(clip.speed, MILLI),
            // the cycle of a blend space runs on
            looped: clip.looped || blended,
            choices,
        }
    }

    /// The `.caf` clips that the clip name `name` plays for a mob that goes straight ahead, and
    /// whether it names a blend space.
    fn leaves(&self, name: &str, depth: usize) -> (Vec<String>, bool) {
        let Some(Ok(bytes)) = self.clips.get(name) else {
            return (Vec::new(), false);
        };
        if Caf::parse(bytes).is_ok() {
            return (vec![name.to_owned()], false);
        }
        let members = std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| straight_members(text).ok())
            .unwrap_or_default();
        let leaves = members
            .iter()
            .filter(|_| depth < BLEND_DEPTH)
            .flat_map(|member| self.leaves(member, depth + 1).0)
            .collect();
        (leaves, true)
    }

    fn track(
        &mut self,
        (character, skeleton): (&'a str, &Skeleton),
        joints: &[usize],
        name: String,
    ) -> Option<PoseChoice> {
        if let Some(known) = self.tracks.get(&(character, name.clone())) {
            return *known;
        }
        let choice = self
            .clips
            .get(&name)
            .and_then(|bytes| Caf::parse(bytes.as_ref().ok()?).ok())
            .and_then(|caf| self.sample(skeleton, joints, &caf));
        self.tracks.insert((character, name), choice);
        choice
    }

    /// Adds the samples of `caf` on `joints` of `skeleton`, each as its move from the bind pose
    /// relative to the root joint.
    fn sample(&mut self, skeleton: &Skeleton, joints: &[usize], caf: &Caf) -> Option<PoseChoice> {
        let duration_s = caf.duration_s().max(0.0);
        let steps = step_count(duration_s);
        let mut columns = vec![Vec::new(); joints.len()];
        for step in 0..steps {
            let pose = skeleton.pose(caf, caf.frame_at(step_time_s(step, duration_s)));
            let from_root = pose.first()?.inverse();
            for (&joint, column) in joints.iter().zip(&mut columns) {
                let delta = from_root
                    .then_local(&pose[joint])
                    .then_local(&skeleton.bind_from_root(joint).inverse());
                column.extend(sample_values(&delta));
            }
        }
        let moving = skeleton.joints.iter().take(ROOT_JOINTS).position(|joint| {
            caf.tracks
                .get(&joint.controller_id)
                .is_some_and(|track| !track.positions.is_empty())
        });
        let pace_mm_s = moving.filter(|_| duration_s > 0.0).map_or(0, |joint| {
            let place = |seconds| skeleton.pose(caf, caf.frame_at(seconds))[joint].translation;
            let (from, to) = (place(0.0), place(duration_s));
            let pace = (to[0] - from[0]).hypot(to[1] - from[1]) / duration_s;
            // a root goes some metres a second
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pace = (f64::from(pace) * MILLI).round() as u32;
            pace
        });
        let curves = columns
            .into_iter()
            .map(|column| keep_curve(&mut self.table.values, &mut self.curves, column))
            .collect::<Option<Vec<_>>>()?;
        let sampled = PoseTrack {
            steps,
            joints: curves,
            duration_ms: {
                // a clip is seconds long
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let ms = (f64::from(duration_s) * MS_PER_S).round() as u32;
                ms
            },
        };
        let tracks = &mut self.table.index.tracks;
        let track = place_of(tracks, &mut self.track_places, sampled)?;
        Some(PoseChoice { track, pace_mm_s })
    }
}

#[cfg(test)]
mod tests {
    use nw_content::creature_poses::CreaturePose;
    use nw_formats::rigid::Rigid;
    use nw_formats::skeleton::Joint;

    use super::*;

    const DATABASE: &str = "animations/test.adb";
    const CHARACTER: &str = "objects/test.cdf";
    const TEXT: &str = r#"<AnimDB><FragmentList><Idle><Fragment Tags=""><AnimLayer>
        <Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="Stand"/>
        </AnimLayer><AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.2"/>
        <Animation name="Upper"/></AnimLayer></Fragment></Idle></FragmentList></AnimDB>"#;

    fn joint(name: &str, parent: Option<usize>, up_m: f32) -> Joint {
        let place = |up| Rigid {
            translation: [0.0, 0.0, up],
            ..Rigid::IDENTITY
        };
        Joint {
            name: name.to_owned(),
            controller_id: 0,
            parent,
            bind_model: place(up_m),
            bind_local: place(up_m),
        }
    }

    #[test]
    fn a_still_joint_has_one_sample_and_equal_samples_are_kept_once() {
        let (still, moving) = ([1_i16; JOINT_VALUES], [2_i16; JOINT_VALUES]);
        let (mut values, mut curves) = (Vec::new(), Curves::new());
        let mut keep = |column: Vec<i16>| keep_curve(&mut values, &mut curves, column);
        assert_eq!(keep([still, still].concat()), Some(PoseCurve(0, false)));
        assert_eq!(keep([still, moving].concat()), Some(PoseCurve(1, true)));
        assert_eq!(keep([still, moving].concat()), Some(PoseCurve(1, true)));
        assert_eq!(keep([still, still].concat()), Some(PoseCurve(0, false)));
        assert_eq!(values, [still, still, moving].concat());
    }

    #[test]
    fn a_pose_set_takes_the_clips_of_the_first_animation_layer() {
        let database = AnimDatabase::parse(TEXT).expect("database");
        let skeleton = Skeleton {
            joints: vec![joint("Xform", None, 0.0), joint("Head", Some(0), 1.0)],
        };
        let fragments = ["Idle".to_owned()];
        let slice = PosedSlice {
            asset: "00".repeat(16),
            character: (CHARACTER, &skeleton),
            database: Some((DATABASE, &database)),
            tags: BTreeMap::new(),
            fragments: &fragments,
            bones: vec!["head", "Tail"],
        };
        let lengths = ClipLengths::resolved(&HashMap::new());
        let table = pose_table(&[slice], &HashMap::new(), &lengths);
        assert_eq!(table.index.creatures[0].joints, vec![Some(0), None]);
        let options = &table.index.entries[table.index.sets[0].fragments[&1] as usize];
        let clips = &table.index.clips[options[0].clips.expect("clips") as usize];
        assert_eq!(clips.len(), 1, "one clip: the upper body layer is left out");
        assert_eq!(table.index.sets[0].fallbacks, vec![1]);
        let pose = CreaturePose::of_table(table).next().expect("a creature").1;
        assert_eq!(
            pose.moves((1, 0, &[]), 0.5, 0.0),
            vec![Rigid::IDENTITY; 2],
            "no clip file: the bind pose"
        );
    }
}
