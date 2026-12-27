// SPDX-License-Identifier: AGPL-3.0-or-later
//! What this sim shows of each mob: its timeline ([`super::mob_timeline`]), the copies of its
//! states ([`super::mob_copies`]) and its card of each tick ([`MobCard`]).
//!
//! The mobs do not read each other's cards, so the tick threads make them side by side
//! ([`SimWorld::mob_cards`]); what a card does to its mob (it stands for its alert, its tree
//! learns of a reaction) happens after, on the loop thread. The cards are the same with any
//! number of threads.

use std::collections::{BTreeMap, HashMap, HashSet};

use nw_bus::MobGhost;
use nw_content::creature_animations::CreatureAnimations;
use nw_content::mob_prefabs::{ASSET_ID_LEN, PrefabPlace};
use nw_messages::stat_multipliers::PLAIN_STAT_MULTIPLIER;
use nw_messages::{FRAG_TAGS_LEN, MobStep, RemoteEffect};
use nw_sim_core::Position;

use super::members::{self, DoorStep, MobCard, card_of};
use super::mob_beams::ToldBeams;
use super::mob_copies::MobCopies;
use super::mob_links::ToldLinks;
use super::mob_reaction::MobHit;
use super::mob_timeline::{MobPose, MobTrack, TreeEntry, TreePose};
use super::slice_signals::Pull;
use super::{SimWorld, facet_entity};
use crate::mobs::{Invulnerable, Mobs, MoveFragment};
use crate::tail_trace::JoinSite;
use crate::tick_pool::map_parts;

/// How long a mob stands from the start of its alert before it moves (retail sailors: 2.0 s from
/// sailor 1's `Alert_Turn` at 73978 to its run at 76014; 2.8-3.1 s for sailors 2 and 3).
const ALERT_STAND_MS: u64 = 2_000;
/// The fewest cards worth a tick thread. A card takes about a microsecond, and to give a part of
/// the work to a thread some tens of them.
pub(super) const CARDS_PER_THREAD: usize = 128;

/// What the last card of a mob told. A mob that left every view forgets it: its next card is a
/// first one.
#[derive(Debug, Clone, Default)]
struct CardView {
    health: Option<u32>,
    /// The health multiplier its clients have, with the map's version; `None`: the plain one.
    health_multiplier: Option<(u64, u32)>,
    /// The last player it picked as its target, by entity number.
    look_target: Option<u64>,
    /// How it showed its invulnerability ([`crate::mobs::Mobs::set_invulnerable`]).
    invulnerable: Option<Option<Invulnerable>>,
    boss_phase: Option<u32>,
    beams: ToldBeams,
    links: ToldLinks,
    /// how far the gather of it was
    pull: Option<Pull>,
    /// The remote effects its clients have, with the map's version.
    effects: Option<(u64, Vec<(u16, RemoteEffect)>)>,
}

impl CardView {
    /// Tells the health multiplier `now`; whether the clients have another one. The plain one,
    /// which nobody tells, is version 1 (retail: a fresh spawn's map is version 2).
    fn tell_health_multiplier(&mut self, now: u32) -> bool {
        let (version, told) = self.health_multiplier.unwrap_or((1, PLAIN_STAT_MULTIPLIER));
        let changed = told != now;
        if changed {
            self.health_multiplier = Some((version + 1, now));
        }
        changed
    }
}

/// What a mob told that stays told while nobody is near it.
#[derive(Debug, Clone, Default, PartialEq)]
struct KeptView {
    /// Its block was up.
    blocking: bool,
    /// The guard segments its states last carried (ALC child 44).
    guard_segments: Option<u8>,
    /// The bundles sent the skinned state of its corpse.
    skinned: bool,
    /// when it fell to death's door (server ms), while it lies there
    door_since_ms: Option<u64>,
    /// Its CAGE actions already logged as having no client number ([`tree_pose`]).
    unnumbered_actions: HashSet<u32>,
}

