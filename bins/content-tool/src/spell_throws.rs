// SPDX-License-Identifier: AGPL-3.0-or-later
//! how the mobs throw their spells ([`SpellThrow`]): the ranged attack says from where, the slice how
//! it flies and what it splits into, the row of the spell the rest.

use std::collections::HashMap;

use nw_content::generated::SpellData;
use nw_content::measured::throws::{JOINT_STARTS, NAMES_ITS_SPELL};
use nw_content::player_abilities::SpellRow;
use nw_content::player_attacks::Flight;
use nw_content::spell_throws::{MOB_PROFILE, SpellSplit, SpellThrow, ThrowStart};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::PROJECTILE_COMPONENT_TYPE;
use nw_world::slice_components::{SlicePart, slice_parts};

use crate::melee_shapes::MS_PER_SECOND;
use crate::player_attacks::{
    CHARACTER_OFFSET_FIELD, FIRE_FROM_CHARACTER_FIELD, RangedShot, ranged_attack_entries,
};
use crate::slice_events::{ACTIVATE, event};

/// the collision filter of an attack and those that let bodies through
const COLLIDE_FILTER_FIELD: &str = "m_collidewithfilterstr";
const THROUGH_BODIES: [&str; 2] = ["PhysicsParticles_StaticsAndDynamics", "Structure"];
/// what a projectile sends at the end of its flight, and what an `AutoSpellComponent` casts then
const FLIGHT_END_EVENT: &str = "m_onProjectileDurationElapsedEvent";
const SPELL_ENTRIES_FIELD: &str = "m_spellEntries";
const SPELL_NAME_FIELD: &str = "m_spellName";
const LAUNCH_ANGLES_FIELD: &str = "m_projectileLaunchAngles";
const CAST_DELAY_FIELD: &str = "m_initialCastDelay";
const CAST_AGAIN_FIELD: &str = "m_cooldown";
const CASTS_FOR_FIELD: &str = "m_lifetime";
const NEAR_FIELD: &str = "m_detectionVolumeEventEntityId";

/// what the ranged attack database says of a mob's throw
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThrownAttack {
    passes_bodies: bool,
    /// `m_characterOffset`, when it leaves the character
    offset_m: Option<[f32; 3]>,
}

/// where the throws of the mobs are read from
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThrownSources {
    /// by profile and name
    pub(crate) attacks: HashMap<(String, String), ThrownAttack>,
    /// by lowercase prefab path
    pub(crate) splits: HashMap<String, SpellSplit>,
}

/// whether the ranged attack profile `profile` is that of a mob
pub(crate) fn is_of_a_mob(profile: &str) -> bool {
    profile.starts_with(MOB_PROFILE)
}

/// the attacks of the mobs in the ranged attack database `root`
pub(crate) fn thrown_attacks(root: &Element) -> HashMap<(String, String), ThrownAttack> {
    ranged_attack_entries(root)
        .into_iter()
        .filter(|entry| is_of_a_mob(&entry.profile))
        .map(|entry| {
            let field = |name: &str| entry.data.child(lowercase_crc32(name));
            let leaves_character = field(FIRE_FROM_CHARACTER_FIELD)
                .is_some_and(|value| value.as_bool().unwrap_or_default());
            let offset_m = field(CHARACTER_OFFSET_FIELD)
                .filter(|_| leaves_character)
                .and_then(|value| value.as_vec3().ok());
            let filter = field(COLLIDE_FILTER_FIELD).and_then(|value| value.as_string().ok());
            let attack = ThrownAttack {
                passes_bodies: filter.is_some_and(|filter| THROUGH_BODIES.contains(&filter)),
                offset_m,
            };
            ((entry.profile, entry.attack), attack)
        })
        .collect()
}

/// what an `AutoSpellComponent` casts: its first spell
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AutoSpell {
    pub(crate) spell: String,
    /// from the start of its entity to the first cast, ms
    pub(crate) after_ms: u64,
    /// from one cast to the next, ms
    pub(crate) every_ms: Option<u64>,
    /// how long it casts, ms
    pub(crate) lasts_ms: Option<u64>,
    /// the entity that says whether a target is near
    pub(crate) near: Option<u64>,
    /// how far each shot turns, rad
    turns_rad: Vec<f32>,
}

impl AutoSpell {
    /// that of `part`; `None` for another component
    pub(crate) fn of(part: &SlicePart<'_>) -> Option<Self> {
        let entry = part.field(SPELL_ENTRIES_FIELD)?.children.first()?;
        let of_entry = |name: &str| entry.child(lowercase_crc32(name));
        // times of some seconds
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = |name: &str| {
            let time_s = part.field(name)?.as_f32().ok()?;
            Some((f64::from(time_s) * MS_PER_SECOND).round() as u64)
        };
        let angles = of_entry(LAUNCH_ANGLES_FIELD).into_iter();
        Some(Self {
            spell: of_entry(SPELL_NAME_FIELD)?.as_string().ok()?.to_owned(),
            after_ms: ms(CAST_DELAY_FIELD)?,
            every_ms: ms(CAST_AGAIN_FIELD).filter(|every_ms| *every_ms > 0),
            lasts_ms: ms(CASTS_FOR_FIELD).filter(|lasts_ms| *lasts_ms > 0),
            near: part.entity_ref(NEAR_FIELD),
            // an angle grows to the right, a yaw to the left
            turns_rad: angles
                .flat_map(|angles| &angles.children)
                .filter_map(|angle| Some(-angle.as_f32().ok()?.to_radians()))
                .collect(),
        })
    }
}

