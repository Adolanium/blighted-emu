// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which hits make a creature reel, and the fragment each power level plays: the `Reaction`
//! action of its CAGE grid and the reaction table that action names, with the share of the hit's
//! push its body takes.

use std::collections::{HashMap, HashSet};

use nw_content::creature_animations::{CreatureReactions, REACTION_POWER_LEVELS, ReactionGate};
use nw_formats::mannequin::{
    Action, ActionList, CageWorld, Condition, EngineTest, GridList, Node, ReactionRow, StateCase,
    StatusTest, pak_path, parse_tree, reaction_table,
};
use nw_formats::mannequin_motion::{MotionSetting, REACTION_MOTION, motion_setting};
use nw_sim_core::hit_tests::Damage;

use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;

/// The action of a full-body reaction.
const REACTION_ACTION: &str = "Reaction";
/// The actions of a death. All start at the death; the first that the grid holds plays (retail:
/// 1,770 of 1,780 deaths of creatures with the first two played `Death`).
const DEATH_ACTIONS: [&str; 2] = ["Death", "Death_FB"];
/// The extension a list writes for its reaction table, and the one the paks hold.
const TABLE_SUFFIX: &str = ".sbs";
const TABLE_PAK_SUFFIX: &str = ".actionlist";
/// `BlackboardCondition LeftOperand="%Creature_Type%0" RightOperand="Solo"`.
const BLACKBOARD_TEST: &str = "BlackboardCondition";
const LEFT_ATTRIBUTE: &str = "LeftOperand";
const RIGHT_ATTRIBUTE: &str = "RightOperand";
const CREATURE_TYPE_OPERAND: &str = "%Creature_Type%0";
/// `IfDamagedByAttackType AttackType="Light"`.
const ATTACK_TYPE_TEST: &str = "IfDamagedByAttackType";
const ATTACK_TYPE_ATTRIBUTE: &str = "AttackType";
/// The elements of the raw list that hold the push: `<Action Name>` and an activity's `<Default>`.
pub(crate) const ACTION_ELEMENT: &str = "Action";
const NAME_ATTRIBUTE: &str = "Name";
pub(crate) const DEFAULT_ELEMENT: &str = "Default";
const CONDITIONAL_ELEMENT: &str = "Conditional";
const PERMILLE: f32 = 1_000.0;
/// The status effect of a promoted elite: the `PromotedElite` case of the lists tests it, and the
/// buff buckets of the promoted vitals give it.
const PROMOTED_ELITE_EFFECT: &str = "AI_Elite_Unbreakable_Grit_Buff";
/// The light hit that tells the gates apart, and a creature type that reels from it and one that
/// does not where the type decides.
const LIGHT_ATTACK: &str = "Light";
const REELING_TYPE: &str = "Solo";
const STEADY_TYPE: &str = "Dungeon";

/// One hit on a creature of `creature_type` with the tags `tags`, as the tests of its reaction
/// read it.
struct ProbeHit<'a> {
    creature_type: &'a str,
    tags: &'a [String],
    promoted_elite: bool,
    damage: Damage,
}

impl ProbeHit<'_> {
    fn light<'a>(creature_type: &'a str, tags: &'a [String], power_level: u32) -> ProbeHit<'a> {
        ProbeHit {
            creature_type,
            tags,
            promoted_elite: false,
            damage: Damage {
                power_level,
                ..Damage::default()
            },
        }
    }
}

impl CageWorld for ProbeHit<'_> {
    fn tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|own| own.eq_ignore_ascii_case(tag))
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
        self.promoted_elite
            && test
                .effect
                .as_deref()
                .is_some_and(|effect| effect.eq_ignore_ascii_case(PROMOTED_ELITE_EFFECT))
    }

    fn other(&self, test: &EngineTest) -> bool {
        let is = |key: &str, value: &str| {
            test.attribute(key)
                .is_some_and(|own| own.eq_ignore_ascii_case(value))
        };
        match test.name.as_str() {
            BLACKBOARD_TEST => {
                is(LEFT_ATTRIBUTE, CREATURE_TYPE_OPERAND) && is(RIGHT_ATTRIBUTE, self.creature_type)
            }
            ATTACK_TYPE_TEST => is(ATTACK_TYPE_ATTRIBUTE, LIGHT_ATTACK),
            _ => self.damage.answer(test).unwrap_or(false),
        }
    }
}