impl KeptView {
    /// what of death's door changed for a mob with health `health`, which lies there now
    /// (`at_door`) or not
    fn door_step(&mut self, at_door: bool, health: u32, server_ms: u64) -> Option<DoorStep> {
        match (self.door_since_ms, at_door) {
            (None, true) => {
                self.door_since_ms = Some(server_ms);
                Some(DoorStep::Reached)
            }
            (Some(since_ms), false) => {
                self.door_since_ms = None;
                Some(if health == 0 {
                    DoorStep::Died(server_ms.saturating_sub(since_ms))
                } else {
                    DoorStep::StoodUp
                })
            }
            _ => None,
        }
    }
}

/// One mob as the clients have it.
#[derive(Debug, Clone, Default)]
struct ShownMob {
    /// Its place and state in this bundle step; `None` when it is not shown now.
    now: Option<(Position, MobGhost)>,
    track: MobTrack,
    copies: MobCopies,
    view: CardView,
    kept: KeptView,
}

/// The mobs a sim shows, by entity number.
#[derive(Debug, Default)]
pub(super) struct MobTimelines(HashMap<u64, ShownMob>);

impl MobTimelines {
    fn track(&mut self, mob: u64) -> &mut MobTrack {
        &mut self.0.entry(mob).or_default().track
    }

    /// What mob `mob` shows at `now_ms` (server ms): the fragment number, entry byte and tag
    /// state, and how long it has played, s; `None` for a mob that sent no state.
    pub(super) fn shown_entry(
        &self,
        mob: u64,
        now_ms: u64,
    ) -> Option<(u16, u8, [u8; FRAG_TAGS_LEN], f32)> {
        self.0.get(&mob)?.track.shown_entry(now_ms)
    }

    /// Mob `mob` shows fragment `fragment` from `now_ms` on.
    #[cfg(test)]
    pub(super) fn plays(&mut self, mob: u64, fragment: u16, now_ms: u64) {
        self.track(mob).plays(fragment, now_ms);
    }

    /// Mob `mob` swings at its target.
    pub(super) fn attacked(&mut self, mob: u64) {
        self.track(mob).attacked();
    }

    /// Mob `mob` plays the move fragment `fragment` for `length_ms`.
    pub(super) fn play(&mut self, mob: u64, fragment: MoveFragment, length_ms: u64) {
        self.track(mob).play(fragment, length_ms);
    }

    /// The player hit `hit` landed on mob `mob` ([`MobTrack::hurt`]).
    pub(super) fn hurt(&mut self, mob: u64, hit: MobHit) {
        self.track(mob).hurt(hit);
    }

    /// The hit that the next card of `mob` answers.
    #[cfg(test)]
    pub(super) fn landed_hit(&self, mob: u64) -> Option<MobHit> {
        self.0.get(&mob)?.track.landed_hit()
    }

    /// When the newest state of `mob` went out ([`MobTrack::newest_state_ms`]).
    pub(super) fn newest_state_ms(&self, mob: u64) -> Option<u64> {
        self.0.get(&mob)?.track.newest_state_ms()
    }

    /// Whether mob `mob` started a reaction at or after `since_ms` ([`MobTrack::reeled_since`]).
    pub(super) fn reeled_since(&self, mob: u64, since_ms: u64) -> bool {
        self.0
            .get(&mob)
            .is_some_and(|shown| shown.track.reeled_since(since_ms))
    }

    /// The timeline of `mob` ends: its next state starts a new one, as a new spawn's does.
    pub(super) fn forget(&mut self, mob: u64) {
        if let Some(shown) = self.0.get_mut(&mob) {
            shown.track = MobTrack::default();
        }
    }

    /// `mob` gets a new card in every view: it shows its timeline and its state afresh.
    pub(super) fn recard(&mut self, mob: u64) {
        self.forget(mob);
        if let Some(shown) = self.0.get_mut(&mob) {
            shown.view = CardView {
                effects: shown.view.effects.take(),
                ..CardView::default()
            };
        }
    }

