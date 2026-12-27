// SPDX-License-Identifier: AGPL-3.0-or-later
//! Whom the actions of a mob's tree act on: a tree node with a targeting profile
//! ([`nw_ai::targeting`]) acts on whom the profile picks, a node under such a tracker on the
//! tracker's targets, and every other node on the mob's own target.
//!
//! - Observed: a node that names a profile looks again every `ActionTargetEvaluationFrequencyMS`,
//!   250 ms in every tree. Our choice: a random pick stays while its node runs, or a boss would
//!   turn to another player four times a second in one throw. Our choice also: a pick stays when
//!   a later look finds nobody, as long as its target is still a candidate, so a throw that
//!   started goes on when the player steps inside its least distance.
//! - The candidates are the players the mob could take as targets within its combat vision, and
//!   for a profile that weighs allegiance the living mobs of the sim there (Inferred: `healally`
//!   and `target_ally` name no tag). A tag picks the mobs within [`TAGGED_REACH_M`] that carry
//!   it, also out of its sight (`Arena_Center`, `Horus_Teleport_Location`: places of the arena),
//!   or with `Player` the players. The `Buck` nodes of `doe_motherwell` pair a
//!   mob's tag with a profile that does not weigh allegiance, so the tag alone lets mobs in
//!   (Observed).
//! - The client's side of a mob against another mob is not in the AI data, so every other mob
//!   is an ally (our choice).

use nw_ai::data::AiData;
use nw_ai::node::{NodeId, NodeKind};
use nw_ai::targeting::{Ally, Candidate, TargetSelectionMethod, TargetingProfile};
use nw_ai::value::NameId;
use nw_sim_core::Position;

use super::{MindState, NearMob, NoBoard, PLAYER_TAG, View};

/// The client's default `ActionTargetEvaluationFrequencyMS` (Observed: also the value of every
/// node that has the field).
const EVALUATION_MS: u64 = 250;
/// How far a mob's tree finds the tagged mobs (our choice: the default wake radius of the sim,
/// from which it takes players; retail's limit is **Unknown**). Without a limit a boss of the
/// open world took the minions of its double at another place for its own.
const TAGGED_REACH_M: f32 = 100.0;

/// One that an action acts on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ActedOn {
    /// The player or mob.
    pub(super) entity: u64,
    /// Where it is.
    pub(super) position: Position,
    /// It is a mob, the acting mob's ally.
    pub(super) ally: bool,
}

/// Whom a node picked when it last looked, the first to act on first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NodePick {
    node: NodeId,
    at_ms: u64,
    entities: Vec<u64>,
}

/// The action or move whose targets are a node's pick and not the mob's own target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Aim {
    /// The slot of the action or move.
    pub(super) slot: nw_ai::brain::Slot,
    /// The node that picks: its own, or the tracker above it.
    pub(super) node: NodeId,
}

/// The node whose pick `node` acts on: itself, else the innermost of `trackers`.
pub(super) fn picking_node(data: &AiData, node: NodeId, trackers: &[NodeId]) -> Option<NodeId> {
    let own = data.node(node).kind.targeting().is_some();
    own.then_some(node).or_else(|| trackers.last().copied())
}

impl MindState {
    /// Whether an action, a move or a tracker that acts on the pick of `node` runs.
    fn runs_pick(&self, node: NodeId) -> bool {
        self.trackers.contains(&node) || self.aim.is_some_and(|aim| aim.node == node)
    }

    /// A tracker starts. One whose last pick still runs picks anew; else the pick is the one its
    /// plan was made with.
    pub(super) fn start_tracker(&mut self, tracker: NodeId) {
        self.renew_pick(tracker);
        self.trackers.push(tracker);
    }

    /// The action or move `slot` of `node` starts: it acts on the pick of the node
    /// [`picking_node`] gives, else on the mob's own target.
    pub(super) fn start_aim(&mut self, data: &AiData, slot: nw_ai::brain::Slot, node: NodeId) {
        let picks = picking_node(data, node, &self.trackers);
        if picks == Some(node) {
            self.renew_pick(node);
        }
        self.aim = picks.map(|node| Aim { slot, node });
    }

    /// The action or move `slot` ends.
    pub(super) fn end_aim(&mut self, slot: nw_ai::brain::Slot) {
        self.aim = self.aim.filter(|aim| aim.slot != slot);
    }

