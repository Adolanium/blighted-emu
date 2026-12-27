// SPDX-License-Identifier: AGPL-3.0-or-later
//! The meal of the vampires: one calls a meatbag, which walks to it, and eats of it.
//!
//! No tree of it is in `Server.pak`, so its order is from the action lists of build 25810808
//! (`upyr_combat`, `upyr_nav`, `upyr_thrall_meatbag_reaction`, `upyr_thrall_meatbag_death`), the
//! spell and effect tables, and 37 calls and 16 meals of the retail captures (Observed):
//! - The call goes to one meatbag, 0.4 to 14.5 m away, and starts its `Meatbag_Consume_Intro`. It
//!   was the nearest one 18 of the 30 times there was a choice, by chance about 9.
//! - The vampire stands at the end of the call, a baroness in her loop. It goes on 4.9 to 5.3 s
//!   after the start of the call when no meatbag came. A call that a hit cut started again at once
//!   (2 of 2).
//! - The meatbag walks 0.67 s or later after the call, once: it did not come back to a vampire that
//!   had stopped to wait.
//! - The meal starts with the meatbag 0.6 to 2.1 m away. A meatbag can be eaten twice.

use nw_ai::node::{AssetRef, EntityQueryParams};
use nw_ai::value::KeyId;

use super::*;

/// the task of the call
pub(super) const CALL_TASK: &str = "Spell_Call_Meatbag_CAGE_Task";
/// the loop of a baroness at the end of the call
const WAIT_TASK: &str = "Spell_Call_Meatbag_LOOP_CAGE_Task";
/// the task of the meal
const EAT_TASK: &str = "Spell_Consume_Meatbag_CAGE_Task";
/// the task of a called meatbag's walk
const WALK_TASK: &str = "Meatbag_Move_Consume_Loop_CAGE_Task";

/// the tag of a meatbag's slice
const MEATBAG_TAG: &str = "Meatbag";
/// the tag of the thing that goes with a called meatbag (`TaggedMeatbag.dynamicslice`)
const CALLED_TAG: &str = "CalledMeatbag";
/// the tag of the thing that goes with a vampire that called
const CALLER_TAG: &str = "Summoning_Upyr";
/// `CastDistance` of `AI_Upyr_Call_Meatbag`
const CALL_REACH_M: f32 = 25.0;
/// how near the meatbag is at the start of the meal
const MEAL_REACH_M: f32 = 2.0;
/// where the walk ends: its homing clip takes it on to 1 m
const WALK_ARRIVAL_M: f32 = 1.5;
/// how far a tree finds a tagged thing in the sim
const TAG_REACH_M: f32 = 100.0;

/// how long a vampire waits for the meatbag, from the start of the call
const MEAL_TIME_S: f32 = 5.0;
/// how often it looks for the meatbag at the end of the call
const LOOK_S: f32 = 0.25;
/// the least time from the call to the walk
const WALK_DELAY_S: f32 = 0.67;

/// the cooldown that runs while a vampire waits for its meal
const MEAL_TIME: &str = "MealTime";
/// the fact that the call played to its end
const CALL_DONE_FACT: &str = "Meal_Call_Done";
/// the cooldown from the call to the walk
const WALK_DELAY: &str = "CalledWalkDelay";
/// the cooldown that runs while a called meatbag stands beside its vampire
const CALLED_TIME: &str = "CalledTime";
/// the fact how far a meatbag is with a call: one of the three below
const CALL_FACT: &str = "Called_Step";
const CALL_NONE: i64 = 0;
const CALL_HEARD: i64 = 1;
const CALL_OVER: i64 = 2;
/// while the call holds a meatbag
const CALLED_KEY: &str = "SE_AI_Upyr_Meatbag_HasBeenCalled";
/// after the meal
const EATEN_KEY: &str = "SE_AI_Upyr_Meatbag_HasBeenConsumed";

/// `nearest_target.curveconfiglist`: the nearest of those with the tag
const NEAREST_TARGET: [u8; 16] = [
    176, 87, 3, 146, 133, 235, 80, 134, 175, 57, 166, 179, 49, 217, 143, 208,
];
/// a vitals state or threat filter that lets all pass, as in every query of the data
const ANY_VITALS_STATE: i64 = 6;
const ANY_THREAT: i64 = 2;

