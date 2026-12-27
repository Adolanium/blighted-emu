// SPDX-License-Identifier: AGPL-3.0-or-later
//! The beams of the creatures: the `m_beamData` of the slice's `BeamAttackComponent`, which the
//! trees switch by name (`SetBeamAttackActive`).
//!
//! Observed (client, `FUN_14682ff80`): a beam with a bone starts at the joint, moved and turned
//! by its offsets, on the entity it names (the creature itself in every slice); one without a
//! bone starts at the place of that entity. A retail torso boss shot from 1.95 m in front of its
//! place and 33.78 m up; its slice has the entity at 1.954 m and 33.771 m.

use std::collections::BTreeSet;

use nw_ai::data::{BEAM_BONE_CLIP, BEAM_NAME, Beam, BeamHit, BeamSource};
use nw_formats::mannequin::ProcClip;
use nw_formats::objectstream::Element;
use nw_formats::rigid::rotate;
use nw_world::level_script::SPARES_DOWNED;

use super::hit_shapes::HitBody;
use super::{TreeDecoder, child, components_of, first, text_leaf};
use crate::collision::{CollisionFilters, PLAYER_FILTER, SliceEntities};
use crate::hit_volumes::PLAYER_HIT_VOLUME_FILTER;
use crate::melee_shapes::{FORWARD, joint_clip};

/// `BeamAttackComponent`.
const BEAM_ATTACK_TYPE: [u8; 16] = 0xd381_0aaa_e459_4b0b_aa87_4bd5_3580_6c7a_u128.to_be_bytes();
/// `BeamAttackData`, one beam of its `m_beamData`.
const BEAM_DATA_TYPE: [u8; 16] = 0x737d_0663_6c79_4d59_9344_73d9_d9f7_35cf_u128.to_be_bytes();

/// The names of the fields of one beam (Observed: client reflection, `classes.jsonl`).
mod field {
    pub(super) const NAME: &str = "m_name";
    pub(super) const SOURCE: &str = "m_sourceEntity";
    pub(super) const ID: &str = "Id";
    pub(super) const LENGTH: &str = "m_maxLength";
    pub(super) const RADIUS: &str = "m_radius";
    pub(super) const SPEED: &str = "m_beamSpeed";
    pub(super) const LINE_START: &str = "m_lineStartPointOffset";
    pub(super) const LINE_END: &str = "m_lineDestinationPointOffset";
    pub(super) const DELAY: &str = "m_startDelayMs";
    pub(super) const FILTER: &str = "m_strCollisionFilter";
    pub(super) const USES_BONE: &str = "m_useBone";
    pub(super) const BONE: &str = "m_boneName";
    pub(super) const BONE_OFFSET: &str = "m_bonePosOffset";
    pub(super) const BONE_TURN: &str = "m_boneRotOffset";
    pub(super) const HURTS: &str = "m_dealDamageOnHit";
    pub(super) const TABLE: &str = "m_damageDataTable";
    pub(super) const ROW: &str = "m_damageDataEntry";
    pub(super) const EVERY: &str = "m_damageRate";
    pub(super) const BLOCK_STAMINA: &str = "m_blockStaminaDamage";
}

/// The collision categories of the walls and the ground.
const WALLS: [&str; 2] = ["Static", "Terrain"];

/// A beam as its slice stores it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SliceBeam {
    name: String,
    length_m: f32,
    radius_m: f32,
    speed_mps: f32,
    line_m: [[f32; 2]; 2],
    delay_ms: u32,
    filter: String,
    /// The clip of its bone; `None`: it starts at `source`.
    pub(super) bone: Option<ProcClip>,
    /// The place of the entity it names and the way that one looks.
    source: BeamSource,
    hit: Option<SliceBeamHit>,
}

/// What a beam that hurts does.
#[derive(Debug, Clone, PartialEq)]
struct SliceBeamHit {
    table: String,
    row: String,
    every_s: f32,
    block_stamina: f32,
    spares_downed: bool,
}

