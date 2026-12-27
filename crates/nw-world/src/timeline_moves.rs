// SPDX-License-Identifier: AGPL-3.0-or-later
//! the moves of a timeline asset: the clips that move and turn the entity of their layer.
//!
//! Observed (build 25810808, `FUN_145bf3c10` plays a clip, `FUN_145c5b240` reads a curve): the
//! time of a key counts from the start of its clip, an axis with no key is 0 when its curve has
//! a key on another axis, a curve with no key leaves the entity as it is, and a clip of mode
//! `Relative` starts from where the entity is. a clip that ended leaves its last place, one with
//! `RewindOnFinish` its first (`FUN_145c7c900`).

use nw_formats::objectstream::{Element, UUID_SIZE, lowercase_crc32};
use nw_formats::rigid::{Quat, Vec3, quat_from_euler_deg, quat_mul};

use crate::level_script::{
    CLIP_END_NAME, CLIP_START_NAME, TIMELINE_CLIPS_NAME, TIMELINE_LAYERS_NAME, Transform, find,
};

const AXES: usize = 3;
/// `TransformMode` `Relative` (`FUN_145cbfea0`)
const RELATIVE: u32 = 1;
/// `IncomingType` of a key (`FUN_145ca8530`): the way to it holds the value before it, or bends
const STEP: u32 = 1;
const BEZIER: u32 = 3;
/// halvings to find the place on a bent way at a time
const HALVINGS: usize = 40;
/// how deep the times and the keys lie under a clip
const CLIP_DEPTH: usize = 3;

/// a key of a curve: `IncomingType`, its time (s from the clip's start) and value, and the
/// handles before and after it (time, value)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Key {
    incoming: u32,
    at: [f32; 2],
    before: [f32; 2],
    after: [f32; 2],
}

/// the value of a cubic with the points `points` at `share`
fn cubic(points: [f32; 4], share: f32) -> f32 {
    let rest = 1.0 - share;
    rest * rest * rest * points[0]
        + 3.0 * rest * rest * share * points[1]
        + 3.0 * rest * share * share * points[2]
        + share * share * share * points[3]
}

impl Key {
    fn read(element: &Element) -> Option<Self> {
        let float = |name: &str| element.child(lowercase_crc32(name))?.as_f32().ok();
        Some(Self {
            incoming: number(element, "IncomingType"),
            at: [float("Time")?, float("Value")?],
            before: [float("IncomingHandleX")?, float("IncomingHandleY")?],
            after: [float("OutgoingHandleX")?, float("OutgoingHandleY")?],
        })
    }

