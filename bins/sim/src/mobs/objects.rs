// SPDX-License-Identifier: AGPL-3.0-or-later
//! The objects of the encounters that take part in the trees of the mobs: one with a tree of its
//! own thinks with it, and one with networked tags is a place that a tree finds by its tag.
//!
//! Observed: the core of Yonas and the cannons of the dynasty shipyard have a tree in their
//! slice, no animation graph and no health that a hit takes down; Yonas's tree sets `Phase_3` on
//! the thing tagged `YonasCore`, and the core's tree shoots at three things tagged
//! `MagicLocation`. So these stay objects: no hit, no kill and no corpse comes from them.

use nw_ai::data::{Beam, BeamSource, OwnLink, SliceTriggerRef};
use nw_ai::value::NameId;
use nw_content::mob_prefabs::ASSET_ID_LEN;
use nw_content::spell_slices::SliceMark;
use nw_content::tree_things::{PLACED_MARKS, tree_thing};
use nw_sim_core::{Ground, Position, Seen, weighted};

use super::{Mobs, PlayerGrid, position_of, ring, seen_of};
use crate::mob_ai::{
    BeamOrder, BroughtThing, MobAi, NearMob, RemoteFact, Summon, Surroundings, Thought, TreeMind,
};

/// the entity numbers of [`PLACED_MARKS`]
const PLACED_MARK_ENTITY_BASE: u64 = 1 << 48;
/// what stands this near to a mark came out there, m
const ON_MARK_M: f32 = 0.1;
/// the rolls that a mark of share 1 takes, so that one of 0.001 takes one
const SHARE_ROLLS: f32 = 1_000.0;

/// a place where what its tree spawns comes out
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnMark {
    /// where it stands
    pub at: Position,
    /// radians
    pub yaw_rad: f32,
    /// its share among the free ones
    pub share: f32,
}

/// a thing that a tree or a clip makes and that is no creature
#[derive(Debug, Clone, PartialEq)]
pub struct ThingOrder {
    /// the mob it comes from: `by`, or the mob that spawned the object `by`
    pub mob: u64,
    /// the mob or object whose tree makes it
    pub by: u64,
    /// the asset of its slice
    pub asset: [u8; ASSET_ID_LEN],
    /// where it stands
    pub at: Position,
    /// radians
    pub yaw_rad: f32,
    /// the death of `mob` brings it, so it goes on without that
    pub alone: bool,
}

/// a thing of this slice asset that this mob brought
pub type LetGo = (u64, [u8; ASSET_ID_LEN]);

impl ThingOrder {
    /// the order for what a clip brings; `mob` and `by` are its fields of the same name
    pub(super) const fn of(thing: BroughtThing, (mob, by): (u64, u64), alone: bool) -> Self {
        Self {
            mob,
            by,
            asset: thing.asset,
            at: thing.at,
            yaw_rad: thing.yaw_rad,
            alone,
        }
    }
}

/// a signal that a tree sent to a thing, which it found by its tag (`TriggerRemoteEntity`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSignal {
    /// the mob or object whose tree sent it
    pub sender: u64,
    /// the mob, object, encounter root or thing of a spell that gets it
    pub target: u64,
    /// its name
    pub name: String,
    /// the clients get the 3135 of the target from [`Mobs::take_triggers`]
    pub told: bool,
    /// its own death sent it: what it does goes on on the body
    pub dying: bool,
}

/// `off` metres from `at` in the frame of a thing turned `yaw_rad`
pub fn turned_off(at: Position, yaw_rad: f32, off: [f32; 3]) -> Position {
    let (sin, cos) = yaw_rad.sin_cos();
    let [x, y, z] = off;
    Position {
        x: at.x + x * cos - y * sin,
        y: at.y + x * sin + y * cos,
        z: at.z + z,
    }
}

/// An object that a [`Mobs`] takes in.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedObject {
    /// Its entity number.
    pub entity: u64,
    /// The asset of its slice.
    pub asset: [u8; ASSET_ID_LEN],
    /// Where it stands.
    pub at: Position,
    /// Its facing, radians.
    pub yaw_rad: f32,
    /// The networked tags of its slice.
    pub tags: Vec<String>,
    /// The mob or object that spawned it.
    pub owner: Option<u64>,
    /// where what its tree spawns comes out; empty: around it
    pub marks: Vec<SpawnMark>,
}

/// a thing that the slice of a mob sets up as the mob comes
#[derive(Debug, Clone, PartialEq)]
pub struct OwnThing {
    /// its slice
    pub slice: String,
    /// where it stands
    pub at: Position,
    /// its facing, radians
    pub yaw_rad: f32,
    /// its size; `None` for one with that of its slice
    pub scale: Option<f32>,
    /// how it hangs on the mob, its body in the frame of the mob
    pub link: Option<OwnLink>,
    /// the slice asset of one that is a creature
    pub creature: Option<[u8; ASSET_ID_LEN]>,
}

/// An object as the trees see it.
#[derive(Debug, Clone)]
pub(super) struct ObjectMind {
    at: Position,
    yaw_rad: f32,
    tags: Vec<NameId>,
    pub(super) owner: Option<u64>,
    marks: Vec<SpawnMark>,
    /// `None`: a tagged place.
    pub(super) mind: Option<TreeMind>,
}

/// What a tree did to others and to its own slice in one step.
#[derive(Debug, Default)]
pub(super) struct Sent {
    pub(super) summons: Vec<Summon>,
    pub(super) triggers: Vec<SliceTriggerRef>,
    pub(super) remote_triggers: Vec<(u64, NameId)>,
    pub(super) remote_facts: Vec<RemoteFact>,
    pub(super) launches: Vec<Position>,
    /// its orders to those it spawned
    pub(super) calls: Vec<u32>,
    pub(super) things: Vec<BroughtThing>,
    /// the slice asset of each thing whose clip ended
    pub(super) let_go: Vec<[u8; ASSET_ID_LEN]>,
    pub(super) creatures: Vec<BroughtThing>,
    /// the beams that it switched
    pub(super) beams: Vec<BeamOrder>,
}