impl SliceBeam {
    /// The beam `data` of the slice `entities`; `None` when a field is missing.
    fn read(data: &Element, entities: &SliceEntities) -> Option<Self> {
        let float = |name: &str| child(data, name)?.as_f32().ok();
        let flag = |name: &str| first(data, name)?.as_bool().ok();
        let text = |name: &str| text_leaf(first(data, name)?);
        let vector = |name: &str| child(data, name)?.as_vec3().ok();
        // most slices leave these at zero
        let off = |name: &str| {
            let off = child(data, name).and_then(|off| off.as_vec2().ok());
            off.unwrap_or_default()
        };
        let name = text(field::NAME)?;
        let bone = if flag(field::USES_BONE)? {
            let mut clip = joint_clip(
                &text(field::BONE)?,
                vector(field::BONE_OFFSET)?,
                vector(field::BONE_TURN)?,
                float(field::RADIUS)?,
            );
            clip.kind = BEAM_BONE_CLIP.to_owned();
            clip.params.push((BEAM_NAME.to_owned(), name.clone()));
            Some(clip)
        } else {
            None
        };
        let source = child(data, field::SOURCE)
            .and_then(|source| first(source, field::ID)?.as_u64().ok())
            .and_then(|id| entities.place_of(id))
            .map(|place| BeamSource {
                at: place.map(|row| row[3]),
                ahead: place.map(|row| row[1]),
            })
            .unwrap_or_default();
        let damage = |name: &str| first(data, name)?.as_f32().ok();
        let hit = if flag(field::HURTS)? {
            Some(SliceBeamHit {
                table: text(field::TABLE)?,
                row: text(field::ROW)?,
                every_s: damage(field::EVERY)?,
                block_stamina: damage(field::BLOCK_STAMINA)?,
                spares_downed: flag(SPARES_DOWNED).unwrap_or_default(),
            })
        } else {
            None
        };
        Some(Self {
            name,
            length_m: float(field::LENGTH)?,
            radius_m: float(field::RADIUS)?,
            speed_mps: float(field::SPEED)?,
            line_m: [off(field::LINE_START), off(field::LINE_END)],
            delay_ms: child(data, field::DELAY)?.as_u32().ok()?,
            filter: text(field::FILTER).unwrap_or_default(),
            bone,
            source,
            hit,
        })
    }

    /// The beam at place `index` of its component, on the creature `body`. Its bone is where the
    /// creature stands at rest: the entries of the actions hold its path in them. A beam that
    /// touches no player by its collision filter hurts none.
    pub(super) fn beam(
        &self,
        index: u32,
        body: Option<&HitBody<'_>>,
        filters: &CollisionFilters,
        decoder: &mut TreeDecoder,
    ) -> Beam {
        let touches = filters.collides(&self.filter);
        let players: BTreeSet<String> = [PLAYER_FILTER, PLAYER_HIT_VOLUME_FILTER]
            .iter()
            .flat_map(|filter| filters.categories(filter))
            .collect();
        let at_rest = self
            .bone
            .as_ref()
            .and_then(|clip| body?.at_rest(clip))
            .map(|pose| BeamSource {
                at: pose.translation,
                ahead: rotate(pose.rotation, FORWARD),
            });
        Beam {
            name: decoder.intern(&self.name),
            index,
            source: at_rest.unwrap_or(self.source),
            length_m: self.length_m,
            radius_m: self.radius_m,
            speed_mps: self.speed_mps,
            line_m: self.line_m,
            delay_ms: self.delay_ms,
            stopped_by_walls: WALLS.iter().any(|wall| touches.contains(*wall)),
            hit: self
                .hit
                .as_ref()
                .filter(|_| !touches.is_disjoint(&players))
                .map(|hit| BeamHit {
                    table: decoder.intern(&hit.table),
                    row: decoder.intern(&hit.row),
                    every_s: hit.every_s,
                    block_stamina: hit.block_stamina,
                    spares_downed: hit.spares_downed,
                }),
        }
    }
}