/// The action `name` of `list` when it plays a reaction table's row, and the table's path in the
/// paks.
fn table_action<'a>(list: &'a ActionList, name: &str) -> Option<(&'a Action, String)> {
    let action = list.action(name)?;
    let table = action.state_activities.iter().find_map(|activity| {
        activity
            .default
            .iter()
            .chain(activity.cases.iter().map(|(_, case)| case))
            .find_map(|case| match case {
                StateCase::ReactionFragment { table } => Some(table),
                _ => None,
            })
    })?;
    let path = pak_path(table);
    let path = path
        .strip_suffix(TABLE_SUFFIX)
        .map_or_else(|| path.clone(), |stem| format!("{stem}{TABLE_PAK_SUFFIX}"));
    Some((action, path))
}

/// The gate of `action` for a creature with the tags `tags` (Thorpe's list asks for his
/// `FTUE_Thorpe`). Observed (the 92 `Reaction` actions of build 25810808): they answer a
/// light hit in four ways, by the creature type, by the power level, always or never.
fn gate_of(action: &Action, tags: &[String]) -> ReactionGate {
    let starts = |creature_type: &str, power_level: u32| {
        action
            .activation
            .as_ref()
            .is_some_and(|test| test.holds_in(&ProbeHit::light(creature_type, tags, power_level)))
    };
    match (starts(REELING_TYPE, 1), starts(STEADY_TYPE, 1)) {
        (false, _) => ReactionGate::Never,
        (true, false) => ReactionGate::CreatureType,
        (true, true) if starts(STEADY_TYPE, 0) => ReactionGate::Always,
        (true, true) => ReactionGate::PowerLevel,
    }
}

/// The front fragment of `rows` for each power level: the first row that holds for a hit from
/// the front on a creature with the tags `tags`, `blocked` or not.
fn front_fragments(rows: &[ReactionRow], tags: &[String], blocked: bool) -> Vec<Option<String>> {
    (0..REACTION_POWER_LEVELS)
        .map(|power_level| {
            let mut hit = ProbeHit::light(REELING_TYPE, tags, power_level);
            hit.damage.blocked = blocked;
            rows.iter()
                .filter(|row| row.power_level.is_none_or(|level| level == power_level))
                .find(|row| row.condition.holds_in(&hit))
                .map(|row| row.fragment.clone())
        })
        .collect()
}

/// The shares of a hit's push, thousandths, that the `ReactionMotion` of a reaction moves the
/// body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PushShares {
    /// The `<Default>` entry's; 0 without the activity (Observed: 15 lists have none, so their
    /// creatures play the clip where they stand).
    default: u32,
    /// The `<Conditional>` entries', each with its named condition, in file order.
    cases: Vec<(Condition, u32)>,
}

impl PushShares {
    /// Those of the reaction in the list `list` of the raw text `text`.
    fn of(list: &ActionList, text: &str) -> Self {
        let Ok(root) = parse_tree(text) else {
            return Self::default();
        };
        let mut actions = Vec::new();
        root.descendants(ACTION_ELEMENT, &mut actions);
        let mut motions = Vec::new();
        if let Some(action) = actions
            .into_iter()
            .find(|action| action.attribute(NAME_ATTRIBUTE) == Some(REACTION_ACTION))
        {
            action.descendants(REACTION_MOTION, &mut motions);
        }
        let Some(motion) = motions.first() else {
            return Self::default();
        };
        Self {
            default: motion
                .child(DEFAULT_ELEMENT)
                .ok()
                .and_then(push_permille)
                .unwrap_or_default(),
            cases: motion
                .children
                .iter()
                .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
                .filter_map(|entry| {
                    let condition = list.resolved_condition(entry.attribute(NAME_ATTRIBUTE)?)?;
                    Some((condition, push_permille(entry)?))
                })
                .collect(),
        }
    }

    /// The share of each power level for a creature with the tags `tags`: the first case whose
    /// condition holds, else the default.
    fn of_levels(&self, tags: &[String], promoted_elite: bool) -> Vec<u32> {
        (0..REACTION_POWER_LEVELS)
            .map(|power_level| {
                let hit = ProbeHit {
                    promoted_elite,
                    ..ProbeHit::light(REELING_TYPE, tags, power_level)
                };
                self.cases
                    .iter()
                    .find(|(condition, _)| condition.holds_in(&hit))
                    .map_or(self.default, |(_, share)| *share)
            })
            .collect()
    }
}