/// Nodes a meal tree holds, and their count.
struct Nodes<'a> {
    decoder: &'a mut TreeDecoder,
    empty: NameId,
    count: u32,
    /// another plan can take their place
    interruptable: bool,
}

impl Nodes<'_> {
    fn add(&mut self, name: &str, kind: NodeKind) -> Result<NodeId, DecodeError> {
        self.count += 1;
        let name = self.decoder.intern(name);
        self.decoder.intern_node(Node {
            name,
            utility: 0.0,
            interruptable: self.interruptable,
            kind,
        })
    }

    fn sequence(&mut self, name: &str, steps: Vec<NodeId>) -> Result<NodeId, DecodeError> {
        let steps = self.decoder.intern_children(steps)?;
        self.add(name, NodeKind::Sequencer(steps))
    }

    fn first_of(&mut self, name: &str, ways: Vec<NodeId>) -> Result<NodeId, DecodeError> {
        let ways = self.decoder.intern_children(ways)?;
        self.add(name, NodeKind::Selector(ways))
    }

    /// `child` where `entry` holds, as long as `goes_on` does.
    fn gate(
        &mut self,
        name: &str,
        (entry, goes_on): (Vec<Condition>, Vec<Condition>),
        child: NodeId,
    ) -> Result<NodeId, DecodeError> {
        let all = |conditions| ConditionGroup {
            any: false,
            conditions,
        };
        self.add(
            name,
            NodeKind::BlackboardCondition {
                child: Some(child),
                gates: Box::new(Gates {
                    entry: all(entry),
                    continuation: all(goes_on),
                    interrupt: ConditionGroup::default(),
                }),
            },
        )
    }

    /// `child` where one with `tag` is within `radius_m`.
    fn near(
        &mut self,
        name: &str,
        (tag, radius_m): (&str, f32),
        child: NodeId,
    ) -> Result<NodeId, DecodeError> {
        let tag_filter = self.decoder.intern(tag);
        let in_threat_filter_string = self.empty;
        self.add(
            name,
            NodeKind::EntityQuery {
                child: Some(child),
                params: Box::new(EntityQueryParams {
                    gates: Gates::default(),
                    center: Param::UNSET,
                    radius: Param::literal(Value::Float(radius_m)),
                    tag_filter,
                    matching_vitals_state: Param::literal(Value::Int(ANY_VITALS_STATE)),
                    not_matching_vitals_state: Param::literal(Value::Int(ANY_VITALS_STATE)),
                    in_threat_filter: Param::literal(Value::Int(ANY_THREAT)),
                    in_threat_filter_string,
                }),
            },
        )
    }

    /// `child` while the cooldown `clock` runs, or while it does not.
    fn while_runs(
        &mut self,
        (clock, runs): (&str, bool),
        child: NodeId,
    ) -> Result<NodeId, DecodeError> {
        let name = self.decoder.intern(clock);
        self.add(
            clock,
            NodeKind::IsCooldownActive {
                child: Some(child),
                name,
                invert: !runs,
            },
        )
    }

    /// The cooldown `clock` runs for `time_s` from now, or stops with 0.
    fn start(&mut self, clock: &str, time_s: f32) -> Result<NodeId, DecodeError> {
        let name = self.decoder.intern(clock);
        self.add(
            clock,
            NodeKind::SetCooldown(CooldownSpec {
                name,
                min: Param::literal(Value::Float(time_s)),
                max: Param::literal(Value::Float(time_s)),
                override_rule: CooldownOverride::Always,
            }),
        )
    }

    fn set(&mut self, fact: &str, value: Value) -> Result<NodeId, DecodeError> {
        let key = self.decoder.key(fact);
        self.add(
            fact,
            NodeKind::SetFact {
                key,
                op: FactOp::Assign,
                value: Param::literal(value),
            },
        )
    }

    /// Plays `task`, at the nearest one with `tag` when it names one.
    fn play(&mut self, task: NameId, tag: Option<&str>) -> Result<NodeId, DecodeError> {
        let mut cage = cage_params(task, true, self.empty);
        if let Some(tag) = tag {
            cage.target = self.nearest(tag);
        }
        let name = self.decoder.name(task).to_owned();
        self.add(&name, NodeKind::Cage(Box::new(cage)))
    }

    fn nearest(&mut self, tag: &str) -> ActionTarget {
        ActionTarget {
            profile: Some(AssetRef {
                guid: NEAREST_TARGET,
                hint: None,
            }),
            tag_filter: self.decoder.intern(tag),
            ..default_action_target(self.empty)
        }
    }
}

