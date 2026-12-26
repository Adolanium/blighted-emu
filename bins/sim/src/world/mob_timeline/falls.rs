// SPDX-License-Identifier: AGPL-3.0-or-later
//! the clip a mob falls in, and how it turns as it falls: the reaction table of its death action,
//! read with the side and the power of the killing hit. retail, 12,928 deaths by an own hit: 2% of
//! the hits from the front and 72% of those from behind played a back fall

use nw_content::creature_animations::{CreatureAnimation, option_of};
use nw_formats::mannequin::{
    CageWorld, Condition, EngineTest, ReactionRow, StatusTest, TagDefinition,
};
use nw_messages::FRAG_TAGS_LEN;
use nw_sim_core::hit_tests::Damage;
use nw_sim_core::{Position, yaw_gap, yaw_toward};

use super::super::mob_reaction::{HARD_FALL_IMMUNITIES, MobHit};
use super::{FragmentEntry, entry};

/// one row of the table
#[derive(Debug, Clone, PartialEq, Eq)]
struct FallRow {
    power_level: Option<u32>,
    condition: Condition,
    align_offset_deg: Option<i32>,
    /// its fragment's number and the length of each option; `None`: the creature has no such
    /// fragment, so it plays the clip of the action (`FUN_142ba0170`)
    clip: Option<(u16, Vec<Option<u32>>)>,
}

/// the table of one creature's death
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Falls {
    rows: Vec<FallRow>,
    tags: TagDefinition,
}

/// how one mob falls
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Fall {
    /// the clip and its last scope tick; `None`: the plain one of its creature
    pub(super) clip: Option<(FragmentEntry, Option<u32>)>,
    /// where it faces as it falls; `None`: as before
    pub(super) yaw: Option<f32>,
}

/// a mob as it dies: where it stands and faces, its tag state and the player hit that killed it
pub(super) struct Dying<'a> {
    pub(super) at: Position,
    pub(super) yaw: f32,
    pub(super) tags: [u8; FRAG_TAGS_LEN],
    pub(super) hit: Option<&'a MobHit>,
}

impl Dying<'_> {
    /// how far its killer is to the left of its facing; 0 without a hit (retail: 510 of 511
    /// deaths by damage over time fell to the front)
    fn killer_gap(&self) -> f32 {
        self.hit
            .map_or(0.0, |hit| yaw_gap(self.yaw, yaw_toward(self.at, hit.from)))
    }
}

/// what the rows of the table test
struct FallFacts<'a> {
    tags: &'a TagDefinition,
    state: &'a [u8; FRAG_TAGS_LEN],
    hard_fall_immune: bool,
    damage: Damage,
}

impl CageWorld for FallFacts<'_> {
    fn tag(&self, tag: &str) -> bool {
        self.tags.is_on(self.state, tag)
    }

    fn marker(&self, _marker: &str) -> bool {
        false
    }

    fn input(&self, _input: &str) -> bool {
        false
    }

    fn damaged_by_angle(&self, min_deg: i32, max_deg: i32, tolerance_centi_deg: i32) -> bool {
        self.damage.from_side(min_deg, max_deg, tolerance_centi_deg)
    }

    fn status_effect(&self, test: &StatusTest) -> bool {
        self.hard_fall_immune
            && test.effect.as_deref().is_some_and(|effect| {
                HARD_FALL_IMMUNITIES
                    .iter()
                    .any(|own| own.eq_ignore_ascii_case(effect))
            })
    }

    fn other(&self, test: &EngineTest) -> bool {
        self.damage.answer(test).unwrap_or(false)
    }
}

impl Falls {
    /// the table of `creature`; `None` when its death has none
    pub(super) fn of(creature: &CreatureAnimation) -> Option<Self> {
        let row = |row: &ReactionRow| FallRow {
            power_level: row.power_level,
            condition: row.condition.clone(),
            align_offset_deg: row.align_offset_deg,
            clip: creature
                .fragment(&row.fragment)
                .map(|number| (number, creature.option_ticks(&row.fragment).to_vec())),
        };
        (!creature.falls().is_empty()).then(|| Self {
            rows: creature.falls().iter().map(row).collect(),
            tags: creature.tags().clone(),
        })
    }