impl Sent {
    /// What `thought` sends.
    pub(super) fn of(thought: &mut Thought) -> Self {
        Self {
            summons: std::mem::take(&mut thought.summons),
            triggers: std::mem::take(&mut thought.triggers),
            remote_triggers: std::mem::take(&mut thought.remote_triggers),
            remote_facts: std::mem::take(&mut thought.remote_facts),
            launches: std::mem::take(&mut thought.launches),
            calls: std::mem::take(&mut thought.calls),
            things: std::mem::take(&mut thought.things),
            let_go: std::mem::take(&mut thought.let_go),
            creatures: std::mem::take(&mut thought.creatures),
            beams: std::mem::take(&mut thought.beams),
        }
    }
}

impl SpawnMark {
    /// `mark` of the slice of a thing at `at` that is turned `yaw_rad`
    pub fn of(mark: &SliceMark, (at, yaw_rad): (Position, f32)) -> Self {
        Self {
            at: turned_off(at, yaw_rad, mark.at),
            yaw_rad: yaw_rad + mark.yaw_rad,
            share: mark.share,
        }
    }

    /// the rolls that pick it
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of 0 to 1"
    )]
    fn rolls(&self) -> u32 {
        ((self.share * SHARE_ROLLS).round() as u32).max(1)
    }
}

impl ObjectMind {
    /// where it stands
    pub(super) const fn at(&self) -> Position {
        self.at
    }

    /// One step of its tree at `now_ms`, among the mobs `near` and the players `seen`. It stands
    /// where it is: its card has one place.
    fn step(
        &mut self,
        ai: &MobAi,
        entity: u64,
        (seen, near): (&[Seen], &[NearMob]),
        ground: &(dyn Ground + Sync),
        now_ms: u64,
    ) -> Option<Sent> {
        let mind = self.mind.as_mut().filter(|mind| mind.due(now_ms))?;
        let around = Surroundings {
            now_ms,
            seen,
            ground,
            health_share: 1.0,
            entity,
            mobs: near,
            held: None,
            paths: None,
        };
        let mut at = self.at;
        let mut thought = mind.step(ai, &mut at, &around);
        thought.calls.extend(mind.take_orders());
        Some(Sent::of(&mut thought))
    }
}

impl Mobs {
    /// The trees of the mobs take `object` in; one with no tree, no tag and no owner is nothing
    /// to them.
    pub fn add_object(&mut self, object: &PlacedObject) {
        let mind = self.ai.archetype_of(&object.asset).and_then(|archetype| {
            TreeMind::new(
                &self.ai,
                archetype,
                object.at,
                object.yaw_rad,
                object.entity,
                None,
            )
        });
        let tags = self.known_tags(&object.tags);
        if mind.is_none() && tags.is_empty() && object.owner.is_none() {
            return;
        }
        self.objects.insert(
            object.entity,
            ObjectMind {
                at: object.at,
                yaw_rad: object.yaw_rad,
                tags,
                owner: object.owner,
                marks: object.marks.clone(),
                mind,
            },
        );
    }

    /// the trees take in the places of the level `folder` that no slice of the client holds; they
    /// stand for good
    pub fn add_placed_marks(&mut self, folder: &str) {
        for (entity, mark) in (PLACED_MARK_ENTITY_BASE..).zip(PLACED_MARKS) {
            if mark.level == folder {
                let [x, y, z] = mark.at;
                self.add_tagged_thing(entity, (Position { x, y, z }, 0.0), &[mark.tag.to_owned()]);
            }
        }
    }

    /// the tags of `tags` that a tree names
    fn known_tags(&self, tags: &[String]) -> Vec<NameId> {
        tags.iter()
            .filter_map(|tag| self.ai.data().name_id(tag))
            .collect()
    }

    /// thing `entity` of a spell stands at `at`; the trees find it by its `tags`, and it does not
    /// think here
    pub fn add_tagged_thing(
        &mut self,
        entity: u64,
        (at, yaw_rad): (Position, f32),
        tags: &[String],
    ) {
        let tags = self.known_tags(tags);
        if !tags.is_empty() {
            self.objects.insert(
                entity,
                ObjectMind {
                    at,
                    yaw_rad,
                    tags,
                    owner: None,
                    marks: Vec::new(),
                    mind: None,
                },
            );
        }
    }

    /// object `entity` went to `at`
    pub fn move_object(&mut self, entity: u64, at: Position) {
        if let Some(object) = self.objects.get_mut(&entity) {
            object.at = at;
        }
    }

    /// the objects that a tree finds by `tag`, and their places
    #[cfg(test)]
    pub fn tagged(&self, tag: &str) -> Vec<(u64, Position)> {
        let tag = self.ai.data().name_id(tag);
        self.near_objects()
            .filter(|object| object.tags.iter().any(|own| Some(*own) == tag))
            .map(|object| (object.entity, object.position))
            .collect()
    }

    /// the marks of object `entity`
    #[cfg(test)]
    pub fn marks_of(&self, entity: u64) -> &[SpawnMark] {
        let object = self.objects.get(&entity);
        object.map_or(&[][..], |object| object.marks.as_slice())
    }

    /// Forgets the objects that no longer stand. The mobs that such an object spawned go with it,
    /// the living and the dead.
    ///
    /// Observed (recordings 941 and 995): 0.52 s and 0.55 s after the death of the corrupted naga
    /// all that her vent manager had spawned went at once, two with health left and six bodies
    /// before their time. The tree of the manager gives no order on to them.
    pub fn keep_objects(&mut self, stands: impl Fn(u64) -> bool) {
        let mut gone = Vec::new();
        self.objects.retain(|entity, _| {
            let stays = *entity >= PLACED_MARK_ENTITY_BASE || stands(*entity);
            if !stays {
                gone.push(*entity);
            }
            stays
        });
        if gone.is_empty() {
            return;
        }
        let spawned: Vec<u32> = self
            .summoned
            .iter()
            .filter(|(_, summoned)| gone.contains(&summoned.owner))
            .map(|(index, _)| *index)
            .collect();
        for index in spawned {
            self.unsummon(index);
        }
    }