/// The fact [`CALL_FACT`] is `step`; without the fact it is [`CALL_NONE`].
fn call_is(key: KeyId, op: CompareOp, step: i64) -> Condition {
    Condition {
        left: Param {
            key: Some(key),
            value: Some(Value::Int(CALL_NONE)),
        },
        op,
        right: Param::literal(Value::Int(step)),
        auto_plan: false,
        allow_dynamic_scaling: false,
    }
}

/// The parts of a vampire's meal in its tree.
pub(super) struct Meal {
    /// the call, for the pick of its attacks
    pub(super) call: NodeId,
    /// the wait for the meatbag and the meal, above its attacks
    pub(super) wait: NodeId,
    /// the nodes of each
    pub(super) nodes: (u32, u32),
}

/// The meal of a vampire of `archetype`; `None` for a creature that can not call or not eat.
pub(super) fn vampire_meal(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    of: (&Grid, &[CageAction]),
    empty: NameId,
) -> Result<Option<Meal>, DecodeError> {
    let Some(&[call, eat]) =
        playable_tasks(decoder, archetype, of, &[CALL_TASK, EAT_TASK]).as_deref()
    else {
        return Ok(None);
    };
    let loops = playable_tasks(decoder, archetype, of, &[WAIT_TASK]);
    let done = decoder.key(CALL_DONE_FACT);
    let mut nodes = Nodes {
        decoder,
        empty,
        count: 0,
        interruptable: false,
    };
    let steps = vec![
        nodes.start(MEAL_TIME, MEAL_TIME_S)?,
        nodes.set(CALL_DONE_FACT, Value::Bool(false))?,
        nodes.play(call, Some(MEATBAG_TAG))?,
        nodes.set(CALL_DONE_FACT, Value::Bool(true))?,
    ];
    let steps = nodes.sequence("CallMeatbag", steps)?;
    let call = nodes.near("MeatbagNear", (MEATBAG_TAG, CALL_REACH_M), steps)?;
    let call_nodes = nodes.count;

    let again = nodes.gate(
        "CallWasCut",
        (vec![cond_bool(done, false)], Vec::new()),
        call,
    )?;
    let steps = vec![
        nodes.start(MEAL_TIME, 0.0)?,
        nodes.play(eat, Some(CALLED_TAG))?,
    ];
    let steps = nodes.sequence("EatMeatbag", steps)?;
    let eats = nodes.near("MeatbagCame", (CALLED_TAG, MEAL_REACH_M), steps)?;
    let waits = match loops.as_deref() {
        Some(&[task]) => nodes.play(task, None)?,
        _ => nodes.add(
            "WaitForMeatbag",
            NodeKind::Delay {
                min: Param::literal(Value::Float(LOOK_S)),
                max: Param::literal(Value::Float(LOOK_S)),
            },
        )?,
    };
    let ways = nodes.first_of("Meal", vec![again, eats, waits])?;
    let wait = nodes.while_runs((MEAL_TIME, true), ways)?;
    Ok(Some(Meal {
        call,
        wait,
        nodes: (call_nodes, nodes.count),
    }))
}