    /// At a half tick: each mob's state copy of this beat, as (entity, ALC component, state).
    pub(super) fn at_half_tick(&mut self) -> Vec<(u64, u64, MobStep)> {
        self.0
            .iter_mut()
            .filter_map(|(entity, shown)| {
                let (component, step) = shown.copies.take()?;
                Some((*entity, component, step))
            })
            .collect()
    }

    /// Mob `mob` at `position` with `state` is shown in this bundle step.
    fn show(&mut self, mob: u64, position: Position, state: MobGhost) {
        self.0.entry(mob).or_default().now = Some((position, state));
    }

    /// Ends the bundle step: a mob that was not shown in it forgets what its card told, and all
    /// of it when `is_here` does not know it. A corpse is no longer skinned when `is_skinned`
    /// does not know it.
    fn end_step(&mut self, is_here: impl Fn(u64) -> bool, is_skinned: impl Fn(u64) -> bool) {
        self.0.retain(|entity, shown| {
            shown.kept.skinned &= is_skinned(*entity);
            if shown.now.take().is_none() {
                shown.track = MobTrack::default();
                shown.copies = MobCopies::default();
                shown.view = CardView::default();
                return shown.kept != KeptView::default() && is_here(*entity);
            }
            true
        });
    }
}

/// What the cards of one bundle step read besides the world.
struct CardFacts<'a> {
    server_time: u64,
    /// Where each player is, for the facing of the mobs that fight it.
    positions: &'a HashMap<u64, Position>,
    /// The players whose clients are in the world.
    spawned: &'a HashSet<u64>,
    /// the gathers of the creatures that stand ([`SimWorld::pulls`])
    pulls: BTreeMap<u64, (u64, Pull)>,
}

impl SimWorld {
    /// The cards of `mobs` (entity number, place, state) at `now_ms` (server time
    /// `server_time`), made on up to `tick_threads` threads; `positions` has the players, and
    /// `spawned` those whose clients are in the world.
    pub(super) fn mob_cards(
        &mut self,
        mobs: &[(u64, Position, MobGhost)],
        (now_ms, server_time): (u64, u64),
        positions: &HashMap<u64, Position>,
        spawned: &HashSet<u64>,
    ) -> HashMap<u64, MobCard> {
        let mut timelines = std::mem::take(&mut self.mob_timelines);
        for (entity, position, state) in mobs {
            if self.mobs.health(*entity).is_some() {
                nw_messages::hold_raw_id(self.raw_ids, *entity);
            }
            timelines.show(*entity, *position, *state);
        }
        let facts = CardFacts {
            server_time,
            positions,
            spawned,
            pulls: self.pulls(),
        };
        let world = &*self;
        let mut work: Vec<(u64, &mut ShownMob)> = timelines
            .0
            .iter_mut()
            .filter(|(_, shown)| shown.now.is_some())
            .map(|(entity, shown)| (*entity, shown))
            .collect();
        let threads = self.settings.threads_for(work.len(), CARDS_PER_THREAD);
        let made = map_parts(&mut work, threads, JoinSite::Cards, |part| {
            part.iter_mut()
                .filter_map(|(entity, shown)| {
                    let card = world.mob_card(*entity, shown, &facts)?;
                    Some((card, shown.track.take_reaction()))
                })
                .collect::<Vec<_>>()
        });
        let mut cards = HashMap::with_capacity(mobs.len());
        for (card, reaction) in made.into_iter().flatten() {
            if card.alc.as_ref().is_some_and(|frame| frame.alert_started) {
                self.mobs.freeze(card.entity, now_ms + ALERT_STAND_MS);
            }
            if let Some(reaction) = reaction {
                self.mobs.react(card.entity, now_ms, reaction);
            }
            cards.insert(card.entity, card);
        }
        for (mob, shown) in &mut timelines.0 {
            if let Some((from, metres)) = shown.track.push_step(server_time) {
                self.mobs.knock_back(*mob, from, metres, &*self.mob_ground);
            }
        }
        self.forget_gone_corpses();
        let mobs = &self.mobs;
        timelines.end_step(
            |entity| mobs.health(entity).is_some(),
            |entity| self.skinned.contains_key(&entity),
        );
        self.mob_timelines = timelines;
        cards
    }