    fn renew_pick(&mut self, node: NodeId) {
        if self.runs_pick(node) {
            self.node_picks.retain(|pick| pick.node != node);
        }
    }

    /// Drops the picks of nodes that do not run and whose look at `now_ms` is old.
    pub(super) fn drop_old_picks(&mut self, now_ms: u64) {
        let mut picks = std::mem::take(&mut self.node_picks);
        picks.retain(|pick| self.runs_pick(pick.node) || now_ms < pick.at_ms + EVALUATION_MS);
        self.node_picks = picks;
    }
}

impl View<'_> {
    /// The mobs within [`TAGGED_REACH_M`], itself among them.
    pub(super) fn mobs_in_reach(&self) -> impl Iterator<Item = &NearMob> {
        self.others
            .mobs
            .iter()
            .filter(|mob| mob.position.horizontal_distance(self.at) <= TAGGED_REACH_M)
    }

    /// Those the profile `profile` weighs for a node with tag filter `tag`, the mob's own target
    /// first (our choice: equal scores keep this order, so a profile with flat curves that leaves
    /// out its top target leaves out the one the mob fights), with what its curves read.
    fn candidates(&self, profile: &TargetingProfile, tag: NameId) -> Vec<(ActedOn, Candidate)> {
        let state = self.state;
        let named = |tag: NameId| !self.ai.name(tag).is_empty();
        let wanted = |tags: &dyn Fn(NameId) -> bool| {
            (!named(tag) || tags(tag))
                && (profile.tag_filters.is_empty()
                    || profile.tag_filters.iter().any(|tag| tags(*tag)))
        };
        let sight_m = state.vision(self.ai, true).map(|(_, distance)| distance);
        let in_sight = |place: Position| {
            sight_m.is_none_or(|sight| place.horizontal_distance(self.at) <= sight)
        };
        let weighed = |place: Position, threat: f32, ally: Option<Ally>| Candidate {
            distance_m: place.horizontal_distance(self.at),
            height_m: place.z - self.at.z,
            threat,
            ally,
        };
        let is_player = |tag: NameId| self.ai.name(tag) == PLAYER_TAG;
        let players = self
            .others
            .seen
            .iter()
            .filter(|_| !state.resetting(self.ai) && wanted(&is_player))
            .filter(|player| !state.spared.contains(&player.entity))
            .filter(|player| state.target == Some(player.entity) || in_sight(player.position))
            .map(|player| {
                // Threat of some million points at most.
                #[allow(clippy::cast_precision_loss, reason = "a weight, not a count")]
                let threat = state.threat.of(player.entity) as f32;
                let acted_on = ActedOn {
                    entity: player.entity,
                    position: player.position,
                    ally: false,
                };
                (acted_on, weighed(player.position, threat, None))
            });
        let mobs = self
            .mobs_in_reach()
            .filter(|_| named(tag) || profile.weighs_allegiance())
            .filter(|mob| !mob.is_object || named(tag) || !profile.tag_filters.is_empty())
            .filter(|mob| mob.entity != self.others.entity)
            .filter(|mob| wanted(&|tag| mob.tags.contains(&tag)))
            .filter(|mob| named(tag) || in_sight(mob.position))
            .map(|mob| {
                let acted_on = ActedOn {
                    entity: mob.entity,
                    position: mob.position,
                    ally: true,
                };
                let ally = Ally {
                    in_combat: mob.in_combat,
                    health_share: mob.health_share,
                };
                (acted_on, weighed(mob.position, 0.0, Some(ally)))
            });
        let mut candidates: Vec<(ActedOn, Candidate)> = players.chain(mobs).collect();
        candidates.sort_by_key(|(acted_on, _)| Some(acted_on.entity) != state.target);
        candidates
    }

    /// Whom node `node` picks, the first to act on first. It keeps its last pick between two
    /// looks (module notes).
    fn targets_of(&self, node: NodeId) -> Vec<ActedOn> {
        let data = self.ai.data();
        let Some(targeting) = data.node(node).kind.targeting() else {
            return Vec::new();
        };
        let Some(profile) = data.targeting_profile(&targeting.profile) else {
            return Vec::new();
        };
        let candidates = self.candidates(profile, targeting.tag_filter);
        let find = |entity: u64| {
            candidates
                .iter()
                .map(|(acted_on, _)| *acted_on)
                .find(|acted_on| acted_on.entity == entity)
        };
        // Whole milliseconds.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "whole milliseconds"
        )]
        let every_ms = targeting
            .evaluation_ms
            .and_then(|every| every.number(&NoBoard))
            .filter(|every| *every > 0.0)
            .map_or(EVALUATION_MS, |every| every as u64);
        let mut picks = self.node_picks.borrow_mut();
        let last = picks.iter().position(|pick| pick.node == node);
        let old: Vec<ActedOn> = last
            .map(|last| &picks[last].entities)
            .into_iter()
            .flatten()
            .filter_map(|entity| find(*entity))
            .collect();
        if last.is_some_and(|last| self.now_ms < picks[last].at_ms + every_ms) {
            return old;
        }
        let mut rng = self.picks.get();
        let weighed: Vec<Candidate> = candidates.iter().map(|(_, weighed)| *weighed).collect();
        let fresh = profile.pick(&weighed, targeting.limits, &mut rng);
        self.picks.set(rng);
        let keeps = self.state.runs_pick(node)
            && !old.is_empty()
            && (profile.method == TargetSelectionMethod::Random || fresh.is_empty());
        let targets = if keeps {
            old
        } else {
            fresh.into_iter().map(|index| candidates[index].0).collect()
        };
        let pick = NodePick {
            node,
            at_ms: self.now_ms,
            entities: targets.iter().map(|target| target.entity).collect(),
        };
        match last {
            Some(last) => picks[last] = pick,
            None => picks.push(pick),
        }
        targets
    }

    /// Whether action or move `node` wants a tagged object that is not near
    /// (`RootTarget`, `Horus_Facing_Location`: no slice of the AI data has these tags). Our
    /// choice: it then acts on the mob's own target, for in retail the object is there and the
    /// action plays.
    fn lacks_its_object(&self, node: NodeId) -> bool {
        let kind = &self.ai.data().node(node).kind;
        !matches!(kind, NodeKind::ActionTargetTracker { .. })
            && kind.targeting().is_some_and(|targeting| {
                let tag = self.ai.name(targeting.tag_filter);
                !tag.is_empty()
                    && tag != PLAYER_TAG
                    && !self
                        .mobs_in_reach()
                        .any(|mob| mob.tags.contains(&targeting.tag_filter))
            })
    }

    /// The targets of an action, a move or a tracker on the pick of `node`; `None`: the mob's own.
    pub(super) fn acted_on(&self, node: NodeId) -> Option<Vec<ActedOn>> {
        (!self.lacks_its_object(node)).then(|| self.targets_of(node))
    }

    /// The action targets where the tree is now ([`nw_ai::World::scope_targets`]); `None`
    /// outside of any node that picks.
    pub(super) fn action_targets(&self) -> Option<Vec<ActedOn>> {
        let node = self.scope.borrow().last().copied()?;
        self.acted_on(node)
    }

    /// The other mobs a remote action of the tree acts on now: with `all`, every mob of its
    /// targets, else the first; or target `index` of an enclosing `ForEachTargetDecorator`. A
    /// player's slice triggers and blackboard are **Unknown**, so no player is among them.
    pub(super) fn remote_targets(&self, all: bool, index: Option<u32>) -> Vec<u64> {
        let mobs = self
            .action_targets()
            .into_iter()
            .flatten()
            .filter(|target| target.ally)
            .map(|target| target.entity);
        match index {
            Some(index) => mobs.skip(index as usize).take(1).collect(),
            None if all => mobs.collect(),
            None => mobs.take(1).collect(),
        }
    }

    /// Whether the remote action `kind` has a mob to act on.
    pub(super) fn reaches(&self, kind: &NodeKind, index: Option<u32>) -> bool {
        let all = !matches!(
            kind,
            NodeKind::TriggerRemoteEntity {
                all_targets: false,
                ..
            }
        );
        !self.remote_targets(all, index).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use nw_ai::data::ProcWindow;
    use nw_ai::node::AssetRef;
    use nw_ai::targeting::{Curve, CurveForm, TargetInput};
    use nw_ai::value::{Param, Value};
    use nw_content::mob_prefabs::ASSET_ID_LEN;
    use nw_sim_core::Seen;
    use nw_sim_core::test_support::FlatGround;

    use super::super::test_support::{
        TEST_ATTACK_TASK, TEST_HIT_S, nearest_ally_in, profile_in, test_ai_data, test_curve,
    };
    use super::super::{
        AIM_AT_TARGET_PARAM, AiRates, CAST_CLIP, LookAssets, MobAi, SPELL_NAME_PARAM, Surroundings,
        Thought, TreeMind,
    };
    use super::*;
    use crate::mob_homing::PARAM_TRUE;

    const START: Position = Position {
        x: 100.0,
        y: 100.0,
        z: 10.0,
    };
    const STEP_MS: usize = 33;
    /// The first attack of the test tree ends before this.
    const FIRST_ATTACK_MS: u64 = 1_400;
    /// The player the test mob fights: the nearest one.
    const NEAR: u64 = 7;
    const FAR: u64 = 8;
    const FARTHER: u64 = 9;
    const ALLY: u64 = 50;

    fn east(entity: u64, metres: f32) -> Seen {
        Seen {
            entity,
            position: Position {
                x: START.x + metres,
                ..START
            },
            facing: None,
        }
    }

    fn name_in(data: &mut AiData, text: &str) -> NameId {
        data.names.push(text.to_owned());
        NameId::try_from(data.names.len() - 1).expect("name id")
    }

    fn distance(line: [f32; 4], limits: [f32; 2]) -> Curve {
        test_curve(TargetInput::VisualProximity, CurveForm::Power, line, limits)
    }

    /// The test AI whose attack also casts a spell when it hits, at whom `profile` picks, at
    /// most `max` of them (-1: the profile's own count).
    fn caster(
        profile: impl FnOnce(&mut AiData) -> [u8; ASSET_ID_LEN],
        tag: &str,
        max: i64,
    ) -> MobAi {
        let mut data = test_ai_data();
        let guid = profile(&mut data);
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let tag = name_in(&mut data, tag);
        let attack = data
            .nodes
            .iter_mut()
            .find_map(|node| match &mut node.kind {
                NodeKind::Cage(params) if params.task.value == Some(Value::Text(task)) => {
                    Some(params)
                }
                _ => None,
            })
            .expect("the attack node");
        attack.target.profile = Some(AssetRef { guid, hint: None });
        attack.target.tag_filter = tag;
        attack.target.limits.max_targets = Param::literal(Value::Int(max));
        let mut param = |name: &str, value: &str| {
            let name = name_in(&mut data, name);
            (name, name_in(&mut data, value))
        };
        let params = vec![
            param(SPELL_NAME_PARAM, "Test_Spell"),
            param(AIM_AT_TARGET_PARAM, PARAM_TRUE),
        ];
        let kind = name_in(&mut data, CAST_CLIP);
        let action = data.grids[0].action(task).expect("its action") as usize;
        data.cage_actions[action].variants[0]
            .windows
            .push(ProcWindow {
                kind,
                start_s: TEST_HIT_S,
                end_s: None,
                params,
                shapes: Vec::new(),
            });
        MobAi::new(data, AiRates::default(), LookAssets::new())
    }

    /// What the mob does in its first attack, with the players `seen` gives at each moment.
    fn first_attack(ai: &MobAi, mobs: &[NearMob], seen: impl Fn(u64) -> Vec<Seen>) -> Thought {
        let ground = FlatGround(START.z);
        let mut mind = TreeMind::new(ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut all = Thought::default();
        for now_ms in (0..FIRST_ATTACK_MS).step_by(STEP_MS) {
            let seen = seen(now_ms);
            let around = Surroundings {
                now_ms,
                seen: &seen,
                ground: &ground,
                health_share: 1.0,
                entity: 1,
                mobs,
                held: None,
                paths: None,
            };
            let thought = mind.step(ai, &mut at, &around);
            all.casts.extend(thought.casts);
            all.hits.extend(thought.hits);
        }
        all
    }

    fn cast_at(thought: &Thought) -> Vec<Option<u64>> {
        thought
            .casts
            .iter()
            .map(|cast| cast.target.map(|(entity, _)| entity))
            .collect()
    }

    fn furthest(data: &mut AiData) -> [u8; ASSET_ID_LEN] {
        profile_in(
            data,
            TargetSelectionMethod::HighestScore,
            vec![distance([1.0, 1.0, 0.0, 0.0], [1.0, 50_000.0])],
        )
    }

    fn beyond_10_m(data: &mut AiData) -> [u8; ASSET_ID_LEN] {
        profile_in(
            data,
            TargetSelectionMethod::Random,
            vec![distance([1.0, 1.0, 0.0, 0.0], [10.0, 50.0])],
        )
    }

    /// `spellcurves/furthest_target.curveconfiglist`, build 25810808: the attack and its spell go
    /// to the farthest player, not to the one the mob fights.
    #[test]
    fn a_furthest_target_attack_goes_to_the_farthest_player() {
        let players = |_| vec![east(NEAR, 2.0), east(FAR, 15.0), east(FARTHER, 9.0)];
        let thought = first_attack(&caster(furthest, "", -1), &[], players);
        assert_eq!(cast_at(&thought), [Some(FAR)]);
        let struck: Vec<u64> = thought.hits.iter().map(|hit| hit.target).collect();
        assert_eq!(struck, [FAR]);
    }

    /// `spellcurves/target_greaterthan_10m_random.curveconfiglist`, build 25810808: with nobody
    /// beyond 10 m the action does not start.
    #[test]
    fn an_attack_for_a_far_target_waits_for_one() {
        let ai = caster(beyond_10_m, "", -1);
        let close = |_| vec![east(NEAR, 2.0), east(FAR, 8.0)];
        assert!(cast_at(&first_attack(&ai, &[], close)).is_empty());
        let one_far = |_| vec![east(NEAR, 2.0), east(FAR, 12.0)];
        assert_eq!(cast_at(&first_attack(&ai, &[], one_far)), [Some(FAR)]);
    }

    /// The same profile: a pick holds to the end of the action it was made for (our choice,
    /// module notes), also when the player comes nearer than 10 m.
    #[test]
    fn a_running_attack_keeps_whom_it_picked() {
        const COMES_NEARER_MS: u64 = 200;
        let ai = caster(beyond_10_m, "", -1);
        let players = |now_ms| {
            let far_m = if now_ms < COMES_NEARER_MS { 12.0 } else { 6.0 };
            vec![east(NEAR, 2.0), east(FAR, far_m)]
        };
        let thought = first_attack(&ai, &[], players);
        assert_eq!(cast_at(&thought), [Some(FAR)]);
        let (_, place) = thought.casts[0].target.expect("a target");
        assert_eq!(place, east(FAR, 6.0).position, "where the player is now");
    }

    /// `default_random` with at most 4 targets (`icegolem` phase 3, build 25810808): one spell
    /// on each player it picks.
    #[test]
    fn an_attack_on_several_targets_casts_on_each() {
        let any = |data: &mut AiData| profile_in(data, TargetSelectionMethod::Random, Vec::new());
        let players = |_| vec![east(NEAR, 2.0), east(FAR, 12.0), east(FARTHER, 9.0)];
        let mut cast = cast_at(&first_attack(&caster(any, "", 4), &[], players));
        cast.sort_unstable();
        assert_eq!(cast, [Some(NEAR), Some(FAR), Some(FARTHER)]);
        let two = cast_at(&first_attack(&caster(any, "", 2), &[], players));
        assert_eq!(two.len(), 2);
    }

    /// `randomally.curveconfiglist` with the tag `RootTarget` (build 25810808): the spell goes
    /// to the tagged object, the blow of the same action to the player the mob fights. With no
    /// such object near both go to that player.
    #[test]
    fn a_tagged_ally_is_cast_at_and_not_struck() {
        const ROOT: &str = "RootTarget";
        /// More than the mob walks in its attack.
        const BEYOND_REACH_M: f32 = 10.0;
        let ai = caster(nearest_ally_in, ROOT, -1);
        let object = NearMob {
            entity: ALLY,
            position: east(ALLY, 5.0).position,
            tags: vec![ai.data().name_id(ROOT).expect("the tag")],
            is_object: true,
            in_combat: false,
            health_share: 1.0,
        };
        let elsewhere = NearMob {
            position: east(ALLY, TAGGED_REACH_M + BEYOND_REACH_M).position,
            ..object.clone()
        };
        let thought = first_attack(&ai, &[object], |_| vec![east(NEAR, 2.0)]);
        assert_eq!(cast_at(&thought), [Some(ALLY)]);
        assert_eq!(thought.hits[0].target, NEAR);
        let apart = first_attack(&ai, &[elsewhere], |_| vec![east(NEAR, 2.0)]);
        assert_eq!(cast_at(&apart), [Some(NEAR)], "the object of another arena");
        let alone = first_attack(&ai, &[], |_| vec![east(NEAR, 2.0)]);
        assert_eq!(cast_at(&alone), [Some(NEAR)]);
    }
}