    /// the mob that `entity` fights for: the one an object comes from, also by way of another
    /// object, else itself
    pub fn master_of(&self, entity: u64) -> u64 {
        let owner_of = |entity: &u64| self.objects.get(entity).and_then(|object| object.owner);
        std::iter::successors(Some(entity), owner_of)
            .last()
            .unwrap_or(entity)
    }

    /// the tree of `object` stops: a hit broke it
    pub fn stop_object(&mut self, object: u64) {
        if let Some(object) = self.objects.get_mut(&object) {
            object.mind = None;
        }
    }

    /// The objects that the slice of mob `owner` spawned.
    pub fn objects_of(&self, owner: u64) -> Vec<u64> {
        self.objects
            .iter()
            .filter(|(_, object)| object.owner == Some(owner))
            .map(|(entity, _)| *entity)
            .collect()
    }

    /// Where the launcher `entity` stands, its facing and its size.
    pub fn launcher_stance(&self, entity: u64) -> Option<(Position, f32, f32)> {
        if let Some(object) = self.objects.get(&entity) {
            return Some((object.at, object.yaw_rad, object.mind.as_ref()?.scale()));
        }
        let mind = self.tree(entity)?;
        Some((self.places(entity)?.0, mind.yaw(), mind.scale()))
    }

    /// what the slice of mob `entity` sets up: its launchers and its things with a tag.
    ///
    /// Observed (581, 655, 887, 917, 956 and 997): the places of the slice grow with the mob; the
    /// vent of a naga of 1.25 stands at 1.25 times its place
    pub fn own_things(&self, entity: u64) -> Vec<OwnThing> {
        let Some(mind) = self.tree(entity) else {
            return Vec::new();
        };
        let Some(arch) = self
            .ai
            .arch(mind.archetype())
            .filter(|arch| !arch.own_launchers.is_empty())
        else {
            return Vec::new();
        };
        let Some((_, at)) = self.places(entity) else {
            return Vec::new();
        };
        let (yaw, scale) = (mind.yaw(), mind.scale());
        let grown = |place: [f32; 3]| place.map(|along| along * scale);
        arch.own_launchers
            .iter()
            .map(|own| OwnThing {
                slice: self.ai.name(own.slice).to_owned(),
                at: turned_off(at, yaw, grown(own.at)),
                yaw_rad: yaw + own.yaw_rad,
                scale: own.scale.map(|own| own * scale),
                link: own.link.map(|link| OwnLink {
                    body: grown(link.body),
                    ..link
                }),
                creature: own.creature,
            })
            .collect()
    }

    /// where the point `off` in the frame of mob `entity` is now, while its card shows
    pub fn point_of(&self, entity: u64, off: [f32; 3]) -> Option<Position> {
        Some(turned_off(
            self.places(entity)?.0,
            self.facing(entity)?,
            off,
        ))
    }