    /// The card of mob `entity`, which `shown` remembers for the next one; `None` for a mob that
    /// is not shown in this step.
    fn mob_card(
        &self,
        entity: u64,
        shown: &mut ShownMob,
        facts: &CardFacts<'_>,
    ) -> Option<MobCard> {
        let (position, state) = shown.now?;
        let content = &self.content;
        let (view, kept) = (&mut shown.view, &mut shown.kept);
        let owner = self.mobs.owner(entity);
        let mut card = card_of(entity, position, state, owner);
        card.rotation = self
            .mobs
            .hit_box(entity)
            .map(|hit_box| hit_box.spawn_rotation());
        card.server_ms = facts.server_time;
        if let Some(target) = self.mobs.target(entity) {
            card.look_target_changed = view.look_target.replace(target) != Some(target);
        }
        card.look_target = view.look_target.map(facet_entity);
        let previous = view.health.replace(state.health);
        card.health_changed = previous != Some(state.health);
        card.first_damage = card.health_changed
            && previous == Some(state.most_health())
            && state.health < state.most_health();
        card.at_door = self.mobs.at_door(entity);
        card.door_step = kept.door_step(card.at_door, state.health, facts.server_time);
        if view.tell_health_multiplier(state.health_multiplier) {
            card.health_multiplier_changed = true;
        }
        card.health_multiplier = view.health_multiplier;
        card.invulnerable = self.mobs.invulnerable(entity);
        card.invulnerable_changed = view
            .invulnerable
            .replace(card.invulnerable)
            .is_some_and(|told| told != card.invulnerable);
        if let Some(&phase) = self.boss_phases.get(&entity) {
            card.boss_phase = Some(phase);
            card.boss_phase_changed = view.boss_phase.replace(phase) != Some(phase);
        }
        card.beams = view.beams.tell(self.beams_of(entity));
        card.links = view.links.tell(self.mob_links.get(&entity));
        card.pull = facts.pulls.get(&entity).copied();
        let pull = card.pull.map(|(_, pull)| pull);
        card.pull_changed = std::mem::replace(&mut view.pull, pull) != pull;
        let effects = self
            .mob_effects
            .get(&entity)
            .map(|held| held.mob_remote_entries(&content.status_effects))
            .unwrap_or_default();
        let told = view.effects.as_ref();
        if told.is_some_and(|(_, entries)| *entries != effects)
            || (told.is_none() && !effects.is_empty())
        {
            let version = told.map_or(0, |(version, _)| *version) + 1;
            view.effects = Some((version, effects));
            card.remote_effects_changed = true;
        }
        card.remote_effects.clone_from(&view.effects);
        card.skinned = self.skinned.contains_key(&entity);
        card.skinned_changed = card.skinned && !kept.skinned;
        kept.skinned = card.skinned;
        card.blocking = self.mobs.blocking(entity);
        card.blocking_changed = kept.blocking != card.blocking;
        kept.blocking = card.blocking;
        card.row = self.mobs.card_vitals(state.vitals_id);
        card.affiliations = self
            .outpost_rush_summon_team(entity)
            .map(members::summon_affiliations);
        // A personal mob's timeline starts when its owner's client can see it: the first state
        // then carries the spawn fragment, as on retail (live 2026-09-12: a sailor whose first
        // state came after the spawn fragment ended stayed invisible).
        let unseen = owner.is_some_and(|owner| !facts.spawned.contains(&owner));
        let mut alc_component = None;
        if let Some(look) = content
            .mob_looks
            .look(state.vitals_id, card.asset)
            .filter(|look| look.alc.is_some() && !unseen)
        {
            let target = self
                .mobs
                .target(entity)
                .and_then(|target| facts.positions.get(&target).copied());
            // it falls, and leaves the fight, when its last move is over
            let last_move = self.mobs.plays_last_move(entity);
            let pose = MobPose {
                position,
                fighting: last_move || self.mobs.fighting(entity).unwrap_or(false),
                dead: (state.health == 0 && !card.at_door
                    || self.mobs.died_ms(entity).is_some())
                    && !last_move,
                target,
                phase_two: self.mobs.phase_two(entity).is_some(),
                tree: tree_pose(
                    &self.mobs,
                    &content.creature_animations,
                    (entity, look.asset.id),
                    &mut kept.unnumbered_actions,
                ),
            };
            card.alc = Some(shown.track.advance(
                facts.server_time,
                &pose,
                self.creature_animations.get(&look.asset.id),
            ));
            alc_component = match look.place {
                PrefabPlace::Alc(component) => Some(component),
                PrefabPlace::Position(_) => None,
            };
        }
        // The guard's segments go with the card and with the next state after each change; a
        // change waits for a state.
        card.guard_segments = self.guard_segments(entity);
        card.guard_segments_changed =
            card.guard_segments.is_some() && card.guard_segments != kept.guard_segments;
        let stepped = card.alc.as_ref().is_some_and(|frame| frame.step.is_some());
        if stepped && card.guard_segments.is_some() {
            kept.guard_segments = card.guard_segments;
        }
        if let Some(component) = alc_component {
            card.step_copy = shown.copies.at_tick(component, card.new_step());
        }
        Some(card)
    }
}