    /// the value at `at_s` on the way to `next`
    fn toward(&self, next: &Self, at_s: f32) -> f32 {
        let line = |axis: usize| {
            [
                self.at[axis],
                self.at[axis] + self.after[axis],
                next.at[axis] + next.before[axis],
                next.at[axis],
            ]
        };
        match next.incoming {
            STEP => self.at[1],
            BEZIER => {
                let (mut low, mut high) = (0.0_f32, 1.0_f32);
                for _ in 0..HALVINGS {
                    let middle = f32::midpoint(low, high);
                    if cubic(line(0), middle) < at_s {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                cubic(line(1), low)
            }
            _ => {
                let share = (at_s - self.at[0]) / (next.at[0] - self.at[0]);
                self.at[1] + (next.at[1] - self.at[1]) * share
            }
        }
    }
}

/// a curve: the keys of its three axes by time
#[derive(Debug, Clone, Default, PartialEq)]
struct Curve([Vec<Key>; AXES]);

impl Curve {
    fn read(clip: &Element, name: &str) -> Self {
        let axes = clip
            .child(lowercase_crc32(name))
            .and_then(|curve| curve.child(lowercase_crc32("Axes")))
            .map_or(&[][..], |axes| axes.children.as_slice());
        Self(std::array::from_fn(|axis| {
            axes.get(axis)
                .and_then(|axis| axis.child(lowercase_crc32("Keyframes")))
                .map(|keys| keys.children.iter().filter_map(Key::read).collect())
                .unwrap_or_default()
        }))
    }

    /// its value at `at_s`; `None` without a key
    fn at(&self, at_s: f32) -> Option<Vec3> {
        let axis = |keys: &Vec<Key>| {
            let after = keys.iter().position(|key| key.at[0] > at_s);
            Some(match after {
                Some(0) => keys.first()?.at[1],
                Some(next) => keys[next - 1].toward(&keys[next], at_s),
                None => keys.last()?.at[1],
            })
        };
        let values = self.0.each_ref().map(axis);
        values
            .iter()
            .any(Option::is_some)
            .then(|| values.map(Option::unwrap_or_default))
    }
}

/// a clip that moves its entity: seconds on the timeline
#[derive(Debug, Clone, PartialEq)]
pub struct MoveClip {
    /// its start
    pub start_s: f32,
    /// its end
    pub end_s: f32,
    relative: bool,
    rewinds: bool,
    translation: Curve,
    rotation: Curve,
}

/// the turn of the angles `degrees` about x, y and z. Inferred: the order, which counts for a turn
/// about more than one axis only. no clip of a spell slice turns a damage volume so
fn turned(degrees: Vec3) -> Quat {
    let [x, y, z] = degrees;
    let about = |x: f32, y: f32, z: f32| quat_from_euler_deg([x, y, z]);
    quat_mul(
        about(0.0, 0.0, z),
        quat_mul(about(0.0, y, 0.0), about(x, 0.0, 0.0)),
    )
}

impl MoveClip {
    /// the place of its entity, which stood at `rest` in its parent, `at_s` seconds on the
    /// timeline (not before its start)
    pub fn place_at(&self, rest: &Transform, at_s: f32) -> Transform {
        let into_s = match at_s {
            ended if ended >= self.end_s && self.rewinds => 0.0,
            _ => at_s.min(self.end_s) - self.start_s,
        };
        let mut place = *rest;
        if let Some(moved) = self.translation.at(into_s) {
            for (own, moved) in place.translation.iter_mut().zip(moved) {
                *own = f64::from(moved) + if self.relative { *own } else { 0.0 };
            }
        }
        if let Some(degrees) = self.rotation.at(into_s) {
            let turn = Transform::placed([0.0; AXES], turned(degrees), 1.0);
            let basis = if self.relative {
                rest.then(&turn).basis
            } else {
                turn.basis
            };
            place.basis = basis;
        }
        place
    }
}

fn number(element: &Element, name: &str) -> u32 {
    element
        .child(lowercase_crc32(name))
        .and_then(|value| value.as_u32().ok())
        .unwrap_or_default()
}

fn flag(element: &Element, name: &str) -> bool {
    element
        .child(lowercase_crc32(name))
        .is_some_and(|value| value.as_bool().unwrap_or_default())
}

/// the moves of the timeline asset whose ObjectStream root is `root`: the clips of each layer that
/// has some, by its id, in order of start
pub fn timeline_moves(root: &Element) -> Vec<([u8; UUID_SIZE], Vec<MoveClip>)> {
    let layers = find(root, TIMELINE_LAYERS_NAME, CLIP_DEPTH)
        .map_or(&[][..], |layers| layers.children.as_slice());
    let moves = |layer: &Element| {
        let clips = layer.child(TIMELINE_CLIPS_NAME)?;
        let mut moves: Vec<MoveClip> = clips.children.iter().filter_map(move_clip).collect();
        moves.sort_by(|one, other| one.start_s.total_cmp(&other.start_s));
        let id = layer.child(lowercase_crc32("id"))?.value.as_slice();
        Some((id.try_into().ok()?, moves)).filter(|(_, moves)| !moves.is_empty())
    };
    layers.iter().filter_map(moves).collect()
}

/// the move of the clip entry `entry`; `None` for another clip
fn move_clip(entry: &Element) -> Option<MoveClip> {
    let clip = entry.children.first()?;
    clip.child(lowercase_crc32("TransformMode"))?;
    let time = |name: u32| find(clip, name, CLIP_DEPTH)?.as_f32().ok();
    Some(MoveClip {
        start_s: time(CLIP_START_NAME)?,
        end_s: time(CLIP_END_NAME)?,
        relative: number(clip, "TransformMode") == RELATIVE,
        rewinds: flag(clip, "RewindOnFinish"),
        translation: Curve::read(clip, "TranslationCurve"),
        rotation: Curve::read(clip, "RotationCurve"),
    })
}

/// the place of an entity that stands at `rest` and whose layer has the moves `clips`, `at_s`
/// seconds after its timeline started: each clip starts from where the one before it left
pub fn moved_place(rest: &Transform, clips: &[MoveClip], at_s: f32) -> Transform {
    clips
        .iter()
        .filter(|clip| clip.start_s <= at_s)
        .fold(*rest, |place, clip| clip.place_at(&place, at_s))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER: [u8; UUID_SIZE] = [7; UUID_SIZE];

    fn value(name: &str, bytes: [u8; 4]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn list(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    /// a key: its incoming type, its time and value, and the handles before and after it
    fn key(incoming: u32, floats: [f32; 6]) -> Element {
        let names = [
            "Time",
            "Value",
            "IncomingHandleX",
            "IncomingHandleY",
            "OutgoingHandleX",
            "OutgoingHandleY",
        ];
        let mut fields = vec![value("IncomingType", incoming.to_be_bytes())];
        fields.extend(
            names
                .iter()
                .zip(floats)
                .map(|(name, float)| value(name, float.to_be_bytes())),
        );
        list("element", fields)
    }

    fn curve(name: &str, axes: [Vec<Element>; 3]) -> Element {
        let axis = |keys| list("element", vec![list("Keyframes", keys)]);
        list(
            name,
            vec![list("Axes", axes.into_iter().map(axis).collect())],
        )
    }

    /// an asset with one layer of one clip from 1 s to 3 s
    fn asset(relative: u32, rewinds: u8, curves: Vec<Element>) -> Element {
        let times = vec![
            Element::with_value(CLIP_START_NAME, 1.0_f32.to_be_bytes().to_vec()),
            Element::with_value(CLIP_END_NAME, 3.0_f32.to_be_bytes().to_vec()),
        ];
        let mut fields = vec![
            list("BaseClass1", times),
            value("TransformMode", relative.to_be_bytes()),
            Element::with_value(lowercase_crc32("RewindOnFinish"), vec![rewinds]),
        ];
        fields.extend(curves);
        let clips = vec![list("element", vec![list("element", fields)])];
        let layer = vec![
            Element::with_value(lowercase_crc32("Id"), LAYER.to_vec()),
            Element::with_children(TIMELINE_CLIPS_NAME, clips),
        ];
        let layers = Element::with_children(TIMELINE_LAYERS_NAME, vec![list("element", layer)]);
        list("root", vec![layers])
    }

    fn rest() -> Transform {
        Transform {
            translation: [4.0, 5.0, 6.0],
            ..Transform::default()
        }
    }

    fn close(place: &Transform, translation: [f64; 3]) {
        for (own, wanted) in place.translation.iter().zip(translation) {
            assert!(
                (own - wanted).abs() < 1e-3,
                "{:?} {translation:?}",
                place.translation
            );
        }
    }

    #[test]
    fn an_absolute_move_takes_the_place_and_its_last_key_stays() {
        let linear = [key(0, [0.0; 6]), key(0, [2.0, 20.0, 0.0, 0.0, 0.0, 0.0])];
        let along = curve(
            "TranslationCurve",
            [Vec::new(), linear.to_vec(), Vec::new()],
        );
        let moves = timeline_moves(&asset(0, 0, vec![along.clone()]));
        assert_eq!(moves.len(), 1);
        let (layer, clips) = &moves[0];
        assert_eq!(*layer, LAYER);
        close(&moved_place(&rest(), clips, 0.5), [4.0, 5.0, 6.0]);
        close(&moved_place(&rest(), clips, 1.5), [0.0, 5.0, 0.0]);
        close(&moved_place(&rest(), clips, 9.0), [0.0, 20.0, 0.0]);
        let rewound = timeline_moves(&asset(0, 1, vec![along.clone()]));
        close(&moved_place(&rest(), &rewound[0].1, 9.0), [0.0; 3]);
        let relative = timeline_moves(&asset(RELATIVE, 0, vec![along]));
        close(&moved_place(&rest(), &relative[0].1, 2.0), [4.0, 15.0, 6.0]);
    }

    /// the bent way of `evil_knight_fire_champion_magmaball_start` holds, then falls
    #[test]
    fn a_bent_way_goes_by_its_handles_and_a_step_holds() {
        let keys = |incoming| {
            [
                key(0, [0.0, 8.0, 0.0, 0.0, 1.0, 0.0]),
                key(incoming, [2.0, 0.0, -1.0, 0.0, 0.0, 0.0]),
            ]
        };
        let at = |incoming, at_s: f32| {
            let fall = curve(
                "TranslationCurve",
                [Vec::new(), Vec::new(), keys(incoming).to_vec()],
            );
            let moves = timeline_moves(&asset(0, 0, vec![fall]));
            moved_place(&rest(), &moves[0].1, at_s).translation[2]
        };
        assert!((at(BEZIER, 2.0) - 4.0).abs() < 1e-3, "the middle");
        // share 0.25 is 0.59375 s, with 27/32 of the height left
        assert!((at(BEZIER, 1.59375) - 6.75).abs() < 1e-3);
        assert!((at(STEP, 2.9) - 8.0).abs() < 1e-6);
    }

    #[test]
    fn a_turn_keeps_the_place() {
        let turn = [key(0, [0.0; 6]), key(0, [2.0, 180.0, 0.0, 0.0, 0.0, 0.0])];
        let about = curve("RotationCurve", [Vec::new(), Vec::new(), turn.to_vec()]);
        let moves = timeline_moves(&asset(0, 0, vec![about]));
        let place = moved_place(&rest(), &moves[0].1, 2.0);
        close(&place, [4.0, 5.0, 6.0]);
        assert!((place.yaw_degrees() - 90.0).abs() < 1e-3);
    }
}