    /// how `dying` falls: the first row for the power of the hit whose tests hold, played by
    /// death action `action` with last byte `tail`. a hit stronger than every row plays the
    /// strongest rows (`FUN_142ba0170`)
    pub(super) fn fall(&self, dying: &Dying<'_>, action: u16, tail: u8) -> Fall {
        let gap = dying.killer_gap();
        let strongest = self.rows.iter().filter_map(|row| row.power_level).max();
        let own_level = dying.hit.map_or(0, |hit| hit.power_level);
        let power_level = strongest.map_or(own_level, |most| own_level.min(most));
        let facts = FallFacts {
            tags: &self.tags,
            state: &dying.tags,
            hard_fall_immune: dying.hit.is_some_and(|hit| hit.hard_fall_immune),
            damage: Damage {
                power_level: own_level,
                blocked: dying.hit.is_some_and(|hit| hit.blocked),
                ranged: dying.hit.is_some_and(|hit| hit.ranged),
                // clockwise
                angle_deg: -gap.to_degrees(),
                ..Damage::default()
            },
        };
        let Some(row) = self.rows.iter().find(|row| {
            row.power_level.is_none_or(|level| level == power_level)
                && row.condition.holds_in(&facts)
        }) else {
            return Fall::default();
        };
        Fall {
            clip: row
                .clip
                .as_ref()
                .map(|(fragment, ticks)| (entry(*fragment, action, tail), option_of(ticks, tail))),
            yaw: row.align_offset_deg.map(|offset| {
                // whole degrees within one turn
                #[allow(clippy::cast_precision_loss)]
                let offset = (offset as f32).to_radians();
                yaw_gap(0.0, dying.yaw + offset + gap)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::creature_animations::{CreatureAnimations, CreatureRow};
    use nw_formats::mannequin::reaction_table;

    use nw_messages::StepScope;

    use super::super::super::mob_reaction::test_support::light_hit;
    use super::super::{Animations, MobPose, MobTrack};
    use super::*;

    /// `baseai_deathtableharness.actionlist` (build 25810808), power 4 left out
    const TABLE: &str = r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="3" Reaction="r_Death_R4_F" AlignToDirection="true" AlignOffsetAngle="0"><And><IfExternalCondition ConditionName="damaged_front_180"/><IfExternalCondition ConditionName="Non_R4Death_Character"/></And></ReactionTableData>
 <ReactionTableData PowerLevel="3" Reaction="r_Death_R4_B" AlignToDirection="true" AlignOffsetAngle="180"><And><IfExternalCondition ConditionName="damaged_back_180"/><IfExternalCondition ConditionName="Non_R4Death_Character"/></And></ReactionTableData>
 <ReactionTableData PowerLevel="*" Reaction="r_Death_F" AlignToDirection="true" AlignOffsetAngle="0"><IfExternalCondition ConditionName="damaged_front_180"/></ReactionTableData>
 <ReactionTableData PowerLevel="*" Reaction="r_Death_B" AlignToDirection="true" AlignOffsetAngle="180"><IfExternalCondition ConditionName="damaged_back_180"/></ReactionTableData>
</Reactions><Conditions>
 <Or Name="damaged_front_180"><IfDamagedByAngle Max="90.0" Min="0.0" Tolerance="0.01"/><IfDamagedByAngle Max="0.0" Min="-90.0" Tolerance="0.01"/></Or>
 <Or Name="damaged_back_180"><IfDamagedByAngle Max="180.0" Min="90.0" Tolerance="0.01"/><IfDamagedByAngle Max="-90.0" Min="-180.0" Tolerance="0.01"/></Or>
 <Not Name="Non_R4Death_Character"><Or><IfHasStatusEffect StatusEffect="AI_Stun_Immunity" OnlyCheckOwnedStatusEffects="false"/><IfHasStatusEffect StatusEffect="AI_SlowRoot_Immunity" OnlyCheckOwnedStatusEffects="false"/><IfMannequinTag TagName="Imhotep"/></Or></Not>
</Conditions></ActionList>"#;
    const ASSET: [u8; 16] = [7; 16];
    const ACTION: u16 = 46;
    const FRONT: u16 = 1;
    const BACK: u16 = 2;
    const HARD_FRONT: u16 = 3;
    const HARD_BACK: u16 = 4;
    const FRONT_TICKS: [Option<u32>; 2] = [Some(56), Some(60)];
    const HARD_LEVEL: u32 = 3;
    const AT: Position = Position {
        x: 100.0,
        y: 100.0,
        z: 0.0,
    };
    const CLOSE_RAD: f32 = 1e-3;

    /// a creature with the four falls, without fragment `missing`
    fn creature(missing: Option<&str>) -> CreatureAnimation {
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let row = CreatureRow {
            asset: hex::encode(ASSET),
            fragments: [
                "r_Death_F",
                "r_Death_B",
                "r_Death_R4_F",
                "r_Death_R4_B",
                "Spawn",
                "Idle",
            ]
            .iter()
            .filter(|name| Some(**name) != missing)
            .map(|name| (*name).to_owned())
            .collect(),
            actions: names(&["Death", "Spawn", "Idle_No_Task"]),
            tags: [("Imhotep".to_owned(), [0, 0, 1])].into(),
            fragment_ticks: [("r_Death_F".to_owned(), FRONT_TICKS.to_vec())].into(),
            falls: reaction_table(TABLE).expect("table"),
            ..CreatureRow::default()
        };
        let table = CreatureAnimations::of_rows(vec![row]).expect("creatures");
        table.get(&ASSET).expect("a creature").clone()
    }

    fn falls(missing: Option<&str>) -> Falls {
        Falls::of(&creature(missing)).expect("falls")
    }

    /// the hit of a player `degrees` to the left of a mob that faces north
    fn hit_from(degrees: f32, power_level: u32) -> MobHit {
        let angle = degrees.to_radians();
        MobHit {
            power_level,
            ..light_hit(Position {
                x: AT.x - 2.0 * angle.sin(),
                y: AT.y + 2.0 * angle.cos(),
                z: AT.z,
            })
        }
    }

    fn dying(hit: Option<&MobHit>) -> Dying<'_> {
        Dying {
            at: AT,
            yaw: 0.0,
            tags: [0; FRAG_TAGS_LEN],
            hit,
        }
    }

    fn fragment_and_turn(fall: &Fall) -> (Option<u16>, i32) {
        let fragment = fall.clip.map(|(clip, _)| clip.fragment);
        #[allow(clippy::cast_possible_truncation, reason = "whole degrees")]
        let turn = fall.yaw.expect("a facing").to_degrees().round() as i32;
        (fragment, turn)
    }

    #[test]
    fn a_mob_falls_by_the_side_and_the_power_of_the_hit() {
        let falls = falls(None);
        let fall = |degrees, level| {
            let hit = hit_from(degrees, level);
            fragment_and_turn(&falls.fall(&dying(Some(&hit)), ACTION, 0))
        };
        assert_eq!(fall(60.0, 1), (Some(FRONT), 60), "it turns to its killer");
        assert_eq!(fall(-60.0, 1), (Some(FRONT), -60));
        assert_eq!(fall(120.0, 1), (Some(BACK), -60), "its back to its killer");
        assert_eq!(fall(-170.0, 2), (Some(BACK), 10));
        assert_eq!(fall(30.0, HARD_LEVEL), (Some(HARD_FRONT), 30));
        assert_eq!(
            fall(150.0, HARD_LEVEL + 2),
            (Some(HARD_BACK), -30),
            "stronger than every row"
        );
    }

    #[test]
    fn a_mob_with_an_immunity_or_a_boss_tag_has_no_hard_fall() {
        let falls = falls(None);
        let immune = MobHit {
            hard_fall_immune: true,
            ..hit_from(0.0, HARD_LEVEL)
        };
        let fragment = |dying: &Dying<'_>| {
            fragment_and_turn(&falls.fall(dying, ACTION, 0))
                .0
                .expect("a clip")
        };
        assert_eq!(fragment(&dying(Some(&immune))), FRONT);
        let hard = hit_from(0.0, HARD_LEVEL);
        assert_eq!(fragment(&dying(Some(&hard))), HARD_FRONT);
        let mut tags = [0; FRAG_TAGS_LEN];
        tags[0] = 1;
        let boss = Dying {
            tags,
            ..dying(Some(&hard))
        };
        assert_eq!(fragment(&boss), FRONT);
    }

    /// the last byte of the entry picks the option and its length; without a hit a mob falls
    /// where it faces; a row whose fragment the creature lacks leaves the clip of the action
    #[test]
    fn a_fall_names_its_option_and_needs_no_hit() {
        let whole = falls(None);
        let fall = whole.fall(&dying(None), ACTION, 3);
        assert_eq!(fall.clip, Some((entry(FRONT, ACTION, 3), FRONT_TICKS[1])));
        assert!(fall.yaw.expect("a facing").abs() < CLOSE_RAD);
        let hit = hit_from(180.0, 1);
        let bare = falls(Some("r_Death_B"));
        assert_eq!(bare.fall(&dying(Some(&hit)), ACTION, 0).clip, None);
    }

    /// retail: 731 of 1,178 mobs that a hit from the side killed turned so within 0.2 s, the
    /// others stood or the hit came later
    #[test]
    fn the_states_of_a_dead_mob_carry_its_fall_and_its_turn() {
        const START_MS: u64 = 845_730_278_284;
        const TICK_MS: u64 = 33;
        let animations = Animations::of(&ASSET, &creature(None)).expect("animations");
        let alive = MobPose {
            position: AT,
            fighting: true,
            dead: false,
            target: None,
            phase_two: false,
            tree: None,
        };
        let dead = MobPose {
            dead: true,
            ..alive
        };
        let mut track = MobTrack::default();
        track.advance(START_MS, &alive, Some(&animations));
        track.hurt(hit_from(120.0, 1));
        let frame = track.advance(START_MS + TICK_MS, &dead, Some(&animations));
        let step = frame.step.expect("its death");
        let Some(StepScope::Changed(shown)) = step.scope else {
            panic!("no clip: {step:?}");
        };
        assert_eq!(shown.entry.fragment, BACK);
        let turned = step.facing.expect("a turn");
        assert!(
            (turned - (-60.0_f32).to_radians()).abs() < CLOSE_RAD,
            "{turned}"
        );
        track.hurt(hit_from(0.0, HARD_LEVEL));
        let later = track.advance(START_MS + 10 * TICK_MS, &dead, Some(&animations));
        let step = later.step.expect("a state");
        assert_eq!(step.facing, None, "a dead mob falls once");
        assert!(matches!(step.scope, Some(StepScope::Ticks { .. })));
    }
}