    /// The objects as the trees of the others see them.
    pub(super) fn near_objects(&self) -> impl Iterator<Item = NearMob> + '_ {
        self.objects
            .iter()
            .filter(|(_, object)| !object.tags.is_empty())
            .map(|(entity, object)| NearMob {
                entity: *entity,
                position: object.at,
                tags: object.tags.clone(),
                is_object: true,
                in_combat: false,
                health_share: 1.0,
            })
    }

    /// The trees of the objects with a player within `wake_m` run at `now_ms`.
    pub(super) fn step_objects(
        &mut self,
        players: &PlayerGrid,
        near: &[NearMob],
        ground: &(dyn Ground + Sync),
        (wake_m, now_ms): (f32, u64),
    ) {
        let mut done = Vec::new();
        let minds = self.objects.iter_mut();
        for (entity, object) in minds.filter(|(_, object)| object.mind.is_some()) {
            let seen: Vec<Seen> = players
                .near(object.at)
                .filter(|(_, position)| position.horizontal_distance(object.at) <= wake_m)
                .map(seen_of)
                .collect();
            if seen.is_empty() {
                continue;
            }
            if let Some(sent) = object.step(&self.ai, *entity, (&seen, near), ground, now_ms) {
                done.push((*entity, sent));
            }
        }
        for (entity, sent) in done {
            self.reach_others(entity, sent, ground, now_ms);
        }
    }

    /// What the tree of `from` sent goes to whom it is for; what it spawned gets its orders.
    pub(super) fn reach_others(
        &mut self,
        from: u64,
        sent: Sent,
        ground: &(dyn Ground + Sync),
        now_ms: u64,
    ) {
        for summon in sent.summons {
            // a thing stands at the very place of its mark
            let summon = if tree_thing(&summon.asset).is_some() {
                summon
            } else {
                summon.on_the_floor(ground)
            };
            self.summon(from, summon, now_ms);
        }
        self.run_own_triggers(from, sent.triggers, false);
        for (target, trigger) in sent.remote_triggers {
            self.trigger_remote(from, target, trigger);
        }
        for fact in sent.remote_facts {
            if let Some(mind) = self.mind_mut(fact.mob) {
                mind.set_remote_fact(&fact);
            }
        }
        self.launch_orders
            .extend(sent.launches.into_iter().map(|at| (from, at)));
        self.beam_orders
            .extend(sent.beams.into_iter().map(|order| (from, order)));
        for order in sent.calls {
            self.call(from, order);
        }
        let mob = self.master_of(from);
        let brought = sent.things.into_iter();
        self.thing_orders
            .extend(brought.map(|thing| ThingOrder::of(thing, (mob, from), false)));
        self.let_go
            .extend(sent.let_go.into_iter().map(|asset| (mob, asset)));
        for creature in sent.creatures {
            self.bring_creature(from, creature, ground, now_ms);
        }
    }

    /// `creature` comes out for `owner`, on the floor
    pub(super) fn bring_creature(
        &mut self,
        owner: u64,
        creature: BroughtThing,
        ground: &(dyn Ground + Sync),
        now_ms: u64,
    ) {
        let at = creature.at;
        let z = ground.floor_at(at.x, at.y, at.z).unwrap_or(at.z);
        let place = (Position { z, ..at }, creature.yaw_rad);
        self.bring_out(owner, creature.asset, vec![place], now_ms);
    }

    /// where each of what `owner` spawns with `summon` comes out, and its turn: on the marks of
    /// `owner`, else on a ring around the place of the summon, or around `home`.
    ///
    /// Observed (recording 1029, 36 minions and the vents of three fights): each came out on a mark,
    /// turned as the mark. A mark stays closed while what came out there lives (40 of 40 rounds),
    /// wherever it went. With no mark left, one is shared (2 of 2).
    pub(super) fn summon_places(
        &mut self,
        owner: u64,
        summon: &Summon,
        home: Position,
    ) -> Vec<(Position, f32)> {
        let marks = match self.objects.get(&owner) {
            Some(object) if summon.at.is_none() => object.marks.clone(),
            _ => Vec::new(),
        };
        if marks.is_empty() {
            let at = summon.at.unwrap_or(home);
            let places = ring(at.x, at.y, summon.count).into_iter();
            return places
                .map(|(x, y)| (Position { x, y, ..at }, 0.0))
                .collect();
        }
        let taken = self.taken_places(owner);
        let is_free = |mark: &SpawnMark| {
            let mut taken = taken.iter();
            !taken.any(|at| at.horizontal_distance(mark.at) <= ON_MARK_M)
        };
        let mut free: Vec<SpawnMark> = marks.iter().copied().filter(is_free).collect();
        let mut places = Vec::new();
        for _ in 0..summon.count {
            let from = if free.is_empty() { &marks } else { &free };
            let dice = &mut self.dice;
            let Some(mark) = weighted(|total| dice.below(total), from, SpawnMark::rolls).copied()
            else {
                break;
            };
            free.retain(|other| other.at != mark.at);
            places.push((mark.at, mark.yaw_rad));
        }
        places
    }

    /// where what `owner` spawned came out, of all that still stands
    fn taken_places(&self, owner: u64) -> Vec<Position> {
        let things = self.objects.values();
        let things = things.filter(|thing| thing.owner == Some(owner));
        let ordered = self.thing_orders.iter().filter(|thing| thing.by == owner);
        let mobs = self
            .summoned
            .iter()
            .filter(|(index, summoned)| summoned.owner == owner && self.is_alive(**index));
        things
            .map(|thing| thing.at)
            .chain(ordered.map(|thing| thing.at))
            .chain(mobs.map(|(_, summoned)| position_of(&summoned.spawn)))
            .collect()
    }

    /// The creatures and the objects that `owner` spawned get the order `order`, which its move, a
    /// clip of its move or its tree gives.
    ///
    /// Observed: `FireOrder` stands 1.03 s into Isabella's `Attack_Call_Volley`, its CRC32 is the
    /// order that the tree of her cannons waits for, and retail (recording 857) showed their
    /// shots 1.08 s after the start of her move.
    pub(super) fn call(&mut self, owner: u64, order: u32) {
        let summoned = self
            .summoned
            .iter()
            .filter(|(_, summoned)| summoned.owner == owner)
            .map(|(index, _)| super::mob_entity(*index));
        let called: Vec<u64> = summoned.chain(self.objects_of(owner)).collect();
        for entity in called {
            if let Some(mind) = self.mind_mut(entity) {
                mind.assign_order(order);
            }
        }
    }

    /// The tree of living mob or object `entity`.
    pub(super) fn mind_mut(&mut self, entity: u64) -> Option<&mut TreeMind> {
        if self.objects.contains_key(&entity) {
            return self.objects.get_mut(&entity)?.mind.as_mut();
        }
        self.tree_mut(entity)
    }

    /// The tree of mob or object `entity`.
    pub(super) fn mind(&self, entity: u64) -> Option<&TreeMind> {
        match self.objects.get(&entity) {
            Some(object) => object.mind.as_ref(),
            None => self.tree(entity),
        }
    }

    /// whether object `entity` stands and has a tree
    pub fn thinks(&self, entity: u64) -> bool {
        let object = self.objects.get(&entity);
        object.is_some_and(|object| object.mind.is_some())
    }

    /// whether a thing of slice `asset` has a tree and beams for it
    pub fn shoots_beams(&self, asset: &[u8; ASSET_ID_LEN]) -> bool {
        self.ai.archetype_of(asset).is_some_and(|archetype| {
            let arch = self.ai.arch(archetype);
            self.ai.has_tree(archetype) && arch.is_some_and(|arch| !arch.beams.is_empty())
        })
    }

    /// the beams of the slice of mob or object `entity`, when it runs a tree
    pub fn beams(&self, entity: u64) -> &[Beam] {
        let arch = self
            .mind(entity)
            .and_then(|mind| self.ai.arch(mind.archetype()));
        arch.map_or(&[][..], |arch| arch.beams.as_slice())
    }

    /// where `beam` of mob or object `entity` starts at `now_ms`, in its own space
    pub fn beam_source(&self, entity: u64, beam: &Beam, now_ms: u64) -> Option<BeamSource> {
        Some(self.mind(entity)?.beam_source(beam, now_ms))
    }

    /// whom the beams of mob or object `entity` aim at: its own target, else the one of its mob
    pub fn aims_at(&self, entity: u64) -> Option<u64> {
        let own = self.mind(entity).and_then(TreeMind::target);
        own.or_else(|| self.target(self.master_of(entity)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use nw_ai::build::Build;
    use nw_ai::data::{AiData, CageAction, CageCondition, Creature, FragmentLength, OwnLauncher};
    use nw_ai::keys::EngineKey;
    use nw_ai::node::{AssetRef, Gates, NodeId, NodeKind, ProjectileParams};
    use nw_ai::value::{CompareOp, Condition, ConditionGroup, Param, Value};
    use nw_content::tree_things::TREE_THINGS;
    use nw_formats::mannequin::DeathActivity;
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::mob_entity;
    use super::super::tests::{Flat, ROW_Y, SPAWN_X, TICK_MS, every, player_at, spawn_at};
    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
    use crate::combat::tests::test_combat;
    use crate::mob_ai::test_support::test_launcher;
    use crate::mob_ai::{AiRates, LookAssets, SliceVitals};

    const CANNON: [u8; ASSET_ID_LEN] = [5; ASSET_ID_LEN];
    const ENTITY: u64 = 1 << 44;
    /// The order of Isabella's cannons (their tree's literal).
    const FIRE_ORDER: u32 = 370_240_638;
    const TARGET: Position = Position {
        x: 1.0,
        y: 2.0,
        z: 3.0,
    };
    const PLACE: Position = Position {
        x: SPAWN_X + 5.0,
        y: ROW_Y,
        z: 0.0,
    };

    /// `child` runs while the thing has order `order`
    fn on_order(build: &mut Build, order: u32, child: NodeId) -> NodeId {
        let ordered = Condition {
            left: Param::of_key(build.key(EngineKey::AiOrder.name())),
            op: CompareOp::Equal,
            right: Param::literal(Value::Int(i64::from(order))),
            auto_plan: false,
            allow_dynamic_scaling: false,
        };
        build.node(NodeKind::BlackboardCondition {
            child: Some(child),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![ordered],
                },
                ..Gates::default()
            }),
        })
    }

    /// one shot at [`TARGET`] for each [`FIRE_ORDER`]
    fn shooting(build: &mut Build) -> NodeId {
        let target = build.target();
        let shoot = build.node(NodeKind::SpawnProjectile(Box::new(ProjectileParams {
            target,
            target_pos: Param::literal(Value::Vec3([TARGET.x, TARGET.y, TARGET.z])),
            use_all_available_targets: false,
            min_targets_per_shot: Param::UNSET,
            max_targets_per_shot: Param::UNSET,
            min_seconds_between_shots: Param::UNSET,
            max_seconds_between_shots: Param::UNSET,
        })));
        let complete = build.node(NodeKind::CompleteOrder);
        let fire = build.sequence(&[shoot, complete]);
        on_order(build, FIRE_ORDER, fire)
    }

    /// A thing that shoots at [`TARGET`] once for each [`FIRE_ORDER`], as the cannons' tree.
    fn cannon_data() -> AiData {
        let mut build = Build::default();
        let fire = shooting(&mut build);
        let idle = build.idle("Idle");
        let root = build.selector(&[fire, idle]);
        cannon_of(build, root)
    }

    /// a [`CANNON`] with the tree `root`
    fn cannon_of(build: Build, root: NodeId) -> AiData {
        let mut data = build.finish(root);
        data.archetypes[0].launcher = Some(test_launcher());
        data.creatures.push(Creature {
            asset: CANNON,
            archetype: 0,
        });
        data
    }

    fn mobs_with(data: AiData, looks: LookAssets, yaw_rad: f32) -> Mobs {
        mobs_of(MobAi::new(data, AiRates::default(), looks), yaw_rad)
    }

    fn mobs_of(ai: MobAi, yaw_rad: f32) -> Mobs {
        let boss = nw_world::records::VitalsSpawn {
            yaw_rad,
            ..spawn_at(SPAWN_X, TEST_MOB, TEST_LEVEL)
        };
        let mut mobs = Mobs::new(vec![boss].into(), &test_combat());
        mobs.ai = Arc::new(ai);
        mobs.set_cells(every);
        mobs
    }

    fn cannon(owner: Option<u64>) -> PlacedObject {
        PlacedObject {
            entity: ENTITY,
            asset: CANNON,
            at: PLACE,
            yaw_rad: 0.0,
            tags: Vec::new(),
            owner,
            marks: Vec::new(),
        }
    }

    /// The shots of the ticks from `from_ms` for a second.
    fn shots(mobs: &mut Mobs, from_ms: u64) -> Vec<(u64, Position)> {
        const RUN_MS: u64 = 1_000;
        for after_ms in (0..RUN_MS).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            mobs.tick(&[player_at(SPAWN_X)], from_ms + after_ms, &Flat, 1);
        }
        mobs.take_launch_orders()
    }

    #[test]
    fn a_cannon_fires_once_when_its_owner_calls() {
        let mut mobs = mobs_with(cannon_data(), LookAssets::new(), 0.0);
        mobs.add_object(&cannon(Some(mob_entity(0))));
        assert_eq!(shots(&mut mobs, 0), [], "it waits for its order");
        mobs.call(mob_entity(1), FIRE_ORDER);
        assert_eq!(shots(&mut mobs, 1_000), [], "the call of another");
        mobs.call(mob_entity(0), FIRE_ORDER);
        assert_eq!(shots(&mut mobs, 2_000), [(ENTITY, TARGET)]);
        assert_eq!(mobs.launcher_stance(ENTITY).map(|(at, ..)| at), Some(PLACE));
        mobs.keep_objects(|_| false);
        mobs.call(mob_entity(0), FIRE_ORDER);
        assert_eq!(shots(&mut mobs, 3_000), [], "it is gone");
        assert!(mobs.objects_of(mob_entity(0)).is_empty());
    }

    /// `naga_corrupted_corruptionventbehavior`, the tree of an object that the naga spawned,
    /// spawns `naga_corrupted_corruption_entity_minion`, and `pedestal_combatbehavior` gives its
    /// order on to what it spawned
    #[test]
    fn an_object_spawns_mobs_and_gives_its_order_on() {
        const PASS_ORDER: u32 = 633_481_182;
        const MINION: [u8; ASSET_ID_LEN] = [6; ASSET_ID_LEN];
        const MANAGER: u64 = ENTITY + 1;
        let mut build = Build::default();
        let spawn = build.node(NodeKind::ExecuteSpawn {
            slice: AssetRef {
                guid: MINION,
                hint: None,
            },
            alias: None,
            count: Param::literal(Value::Int(1)),
            position_key: None,
            use_owner_rotation: true,
        });
        let assign = build.node(NodeKind::AssignOrder { order: FIRE_ORDER });
        let complete = build.node(NodeKind::CompleteOrder);
        let pass = build.sequence(&[spawn, assign, complete]);
        let pass = on_order(&mut build, PASS_ORDER, pass);
        let fire = shooting(&mut build);
        let idle = build.idle("Idle");
        let root = build.selector(&[pass, fire, idle]);
        let minions = SliceVitals::of([(lowercase_crc32(TEST_MOB), MINION, true)], HashMap::new());
        let data = cannon_of(build, root);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mobs = mobs_of(ai.with_slice_vitals(minions), 0.0);
        mobs.add_object(&PlacedObject {
            entity: MANAGER,
            ..cannon(Some(mob_entity(0)))
        });
        mobs.add_object(&cannon(Some(MANAGER)));
        mobs.call(mob_entity(0), PASS_ORDER);
        // the order comes to an idle tree, which plans again on its one second clock
        let mut fired = shots(&mut mobs, 0);
        fired.extend(shots(&mut mobs, 1_000));
        assert_eq!(fired, [(ENTITY, TARGET)], "by the manager");
        let minions: Vec<_> = mobs
            .live_entities()
            .into_iter()
            .filter(|mob| *mob != mob_entity(0))
            .collect();
        let [minion] = minions[..] else {
            panic!("one minion: {minions:?}");
        };
        assert_eq!(mobs.asset(minion), Some(MINION));
        assert_eq!(mobs.places(minion).map(|(_, spawn)| spawn), Some(PLACE));
        assert_eq!(mobs.living_minions().get(&MANAGER), Some(&1));

        mobs.keep_objects(|entity| entity == MANAGER);
        assert!(mobs.live_entities().contains(&minion), "its manager stands");
        mobs.keep_objects(|_| false);
        assert!(!mobs.live_entities().contains(&minion), "gone with it");
        assert!(mobs.take_left().contains(&minion));
    }

    /// the death move of a caller orders `Despawn`, and the tree of what it called plays
    /// `Minion_Despawn`, whose `Death` kills it. Retail: in 102 of 134 plays the caller had died,
    /// lost its target or reset in the 3 s before, 186 of 199 plays ended with a dead mob
    #[test]
    fn a_despawn_order_of_the_caller_kills_the_mob_it_called() {
        const DESPAWN: u32 = 3_967_816_091;
        const DESPAWN_TASK: &str = "Minion_Despawn_CAGE_Task";
        const DEATH_MOVE: &str = "Death";
        const DESPAWN_S: f32 = 1.0;
        const MINION: [u8; ASSET_ID_LEN] = [6; ASSET_ID_LEN];
        let death = DeathActivity {
            after_s: Some(0.0),
            clears_credit: true,
        };
        let mut build = Build::default();
        let length = FragmentLength::Seconds(DESPAWN_S);
        let despawn = build.cage(DESPAWN_TASK, length, Vec::new());
        let complete = build.node(NodeKind::CompleteOrder);
        let despawn = build.sequence(&[despawn, complete]);
        let despawn = on_order(&mut build, DESPAWN, despawn);
        let idle = build.idle("Idle");
        let root = build.selector(&[despawn, idle]);
        let mut data = cannon_of(build, root);
        let task = data.name_id(DESPAWN_TASK).expect("the task");
        let action = data.grids[0].action(task).expect("its action") as usize;
        let dies = CageAction {
            action: data.intern(DEATH_MOVE),
            orders: vec![(CageCondition::True, DESPAWN)],
            ..data.cage_actions[action].clone()
        };
        let index = u32::try_from(data.cage_actions.len()).expect("action index");
        data.grids[0].actions.push((dies.action, index));
        data.grids[0].aliases = vec![(dies.action, dies.action)];
        data.cage_actions.push(dies);
        data.cage_actions[action].death = Some(death);
        data.creatures.push(Creature {
            asset: MINION,
            archetype: 0,
        });
        data.creatures.sort_by_key(|creature| creature.asset);
        let minions = SliceVitals::of([(lowercase_crc32(TEST_MOB), MINION, true)], HashMap::new());
        let looks = LookAssets::from([(lowercase_crc32(TEST_MOB), CANNON)]);
        let ai = MobAi::new(data, AiRates::default(), looks);
        let mut mobs = mobs_of(ai.with_slice_vitals(minions), 0.0);
        let caller = mob_entity(0);
        let summon = Summon {
            asset: MINION,
            count: 1,
            at: None,
        };
        mobs.summon(caller, summon, 0);
        let called = mobs.live_entities().into_iter();
        let called: Vec<u64> = called.filter(|mob| *mob != caller).collect();
        let [called] = called[..] else {
            panic!("one mob: {called:?}");
        };
        shots(&mut mobs, 0);
        assert_eq!(mobs.take_own_deaths(), [], "no order yet");
        mobs.call(called, DESPAWN);
        shots(&mut mobs, 1_000);
        assert_eq!(mobs.take_own_deaths(), [], "the order of another");
        mobs.died(caller, 2_000);
        shots(&mut mobs, 2_000);
        // the world ends the mob at the first one; here it goes on and plays the move again
        assert_eq!(mobs.take_own_deaths().first(), Some(&(called, death)));
    }

    /// retail: a swamp beast's call stands with its helper still alive from the last one, no
    /// cap; each counts for the `Minion_Count` of its owner
    #[test]
    fn a_creature_that_a_clip_brings_is_a_minion_of_its_mob() {
        const MINION: [u8; ASSET_ID_LEN] = [6; ASSET_ID_LEN];
        let minions = SliceVitals::of([(lowercase_crc32(TEST_MOB), MINION, true)], HashMap::new());
        let ai = MobAi::new(cannon_data(), AiRates::default(), LookAssets::new());
        let mut mobs = mobs_of(ai.with_slice_vitals(minions), 0.0);
        let place = Position {
            x: 2.0,
            y: 0.0,
            z: 0.0,
        };
        for _ in 0..2 {
            let creature = BroughtThing {
                asset: MINION,
                at: place,
                yaw_rad: 0.0,
            };
            let sent = Sent {
                creatures: vec![creature],
                ..Sent::default()
            };
            mobs.reach_others(mob_entity(0), sent, &Flat, 0);
        }
        assert!(mobs.take_thing_orders().is_empty());
        assert_eq!(mobs.living_minions().get(&mob_entity(0)), Some(&2));
    }

    /// Horus' doom manager brings his dooms: each is a thing of the manager and fights for him
    #[test]
    fn a_thing_of_a_thing_fights_for_the_mob() {
        const DOOM: u64 = ENTITY + 1;
        let mut mobs = mobs_with(cannon_data(), LookAssets::new(), 0.0);
        let horus = mob_entity(0);
        mobs.add_object(&cannon(Some(horus)));
        mobs.add_object(&PlacedObject {
            entity: DOOM,
            ..cannon(Some(ENTITY))
        });
        assert_eq!(mobs.objects_of(horus), [ENTITY]);
        assert_eq!(mobs.objects_of(ENTITY), [DOOM]);
        assert_eq!(mobs.master_of(DOOM), horus);
        assert_eq!(mobs.master_of(horus), horus);
    }

    /// the marks of the vent manager of Tempest's Heart from its place (`m_minionSpawnerEntity`),
    /// the second with the share 1 and the others with 0.001. Retail (recording 1029): 36 of 36
    /// minions came out on one, never on that of a vent of the same round; a mark stayed closed
    /// while its minion lived; with none free, one was shared
    #[test]
    fn what_an_object_spawns_comes_out_on_its_free_marks() {
        const MINION: [u8; ASSET_ID_LEN] = [6; ASSET_ID_LEN];
        const VENT: [u8; ASSET_ID_LEN] = [8; ASSET_ID_LEN];
        const FIRST: usize = 1;
        const TURN_RAD: f32 = 0.9416;
        const VENTS: u32 = 6;
        const OFFSETS: [[f32; 3]; 9] = [
            [-10.94, -16.37, 0.0],
            [1.341, -0.979, -0.143],
            [12.31, 14.73, 0.012],
            [-18.37, -2.69, -0.62],
            [-15.23, 11.12, -1.006],
            [-3.02, 18.22, -0.256],
            [4.51, -20.46, 0.216],
            [16.25, -11.86, -0.081],
            [21.79, 2.27, 0.32],
        ];
        let minions = SliceVitals::of([(lowercase_crc32(TEST_MOB), MINION, true)], HashMap::new());
        let ai = MobAi::new(cannon_data(), AiRates::default(), LookAssets::new());
        let mut mobs = mobs_of(ai.with_slice_vitals(minions), 0.0);
        let marks: Vec<SpawnMark> = (0..)
            .zip(OFFSETS)
            .map(|(index, off)| SpawnMark {
                at: turned_off(PLACE, 0.0, off),
                yaw_rad: TURN_RAD,
                share: if index == FIRST { 1.0 } else { 0.001 },
            })
            .collect();
        mobs.add_object(&PlacedObject {
            marks: marks.clone(),
            ..cannon(Some(mob_entity(0)))
        });
        let on_marks = |places: &[Position]| {
            let hit = |mark: &&SpawnMark| places.contains(&mark.at);
            marks.iter().filter(hit).count()
        };
        let spawn = |mobs: &mut Mobs, asset, count| {
            let at = None;
            mobs.summon(ENTITY, Summon { asset, count, at }, 0);
        };
        let ordered = |mobs: &mut Mobs| {
            let orders = mobs.take_thing_orders();
            assert!(
                orders
                    .iter()
                    .all(|order| (order.mob, order.by) == (mob_entity(0), ENTITY))
            );
            assert!(orders.iter().all(|order| order.yaw_rad == TURN_RAD));
            orders.iter().map(|order| order.at).collect::<Vec<_>>()
        };

        spawn(&mut mobs, VENT, VENTS);
        spawn(&mut mobs, MINION, 1);
        let vents = ordered(&mut mobs);
        assert_eq!((vents.len(), on_marks(&vents)), (6, 6), "each on its own");
        assert!(vents.contains(&marks[FIRST].at));
        let minion = mobs.live_entities().into_iter();
        let [minion] = minion
            .filter(|mob| *mob != mob_entity(0))
            .collect::<Vec<_>>()[..]
        else {
            panic!("one minion");
        };
        let (_, born) = mobs.places(minion).expect("its spawn");
        assert_eq!(on_marks(&[born]), 1);
        assert!(!vents.contains(&born), "not on a vent of its round");
        let index = super::super::spawn_index(minion).expect("a mob");
        let turn = mobs.spawn_of(index).map(|spawn| spawn.yaw_rad);
        assert_eq!(turn, Some(TURN_RAD));

        spawn(&mut mobs, VENT, 8);
        spawn(&mut mobs, VENT, 1);
        let vents = ordered(&mut mobs);
        assert_eq!(on_marks(&vents[..8]), 8);
        assert!(!vents[..8].contains(&born), "its minion lives");
        assert_eq!(on_marks(&vents[8..]), 1, "a shared one");

        let mob = mobs.get_mut(minion).expect("the minion");
        mob.health.take(mob.health.max());
        mobs.died(minion, 1);
        spawn(&mut mobs, VENT, 9);
        assert_eq!(on_marks(&ordered(&mut mobs)), 9, "its mark is free again");
    }

    /// the card of the manager stood at its mark in the three fights of recording 1029, and its
    /// height is not that of our floor
    #[test]
    fn the_vent_manager_comes_out_at_the_place_of_its_mark() {
        let [mark, _] = PLACED_MARKS;
        let [x, y, z] = mark.at;
        let place = Position { x, y, z };
        let mut data = cannon_data();
        data.intern(mark.tag);
        let mut mobs = mobs_with(data, LookAssets::new(), 0.0);
        mobs.add_placed_marks("nw_dungeon_windsward_00");
        assert!(mobs.tagged(mark.tag).is_empty(), "another level");
        mobs.add_placed_marks(mark.level);
        mobs.keep_objects(|_| false);
        assert_eq!(
            mobs.tagged(mark.tag),
            [(PLACED_MARK_ENTITY_BASE, place)],
            "it stands for good"
        );
        let manager = Summon {
            asset: TREE_THINGS[0].asset,
            count: 1,
            at: Some(place),
        };
        let sent = Sent {
            summons: vec![manager],
            ..Sent::default()
        };
        mobs.reach_others(mob_entity(0), sent, &Flat, 0);
        let [order] = &mobs.take_thing_orders()[..] else {
            panic!("one manager");
        };
        assert_eq!((order.by, order.at), (mob_entity(0), place));
    }

    #[test]
    fn a_tagged_object_is_a_place_for_the_trees() {
        const TAG: &str = "MagicLocation";
        let mut data = cannon_data();
        let tag = data.intern(TAG);
        let mut mobs = mobs_with(data, LookAssets::new(), 0.0);
        let mark = PlacedObject {
            asset: [0; ASSET_ID_LEN],
            tags: vec![TAG.to_owned(), "no tree names it".to_owned()],
            ..cannon(None)
        };
        mobs.add_object(&mark);
        let near: Vec<NearMob> = mobs.near_objects().collect();
        assert_eq!(near.len(), 1);
        assert_eq!((near[0].entity, near[0].position), (ENTITY, PLACE));
        assert_eq!(near[0].tags, [tag]);
        assert!(near[0].is_object);
        mobs.add_object(&PlacedObject {
            entity: ENTITY + 1,
            tags: Vec::new(),
            ..mark
        });
        assert_eq!(mobs.objects.len(), 1, "a thing that no tree reads");
    }

    /// the slice of a walking thing has a tree, and the thing thinks with it elsewhere
    #[test]
    fn a_tagged_thing_of_a_spell_is_a_place_that_does_not_think() {
        const TAG: &str = "Spew";
        let mut data = cannon_data();
        data.intern(TAG);
        let mut mobs = mobs_with(data, LookAssets::new(), 0.0);
        mobs.add_tagged_thing(ENTITY, (PLACE, 0.0), &["no tree names it".to_owned()]);
        assert!(mobs.objects.is_empty());
        mobs.add_tagged_thing(ENTITY, (PLACE, 0.0), &[TAG.to_owned()]);
        assert_eq!(mobs.tagged(TAG), [(ENTITY, PLACE)]);
        assert!(mobs.objects[&ENTITY].mind.is_none());
        mobs.move_object(ENTITY, TARGET);
        assert_eq!(mobs.tagged(TAG), [(ENTITY, TARGET)]);
        mobs.keep_objects(|_| false);
        assert!(mobs.tagged(TAG).is_empty());
    }

    #[test]
    fn a_boss_sets_its_launchers_up_around_it() {
        const SLICE: &str = "slices/cannon.dynamicslice";
        const AHEAD_M: f32 = 10.0;
        let mut data = cannon_data();
        let slice = data.intern(SLICE);
        data.archetypes[0].own_launchers = vec![OwnLauncher {
            slice,
            at: [0.0, AHEAD_M, 1.0],
            yaw_rad: 0.5,
            scale: None,
            link: None,
            creature: None,
        }];
        let looks = LookAssets::from([(lowercase_crc32(TEST_MOB), CANNON)]);
        let west = std::f32::consts::FRAC_PI_2;
        let mobs = mobs_with(data, looks, west);
        let own = mobs.own_things(mob_entity(0));
        let [
            OwnThing {
                slice,
                at,
                yaw_rad: yaw,
                ..
            },
        ] = &own[..]
        else {
            panic!("one launcher: {own:?}");
        };
        let (_, home) = mobs.places(mob_entity(0)).expect("the boss");
        assert_eq!(slice, SLICE);
        assert!((at.x - (home.x - AHEAD_M)).abs() < 1e-3, "{at:?}");
        assert!((at.y - home.y).abs() < 1e-3 && (at.z - home.z - 1.0).abs() < 1e-3);
        assert!((yaw - west - 0.5).abs() < 1e-5);
    }

    /// retail (581, 655 and 917): the fire naga is 1.25 of her slice, home at (777.42, 595.77,
    /// 221.72) with yaw 45. her vent stands at (773.25, 595.77, 219.61) and its target is 0.83 large
    #[test]
    fn the_things_of_a_large_mob_stand_as_far_out_as_it_is_large() {
        const NAGA_SCALE: f32 = 1.25;
        const VENT: [f32; 3] = [-2.36, 2.36, -1.7];
        const VENT_OFF: [f32; 3] = [-4.17, 0.0, -2.11];
        const TARGET_SCALE: f32 = 0.667;
        const RETAIL_SCALE: f32 = 0.83;
        let mut data = cannon_data();
        let slice = data.intern("slices/vent.dynamicslice");
        let own = |at, scale, link| OwnLauncher {
            slice,
            at,
            yaw_rad: 0.0,
            scale,
            link,
            creature: None,
        };
        let link = OwnLink {
            index: 2,
            body: VENT,
            stays_on_body: false,
        };
        data.archetypes[0].own_launchers = vec![
            own(VENT, None, None),
            own([0.0; 3], Some(TARGET_SCALE), Some(link)),
        ];
        let looks = LookAssets::from([(lowercase_crc32(TEST_MOB), CANNON)]);
        let naga = nw_world::records::VitalsSpawn {
            yaw_rad: std::f32::consts::FRAC_PI_4,
            ..spawn_at(SPAWN_X, TEST_MOB, TEST_LEVEL)
        };
        let mut source = crate::combat::test_support::test_source();
        source.base_types[0].1.scale = NAGA_SCALE;
        let combat = crate::config::tests::committed().combat_settings(
            Arc::new(crate::combat::test_support::test_data_of(source)),
            Arc::from([]),
            Arc::new(MobAi::new(data, AiRates::default(), looks)),
            crate::combat::test_support::test_scripts(),
        );
        let mut mobs = Mobs::new(vec![naga].into(), &combat);
        mobs.set_cells(every);
        let near = |at: Position, home: Position| {
            let off = [at.x - home.x, at.y - home.y, at.z - home.z];
            let gaps = off.iter().zip(VENT_OFF).map(|(ours, retail)| ours - retail);
            assert!(gaps.into_iter().all(|gap| gap.abs() < 0.02), "{off:?}");
        };
        let (_, home) = mobs.places(mob_entity(0)).expect("the naga");
        let own = mobs.own_things(mob_entity(0));
        let [vent, target] = own.as_slice() else {
            panic!("two things: {own:?}");
        };
        near(vent.at, home);
        assert_eq!(vent.scale, None);
        assert_eq!(target.at, home);
        let scale = target.scale.expect("a size");
        assert!((scale - RETAIL_SCALE).abs() < 0.01, "{scale}");
        let hangs = target.link.expect("a link");
        assert_eq!(hangs.index, 2);
        let body = mobs.point_of(mob_entity(0), hangs.body).expect("a place");
        near(body, home);
    }
}