/// The share of a push away from the hitter that the `ReactionMotion` entry `entry` gives, in
/// thousandths: `Scale` times `PushBackScale` (Observed: `FUN_1448a17d0` scales the push by
/// `Scale` and, away from the hitter, by `PushBackScale`, too).
fn push_permille(entry: &Node) -> Option<u32> {
    let MotionSetting::ReactionMotion(push) = motion_setting(REACTION_MOTION, entry)? else {
        return None;
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of 0 to 3"
    )]
    let permille = ((push.scale * push.push_back_scale).max(0.0) * PERMILLE).round() as u32;
    Some(permille)
}

/// What the reactions of the lists read: the reaction tables they name and the push of each
/// list, by pak path.
pub(crate) struct ReactionTables {
    tables: HashMap<String, Vec<ReactionRow>>,
    push_shares: HashMap<String, PushShares>,
}

impl ReactionTables {
    /// The tables that the reactions and deaths of `lists` (by pak path) name; a missing or
    /// unreadable one is left out.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] when the paks cannot be read.
    pub(crate) fn read(
        source: &GameSource,
        lists: &HashMap<String, ActionList>,
    ) -> Result<Self, ToolError> {
        let named: HashMap<&String, String> = lists
            .iter()
            .filter_map(|(path, list)| Some((path, table_action(list, REACTION_ACTION)?.1)))
            .collect();
        let of_deaths = lists.values().flat_map(|list| {
            DEATH_ACTIONS
                .iter()
                .filter_map(|name| Some(table_action(list, name)?.1))
        });
        let paths: HashSet<String> = named.values().cloned().chain(of_deaths).collect();
        let tables = read_entries(source, &paths)?
            .into_iter()
            .filter_map(|(path, bytes)| {
                Some((
                    path,
                    reaction_table(std::str::from_utf8(&bytes).ok()?).ok()?,
                ))
            })
            .collect();
        let list_paths: HashSet<String> = named.into_keys().cloned().collect();
        let push_shares = read_entries(source, &list_paths)?
            .into_iter()
            .filter_map(|(path, bytes)| {
                let shares = PushShares::of(lists.get(&path)?, std::str::from_utf8(&bytes).ok()?);
                Some((path, shares))
            })
            .collect();
        Ok(Self {
            tables,
            push_shares,
        })
    }