/// What a meatbag of `archetype` does with a call, above its fight, and the count of its nodes:
/// it hears the call, walks to the vampire, and forgets it as the call ends. Empty for a creature
/// without the walk.
pub(super) fn called_meatbag(
    decoder: &mut TreeDecoder,
    archetype: &Archetype,
    of: (&Grid, &[CageAction]),
    (run_nav, empty): (Option<NameId>, NameId),
) -> Result<(Vec<NodeId>, u32), DecodeError> {
    let Some(&[walk]) = playable_tasks(decoder, archetype, of, &[WALK_TASK]).as_deref() else {
        return Ok((Vec::new(), 0));
    };
    let called = decoder.key(CALLED_KEY);
    let eaten = decoder.key(EATEN_KEY);
    let step = decoder.key(CALL_FACT);
    let mut nodes = Nodes {
        decoder,
        empty,
        count: 0,
        interruptable: true,
    };
    let steps = vec![
        nodes.start(WALK_DELAY, WALK_DELAY_S)?,
        nodes.start(CALLED_TIME, MEAL_TIME_S)?,
        nodes.set(CALL_FACT, Value::Int(CALL_HEARD))?,
    ];
    let hears = nodes.sequence("HearCall", steps)?;
    let hears = nodes.gate(
        "NewCall",
        (
            vec![
                cond_bool(called, true),
                call_is(step, CompareOp::Equal, CALL_NONE),
            ],
            Vec::new(),
        ),
        hears,
    )?;

    let stands = nodes.play(walk, Some(CALLER_TAG))?;
    let stands = nodes.while_runs((CALLED_TIME, true), stands)?;
    let goes = nodes.set(CALL_FACT, Value::Int(CALL_OVER))?;
    let there = nodes.first_of("BesideVampire", vec![stands, goes])?;
    let there = nodes.near("VampireBeside", (CALLER_TAG, MEAL_REACH_M), there)?;
    let mut way = default_navigation(walk, run_nav, empty);
    way.cage.target = nodes.nearest(CALLER_TAG);
    way.motion.arrival_threshold = Param::literal(Value::Float(WALK_ARRIVAL_M));
    let way = nodes.add("WalkToVampire", NodeKind::Navigation(Box::new(way)))?;
    let walks = nodes.first_of("AnswerCall", vec![there, way])?;
    let walks = nodes.near("VampireCalls", (CALLER_TAG, TAG_REACH_M), walks)?;
    let walks = nodes.while_runs((WALK_DELAY, false), walks)?;
    let held = vec![cond_bool(called, true), cond_bool(eaten, false)];
    let mut entry = held.clone();
    entry.push(call_is(step, CompareOp::Equal, CALL_HEARD));
    let walks = nodes.gate("Called", (entry, held), walks)?;

    let forgets = nodes.set(CALL_FACT, Value::Int(CALL_NONE))?;
    let forgets = nodes.gate(
        "CallEnded",
        (
            vec![
                cond_bool(called, false),
                call_is(step, CompareOp::NotEqual, CALL_NONE),
            ],
            Vec::new(),
        ),
        forgets,
    )?;
    Ok((vec![hears, walks, forgets], nodes.count))
}

#[cfg(test)]
mod tests {
    use nw_ai::decode::DecodedTrees;

    use super::super::unit_tests::{empty_archetype, make_action};
    use super::*;

    const LIST: &str = "upyr/upyr_combat.actionlist";

    /// A creature that can play `tasks`, with its grid and moves.
    fn creature(decoder: &mut TreeDecoder, tasks: &[&str]) -> (Archetype, Grid, Vec<CageAction>) {
        let actions = tasks
            .iter()
            .map(|task| make_action(decoder, LIST, task, WINDOW_DAMAGE, &[]))
            .collect();
        let mut tasks: Vec<_> = (0..)
            .zip(tasks)
            .map(|(action, task)| (decoder.intern(task), action))
            .collect();
        tasks.sort_by_key(|(task, _)| *task);
        let grid = Grid {
            path: decoder.intern("upyr/upyr.grid"),
            animation_database: None,
            tasks,
            actions: Vec::new(),
            aliases: Vec::new(),
        };
        let archetype = empty_archetype(decoder, "upyr", "upyr", Some(0), &[]);
        (archetype, grid, actions)
    }