/// What mob `entity` of the creature slice `asset` shows from its tree, when it runs one: the
/// numbers of the action it plays in the creature's files (`table`), its tag state, and its
/// facing once it turned.
///
/// An action that the creature's files do not number goes out as a numbered action of the same
/// fragment ([`crate::mob_ai::MobAi::action_of_fragment`]). With none of those, or with a
/// fragment that has no number, nothing can go to the client: the mob shows its idle
/// ([`super::mob_timeline`]), and the first time for each mob and action (`logged`) a debug line
/// says so. Live 2026-11-26 05:28:32 UTC on: the knife priest (archetype 932) ran with the
/// unnumbered `Move_Combat_Blocking` and glided in the idle pose (the grid rule of
/// `content-tool ai-data` now resolves its run to `Move_Combat`).
fn tree_pose(
    mobs: &Mobs,
    table: &CreatureAnimations,
    (entity, asset): (u64, [u8; ASSET_ID_LEN]),
    logged: &mut HashSet<u32>,
) -> Option<TreePose> {
    let mind = mobs.tree(entity)?;
    let creature = table.get(&asset);
    let entry =
        mobs.shown(entity)
            .zip(creature)
            .and_then(|((shown, action, fragment), creature)| {
                // An action without a client number shows as a numbered action of its fragment.
                let numbered = creature.action(action).or_else(|| {
                    mobs.ai()
                        .action_of_fragment(mind.archetype(), fragment, |name| {
                            creature.action(name).is_some()
                        })
                        .and_then(|name| creature.action(name))
                });
                let numbers = creature.fragment(fragment).zip(numbered);
                if numbers.is_none() && logged.insert(shown.action) {
                    tracing::debug!(
                        mob = entity,
                        archetype = mind.archetype(),
                        action,
                        fragment,
                        "mob action without a client number"
                    );
                }
                let (fragment, action) = numbers?;
                Some(TreeEntry {
                    fragment,
                    action,
                    serial: shown.serial,
                })
            });
    let tag_names: Vec<&str> = mind.tags().iter().map(|tag| mobs.ai().name(*tag)).collect();
    Some(TreePose {
        entry,
        tags: creature.map_or([0; FRAG_TAGS_LEN], |creature| {
            creature.tag_state(&[], &tag_names)
        }),
        facing: mind.turned().then_some(mind.yaw()),
        stood_up: mobs.stood_up(entity),
        turn_rad: mind.shown().and_then(|shown| shown.turn_rad),
        ends_reaction: mind.plays_stun() || mind.plays_last_move(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOB: u64 = 7;
    const COMPONENT: u64 = 5;
    const VIEW_HEALTH: u32 = 50;
    const AT: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    const STATE: MobGhost = MobGhost {
        health: VIEW_HEALTH,
        max_health: VIEW_HEALTH,
        health_multiplier: PLAIN_STAT_MULTIPLIER,
        returning: false,
        vitals_id: 0,
        category_id: 0,
        level: 1,
        asset: None,
        target: None,
    };
    const STEP: MobStep = MobStep {
        stamp: nw_messages::AlcStamp {
            id: 2,
            anchor_us: 0,
            offset_ms: 0,
        },
        anchored: false,
        position: None,
        facing: None,
        scope: None,
        awake: false,
        fighting: None,
        stamina_segments: None,
    };

    /// Mob [`MOB`] in a bundle step: it was shown with its health, its block was up, and a state
    /// has copies left.
    fn shown() -> MobTimelines {
        let mut mobs = MobTimelines::default();
        mobs.show(MOB, AT, STATE);
        let shown = mobs.0.get_mut(&MOB).expect("the mob");
        shown.view.health = Some(VIEW_HEALTH);
        shown.kept.blocking = true;
        shown.copies.at_tick(COMPONENT, Some(STEP));
        mobs.end_step(|_| true, |_| false);
        mobs
    }

    #[test]
    fn a_health_multiplier_is_told_when_it_changes() {
        const QUARTER_MORE: u32 = 12_500;
        let mut view = CardView::default();
        assert!(!view.tell_health_multiplier(PLAIN_STAT_MULTIPLIER));
        assert_eq!(view.health_multiplier, None, "a plain mob has no map");
        assert!(view.tell_health_multiplier(QUARTER_MORE));
        assert!(!view.tell_health_multiplier(QUARTER_MORE));
        assert_eq!(view.health_multiplier, Some((2, QUARTER_MORE)));
        assert!(view.tell_health_multiplier(PLAIN_STAT_MULTIPLIER));
        assert_eq!(view.health_multiplier, Some((3, PLAIN_STAT_MULTIPLIER)));
    }

    /// Retail (440, Yonas): it falls, and 27,836 ms later it is dead. A skeleton stands up.
    #[test]
    fn a_door_is_told_as_it_opens_and_as_it_ends() {
        const FELL_MS: u64 = 1_000;
        const DOOR_MS: u64 = 27_836;
        let mut kept = KeptView::default();
        assert_eq!(kept.door_step(false, VIEW_HEALTH, 0), None);
        assert_eq!(kept.door_step(true, 0, FELL_MS), Some(DoorStep::Reached));
        assert_eq!(kept.door_step(true, 0, FELL_MS + 1), None);
        let ends = kept.door_step(false, 0, FELL_MS + DOOR_MS);
        assert_eq!(ends, Some(DoorStep::Died(DOOR_MS)));
        assert_eq!(kept.door_step(false, 0, FELL_MS + DOOR_MS + 1), None);
        assert_eq!(kept.door_step(true, 0, FELL_MS), Some(DoorStep::Reached));
        let stands = kept.door_step(false, VIEW_HEALTH, FELL_MS + 1);
        assert_eq!(stands, Some(DoorStep::StoodUp));
    }

    #[test]
    fn a_shown_mob_keeps_its_view_and_sends_its_copies() {
        let mut mobs = shown();
        assert_eq!(mobs.0[&MOB].view.health, Some(VIEW_HEALTH));
        assert_eq!(mobs.at_half_tick(), [(MOB, COMPONENT, STEP)]);
    }

    /// Out of every view a mob forgets its card and sends no copy; its raised block stays told
    /// until the mob is gone.
    #[test]
    fn a_mob_out_of_view_forgets_its_card_but_not_its_block() {
        let mut mobs = shown();
        mobs.end_step(|_| true, |_| false);
        assert_eq!(mobs.0[&MOB].view.health, None);
        assert!(mobs.0[&MOB].kept.blocking);
        assert_eq!(mobs.at_half_tick(), []);
        mobs.end_step(|_| false, |_| false);
        assert!(mobs.0.is_empty());
    }
}