/// The beams of the creature slice `root`, in the order of its component.
///
/// # Errors
///
/// Returns which beam does not read.
pub(super) fn slice_beams(root: &Element) -> Result<Vec<SliceBeam>, String> {
    let components = components_of(root, &BEAM_ATTACK_TYPE);
    let Some(component) = components.first() else {
        return Ok(Vec::new());
    };
    let entities = SliceEntities::of(root.clone());
    components_of(component, &BEAM_DATA_TYPE)
        .into_iter()
        .enumerate()
        .map(|(index, data)| {
            SliceBeam::read(data, &entities).ok_or_else(|| format!("beam {index} does not read"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;
    use crate::collision::filter_file;

    fn field_of(name: &str, value: Vec<u8>) -> Element {
        Element::with_value(lowercase_crc32(name), value)
    }

    /// The `EyeBeam` of `corruptedlegion_cyclops.dynamicslice`, with the filter `filter` and the
    /// line of the scarab's razing beam.
    fn eye_beam(filter: &str) -> Element {
        let float = |name: &str, value: f32| field_of(name, value.to_be_bytes().to_vec());
        let pair =
            |name: &str, value: [f32; 2]| field_of(name, value.map(f32::to_be_bytes).concat());
        let text = |name: &str, value: &str| field_of(name, value.as_bytes().to_vec());
        let yes = |name: &str| field_of(name, vec![1]);
        let mut data = Element::with_children(
            0,
            vec![
                text(field::NAME, "EyeBeam"),
                float(field::LENGTH, 100.0),
                float(field::RADIUS, 0.25),
                float(field::SPEED, 4.0),
                pair(field::LINE_START, [0.0, 5.0]),
                pair(field::LINE_END, [0.0, 23.0]),
                field_of(field::DELAY, 0_u32.to_be_bytes().to_vec()),
                text(field::FILTER, filter),
                yes(field::USES_BONE),
                text(field::BONE, "look"),
                field_of(field::BONE_OFFSET, vec![0; 12]),
                field_of(field::BONE_TURN, vec![0; 12]),
                yes(field::HURTS),
                text(field::TABLE, "CorruptedLegion_Cyclops_DamageTable"),
                text(field::ROW, "Bloodshot"),
                float(field::EVERY, 0.25),
                float(field::BLOCK_STAMINA, 100.0),
            ],
        );
        data.type_id = BEAM_DATA_TYPE;
        let mut component = Element::with_children(0, vec![data]);
        component.type_id = BEAM_ATTACK_TYPE;
        Element::with_children(0, vec![component])
    }

    /// The filters are those of `default.collisionfilters` (build 25810808).
    #[test]
    fn a_beam_hurts_the_players_and_stops_at_the_walls_that_its_filter_meets() {
        let filters = CollisionFilters::of(&filter_file(
            &[
                "Character",
                "DamageablePlayer",
                "Dynamic",
                "HitVolume",
                "Player",
                "Static",
                "Terrain",
                "WarAttackersRestriction",
            ],
            &[
                (PLAYER_FILTER, &[], &["Player", "Character"], &[]),
                (
                    PLAYER_HIT_VOLUME_FILTER,
                    &[],
                    &["DamageablePlayer", "HitVolume"],
                    &[],
                ),
                (
                    "AIProjectileCast",
                    &[],
                    &[],
                    &["DamageablePlayer", "Dynamic", "Static", "Terrain"],
                ),
                ("OnlyPlayerTarget", &[], &[], &["Player"]),
                ("AIBossSpell", &[], &[], &["WarAttackersRestriction"]),
            ],
        ));
        let mut decoder = TreeDecoder::default();
        let mut read = |filter: &str| {
            let beams = slice_beams(&eye_beam(filter)).expect("it reads");
            assert_eq!(beams.len(), 1);
            let bone = beams[0].bone.as_ref().expect("a bone");
            assert_eq!(bone.kind, BEAM_BONE_CLIP);
            beams[0].beam(0, None, &filters, &mut decoder)
        };
        let cyclops = read("AIProjectileCast");
        assert!(cyclops.stopped_by_walls);
        assert_eq!((cyclops.length_m, cyclops.speed_mps), (100.0, 4.0));
        assert_eq!(cyclops.line_m, [[0.0, 5.0], [0.0, 23.0]]);
        let hit = cyclops.hit.expect("it hurts");
        assert_eq!((hit.every_s, hit.block_stamina), (0.25, 100.0));
        let thorpe = read("OnlyPlayerTarget");
        assert!(!thorpe.stopped_by_walls);
        assert!(thorpe.hit.is_some());
        assert_eq!(read("AIBossSpell").hit, None, "it meets no player");
        assert_eq!(decoder.name(hit.row), "Bloodshot");
    }

    #[test]
    fn a_slice_without_beams_has_none_and_a_broken_one_is_named() {
        let empty = Element::with_children(0, Vec::new());
        assert_eq!(slice_beams(&empty), Ok(Vec::new()));
        let mut broken = eye_beam("");
        broken.children[0].children[0].children.truncate(3);
        assert!(slice_beams(&broken).is_err());
    }
}