    /// The names of the nodes under `root`, each before its children.
    fn order(trees: &DecodedTrees, root: NodeId) -> Vec<&str> {
        let index = |id: u32| usize::try_from(id).expect("an index");
        let node = &trees.nodes[index(root)];
        let below: Vec<NodeId> = match &node.kind {
            NodeKind::Sequencer(children) | NodeKind::Selector(children) => {
                let first = index(children.first);
                trees.child_ids[first..first + index(children.count)].to_vec()
            }
            NodeKind::BlackboardCondition { child, .. }
            | NodeKind::EntityQuery { child, .. }
            | NodeKind::IsCooldownActive { child, .. } => child.iter().copied().collect(),
            _ => Vec::new(),
        };
        let name = trees.names[index(node.name)].as_str();
        std::iter::once(name)
            .chain(below.into_iter().flat_map(|child| order(trees, child)))
            .collect()
    }

    /// A baroness loops at the end of her call, the others stand. One that can not eat calls none.
    #[test]
    fn the_nodes_of_a_vampire_go_call_meal_wait() {
        const CALLS: [&str; 6] = [
            "MeatbagNear",
            "CallMeatbag",
            MEAL_TIME,
            CALL_DONE_FACT,
            CALL_TASK,
            CALL_DONE_FACT,
        ];
        for (tasks, waits) in [
            (vec![CALL_TASK, EAT_TASK, WAIT_TASK], WAIT_TASK),
            (vec![CALL_TASK, EAT_TASK], "WaitForMeatbag"),
        ] {
            let mut decoder = TreeDecoder::default();
            let (archetype, grid, actions) = creature(&mut decoder, &tasks);
            let empty = decoder.intern("");
            let meal = vampire_meal(&mut decoder, &archetype, (&grid, &actions), empty)
                .expect("nodes")
                .expect("a meal");
            let trees = decoder.finish();
            assert_eq!(order(&trees, meal.call), CALLS);
            let wait = order(&trees, meal.wait);
            let mut wanted = vec![MEAL_TIME, "Meal", "CallWasCut"];
            wanted.extend(CALLS);
            wanted.extend(["MeatbagCame", "EatMeatbag", MEAL_TIME, EAT_TASK, waits]);
            assert_eq!(wait, wanted);
            let counts = [CALLS.len(), wait.len()].map(|count| u32::try_from(count).ok());
            assert_eq!([Some(meal.nodes.0), Some(meal.nodes.1)], counts);
        }
        let mut decoder = TreeDecoder::default();
        let (archetype, grid, actions) = creature(&mut decoder, &[CALL_TASK]);
        let empty = decoder.intern("");
        let meal = vampire_meal(&mut decoder, &archetype, (&grid, &actions), empty);
        assert!(meal.expect("nodes").is_none());
    }

    #[test]
    fn the_nodes_of_a_meatbag_go_hear_walk_forget() {
        let mut decoder = TreeDecoder::default();
        let (archetype, grid, actions) = creature(&mut decoder, &[WALK_TASK]);
        let empty = decoder.intern("");
        let of = (&grid, actions.as_slice());
        let (answers, count) =
            called_meatbag(&mut decoder, &archetype, of, (None, empty)).expect("nodes");
        let (archetype, grid, actions) = creature(&mut decoder, &[CALL_TASK, EAT_TASK]);
        let of = (&grid, actions.as_slice());
        let (none, no_nodes) =
            called_meatbag(&mut decoder, &archetype, of, (None, empty)).expect("nodes");
        assert!(none.is_empty() && no_nodes == 0, "a vampire answers none");
        let trees = decoder.finish();
        let answers: Vec<_> = answers.iter().map(|root| order(&trees, *root)).collect();
        assert_eq!(
            answers,
            [
                vec!["NewCall", "HearCall", WALK_DELAY, CALLED_TIME, CALL_FACT],
                vec![
                    "Called",
                    WALK_DELAY,
                    "VampireCalls",
                    "AnswerCall",
                    "VampireBeside",
                    "BesideVampire",
                    CALLED_TIME,
                    WALK_TASK,
                    CALL_FACT,
                    "WalkToVampire",
                ],
                vec!["CallEnded", CALL_FACT],
            ]
        );
        let nodes: usize = answers.iter().map(Vec::len).sum();
        assert_eq!(u32::try_from(nodes).ok(), Some(count));
    }
}