/// what the slice `root` splits into: the first spell of the `AutoSpellComponent` that the end of its
/// flight turns on
pub(crate) fn slice_split(root: &Element) -> Option<SpellSplit> {
    let parts = slice_parts(root);
    let shot = parts
        .iter()
        .find(|part| part.class == PROJECTILE_COMPONENT_TYPE)?;
    let end = event(shot.field(FLIGHT_END_EVENT)?).filter(|end| end.kind == ACTIVATE)?;
    let mut own = parts.iter().filter(|part| part.entity_id == end.entity);
    let cast = own.find_map(AutoSpell::of)?;
    Some(SpellSplit {
        after_ms: cast.after_ms,
        turns_rad: cast.turns_rad,
        spell: cast.spell,
    })
}

/// `row` of a mob thrown by `attack`, whose shot is `shot`, along `flight`; `second` opens where it
/// ends, and it splits into `split`
pub(crate) fn throw_of(
    row: &SpellData,
    (attack, shot): (ThrownAttack, RangedShot),
    flight: Flight,
    (second, split): (Option<SpellRow>, Option<SpellSplit>),
) -> SpellThrow {
    // metres
    let metres = |cell: Option<f64>| cell.unwrap_or_default() as f32;
    let offset_m = [
        row.proj_pos_offset_x,
        row.proj_pos_offset_y,
        row.proj_pos_offset_z,
    ]
    .map(metres);
    let joint = JOINT_STARTS
        .iter()
        .find(|(spell, _)| spell.eq_ignore_ascii_case(&row.spell_id));
    let start = match (joint, attack.offset_m) {
        (Some((_, start_m)), _) => ThrowStart::Joint(*start_m),
        (None, Some(own_m)) => {
            ThrowStart::Character(std::array::from_fn(|axis| own_m[axis] + offset_m[axis]))
        }
        (None, None) => ThrowStart::Place(offset_m),
    };
    let named = (
        row.ranged_attack_profile.as_deref().unwrap_or_default(),
        row.ranged_attack_name.as_deref().unwrap_or_default(),
    );
    // whole degrees
    let radians = |cell: Option<i64>| (cell.unwrap_or_default() as f32).to_radians();
    SpellThrow {
        attack: shot.index,
        flight,
        range_m: shot.range_m,
        radius_m: shot.radius_m,
        passes_bodies: attack.passes_bodies,
        start,
        turn_rad: radians(row.proj_rot_offset_z),
        unaimed_pitch_rad: shot.hit_scan.then(|| radians(row.proj_rot_offset_x)),
        half_box_m: [row.radius, row.length, row.height].map(metres),
        names_spell: attack.passes_bodies || row.siphon == Some(true) || named == NAMES_ITS_SPELL,
        second,
        split,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice_events::tests::triggers;
    use crate::slice_states::tests::{component, element, slice_of};

    const FLIGHT: Flight = Flight {
        base_speed_mps: 8.0,
        extra_speed_mps: 0.0,
        time_for_max_speed_s: 0.0,
        gravity_mps2: 0.0,
        lifetime_s: 2.0,
        launch: None,
    };
    const SHOT: RangedShot = RangedShot {
        index: 63,
        range_m: 100.0,
        radius_m: 0.1,
        drop_after_m: 0.0,
        hit_scan: false,
        launch: None,
        falloff: None,
        bounce: None,
    };

    fn thrown(cells: serde_json::Value, attack: ThrownAttack) -> SpellThrow {
        let row: SpellData = serde_json::from_value(cells).expect("row");
        throw_of(&row, (attack, SHOT), FLIGHT, (None, None))
    }

    /// the cells of build 25810808 and the first places of the shots in retail recordings: the lava
    /// waves of the gorilla, Isabella's wave (1793222322079 unix ms) and the corrupted naga's shot
    #[test]
    fn a_throw_starts_at_the_character_at_its_place_or_at_a_joint() {
        let through = |offset_m| ThrownAttack {
            passes_bodies: true,
            offset_m,
        };
        let lava = serde_json::json!({
            "spell_id": "AI_Gorilla_Boss_Lava_Wave_L", "proj_pos_offset_x": 4.0,
            "proj_pos_offset_z": 0.5, "radius": 3.5, "length": 1.2, "height": 1.0,
        });
        let lava = thrown(lava, through(None));
        assert_eq!(lava.start, ThrowStart::Place([4.0, 0.0, 0.5]));
        assert_eq!(lava.half_box_m, [3.5, 1.2, 1.0]);
        assert!(lava.passes_bodies && lava.names_spell);
        let wave = serde_json::json!({ "spell_id": "Isabella_Phase1_Wave", "radius": 4.0 });
        let wave = thrown(wave, through(Some([0.0, 1.5, 1.25])));
        assert_eq!(wave.start, ThrowStart::Character([0.0, 1.5, 1.25]));
        let naga = serde_json::json!({
            "spell_id": "AI_Naga_Corrupted_Corruption_Shot_Arrow", "proj_pos_offset_y": 2.0,
            "proj_pos_offset_z": -0.5, "proj_rot_offset_z": 30,
        });
        let stops = ThrownAttack {
            passes_bodies: false,
            offset_m: None,
        };
        let naga = thrown(naga, stops);
        assert_eq!(naga.start, ThrowStart::Joint([0.83, 2.90, 2.00]));
        assert!(!naga.names_spell);
        assert!((naga.turn_rad.to_degrees() - 30.0).abs() < 1e-3);
    }

    /// Retail: Morgaine's waves go 5 degrees down of the row, whoever its target is
    #[test]
    fn a_hit_scan_throw_keeps_the_pitch_of_its_row() {
        let row: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": "AI_Upyr_Morgaine_Projectile_Wave_1", "proj_rot_offset_x": -5,
        }))
        .expect("row");
        let through = ThrownAttack {
            passes_bodies: true,
            offset_m: None,
        };
        for hit_scan in [false, true] {
            let shot = RangedShot { hit_scan, ..SHOT };
            let throw = throw_of(&row, (through, shot), FLIGHT, (None, None));
            let pitch_deg = throw.unaimed_pitch_rad.map(f32::to_degrees);
            assert_eq!(pitch_deg.is_some(), hit_scan);
            assert!(pitch_deg.is_none_or(|pitch_deg| (pitch_deg + 5.0).abs() < 1e-3));
        }
    }

    /// the parts of the slice of the gorilla's lightning orb: the end of its flight turns on the
    /// entity that casts four small orbs; other ends split nothing
    #[test]
    fn an_orb_splits_into_the_spell_that_the_end_of_its_flight_turns_on() {
        const ORB: u64 = 1;
        const CASTER: u64 = 2;
        let float = |name: &str, value: f32| element(name, &value.to_be_bytes(), Vec::new());
        let slice = |field: &str, kind: u32| {
            let end = triggers(field, CASTER);
            let end = Element {
                children: [
                    end.children.clone(),
                    vec![element("m_type", &kind.to_be_bytes(), Vec::new())],
                ]
                .concat(),
                ..end
            };
            let angles = [45.0, -45.0].map(|angle| float("element", angle)).to_vec();
            let entry = element(
                "element",
                &[],
                vec![
                    element(
                        SPELL_NAME_FIELD,
                        b"AI_Gorilla_Boss_LightningOrb_SM",
                        Vec::new(),
                    ),
                    element(LAUNCH_ANGLES_FIELD, &[], angles),
                ],
            );
            let casts = vec![
                float(CAST_DELAY_FIELD, 0.1),
                element(SPELL_ENTRIES_FIELD, &[], vec![entry]),
            ];
            slice_of(vec![
                (
                    ORB,
                    true,
                    vec![component(PROJECTILE_COMPONENT_TYPE, 1, vec![end])],
                ),
                (CASTER, false, vec![component([7; 16], 2, casts)]),
            ])
        };
        let split = slice_split(&slice(FLIGHT_END_EVENT, ACTIVATE)).expect("a split");
        assert_eq!(split.spell, "AI_Gorilla_Boss_LightningOrb_SM");
        assert_eq!(split.after_ms, 100);
        let turns_deg: Vec<f32> = split
            .turns_rad
            .iter()
            .map(|turn| turn.to_degrees())
            .collect();
        assert_eq!(turns_deg, [-45.0, 45.0]);
        assert_eq!(
            slice_split(&slice("m_onProjectileCollisionEvent", ACTIVATE)),
            None
        );
        assert_eq!(slice_split(&slice(FLIGHT_END_EVENT, ACTIVATE + 1)), None);
    }

    /// Retail: every shot of the empress' blast names its spell, though it ends on a body
    #[test]
    fn the_blast_of_the_empress_and_a_siphon_name_their_spell() {
        let stops = ThrownAttack {
            passes_bodies: false,
            offset_m: Some([0.0, 1.0, 1.4]),
        };
        let blast = serde_json::json!({
            "spell_id": "Empress_Corruption_Blast", "ranged_attack_profile": "AI_Empress",
            "ranged_attack_name": "Blast",
        });
        assert!(thrown(blast, stops).names_spell);
        let chain = serde_json::json!({ "spell_id": "AI_Yonas_Chain_Pull", "siphon": true });
        assert!(thrown(chain, stops).names_spell);
    }
}