    /// The reactions of a creature with the tags `tags` whose grid has `lists`: those of the list
    /// whose `<AliasMap>` names the reaction (Observed: `skeleton.grid` names it in
    /// `Broken_Reaction` only, and its `Broken_Combat` holds a reaction, too); `None` without one.
    /// Its chain ends `exit_delay_ms` after a reaction; a creature without that delay has no
    /// `ReactionTrackingComponent` and never reels (Observed: 0 of 142 retail hits on six such
    /// creatures; every damage test of a list reads that component).
    pub(crate) fn of_lists<'a>(
        &self,
        lists: impl IntoIterator<Item = (&'a GridList, &'a ActionList)>,
        tags: &[String],
        exit_delay_ms: Option<u32>,
    ) -> Option<CreatureReactions> {
        let (path, (action, table)) = lists
            .into_iter()
            .filter(|(list, _)| list.names(REACTION_ACTION))
            .find_map(|(list, actions)| {
                Some((list.pak_path(), table_action(actions, REACTION_ACTION)?))
            })?;
        let rows = self
            .tables
            .get(&table)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let shares = self.push_shares.get(&path).cloned().unwrap_or_default();
        Some(CreatureReactions {
            gate: exit_delay_ms.map_or(ReactionGate::Never, |_| gate_of(action, tags)),
            chain_ms: exit_delay_ms.unwrap_or_default(),
            fragments: front_fragments(rows, tags, false),
            blocked_fragments: front_fragments(rows, tags, true),
            push_permille: shares.of_levels(tags, false),
            elite_push_permille: shares.of_levels(tags, true),
        })
    }

    /// The rows of the table that the death of a creature whose grid has `lists` plays; none for
    /// a death without a table.
    pub(crate) fn falls_of<'a>(
        &self,
        lists: impl IntoIterator<Item = (&'a GridList, &'a ActionList)>,
    ) -> Vec<ReactionRow> {
        let lists: Vec<_> = lists.into_iter().collect();
        DEATH_ACTIONS
            .iter()
            .find_map(|name| {
                let (_, actions) = lists.iter().find(|(list, _)| list.names(name))?;
                Some(table_action(actions, name).and_then(|(_, table)| self.tables.get(&table)))
            })
            .flatten()
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::mannequin::GridAction;

    use super::*;

    const TABLE_PATH: &str = "characters/test/testreactiontableharness.actionlist";

    /// The text of a list with a `Reaction` that starts while `tests` hold.
    fn list_text(tests: &str) -> String {
        format!(
            r#"<ActionList><Actions><Action Name="Reaction" FragmentName="r_R2_F">
 <ActivationCondition><And>{tests}</And></ActivationCondition>
 <Activities><SetReactionFragment>
  <Default ReactionTablePath="Characters\Test\TestReactionTableHarness.sbs"/>
 </SetReactionFragment>
 <ReactionMotion><Default Scale="0.8" PushBackScale="0.5"/>
  <Conditional Name="R4" Scale="0"/>
  <Conditional Name="PromotedElite" Scale="0.6" PushBackScale="0.2"/></ReactionMotion>
 </Activities></Action></Actions><Conditions>
 <IfDamagedByPowerLevel Name="R4" Comparison="GreaterThanOrEqual" Value="4"/>
 <IfHasStatusEffect Name="PromotedElite" StatusEffect="AI_Elite_Unbreakable_Grit_Buff"/>
</Conditions></ActionList>"#
        )
    }

    fn list(tests: &str) -> ActionList {
        ActionList::parse(&list_text(tests)).expect("list")
    }

    /// A grid's list whose alias map names `action`.
    fn grid_list(action: &str) -> GridList {
        GridList {
            path: format!("Characters\\Test\\test_{action}.actionlist"),
            aliased: vec![GridAction {
                name: action.to_owned(),
                ..GridAction::default()
            }],
            ..GridList::default()
        }
    }

    /// The type branch of `boar_reaction.actionlist`, the level test of the corvid's and the
    /// open one of the prey critter's (build 25810808).
    #[test]
    fn the_reaction_actions_tests_give_its_gate() {
        const LEVEL: &str = r#"<IfDamagedByPowerLevel Comparison="GreaterThanOrEqual" Value="1"/>"#;
        const DAMAGED: &str = r#"<IfDamaged RequireDamageWasBlocked="false"/>"#;
        let typed = format!(
            r#"{DAMAGED}<Or>
 <And><IfDamagedByAttackType AttackType="Light"/>
  <Not><IfMannequinTag TagName="ReactionLimiter_Active"/></Not>
  <BlackboardCondition LeftOperand="%Creature_Type%0" Operator="Equal" RightOperand="Solo"/></And>
 <And><Not><IfDamagedByAttackType AttackType="Light"/></Not>{LEVEL}</And></Or>"#
        );
        let gate_with = |tests: &str, tags: &[String]| {
            gate_of(list(tests).action(REACTION_ACTION).expect("action"), tags)
        };
        let gate = |tests: &str| gate_with(tests, &[]);
        assert_eq!(gate(&typed), ReactionGate::CreatureType);
        assert_eq!(gate(LEVEL), ReactionGate::PowerLevel);
        assert_eq!(gate(DAMAGED), ReactionGate::Always);
        assert_eq!(
            gate(r#"<IfHasStatusEffect StatusEffect="Never"/>"#),
            ReactionGate::Never
        );
        // `thorpe_reaction.actionlist` asks for his own tag
        const THORPE: &str = r#"<IfMannequinTag TagName="FTUE_Thorpe"/>"#;
        assert_eq!(gate(THORPE), ReactionGate::Never);
        assert_eq!(
            gate_with(THORPE, &["FTUE_Thorpe".to_owned()]),
            ReactionGate::Always
        );
    }

    /// The wolf's table plays `r_R2` for level 1; the base table plays `r_B1` for a blocked hit
    /// (`wolfreactiontableharness`, `baseai_reactiontableharness`).
    #[test]
    fn a_reaction_table_gives_each_power_levels_fragment() {
        let rows = reaction_table(
            r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="1" Reaction="r_B1_F"><IfExternalCondition ConditionName="blocked"/></ReactionTableData>
 <ReactionTableData PowerLevel="1" Reaction="r_R2_B"><IfExternalCondition ConditionName="damaged_back"/></ReactionTableData>
 <ReactionTableData PowerLevel="1" Reaction="r_R2_F"><IfExternalCondition ConditionName="damaged_front"/></ReactionTableData>
 <ReactionTableData PowerLevel="*" Reaction="r_R3_F"><IfExternalCondition ConditionName="damaged_front"/></ReactionTableData>
</Reactions><Conditions>
 <IfDamaged Name="blocked" RequireDamageWasBlocked="true"/>
 <Or Name="damaged_front"><IfDamagedByAngle Min="0" Max="45"/><IfDamagedByAngle Min="-45" Max="0"/></Or>
 <Or Name="damaged_back"><IfDamagedByAngle Min="135" Max="180"/><IfDamagedByAngle Min="-180" Max="-135"/></Or>
</Conditions></ActionList>"#,
        )
        .expect("table");
        let open = r#"<IfDamaged RequireDamageWasBlocked="false"/>"#;
        let grid = grid_list(REACTION_ACTION);
        let tables = ReactionTables {
            tables: HashMap::from([(TABLE_PATH.to_owned(), rows)]),
            push_shares: HashMap::from([(
                grid.pak_path(),
                PushShares::of(&list(open), &list_text(open)),
            )]),
        };
        // `skeleton.grid`: a list whose alias map does not name the reaction does not give it
        let never = r#"<IfHasStatusEffect StatusEffect="Never"/>"#;
        let reactions = tables
            .of_lists(
                [(&grid_list("Attack"), &list(never)), (&grid, &list(open))],
                &[],
                Some(2_000),
            )
            .expect("reactions");
        assert_eq!(reactions.chain_ms, 2_000);
        let untracked = tables.of_lists([(&grid, &list(open))], &[], None);
        assert_eq!(untracked.expect("reactions").gate, ReactionGate::Never);
        assert_eq!(reactions.gate, ReactionGate::Always);
        assert_eq!(reactions.push_permille[1], 400);
        let level = |fragments: &[Option<String>], level: usize| fragments[level].clone();
        assert_eq!(level(&reactions.fragments, 1).as_deref(), Some("r_R2_F"));
        assert_eq!(level(&reactions.fragments, 3).as_deref(), Some("r_R3_F"));
        assert_eq!(
            level(&reactions.blocked_fragments, 1).as_deref(),
            Some("r_B1_F")
        );
    }

    /// `baseai_death.actionlist` and `baseai_deathtableharness.actionlist`: the first death action
    /// of the grid gives the rows, and one without a table gives none.
    #[test]
    fn a_death_gives_the_rows_of_its_table() {
        let rows = reaction_table(
            r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="3" Reaction="r_Death_R4_F" AlignToDirection="true" AlignOffsetAngle="0"/>
 <ReactionTableData PowerLevel="*" Reaction="r_Death_B" AlignToDirection="true" AlignOffsetAngle="180"/>
</Reactions></ActionList>"#,
        )
        .expect("table");
        let deaths = ActionList::parse(
            r#"<ActionList><Actions>
 <Action Name="Death" FragmentName="r_Death"><Activities><SetReactionFragment>
  <Default ReactionTablePath="Characters\Test\TestReactionTableHarness.sbs"/>
 </SetReactionFragment></Activities></Action>
 <Action Name="Death_FB" FragmentName="r_Death_F"/>
</Actions></ActionList>"#,
        )
        .expect("list");
        let tables = ReactionTables {
            tables: HashMap::from([(TABLE_PATH.to_owned(), rows.clone())]),
            push_shares: HashMap::new(),
        };
        assert_eq!(rows[1].align_offset_deg, Some(180));
        let [first, second] = DEATH_ACTIONS.map(grid_list);
        assert_eq!(
            tables.falls_of([(&second, &deaths), (&first, &deaths)]),
            rows
        );
        assert_eq!(tables.falls_of([(&second, &deaths)]), []);
    }

    /// The entries of `thorpe_reaction.actionlist` (0.8 by 0.5, a promoted elite 0.6 by 0.2) and
    /// the `R4` case of `corruptionheavy_reaction.actionlist` (none from level 4); a list without
    /// the activity: none.
    #[test]
    fn the_reaction_motion_gives_the_share_of_the_push() {
        let shares =
            |text: &str, promoted| PushShares::of(&list(""), text).of_levels(&[], promoted);
        let text = list_text("");
        assert_eq!(shares(&text, false), [400, 400, 400, 400, 0, 0]);
        assert_eq!(shares(&text, true), [120, 120, 120, 120, 0, 0]);
        let still = text.replace(REACTION_MOTION, "OtherMotion");
        assert_eq!(shares(&still, false), [0; 6]);
    }

    #[test]
    fn a_grid_without_a_reaction_has_none() {
        let empty = ActionList::parse("<ActionList><Actions/></ActionList>").expect("list");
        let tables = ReactionTables {
            tables: HashMap::new(),
            push_shares: HashMap::new(),
        };
        assert_eq!(
            tables.of_lists([(&grid_list(REACTION_ACTION), &empty)], &[], Some(0)),
            None
        );
    }
}
