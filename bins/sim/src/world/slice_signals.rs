// SPDX-License-Identifier: AGPL-3.0-or-later
//! what a signal of a tree does in the slice that gets it ([`SliceSignals`]): that of Yonas
//! brings out the trap and the shield, the spawner of the magma balls throws them, the water of the
//! leviathan rises. a creature sends them to itself too (`TriggerEntity` in its tree or its moves):
//! the helpers of Umberto as they die, a clone of the jesters that blows up.
//!
//! a thing joins the list with its first signal, or as it comes out for a signal, a move, a shot, a
//! spell or a tree; what a slice does by itself runs only for those that came out.
//!
//! Observed (retail):
//! - the states of the delayed events and timelines go out as they start and end, but a root sends
//!   none for its timelines (the leviathan, 5 of 5 recordings).
//! - a thing goes the tick after its last state: 16 to 20 ms after the end of its delayed event
//!   (the shield and the core of Yonas, `ai_mammoth_force_plant`).
//! - a gather starts the timeline of the shield of Yonas and stops it a tick later, at 0.03 s
//!   (8 of 8), so nothing on its clips comes.
//! - what came out for a mob goes as it dies, also what stays as its bringer goes: with the
//!   sandworm (968, 1790445633530) went a pool of 26 s that lasts 60, an explosion and her targets.
//!
//! our choice:
//! - a dead or gone sender brings nothing more and hits nobody, and what it did to the root of its
//!   encounter ends with it and with its reset. on a thing that stays, only what a player set off
//!   goes on then: its break and its gather.
//! - what the death of a mob set off in its own slice goes on on its body, until that goes or the
//!   mob comes back.
//! - what a stage of an encounter brought ([`nw_content::slice_signals::StageSignals`]) needs no
//!   mob: it hits by itself, and goes as the root of the encounter goes or its encounter starts
//!   anew. none comes where one of its kind stands already: the marks of the encounter stand first.
//! - a body that stands in a volume as that comes on counts as one that steps in.
//! - what came out for a mob goes at its reset too.

use std::collections::BTreeMap;
use std::sync::Arc;

use nw_content::dungeon_gates::StopPlace;
use nw_content::player_abilities::PulseVolume;
use nw_content::slice_signals::{
    SignalChoice, SignalDeeds, SignalSpawn, SignalTimeline, SignalTimer, SignalTurn, SliceSignals,
};
use nw_content::tree_things::is_brought_thing;
use nw_messages::timeline_state::TimelineState;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{BundleMember, DelayedEventState, MemberState, TriggerAddress, entity_of_raw_id};
use nw_sim_core::{Position, weighted};
use nw_world::effect_areas::AreaRules;

use super::SimWorld;
use super::camps::put_member;
use super::dungeon_script::EVENT_DEACTIVATE;
use super::effect_areas::{Giver, Inside, step};
use super::encounter_roots::{DELAY_DONE, EncounterObjects, EncounterRoots, timeline_version};
use super::gates::{LoopPlace, seconds_ms, timeline_member};
use crate::mobs::turned_off;

/// a thing that signals work on
#[derive(Debug, Clone)]
pub(super) struct SignalThing {
    number: u64,
    signals: Arc<SliceSignals>,
    /// where it stands, and its turn
    place: (Position, f32),
    /// since when it is here
    from_ms: u64,
    /// the mob or object whose tree sent the last signal
    sender: u64,
    /// the thing that it goes with
    by: Option<u64>,
    /// it came out for `sender`, and goes with that
    of_mob: bool,
    /// it goes on without `sender`, whose death brought it
    alone: bool,
    /// the root whose stages brought it; that of the root itself does what the stages do
    stage_of: Option<u64>,
    /// what it brought and keeps the number of
    keeps: Vec<Kept>,
    /// the player whose hit broke it
    breaker: Option<u64>,
    /// what it still does
    due: Vec<Due>,
    /// where its timelines are, by component
    plays: BTreeMap<u64, LoopPlace>,
    /// its volumes that are on, by entity
    on: BTreeMap<u64, SwitchedOn>,
    /// the bodies in each of its watches
    met: Vec<Vec<u64>>,
    /// the bodies in each of its areas
    inside: Vec<Vec<Inside<u64>>>,
    /// how far the gather of a creature is, once a player started it
    pull: Option<Pull>,
}

/// how far a player is with the gather of a creature that stands
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pull {
    Runs,
    /// it stopped undone
    Stopped,
    Done,
}

/// a thing for which another comes once it is gone
#[derive(Debug, Clone)]
struct Kept {
    number: u64,
    source: Source,
    spawn: SignalSpawn,
}

/// who a thing comes out for
#[derive(Debug, Clone, Copy)]
pub(super) struct Bringer {
    pub(super) sender: u64,
    /// the mob or the thing whose tree, clip or slice brings it: that calls it, and has no other on
    /// its place while it stands
    pub(super) owner: u64,
    /// the thing that it goes with
    pub(super) by: Option<u64>,
    /// the death of `sender` brings it, so it goes on without that
    pub(super) alone: bool,
    /// the root whose stages bring it
    pub(super) stage_of: Option<u64>,
    /// a shot of `sender` left it: one that ends by itself stands on when that dies
    pub(super) landed: bool,
    /// it goes that long after it came, if not before
    pub(super) lasts_ms: Option<u64>,
}

impl Bringer {
    /// a living mob
    pub(super) const fn mob(sender: u64) -> Self {
        Self {
            sender,
            owner: sender,
            by: None,
            alone: false,
            stage_of: None,
            landed: false,
            lasts_ms: None,
        }
    }

    /// whether a stage brings it, and no mob
    fn is_stage(&self) -> bool {
        self.stage_of == Some(self.sender)
    }
}

/// what set something off
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// it came out
    Loads,
    /// the trigger of this component
    Named(u64),
    /// the trigger of this component, as the mob itself died
    Dying(u64),
    /// the watch at this place of the list
    Watch(usize),
    /// a gather that started
    Gathering,
    /// a gather that is done
    Gathered,
    /// a hit broke it
    Broken,
    /// the mob itself died
    Died,
    /// a stage of its encounter sent the event of this kind to this entity
    Stage { entity: u64, event: u32 },
}

impl Source {
    /// whether it goes on without the mob: a player did it, or the death of the mob
    const fn outlives_mob(self) -> bool {
        matches!(
            self,
            Self::Gathering | Self::Gathered | Self::Broken | Self::Dying(_) | Self::Died
        )
    }

    /// whether the death of the mob set it off, so that what comes of it needs no living mob
    const fn is_death(self) -> bool {
        matches!(self, Self::Dying(_) | Self::Died)
    }
}

/// a volume that is on
#[derive(Debug, Clone, Copy)]
struct SwitchedOn {
    since_ms: u64,
    source: Source,
}

/// something that a thing does later
#[derive(Debug, Clone)]
struct Due {
    at_ms: u64,
    source: Source,
    deed: Deed,
}

#[derive(Debug, Clone)]
enum Deed {
    Timer(SignalTimer),
    /// the delayed event of this component is done
    TimerDone(u64),
    /// it plays, and brings each of `laps` out that many ms after its start, round after round;
    /// `brief`: it stops the tick after
    Timeline {
        timeline: SignalTimeline,
        laps: Vec<(u64, SignalSpawn)>,
        brief: bool,
    },
    TimelineEnd(SignalTimeline),
    Stop {
        component: u64,
        place: StopPlace,
    },
    Turn(SignalTurn),
    /// `again`: a round of its timeline brings it
    Spawn {
        spawn: SignalSpawn,
        again: bool,
    },
    /// another comes for one that went
    Refill(SignalSpawn),
    /// the things of this slice go that the stages brought
    Take(String),
    Pulse(PulseVolume),
    Gone,
}

/// what a thing did in a tick
#[derive(Debug, Default)]
struct Done {
    states: Vec<BundleMember>,
    /// the slices whose things go
    takes: Vec<String>,
    /// a hit opened
    hits: bool,
    gone: bool,
}

impl SignalThing {
    fn new(
        number: u64,
        signals: Arc<SliceSignals>,
        place: (Position, f32),
        (sender, by): (u64, Option<u64>),
        now_ms: u64,
    ) -> Self {
        Self {
            number,
            place,
            from_ms: now_ms,
            sender,
            by,
            of_mob: false,
            alone: false,
            stage_of: None,
            keeps: Vec::new(),
            breaker: None,
            due: Vec::new(),
            plays: BTreeMap::new(),
            on: BTreeMap::new(),
            met: vec![Vec::new(); signals.watches.len()],
            inside: vec![Vec::new(); signals.areas.len()],
            pull: None,
            signals,
        }
    }

    /// whether it is the thing `number` for the signals of the trees, and not what the stages do in
    /// a root
    fn is_thing(&self, number: u64) -> bool {
        self.number == number && !self.is_stages_of(number)
    }

    /// whether it is a creature that a player can gather now: a trigger opened its interact, and it
    /// is not emptied
    fn is_open(&self) -> bool {
        let opens = self.signals.opens;
        opens.is_some_and(|own| self.on.contains_key(&own.entity)) && self.pull != Some(Pull::Done)
    }

    /// the gather of it is at `pull` now; nothing for one that is no such creature
    fn pulled(&mut self, pull: Pull) {
        if self.signals.opens.is_some() {
            self.pull = Some(pull);
        }
    }

    /// whether it does what the stages of the root `root` do
    fn is_stages_of(&self, root: u64) -> bool {
        self.number == root && self.stage_of == Some(root)
    }

    /// whether a stage brought it, and no mob sent it a signal since
    fn is_of_stage(&self) -> bool {
        self.stage_of == Some(self.sender)
    }

    /// what the stages set off with an event to `entity` ends
    fn forget_stage(&mut self, entity: u64) {
        let is_its =
            |source: Source| matches!(source, Source::Stage { entity: own, .. } if own == entity);
        self.due.retain(|due| !is_its(due.source));
        self.keeps.retain(|kept| !is_its(kept.source));
    }

    /// `source` sets `deeds` off at `now_ms`; what it still owed from before drops, but not the
    /// rounds of a timeline
    fn start(&mut self, source: Source, deeds: &SignalDeeds, now_ms: u64) {
        let of_round = |deed: &Deed| matches!(deed, Deed::Spawn { again: true, .. });
        self.due
            .retain(|due| due.source != source || of_round(&due.deed));
        let brought_by = |spawn: &SignalSpawn, timeline: &SignalTimeline| {
            let lap = spawn.lap.filter(|_| timeline.loops);
            lap.is_some_and(|lap| lap.component == timeline.component)
        };
        let timers = deeds.timers.iter();
        let mut owed: Vec<(u64, Deed)> = timers
            .map(|timer| (timer.at_ms, Deed::Timer(*timer)))
            .collect();
        owed.extend(deeds.timelines.iter().map(|timeline| {
            let spawns = deeds.spawns.iter();
            let laps = spawns
                .filter(|spawn| brought_by(spawn, timeline))
                .map(|spawn| (spawn.at_ms.saturating_sub(timeline.at_ms), spawn.clone()))
                .collect();
            let play = Deed::Timeline {
                timeline: *timeline,
                laps,
                brief: false,
            };
            (timeline.at_ms, play)
        }));
        owed.extend(deeds.stops.iter().map(|stop| {
            let stops = Deed::Stop {
                component: stop.component,
                place: stop.place,
            };
            (stop.at_ms, stops)
        }));
        owed.extend(
            deeds
                .turns
                .iter()
                .map(|turn| (turn.at_ms, Deed::Turn(*turn))),
        );
        let once = deeds.spawns.iter().filter(|spawn| {
            let mut timelines = deeds.timelines.iter();
            !timelines.any(|timeline| brought_by(spawn, timeline))
        });
        owed.extend(once.map(|spawn| {
            let comes = Deed::Spawn {
                spawn: spawn.clone(),
                again: false,
            };
            (spawn.at_ms, comes)
        }));
        let takes = deeds.takes.iter();
        owed.extend(takes.map(|take| (take.at_ms, Deed::Take(take.slice.clone()))));
        let pulses = deeds.pulses.iter();
        owed.extend(pulses.map(|volume| (volume.from_ms, Deed::Pulse(volume.clone()))));
        owed.extend(deeds.gone_ms.map(|gone_ms| (gone_ms, Deed::Gone)));
        for (after_ms, deed) in owed {
            self.owe(source, now_ms.saturating_add(after_ms), deed);
        }
    }

    fn owe(&mut self, source: Source, at_ms: u64, deed: Deed) {
        self.due.push(Due {
            at_ms,
            source,
            deed,
        });
    }

    /// the first thing that is due by `now_ms`; its end comes after all else of its time
    fn next_due(&mut self, now_ms: u64) -> Option<Due> {
        let due = self.due.iter().enumerate();
        let (at, _) = due
            .filter(|(_, due)| due.at_ms <= now_ms)
            .min_by_key(|(_, due)| (due.at_ms, matches!(due.deed, Deed::Gone)))?;
        Some(self.due.remove(at))
    }

    /// `timeline` plays from `at_ms`; from where, seconds. `None`: it is one that goes round, and
    /// plays already
    fn play(
        &mut self,
        source: Source,
        timeline: SignalTimeline,
        laps: Vec<(u64, SignalSpawn)>,
        at_ms: u64,
    ) -> Option<f32> {
        let component = timeline.component;
        let own = self.plays.get(&component).copied();
        // one that does not go round starts anew
        let own = own.filter(|own| timeline.loops || matches!(own, LoopPlace::Stands { .. }));
        let at_s = LoopPlace::goes_on_s(own, timeline.length_s)?;
        let plays = LoopPlace::Plays {
            since_ms: at_ms,
            at_s,
        };
        self.plays.insert(component, plays);
        self.drop_ends(component);
        if !timeline.loops {
            let ends_ms = at_ms.saturating_add(seconds_ms(timeline.length_s - at_s));
            self.owe(source, ends_ms, Deed::TimelineEnd(timeline));
        }
        let played_ms = seconds_ms(at_s);
        for (after_ms, spawn) in laps {
            let round_ms = spawn.lap.map_or(0, |lap| lap.every_ms);
            let in_ms = if after_ms < played_ms {
                (after_ms + round_ms).saturating_sub(played_ms)
            } else {
                after_ms - played_ms
            };
            let comes = Deed::Spawn { spawn, again: true };
            self.owe(source, at_ms.saturating_add(in_ms), comes);
        }
        Some(at_s)
    }

    /// the timeline `component` stops at `place` at `at_ms`; where it stands then, seconds. `None`
    /// when its state does not change
    fn stop(&mut self, component: u64, place: StopPlace, at_ms: u64) -> Option<f32> {
        self.drop_ends(component);
        let signals = Arc::clone(&self.signals);
        let mut timelines = signals.all_deeds().flat_map(|deeds| &deeds.timelines);
        let length_s = timelines
            .find(|timeline| timeline.component == component)
            .map_or(0.0, |timeline| timeline.length_s);
        let own = self.plays.remove(&component);
        let at_s = LoopPlace::stops_s(own, place, length_s, at_ms);
        let stands = at_s.map(|at_s| LoopPlace::Stands { at_s });
        // one that stands already stays there
        let stands = stands.or(own.filter(|_| place != StopPlace::Off));
        self.plays.extend(stands.map(|stands| (component, stands)));
        at_s
    }

    /// the end and the rounds of the timeline `component` do not come
    fn drop_ends(&mut self, component: u64) {
        self.due.retain(|due| match &due.deed {
            Deed::TimelineEnd(timeline) => timeline.component != component,
            Deed::Spawn { spawn, again: true } => {
                spawn.lap.is_none_or(|lap| lap.component != component)
            }
            _ => true,
        });
    }

    /// the volume of `entity` comes on at `at_ms` for `source`; one that is on stays so
    fn turn_on(&mut self, entity: u64, source: Source, at_ms: u64) {
        let on = self.on.entry(entity).or_insert(SwitchedOn {
            since_ms: at_ms,
            source,
        });
        if source.outlives_mob() {
            on.source = source;
        }
    }
}

impl SimWorld {
    /// the signals that the trees sent this tick start, and the things do what is due by `now_ms`
    pub(super) fn run_slice_signals(&mut self, now_ms: u64) {
        let mut told = Vec::new();
        for signal in self.mobs.take_signals() {
            // most own triggers of a creature are for the clients alone
            let own = signal.sender == signal.target;
            if own && !self.does_something(signal.target, &signal.name) {
                continue;
            }
            let Some(at) = self.signal_thing(signal.target, signal.sender, now_ms) else {
                continue;
            };
            let thing = &mut self.signal_things[at];
            thing.sender = signal.sender;
            let signals = Arc::clone(&thing.signals);
            for named in signals.named(&signal.name) {
                if !signal.told {
                    let address = TriggerAddress {
                        child: named.child,
                        component: named.component,
                    };
                    told.push((signal.target, address));
                }
                let source = if signal.dying {
                    Source::Dying(named.component)
                } else {
                    Source::Named(named.component)
                };
                thing.start(source, &named.deeds, now_ms);
            }
        }
        self.send_triggers(&told);
        for (mob, died_ms) in self.mobs.take_deaths() {
            self.signal_mob_died(mob, died_ms);
        }
        let mut kept = Vec::new();
        let mut takes = Vec::new();
        for mut thing in std::mem::take(&mut self.signal_things) {
            let needs = [thing.by, thing.stage_of];
            let mut needs = needs.into_iter().flatten();
            let bringer_gone = needs.any(|bringer| self.signal_place(bringer).is_none());
            let orphan = bringer_gone || (thing.of_mob && !self.sender_stands(&thing));
            let of_nobody = EncounterRoots::is_root(thing.number) && !self.sender_stands(&thing);
            let place = self.signal_place(thing.number);
            let Some(place) = place.filter(|_| !orphan && !of_nobody) else {
                if orphan && !EncounterRoots::is_root(thing.number) {
                    self.take_away(thing.number, now_ms);
                }
                self.end_signal_thing(&mut thing, now_ms);
                continue;
            };
            thing.place = place;
            if !self.sender_stands(&thing) && !self.goes_on_alone(&mut thing) {
                continue;
            }
            let mut done = Done::default();
            self.owe_again(&mut thing, now_ms);
            self.run_deeds(&mut thing, &mut done, now_ms);
            if !done.gone {
                self.step_watches(&mut thing, now_ms);
                self.run_deeds(&mut thing, &mut done, now_ms);
            }
            self.show_states(thing.number, std::mem::take(&mut done.states));
            takes.extend(done.takes.drain(..).map(|slice| (thing.stage_of, slice)));
            if done.gone {
                self.take_away(thing.number, now_ms);
                self.end_signal_thing(&mut thing, now_ms);
            } else {
                self.step_signal_areas(&mut thing);
                kept.push(thing);
            }
        }
        // what came out meanwhile
        kept.append(&mut self.signal_things);
        self.signal_things = kept;
        for (root, slice) in takes {
            self.end_stage_things(root, Some(&slice), now_ms);
        }
    }

    /// the stages of encounter `encounter` start anew: its root came to show, or it was reset. what
    /// they brought before goes, and what its slice brings by itself comes
    pub(super) fn start_stages(&mut self, encounter: usize, now_ms: u64) {
        let Some((root, stages)) = self.encounter_roots.stages_of(encounter) else {
            return;
        };
        self.end_stage_things(Some(root), None, now_ms);
        let Some(place) = self.signal_place(root) else {
            return;
        };
        let own = Arc::new(stages.own.clone());
        let mut thing = SignalThing::new(root, Arc::clone(&own), place, (root, None), now_ms);
        thing.stage_of = Some(root);
        thing.start(Source::Loads, &own.loads, now_ms);
        self.signal_things.push(thing);
    }

    /// a stage of encounter `encounter` sent the event of kind `event` to `entity` of its slice: what
    /// that brings comes. one that goes off brings nothing more
    pub(super) fn stage_sends(&mut self, encounter: usize, entity: u64, event: u32, now_ms: u64) {
        let Some((root, stages)) = self.encounter_roots.stages_of(encounter) else {
            return;
        };
        let mut things = self.signal_things.iter_mut();
        let Some(thing) = things.find(|thing| thing.is_stages_of(root)) else {
            return;
        };
        if event == EVENT_DEACTIVATE {
            thing.forget_stage(entity);
        }
        if let Some(deeds) = stages.event(entity, event) {
            thing.start(Source::Stage { entity, event }, deeds, now_ms);
        }
    }

    /// what the stages of the root `root` brought goes, only that of slice `slice` when given
    fn end_stage_things(&mut self, root: Option<u64>, slice: Option<&str>, now_ms: u64) {
        let ends = |thing: &SignalThing| {
            let own = self.encounter_objects.slice_of(thing.number);
            root.is_some() && thing.stage_of == root && slice.is_none_or(|slice| own == Some(slice))
        };
        let (ends, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.signal_things)
            .into_iter()
            .partition(ends);
        self.signal_things = kept;
        for mut thing in ends {
            if !EncounterRoots::is_root(thing.number) {
                self.take_away(thing.number, now_ms);
            }
            self.end_signal_thing(&mut thing, now_ms);
        }
    }

    /// mob `mob` was reset: what its signals set off ends, on itself too, and what came out for it
    /// goes
    pub(super) fn end_signals_of(&mut self, mob: u64, now_ms: u64) {
        let (ends, mut kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.signal_things)
            .into_iter()
            .partition(|thing| self.mobs.master_of(thing.sender) == mob);
        for mut thing in ends {
            if thing.of_mob {
                self.take_away(thing.number, now_ms);
            } else if !EncounterRoots::is_root(thing.number) {
                self.end_areas_of(thing.number, mob, now_ms);
                if self.goes_on_alone(&mut thing) {
                    kept.push(thing);
                }
                continue;
            }
            self.end_signal_thing(&mut thing, now_ms);
        }
        self.signal_things = kept;
    }

    /// mob `mob` came back: nothing of what its slice did before goes on
    pub(super) fn renew_signals_of(&mut self, mob: u64, now_ms: u64) {
        let (ends, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.signal_things)
            .into_iter()
            .partition(|thing| thing.number == mob);
        self.signal_things = kept;
        for mut thing in ends {
            self.end_signal_thing(&mut thing, now_ms);
        }
    }

    /// whether the slice of `number` has a trigger `name`
    fn does_something(&self, number: u64, name: &str) -> bool {
        self.signals_in(number)
            .is_some_and(|signals| signals.named(name).next().is_some())
    }

    /// what the mob set off on `thing` ends; whether something still goes on there: what a player
    /// or the death of the mob did, what a thing that he did not bring does by itself, or the end of
    /// the thing. its hits end with the mob, but not those of a thing that a stage brought: that is
    /// of its stage again
    fn goes_on_alone(&mut self, thing: &mut SignalThing) -> bool {
        let by_itself = !thing.of_mob;
        let of_stage = thing.stage_of.filter(|_| by_itself);
        let stays = |source: Source| match source {
            Source::Loads => by_itself,
            Source::Watch(_) => of_stage.is_some(),
            _ => source.outlives_mob(),
        };
        thing
            .due
            .retain(|due| stays(due.source) || matches!(due.deed, Deed::Gone));
        let on = thing.on.iter();
        let ends: Vec<u64> = on
            .filter(|(_, on)| !stays(on.source))
            .map(|(entity, _)| *entity)
            .collect();
        for entity in ends {
            thing.on.remove(&entity);
            self.close_signal_areas(thing, entity);
        }
        if let Some(root) = of_stage {
            thing.sender = root;
            return true;
        }
        !(thing.due.is_empty() && thing.on.is_empty())
    }

    /// whether a signal worked on the thing `number`, or it did something by itself
    pub(super) fn has_signal_thing(&self, number: u64) -> bool {
        let mut things = self.signal_things.iter();
        things.any(|thing| thing.is_thing(number))
    }

    /// the creature of raw id `target` that a player at `position` can gather while it stands,
    /// `reach_m` away at the most
    pub(super) fn open_creature_at(
        &self,
        target: &[u8; RAW_ID_LEN],
        position: Position,
        reach_m: f32,
    ) -> Option<u64> {
        let number = entity_of_raw_id(target)?;
        let mut things = self.signal_things.iter();
        things.find(|thing| thing.is_thing(number) && thing.is_open() && self.stands(number))?;
        let (at, _) = self.signal_place(number)?;
        (at.horizontal_distance(position) <= reach_m).then_some(number)
    }

    /// how far the gathers of the creatures are that stand, each with the component of its interact
    pub(super) fn pulls(&self) -> BTreeMap<u64, (u64, Pull)> {
        let things = self.signal_things.iter();
        let pulls = things.filter_map(|thing| {
            Some((thing.number, (thing.signals.opens?.component, thing.pull?)))
        });
        pulls.collect()
    }

    /// the gather of the object `number` stopped undone
    pub(super) fn signal_thing_let_go(&mut self, number: u64) {
        let mut things = self.signal_things.iter_mut();
        if let Some(thing) = things.find(|thing| thing.is_thing(number)) {
            thing.pulled(Pull::Stopped);
        }
    }

    /// a player starts to gather the object `number` at `now_ms`
    pub(super) fn signal_thing_in_use(&mut self, number: u64, now_ms: u64) {
        let mut things = self.signal_things.iter_mut();
        if let Some(thing) = things.find(|thing| thing.is_thing(number)) {
            thing.pulled(Pull::Runs);
            let signals = Arc::clone(&thing.signals);
            for timeline in &signals.gathering.timelines {
                let play = Deed::Timeline {
                    timeline: *timeline,
                    laps: Vec::new(),
                    brief: true,
                };
                thing.owe(Source::Gathering, now_ms, play);
            }
        }
    }

    /// a player gathered the object `number` at `now_ms`; `false` when no signal brought it or a
    /// gather does nothing in its slice.
    ///
    /// Observed (retail, the orb and the core of Yonas): it is emptied and goes as its slice says,
    /// 8.0 and 7.0 s later at the longest. Isabella is emptied and stays, and the mark that ends her
    /// comes 0 to 20 ms later (5 of 5 fights)
    pub(super) fn signal_thing_gathered(&mut self, number: u64, now_ms: u64) -> bool {
        let mut things = self.signal_things.iter_mut();
        let thing = things
            .find(|thing| thing.is_thing(number))
            .filter(|thing| !thing.signals.gathered.is_empty());
        let Some(thing) = thing else {
            return false;
        };
        let signals = Arc::clone(&thing.signals);
        thing.start(Source::Gathered, &signals.gathered, now_ms);
        thing.pulled(Pull::Done);
        self.encounter_objects.deplete(number);
        true
    }

    /// the hit of player `breaker` broke object `number` at `now_ms`; when its slice says what that
    /// does, that starts, and its own tree stops. the mob whose clip holds it plays its break.
    ///
    /// Observed (404, 6 of 6 eyes): the boss loses its health 37 ms after the eye, the arm 53 ms
    pub(super) fn signal_thing_broken(&mut self, number: u64, breaker: u64, now_ms: u64) {
        let bringer = self.mobs.master_of(number);
        if let Some(asset) = self.encounter_objects.asset_of(number) {
            self.mobs.thing_broke(bringer, &asset);
        }
        if !self.encounter_objects.breaks_as_its_slice_says(number) {
            return;
        }
        self.mobs.stop_object(number);
        let Some(at) = self.signal_thing(number, bringer, now_ms) else {
            return;
        };
        let thing = &mut self.signal_things[at];
        thing.breaker = Some(breaker);
        let signals = Arc::clone(&thing.signals);
        thing.start(Source::Broken, &signals.broken, now_ms);
    }

    /// mob `mob` died at `died_ms`: what the death event of its slice does starts on its body
    fn signal_mob_died(&mut self, mob: u64, died_ms: u64) {
        // one that came from another sim as a corpse did it there
        if self.mobs.died_ms(mob) != Some(died_ms) {
            return;
        }
        let signals = self.signals_in(mob);
        let Some(signals) = signals.filter(|signals| !signals.broken.is_empty()) else {
            return;
        };
        let Some(at) = self.signal_thing(mob, mob, died_ms) else {
            return;
        };
        let thing = &mut self.signal_things[at];
        thing.sender = mob;
        thing.start(Source::Died, &signals.broken, died_ms);
    }

    /// the place in the list of the thing `number`, which joins it when its slice has signals. it
    /// stands for some time already, so the volumes that its slice turns on are on
    fn signal_thing(&mut self, number: u64, sender: u64, now_ms: u64) -> Option<usize> {
        let mut things = self.signal_things.iter();
        if let Some(at) = things.position(|thing| thing.is_thing(number)) {
            return Some(at);
        }
        let place = self.signal_place(number)?;
        let signals = self.signals_in(number)?;
        let mut thing =
            SignalThing::new(number, Arc::clone(&signals), place, (sender, None), now_ms);
        let mut turns = signals.loads.turns.clone();
        turns.sort_by_key(|turn| turn.at_ms);
        for turn in turns {
            if turn.on {
                thing.turn_on(turn.entity, Source::Loads, now_ms);
            } else {
                thing.on.remove(&turn.entity);
            }
        }
        self.signal_things.push(thing);
        Some(self.signal_things.len() - 1)
    }

    /// what the signals do in the slice of `number`: a root, an object, a mob or a thing of a spell
    fn signals_in(&self, number: u64) -> Option<Arc<SliceSignals>> {
        if EncounterRoots::is_root(number) {
            self.encounter_roots.signals_of(number)
        } else if EncounterObjects::is_object(number) {
            self.encounter_objects.signals_of(number)
        } else if let Some(vitals_id) = self.mobs.vitals_of(number) {
            // one without a slice of its own has the usual one of its row
            let looks = &self.content.mob_looks;
            let usual = || Some(looks.look(vitals_id, None)?.asset.id);
            let asset = self.mobs.asset(number).or_else(usual)?;
            self.encounter_objects.signals_of_asset(&asset)
        } else {
            self.spell_thing_signals(number)
        }
    }

    /// where `number` stands or its body lies, and its turn; `None` once it is gone
    pub(super) fn signal_place(&self, number: u64) -> Option<(Position, f32)> {
        if EncounterRoots::is_root(number) {
            self.encounter_roots.place_of(number)
        } else if EncounterObjects::is_object(number) {
            self.encounter_objects.stance_of(number)
        } else if let Some(mob) = self.mobs.get(number) {
            let yaw_rad = self.mobs.facing(number).unwrap_or_default();
            let shown = self.mobs.has_body(number);
            shown.then_some((mob.position, yaw_rad))
        } else {
            self.spell_thing_place(number)
        }
    }

    /// whether the mob or object that sent the last signal of `thing` is still here, or not needed
    fn sender_stands(&self, thing: &SignalThing) -> bool {
        thing.alone || self.stands(self.mobs.master_of(thing.sender))
    }

    /// whether `number` is here, and lives when it is a mob
    pub(super) fn stands(&self, number: u64) -> bool {
        let gone = self.mobs.get(number).is_some() && !self.mobs.lives(number);
        !gone && self.signal_place(number).is_some()
    }

    /// `number` goes, as its slice ends itself; a root stays with its encounter
    fn take_away(&mut self, number: u64, now_ms: u64) {
        if EncounterObjects::is_object(number) {
            self.encounter_objects.remove(number);
        } else if self.mobs.died_ms(number).is_some() {
            self.mobs.bury(number);
        } else if self.mobs.get(number).is_some() {
            self.mobs.dismiss(number);
        } else {
            self.end_evicted_instances(&[number], now_ms);
        }
    }

    /// the areas and the hits of `thing` end
    fn end_signal_thing(&mut self, thing: &mut SignalThing, now_ms: u64) {
        for entity in std::mem::take(&mut thing.on).into_keys() {
            self.close_signal_areas(thing, entity);
        }
        self.end_areas_by(thing.number, now_ms);
    }

    /// `thing` does what is due by `now_ms`
    fn run_deeds(&mut self, thing: &mut SignalThing, done: &mut Done, now_ms: u64) {
        while let Some(due) = thing.next_due(now_ms) {
            let (source, at_ms) = (due.source, due.at_ms);
            // its card has what starts with it
            let on_card = source == Source::Loads && at_ms == thing.from_ms;
            match due.deed {
                Deed::Timer(timer) => {
                    thing.due.retain(|due| {
                        let Deed::TimerDone(component) = due.deed else {
                            return true;
                        };
                        component != timer.component
                    });
                    if timer.runs_s > 0.0 {
                        let done_ms = at_ms.saturating_add(seconds_ms(timer.runs_s));
                        thing.owe(source, done_ms, Deed::TimerDone(timer.component));
                    }
                    if !on_card {
                        let runs = DelayedEventState {
                            total_delay_s: Some(timer.runs_s),
                            completed: None,
                        };
                        put_member(&mut done.states, timer_member(timer.component, runs));
                    }
                }
                Deed::TimerDone(component) => {
                    put_member(&mut done.states, timer_member(component, DELAY_DONE));
                }
                Deed::Timeline {
                    timeline,
                    laps,
                    brief,
                } => {
                    let from_s = thing.play(source, timeline, laps, at_ms);
                    if brief {
                        let stops = Deed::Stop {
                            component: timeline.component,
                            place: StopPlace::Here,
                        };
                        thing.owe(source, now_ms + 1, stops);
                    }
                    if let Some(from_s) = from_s.filter(|_| !on_card) {
                        self.show_timeline(thing, done, timeline.component, |version| {
                            TimelineState::resumed(version, from_s)
                        });
                    }
                }
                Deed::TimelineEnd(timeline) => {
                    thing.plays.remove(&timeline.component);
                    self.show_timeline(thing, done, timeline.component, |version| {
                        TimelineState::end(version, timeline.length_s)
                    });
                }
                Deed::Stop { component, place } => {
                    if let Some(at_s) = thing.stop(component, place, at_ms) {
                        self.show_timeline(thing, done, component, |version| {
                            TimelineState::paused(version, at_s)
                        });
                    }
                }
                Deed::Turn(turn) if turn.on => thing.turn_on(turn.entity, source, at_ms),
                Deed::Turn(turn) => {
                    thing.on.remove(&turn.entity);
                    self.close_signal_areas(thing, turn.entity);
                    self.end_volume_by(thing.number, turn.entity, now_ms);
                }
                Deed::Spawn { spawn, again } => {
                    let round_ms = spawn.lap.map(|lap| lap.every_ms).filter(|_| again);
                    self.bring_spawn(thing, source, (&spawn, spawn.count), now_ms);
                    if let Some(round_ms) = round_ms.filter(|round_ms| *round_ms > 0) {
                        let comes = Deed::Spawn { spawn, again };
                        thing.owe(source, at_ms.saturating_add(round_ms), comes);
                    }
                }
                Deed::Refill(spawn) => {
                    self.bring_spawn(thing, source, (&spawn, 1), now_ms);
                }
                Deed::Take(slice) => done.takes.push(slice),
                Deed::Pulse(volume) => {
                    // what a stage brought hits by itself
                    let of_stage = thing.is_of_stage();
                    let caster = if of_stage {
                        thing.number
                    } else {
                        self.mobs.master_of(thing.sender)
                    };
                    let dying = thing.alone || source.is_death();
                    if let Some(entity) = volume.entity {
                        self.end_volume_by(thing.number, entity, now_ms);
                    }
                    if dying || of_stage || self.mob_lives(caster) {
                        let own = (caster, thing.number);
                        self.open_thing_pulse(own, thing.place, (volume, !dying), now_ms);
                    }
                    done.hits = true;
                }
                // its last state and hit come first
                Deed::Gone if done.hits || !done.states.is_empty() => {
                    thing.owe(source, now_ms + 1, Deed::Gone);
                }
                Deed::Gone => {
                    done.gone = true;
                    return;
                }
            }
        }
    }

    /// the timeline `component` of `thing` gets the state that `state` makes of its next version
    fn show_timeline(
        &self,
        thing: &SignalThing,
        done: &mut Done,
        component: u64,
        state: impl FnOnce(u64) -> TimelineState,
    ) {
        let shown = timeline_version(self.members_of_thing(thing.number));
        let version = shown.max(timeline_version(&done.states)) + 1;
        if let Some(member) = timeline_member(component, &state(version)) {
            put_member(&mut done.states, member);
        }
    }

    /// the states that the clients have of `number`; none for a mob
    pub(super) fn members_of_thing(&self, number: u64) -> &[BundleMember] {
        let members = if EncounterRoots::is_root(number) {
            self.encounter_roots.members(number)
        } else if EncounterObjects::is_object(number) {
            self.encounter_objects.members(number)
        } else {
            self.stations.members(number)
        };
        members.unwrap_or_default()
    }

    /// the clients get the new `states` of `number`; a mob shows none
    pub(super) fn show_states(&mut self, number: u64, states: Vec<BundleMember>) {
        if states.is_empty() {
            return;
        }
        if EncounterRoots::is_root(number) {
            self.encounter_roots.change_timers(number, states);
        } else if EncounterObjects::is_object(number) {
            self.encounter_objects.change_states(number, states);
        } else if self.has_spell_entity(number) {
            let whole = states.clone();
            let merge = |members: &mut Vec<BundleMember>| {
                for state in whole {
                    put_member(members, state);
                }
            };
            self.stations.change_camp(number, merge, states);
        }
    }

    /// another comes for each thing that `thing` keeps the number of and that is gone
    ///
    /// Observed (retail, 643): for the ghost lights of Isabella's fight, which live 9.0 s, others
    /// came 0 to 8.7 s after they went
    fn owe_again(&mut self, thing: &mut SignalThing, now_ms: u64) {
        let (here, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut thing.keeps)
            .into_iter()
            .partition(|kept| self.encounter_objects.stands(kept.number));
        thing.keeps = here;
        for kept in gone {
            let [least_ms, most_ms] = kept.spawn.again_ms.unwrap_or_default();
            let spread = u32::try_from(most_ms.saturating_sub(least_ms)).unwrap_or(u32::MAX);
            let after_ms = least_ms + u64::from(self.dice.below(spread.saturating_add(1)));
            let comes_ms = now_ms.saturating_add(after_ms);
            thing.owe(kept.source, comes_ms, Deed::Refill(kept.spawn));
        }
    }

    /// `count` of what `spawn` of `thing` names come out for `source`, each at a free place
    fn bring_spawn(
        &mut self,
        thing: &mut SignalThing,
        source: Source,
        (spawn, count): (&SignalSpawn, u32),
        now_ms: u64,
    ) {
        let alone = thing.alone || source.is_death();
        if !(alone || self.sender_stands(thing)) {
            return;
        }
        let (at, yaw_rad) = thing.place;
        let mut places = spawn.places.clone();
        if thing.is_of_stage() {
            places.retain(|place| {
                let at = turned_off(at, yaw_rad, place.at);
                let mut slices = spawn.choices();
                !slices.any(|own| self.encounter_objects.stands_at(&own.slice, at))
            });
        }
        if places.is_empty() {
            return;
        }
        // our choice: only what a stage brought keeps its number, as only there retail showed it
        let keeps = spawn.again_ms.is_some() && thing.stage_of.is_some();
        let here = thing.keeps.iter().filter(|kept| kept.spawn == *spawn);
        let here = u32::try_from(here.count()).unwrap_or(u32::MAX);
        let mut count = count.min(spawn.count.saturating_sub(here));
        if thing.is_of_stage() {
            count = count.min(u32::try_from(places.len()).unwrap_or(u32::MAX));
        }
        let bringer = Bringer {
            by: (!spawn.stays).then_some(thing.number),
            alone,
            stage_of: thing.stage_of,
            ..Bringer::mob(thing.sender)
        };
        let slices: Vec<&SignalChoice> = spawn.choices().collect();
        let mut free = Vec::new();
        let mut creatures: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for _ in 0..count {
            if free.is_empty() {
                free.clone_from(&places);
            }
            let choices = u32::try_from(free.len()).unwrap_or(u32::MAX);
            let place = free.swap_remove(self.dice.below(choices) as usize);
            let at = turned_off(at, yaw_rad, place.at);
            let yaw_rad = yaw_rad + place.yaw_rad;
            let picked = weighted(|total| self.dice.below(total), &slices, |slice| slice.share);
            let picked = picked.map_or(&spawn.first, |picked| *picked);
            if self.encounter_objects.is_kind(&picked.slice) {
                let came = self.thing_comes(&picked.slice, (at, yaw_rad), bringer, now_ms);
                thing
                    .keeps
                    .extend(came.filter(|_| keeps).map(|number| Kept {
                        number,
                        source,
                        spawn: spawn.clone(),
                    }));
                continue;
            }
            let floor_m = self.mob_ground.floor_at(at.x, at.y, at.z);
            let z = floor_m.unwrap_or(at.z);
            let stands = (Position { z, ..at }, yaw_rad);
            creatures.entry(picked.asset).or_default().push(stands);
        }
        for (asset, places) in creatures {
            let creature = (asset, spawn.row);
            self.mobs
                .bring_out_as(thing.sender, creature, places, now_ms);
        }
    }

    /// an object of slice `slice` comes out at `place` for `bringer` and starts what it does by
    /// itself. the orders of its mob reach it, and what its tree spawns has the level of that
    fn thing_comes(
        &mut self,
        slice: &str,
        place: (Position, f32),
        bringer: Bringer,
        now_ms: u64,
    ) -> Option<u64> {
        let Bringer {
            sender,
            owner,
            by,
            alone,
            stage_of,
            landed,
            lasts_ms,
        } = bringer;
        let (at, yaw_rad) = place;
        let stands = [at.x, at.y, at.z];
        let of_mob = !alone && !bringer.is_stage();
        let owner = of_mob.then_some(owner);
        let number = self.spawn_tree_object(slice, stands, yaw_rad.to_degrees(), owner)?;
        let signals = self.encounter_objects.signals_of(number);
        let signals = signals.unwrap_or_default();
        let mut thing = SignalThing::new(number, Arc::clone(&signals), place, (sender, by), now_ms);
        thing.of_mob = of_mob;
        let ends = signals.loads.gone_ms.is_some() || lasts_ms.is_some();
        thing.alone = alone || (landed && ends);
        thing.stage_of = stage_of;
        thing.start(Source::Loads, &signals.loads, now_ms);
        if let Some(lasts_ms) = lasts_ms {
            let goes_ms = now_ms.saturating_add(lasts_ms);
            thing.owe(Source::Loads, goes_ms, Deed::Gone);
        }
        self.signal_things.push(thing);
        Some(number)
    }

    /// the oldest thing of slice asset `asset` that `mob` brought goes: its clip ended
    pub(super) fn let_thing_go(&mut self, mob: u64, asset: &[u8; 16], now_ms: u64) {
        let is_it = |thing: &SignalThing| {
            let own = self.encounter_objects.asset_of(thing.number);
            let of_it = thing.of_mob && self.mobs.master_of(thing.sender) == mob;
            of_it && thing.by.is_none() && own == Some(*asset)
        };
        if let Some(at) = self.signal_things.iter().position(is_it) {
            let mut thing = self.signal_things.remove(at);
            self.take_away(thing.number, now_ms);
            self.end_signal_thing(&mut thing, now_ms);
        }
    }

    /// the thing of slice asset `asset` that a move, a shot, a tree or the death of a mob brings
    /// comes out at `place` for `bringer`, unless that is dead and has to live; `false` for a slice
    /// that is none ([`is_brought_thing`])
    pub(super) fn bring_thing(
        &mut self,
        asset: &[u8; 16],
        place: (Position, f32),
        bringer: Bringer,
        now_ms: u64,
    ) -> bool {
        let slice = self.encounter_objects.slice_of_asset(asset);
        let Some(slice) = slice.filter(|slice| is_brought_thing(slice)) else {
            return false;
        };
        let slice = slice.to_owned();
        let mob = self.mobs.master_of(bringer.sender);
        // retail (887): an archer died 0.18 s after its shot left, and the pool came as that landed
        if (bringer.alone || bringer.landed || self.stands(mob))
            && let Some(number) = self.thing_comes(&slice, place, bringer, now_ms)
        {
            self.raise_to(mob, number);
        }
        true
    }

    /// the thing `number` of a spell of `mob` starts at `place`; it does by itself what `signals`
    /// of its slice say, when that brings something
    pub(super) fn spell_thing_starts(
        &mut self,
        (number, signals): (u64, &SliceSignals),
        place: (Position, f32),
        mob: u64,
        now_ms: u64,
    ) {
        if signals.loads.spawns.is_empty() {
            return;
        }
        let signals = Arc::new(signals.clone());
        let mut thing = SignalThing::new(number, Arc::clone(&signals), place, (mob, None), now_ms);
        thing.start(Source::Loads, &signals.loads, now_ms);
        self.signal_things.push(thing);
    }

    /// the watches of `thing` that are on see who steps in and out
    fn step_watches(&mut self, thing: &mut SignalThing, now_ms: u64) {
        let signals = Arc::clone(&thing.signals);
        for (index, watch) in signals.watches.iter().enumerate() {
            let Some(on) = thing.on.get(&watch.entity) else {
                thing.met[index].clear();
                continue;
            };
            let on_ms = now_ms.saturating_sub(on.since_ms);
            let volume = (&watch.shape, &watch.path);
            let now = self.bodies_met(volume, &watch.hits, thing.place, on_ms);
            let before = std::mem::replace(&mut thing.met[index], now.clone());
            let (from, to) = if watch.on_exit {
                (now, before)
            } else {
                (before, now)
            };
            if to.iter().any(|body| !from.contains(body)) {
                thing.start(Source::Watch(index), &watch.deeds, now_ms);
            }
        }
    }

    /// the areas of `thing` that are on give their effects to who stands in them
    fn step_signal_areas(&mut self, thing: &mut SignalThing) {
        let signals = Arc::clone(&thing.signals);
        for (index, area) in signals.areas.iter().enumerate() {
            let Some(on) = thing.on.get(&area.entity) else {
                continue;
            };
            let on_ms = self.last_now_ms.saturating_sub(on.since_ms);
            let volume = (&area.shape, &area.path);
            let present = self.bodies_met(volume, &area.hits, thing.place, on_ms);
            self.step_signal_area(thing, index, &present);
        }
    }

    /// the areas of `entity` in the slice of `thing` go off: nobody stands in them any more
    fn close_signal_areas(&mut self, thing: &mut SignalThing, entity: u64) {
        let signals = Arc::clone(&thing.signals);
        let areas = signals.areas.iter().enumerate();
        for (index, _) in areas.filter(|(_, area)| area.entity == entity) {
            self.step_signal_area(thing, index, &[]);
        }
    }

    /// the bodies `present` stand in the area at `index` of `thing` now
    fn step_signal_area(&mut self, thing: &mut SignalThing, index: usize, present: &[u64]) {
        let signals = Arc::clone(&thing.signals);
        let area = &signals.areas[index];
        let rules = AreaRules {
            remove_on_exit: area.remove_on_exit,
            initial_delay_ms: area.initial_delay_ms,
            reapply_ms: area.reapply_ms,
        };
        let done = step(&mut thing.inside[index], present, rules, self.server_ms);
        let giver = Giver::Level {
            breaker: thing.breaker,
        };
        self.give_bodies((&area.effects, &area.removes), giver, &done);
    }
}

/// the state `state` of the delayed event `component`
fn timer_member(component: u64, state: DelayedEventState) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::DelayedEvent(state),
    }
}

#[cfg(test)]
mod tests {
    use nw_content::combat::SpellPlace;
    use nw_content::player_abilities::{PulseBase, PulseShape, PulseTargets, SpellRow};
    use nw_content::player_attacks::ShapeKind;
    use nw_content::spell_slices::SpellSlices;
    use nw_content::town_props::TownProps;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::encounter_state::STATUS_NOT_STARTED;
    use nw_world::dungeon_scripts::Encounter;

    use super::super::dungeon_script::EVENT_TRIGGER;
    use super::super::encounter_roots::tests as roots;
    use super::super::spell_areas::tests::{MOB_AT, bomb, mob_spell, tree_cast, world_of};
    use super::super::tests::{NOW, join, looks_with_body, test_spawn};
    use super::*;
    use crate::combat::AttackOutcome;
    use crate::combat::test_support::test_source;
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::{RemoteSignal, mob_entity};

    const STAGE: &str = "slices/stage.dynamicslice";
    const TRAP: &str = "slices/trap.dynamicslice";
    const SHIELD: &str = "slices/shield.dynamicslice";
    const PLAYER: u64 = 7;
    /// a tick
    const TICK_MS: u64 = 33;

    /// the objects of the slices of `kinds` with their signals; their assets are 1 and up
    fn props_of(kinds: &[(&str, serde_json::Value)]) -> Vec<serde_json::Value> {
        kinds
            .iter()
            .zip(1_u8..)
            .map(|((slice, signals), number)| {
                serde_json::json!({
                    "asset": asset(number),
                    "slice": slice,
                    "members": [],
                    "signals": signals,
                })
            })
            .collect()
    }

    /// a world with a mob, whose objects are the slices of `kinds` with their signals
    fn world_with(kinds: &[(&str, serde_json::Value)]) -> SimWorld {
        let table = serde_json::json!({ "props": props_of(kinds) }).to_string();
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        let table = TownProps::parse(&table).expect("table");
        world.encounter_objects = EncounterObjects::build(&table);
        world
    }

    fn asset(number: u8) -> String {
        hex::encode([number; 16])
    }

    /// `slice` of asset `number` comes out in the middle at `at_ms`
    fn spawn(slice: &str, number: u8, at_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "at_ms": at_ms,
            "slice": slice,
            "asset": asset(number),
            "count": 1,
            "places": [{ "at": [1.0, 0.0, 0.0], "yaw_rad": 0.0 }],
        })
    }

    /// a trigger `name` that does `deeds`
    fn named(name: &str, component: u64, deeds: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "name": name, "child": 1, "component": component, "deeds": deeds })
    }

    /// an object of slice `slice` at the mob
    fn place(world: &mut SimWorld, slice: &str) -> u64 {
        let at = [MOB_AT.x, MOB_AT.y, MOB_AT.z];
        world
            .spawn_tree_object(slice, at, 0.0, None)
            .expect("an object")
    }

    /// the mob sends `name` to `target` at `now_ms`
    fn signal(world: &mut SimWorld, target: u64, name: &str, now_ms: u64) {
        world.mobs.send_signal(RemoteSignal {
            sender: mob_entity(0),
            target,
            name: name.to_owned(),
            told: false,
            dying: false,
        });
        world.run_slice_signals(now_ms);
    }

    /// the things that `by` brought out
    fn brought(world: &SimWorld, by: u64) -> Vec<u64> {
        let things = world.signal_things.iter();
        things
            .filter(|thing| thing.by == Some(by))
            .map(|thing| thing.number)
            .collect()
    }

    /// the state of `component` of object `number`
    fn state(world: &SimWorld, number: u64, component: u64) -> Option<MemberState> {
        let members = world.encounter_objects.members(number)?;
        let mut members = members.iter();
        members
            .find(|member| member.component == component)
            .map(|member| member.state.clone())
    }

    fn timeline(component: u64, state: &TimelineState) -> Option<MemberState> {
        timeline_member(component, state).map(|member| member.state)
    }

    /// retail (8 of 8 rounds): the trap of Yonas came with the signal and the shield 3.0 s later,
    /// and its delayed event ran for that time
    #[test]
    fn a_signal_brings_the_trap_at_once_and_the_shield_three_seconds_later() {
        const DELAY: u64 = 9;
        let deeds = serde_json::json!({
            "timers": [{ "component": DELAY, "runs_s": 3.0 }],
            "spawns": [spawn(TRAP, 2, 0), spawn(SHIELD, 3, 3_000)],
        });
        let stage = serde_json::json!({ "named": [named("YonasLocationStart", 4, &deeds)] });
        let none = serde_json::json!({});
        let mut world = world_with(&[(STAGE, stage), (TRAP, none.clone()), (SHIELD, none)]);
        let number = place(&mut world, STAGE);
        signal(&mut world, number, "yonaslocationstart", NOW);
        let trap = brought(&world, number);
        assert_eq!(trap.len(), 1);
        assert_eq!(world.encounter_objects.slice_of(trap[0]), Some(TRAP));
        let runs = DelayedEventState {
            total_delay_s: Some(3.0),
            completed: None,
        };
        let delay = |world: &SimWorld| state(world, number, DELAY);
        assert_eq!(delay(&world), Some(MemberState::DelayedEvent(runs)));
        world.run_slice_signals(NOW + 2_999);
        assert_eq!(brought(&world, number), trap);
        world.run_slice_signals(NOW + 3_000);
        let both = brought(&world, number);
        assert_eq!(both.len(), 2);
        assert_eq!(delay(&world), Some(MemberState::DelayedEvent(DELAY_DONE)));
        // what it brought goes with it
        world.encounter_objects.remove(number);
        world.run_slice_signals(NOW + 3_000 + TICK_MS);
        assert!(world.signal_things.is_empty());
        assert!(!both.iter().any(|own| world.encounter_objects.stands(*own)));
    }

    /// what a thing of a spell brings by itself comes out where that stands, also when its row has no
    /// time
    #[test]
    fn a_spell_without_a_time_stands_until_all_that_it_brings_came() {
        const COMES_MS: [u64; 2] = [50, 400];
        let mut spawns = [spawn(TRAP, 2, COMES_MS[0]), spawn(SHIELD, 3, COMES_MS[1])];
        for own in &mut spawns {
            own["stays"] = true.into();
        }
        let row = SpellRow {
            // a made-up name: a real one takes its life from the ability table
            id: "Test_Bringer".to_owned(),
            duration_ms: None,
            ..bomb("Enemy")
        };
        let id = row.id.clone();
        let mut source = test_source();
        source
            .mob_spells
            .push(mob_spell(row, false, SpellPlace::default()));
        let mut world = world_of(source, test_spawn(MOB_AT.x));
        let none = serde_json::json!({});
        let kinds = [(STAGE, none.clone()), (TRAP, none.clone()), (SHIELD, none)];
        let table = serde_json::json!({ "props": props_of(&kinds) }).to_string();
        let table = TownProps::parse(&table).expect("table");
        world.encounter_objects = EncounterObjects::build(&table);
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32(&id),
            "asset": asset(9),
            "spell_component": null,
            "ownership_component": null,
            "position_component": 3,
            "members": [],
            "signals": { "loads": { "spawns": spawns } },
            "unfilled": [],
        }]});
        Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::parse(&slices.to_string()).expect("slices");
        let from = world.mobs.get(mob_entity(0)).expect("the mob").position;
        tree_cast(&mut world, mob_entity(0), &id, NOW);

        let mut came: Vec<(u64, String)> = Vec::new();
        for since_ms in (0..=1_000).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            // in the order of the server tick
            world.run_slice_signals(NOW + since_ms);
            world.tick_spell_areas(NOW + since_ms);
            for thing in &world.signal_things {
                let Some(slice) = world.encounter_objects.slice_of(thing.number) else {
                    continue;
                };
                if came.iter().all(|(_, before)| before != slice) {
                    let away_m = thing.place.0.horizontal_distance(from);
                    assert!((away_m - 1.0).abs() < 0.01, "{slice}: {away_m}");
                    came.push((since_ms, slice.to_owned()));
                }
            }
        }
        let due = COMES_MS.map(|at_ms| at_ms.next_multiple_of(TICK_MS));
        let expected = [(due[0], TRAP.to_owned()), (due[1], SHIELD.to_owned())];
        assert_eq!(came, expected);
        assert!(world.spell_areas.is_empty(), "it brought all");
    }

    /// retail (`evil_knight_fire_champion_magmaball_spawner`, 1782922201141 and 1792321105151):
    /// balls at 0.1, 8.1, 16.1, 24.1 and 33.8 s after the signal
    #[test]
    fn a_timeline_that_goes_round_brings_the_magma_balls_again() {
        const RETAIL_MS: [u64; 5] = [100, 8_100, 16_100, 24_100, 33_800];
        const RETAIL_STEP_MS: u64 = 100;
        const STEP_MS: u64 = 10;
        let round = |at_ms: u64| {
            let mut ball = spawn(TRAP, 2, at_ms);
            ball["lap"] = serde_json::json!({ "component": 3, "every_ms": 25_750 });
            ball
        };
        let deeds = serde_json::json!({
            "timelines": [{ "component": 3, "length_s": 25.75, "loops": true }],
            "spawns": [spawn(TRAP, 2, 100), round(8_100), round(16_100), round(24_100)],
        });
        let stage = serde_json::json!({ "named": [named("StartSpawning", 4, &deeds)] });
        let mut world = world_with(&[(STAGE, stage), (TRAP, serde_json::json!({}))]);
        let number = place(&mut world, STAGE);
        signal(&mut world, number, "StartSpawning", NOW);
        let mut came = Vec::new();
        let mut before = 0;
        for after_ms in (0..=34_000).step_by(10) {
            world.run_slice_signals(NOW + after_ms);
            let now = brought(&world, number).len();
            came.extend((before..now).map(|_| after_ms));
            before = now;
        }
        assert_eq!(came.len(), RETAIL_MS.len());
        for (ours, retail) in came.iter().zip(RETAIL_MS) {
            assert!(
                ours.abs_diff(retail) <= RETAIL_STEP_MS + STEP_MS,
                "{ours} for {retail}"
            );
        }
        // who asked for them is gone, and the stage with it
        world.signal_things[0].sender = u64::MAX;
        world.run_slice_signals(NOW + 42_000);
        assert_eq!(world.signal_things.len(), RETAIL_MS.len(), "no new ball");
    }

    /// retail (`ai_mammoth_force_plant`, 1796240530384): its delayed event was done 0.51 s after
    /// `Interrupt`, and it went a tick later
    #[test]
    fn a_thing_goes_the_tick_after_its_last_state() {
        let deeds = serde_json::json!({
            "timers": [{ "component": 5, "runs_s": 0.5 }],
            "gone_ms": 500,
        });
        let plant = serde_json::json!({ "named": [named("Interrupt", 4, &deeds)] });
        let mut world = world_with(&[(TRAP, plant)]);
        let number = place(&mut world, TRAP);
        signal(&mut world, number, "Interrupt", NOW);
        world.run_slice_signals(NOW + 500);
        let done = Some(MemberState::DelayedEvent(DELAY_DONE));
        assert_eq!(state(&world, number, 5), done);
        world.run_slice_signals(NOW + 500 + TICK_MS);
        assert!(!world.encounter_objects.stands(number));
        assert!(world.signal_things.is_empty());
    }

    /// retail (8 of 8, 754 at 1790446257041): the gather of the shield of Yonas starts its timeline
    /// and stops it at 0.03 s, so the hit at 3.0 s does not come
    #[test]
    fn a_gather_starts_the_timeline_of_the_shield_and_stops_it_a_tick_later() {
        const TIMELINE: u64 = 5;
        let play = serde_json::json!([{ "component": TIMELINE, "length_s": 10.0 }]);
        let shield = serde_json::json!({
            "named": [named("Destroy", 4, &serde_json::json!({ "gone_ms": 0 }))],
            "gathering": { "timelines": play, "gone_ms": 3_000 },
            "gathered": { "gone_ms": 200 },
        });
        let deeds = serde_json::json!({ "spawns": [spawn(SHIELD, 2, 0)] });
        let stage = serde_json::json!({ "named": [named("Shield", 4, &deeds)] });
        let mut world = world_with(&[(STAGE, stage), (SHIELD, shield)]);
        let number = place(&mut world, STAGE);
        signal(&mut world, number, "Shield", NOW);
        let shield = brought(&world, number)[0];
        world.signal_thing_in_use(shield, NOW);
        world.run_slice_signals(NOW + TICK_MS);
        let plays = timeline(TIMELINE, &TimelineState::start(1));
        assert_eq!(state(&world, shield, TIMELINE), plays);
        world.run_slice_signals(NOW + 2 * TICK_MS);
        let paused = state(&world, shield, TIMELINE);
        assert_ne!(paused, plays);
        world.run_slice_signals(NOW + 3_000 + TICK_MS);
        assert!(world.encounter_objects.stands(shield));
        assert_eq!(state(&world, shield, TIMELINE), paused);
        // a done gather does what the slice says
        let gathered_ms = NOW + 4_000;
        assert!(world.signal_thing_gathered(shield, gathered_ms));
        world.run_slice_signals(gathered_ms + 199);
        assert!(world.encounter_objects.stands(shield));
        world.run_slice_signals(gathered_ms + 200);
        assert!(!world.encounter_objects.stands(shield));
        assert!(!world.signal_thing_gathered(number, gathered_ms));
    }

    /// retail (the leviathan, 5 of 5): `WaterLevel_UP` turns the high water on, `WaterLevel_DOWN`
    /// turns it off
    #[test]
    fn an_area_holds_who_stands_in_it_while_a_signal_has_it_on() {
        const WATER: u64 = 11;
        let turn = |on: bool| serde_json::json!({ "turns": [{ "entity": WATER, "on": on }] });
        let water = serde_json::json!({
            "named": [
                named("WaterLevel_UP", 4, &turn(true)),
                named("WaterLevel_DOWN", 5, &turn(false)),
            ],
            "areas": [{
                "entity": WATER,
                "effects": ["AI_CorruptedLeviathan_IchorDrown"],
                "remove_on_exit": true,
                "reapply_ms": 250,
                "hits": PulseTargets::Players,
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 50.0 }),
            }],
        });
        let mut world = world_with(&[(STAGE, water)]);
        join(&mut world, PLAYER, MOB_AT.x);
        let number = place(&mut world, STAGE);
        let held = |world: &SimWorld| world.signal_things[0].inside[0].len();
        signal(&mut world, number, "WaterLevel_UP", NOW);
        assert_eq!(held(&world), 1);
        signal(&mut world, number, "WaterLevel_DOWN", NOW + TICK_MS);
        assert_eq!(held(&world), 0);
    }

    /// retail (404, 1790271504538 to 1790271512198): each dead eye takes 34 % from its arm, 34,094 to
    /// 22,502 to 10,910, and the third one kills it
    #[test]
    fn three_dead_eyes_kill_their_arm() {
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};

        use super::super::encounter_roots::tests::{EYE_SLICE, eye_table};
        const DAMAGE: u64 = 11;
        const EFFECT: &str = "AI_CorruptedLeviathan_EyeballDamage_Tentacle";
        const SHARE: f64 = 0.34;
        const APART_MS: u64 = 1_000;
        let signals = serde_json::json!({
            "broken": {
                "timers": [{ "component": 8, "runs_s": 0.1 }],
                "turns": [
                    { "entity": DAMAGE, "on": true },
                    { "entity": DAMAGE, "at_ms": 100, "on": false },
                ],
            },
            "areas": [{
                "entity": DAMAGE,
                "effects": [EFFECT],
                "remove_on_exit": false,
                "reapply_ms": 0,
                "hits": PulseTargets::Mobs("AI".to_owned()),
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 3.0 }),
            }],
        });
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        join(&mut world, PLAYER, MOB_AT.x);
        let table = eye_table(None, &signals.to_string());
        world.encounter_objects = EncounterObjects::build(&table);
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: EFFECT.to_owned(),
                    base_duration_s: Some(0.0),
                    health_share: Some(-SHARE),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        let arm = mob_entity(0);
        let health = |world: &SimWorld| world.mobs.get(arm).map(|mob| mob.health.current());
        let found = world.mobs.get(arm).expect("the arm");
        let (whole, at) = (found.health.max(), found.position);
        let loss = (f64::from(whole) * SHARE).round() as u32;
        let at = [at.x, at.y, at.z];
        for (eye, dead) in (0..3).zip(1_u32..) {
            let number = world
                .spawn_tree_object(EYE_SLICE, at, 0.0, Some(arm))
                .expect("an eye");
            let broke_ms = NOW + eye * APART_MS;
            world.encounter_objects.hurt(number, u32::MAX, broke_ms);
            world.signal_thing_broken(number, PLAYER, broke_ms);
            for tick in 1..8 {
                world.run_slice_signals(broke_ms + tick * TICK_MS);
            }
            let left = whole.saturating_sub(loss * dead);
            assert_eq!(health(&world), Some(left), "after eye {dead}");
        }
        assert!(world.mobs.get(arm).is_some_and(|mob| mob.health.is_dead()));
    }

    /// a boss has an own thing whose water a signal turned on. it holds nobody once he is dead or
    /// reset, and what the break of the thing does still ends as its slice says
    #[test]
    fn an_area_on_a_boss_s_own_thing_ends_with_him_and_a_break_goes_on() {
        const WATER: u64 = 11;
        const BLAST: u64 = 12;
        const BREAK_MS: u64 = 500;
        let area = |entity: u64| {
            serde_json::json!({
                "entity": entity,
                "effects": ["AI_CorruptedLeviathan_IchorDrown"],
                "remove_on_exit": true,
                "reapply_ms": 250,
                "hits": PulseTargets::Players,
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 50.0 }),
            })
        };
        let rises = serde_json::json!({
            "turns": [{ "entity": WATER, "on": true }],
            "spawns": [spawn(TRAP, 2, 5_000)],
        });
        let signals = serde_json::json!({
            "named": [named("Rise", 4, &rises)],
            "broken": { "turns": [
                { "entity": BLAST, "on": true },
                { "entity": BLAST, "at_ms": BREAK_MS, "on": false },
            ]},
            "areas": [area(WATER), area(BLAST)],
        });
        let boss = mob_entity(0);
        let dies = |world: &mut SimWorld| {
            let mob = world.mobs.get_mut(boss).expect("the boss");
            mob.health.take(u32::MAX);
        };
        let resets = |world: &mut SimWorld| world.end_signals_of(boss, NOW + 2 * TICK_MS);
        let ends: [&dyn Fn(&mut SimWorld); 2] = [&dies, &resets];
        for end in ends {
            for breaks in [false, true] {
                let mut world =
                    world_with(&[(STAGE, signals.clone()), (TRAP, serde_json::json!({}))]);
                join(&mut world, PLAYER, MOB_AT.x);
                let at = [MOB_AT.x, MOB_AT.y, MOB_AT.z];
                let number = world
                    .spawn_tree_object(STAGE, at, 0.0, Some(boss))
                    .expect("his thing");
                signal(&mut world, number, "Rise", NOW);
                let held = |world: &SimWorld| -> Vec<usize> {
                    let thing = world.signal_things.iter().find(|own| own.number == number);
                    thing.map_or(Vec::new(), |own| own.inside.iter().map(Vec::len).collect())
                };
                assert_eq!(held(&world), [1, 0]);
                if breaks {
                    let thing = &mut world.signal_things[0];
                    let own = Arc::clone(&thing.signals);
                    thing.start(Source::Broken, &own.broken, NOW + TICK_MS);
                    world.run_slice_signals(NOW + TICK_MS);
                    assert_eq!(held(&world), [1, 1]);
                }
                end(&mut world);
                world.run_slice_signals(NOW + 3 * TICK_MS);
                let left: &[usize] = if breaks { &[0, 1] } else { &[] };
                assert_eq!(held(&world), left);
                world.run_slice_signals(NOW + TICK_MS + BREAK_MS);
                world.run_slice_signals(NOW + 6_000);
                assert!(brought(&world, number).is_empty(), "the trap was still due");
                assert_eq!(held(&world).iter().sum::<usize>(), 0);
                assert!(world.encounter_objects.stands(number), "his thing stays");
            }
        }
    }

    /// the slice of the mob is one of the creatures, whose own triggers do `signals`
    fn as_creature(world: &mut SimWorld, signals: &serde_json::Value) {
        as_creature_with(world, signals, &[]);
    }

    /// [`as_creature`] in a world whose objects are the slices of `kinds` with their signals
    fn as_creature_with(
        world: &mut SimWorld,
        signals: &serde_json::Value,
        kinds: &[(&str, serde_json::Value)],
    ) {
        const BODY_S: f32 = 60.0;
        let vitals_id = world.mobs.vitals_of(mob_entity(0)).expect("its row");
        let mut content = (*world.content).clone();
        content.mob_looks = looks_with_body(vitals_id, BODY_S, BODY_S);
        let look = content.mob_looks.look(vitals_id, None);
        let creature = look.expect("its look").asset.id;
        world.content = Arc::new(content);
        let table = serde_json::json!({
            "props": props_of(kinds),
            "creatures": [{
                "asset": hex::encode(creature),
                "slice": "slices/creature.dynamicslice",
                "signals": signals,
            }],
        });
        let table = TownProps::parse(&table.to_string()).expect("table");
        world.encounter_objects = EncounterObjects::build(&table);
    }

    /// the mob runs its own trigger `name` at `now_ms`
    fn runs_own(world: &mut SimWorld, name: &str, dying: bool, now_ms: u64) {
        world.mobs.send_signal(RemoteSignal {
            sender: mob_entity(0),
            target: mob_entity(0),
            name: name.to_owned(),
            told: true,
            dying,
        });
        world.run_slice_signals(now_ms);
    }

    /// [`world_with`] whose encounter 0 stands at the mob, shows, and brings `stages`
    fn staged(kinds: &[(&str, serde_json::Value)], stages: serde_json::Value) -> SimWorld {
        let mut world = world_with(kinds);
        let fight = Encounter {
            position: [MOB_AT.x, MOB_AT.y, MOB_AT.z],
            ..roots::encounter(roots::STAGES)
        };
        let table = roots::table_with(&[("stages", stages)]);
        world.encounter_roots = EncounterRoots::build(&table, &[fight]);
        steps(&mut world, true, STATUS_NOT_STARTED);
        world.start_stages(0, NOW);
        world.run_slice_signals(NOW);
        world
    }

    fn steps(world: &mut SimWorld, shown: bool, manager: u32) {
        let stages = [STATUS_NOT_STARTED; roots::STAGES];
        world.encounter_roots.set(0, shown, manager, &stages);
    }

    /// the things of slice `slice` that signals work on
    fn all_of(world: &SimWorld, slice: &str) -> Vec<u64> {
        let things = world.signal_things.iter().map(|thing| thing.number);
        things
            .filter(|number| world.encounter_objects.slice_of(*number) == Some(slice))
            .collect()
    }

    /// `slice` of asset `number` comes out at each of `east_m` at once
    fn spawn_at(slice: &str, number: u8, east_m: &[f32]) -> serde_json::Value {
        let places = east_m
            .iter()
            .map(|x| serde_json::json!({ "at": [x, 0.0, 0.0], "yaw_rad": 0.0 }));
        let mut spawn = spawn(slice, number, 0);
        spawn["count"] = east_m.len().into();
        spawn["places"] = places.collect();
        spawn
    }

    /// retail (658, Imhotep): his four places came with his root, went with it, and came with the
    /// next. a mark of the encounter stands at the first place already
    #[test]
    fn what_a_root_sets_up_comes_with_it_and_anew_with_its_fight() {
        const EAST_M: [f32; 4] = [0.0, 10.0, 20.0, 30.0];
        let stages = serde_json::json!({
            "own": { "loads": { "spawns": [spawn_at(TRAP, 2, &EAST_M)] } },
        });
        let none = serde_json::json!({});
        let mut world = staged(&[(STAGE, none.clone()), (TRAP, none)], stages);
        let first = all_of(&world, TRAP);
        assert_eq!(first.len(), EAST_M.len());

        steps(&mut world, false, STATUS_NOT_STARTED);
        world.run_slice_signals(NOW + TICK_MS);
        assert!(world.signal_things.is_empty());
        assert!(!first.iter().any(|own| world.encounter_objects.stands(*own)));

        let mark = place(&mut world, TRAP);
        for again in 1..3 {
            steps(&mut world, true, STATUS_NOT_STARTED);
            world.start_stages(0, NOW + again * 1_000);
            world.run_slice_signals(NOW + again * 1_000);
            assert_eq!(all_of(&world, TRAP).len(), EAST_M.len() - 1);
            assert!(world.encounter_objects.stands(mark));
        }
    }

    /// an event of a stage brings a slice, the same one again brings no second, and the one that
    /// turns the spawner off takes it
    #[test]
    fn an_event_of_a_stage_brings_a_slice_and_a_later_one_takes_it() {
        const SPAWNER: u64 = 5;
        let event = |kind: u32, deeds: serde_json::Value| serde_json::json!({ "entity": SPAWNER, "event": kind, "deeds": deeds });
        let brings = serde_json::json!({ "spawns": [spawn(SHIELD, 2, 0)] });
        let takes = serde_json::json!({ "takes": [{ "slice": SHIELD }] });
        let stages = serde_json::json!({
            "events": [event(EVENT_TRIGGER, brings), event(EVENT_DEACTIVATE, takes)],
        });
        let none = serde_json::json!({});
        let mut world = staged(&[(STAGE, none.clone()), (SHIELD, none)], stages);
        assert!(all_of(&world, SHIELD).is_empty());
        let mut sends = |event: u32, now_ms: u64| {
            world.stage_sends(0, SPAWNER, event, now_ms);
            world.run_slice_signals(now_ms);
            all_of(&world, SHIELD).len()
        };
        assert_eq!(sends(EVENT_TRIGGER, NOW + TICK_MS), 1);
        assert_eq!(sends(EVENT_TRIGGER, NOW + 2 * TICK_MS), 1);
        assert_eq!(sends(EVENT_DEACTIVATE, NOW + 3 * TICK_MS), 0);
        assert_eq!(sends(EVENT_TRIGGER, NOW + 4 * TICK_MS), 1);
    }

    /// retail (643, the ghost lights of Isabella's fight): each lives 9.0 s, another comes for each
    /// that went, and no more stand than the spawner keeps
    #[test]
    fn another_ghost_light_comes_for_each_that_went() {
        const LIVES_MS: u64 = 9_000;
        const KEEPS: usize = 3;
        const RUNS_MS: u64 = 60_000;
        let mut lights = spawn_at(TRAP, 3, &[0.0, 5.0, 10.0, 15.0, 20.0]);
        lights["count"] = KEEPS.into();
        lights["again_ms"] = serde_json::json!([0, 5_000]);
        let group = serde_json::json!({ "loads": { "spawns": [lights] } });
        let light = serde_json::json!({ "loads": { "gone_ms": LIVES_MS } });
        let stages = serde_json::json!({
            "own": { "loads": { "spawns": [spawn(SHIELD, 2, 0)] } },
        });
        let kinds = [
            (STAGE, serde_json::json!({})),
            (SHIELD, group),
            (TRAP, light),
        ];
        let mut world = staged(&kinds, stages);
        let mut seen = std::collections::BTreeSet::new();
        for now_ms in (NOW..NOW + RUNS_MS).step_by(100) {
            world.run_slice_signals(now_ms);
            let lights = all_of(&world, TRAP);
            assert!(lights.len() <= KEEPS);
            seen.extend(lights);
        }
        // a light and its gap last 14 s at the longest
        assert!(seen.len() >= KEEPS * 4, "{}", seen.len());
        steps(&mut world, false, STATUS_NOT_STARTED);
        world.run_slice_signals(NOW + RUNS_MS);
        assert!(world.signal_things.is_empty());
    }

    /// `galleon_explosion` of the siren's world event: no mob brings it, and its volume has a base
    /// damage of its own. a mob that signals such a thing takes nothing of it along as it dies
    #[test]
    fn a_thing_of_a_stage_hits_by_itself_and_outlives_the_mob_that_signals_it() {
        const OWN: u32 = 60;
        let blast = |every_ms: Option<u64>| {
            serde_json::json!({
                "every_ms": every_ms,
                "damage_table": TEST_MOB_TABLE,
                "damage_row": TEST_MOB_ROW,
                "base": PulseBase::Fixed(OWN),
                "hits": PulseTargets::Players,
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 50.0 }),
            })
        };
        let hazard = serde_json::json!({
            "loads": { "pulses": [blast(Some(1_000))] },
            "named": [named("Boom", 4, &serde_json::json!({ "pulses": [blast(None)] }))],
        });
        let stages = serde_json::json!({
            "own": { "loads": { "spawns": [spawn(TRAP, 2, 0)] } },
        });
        let mut world = staged(&[(STAGE, serde_json::json!({})), (TRAP, hazard)], stages);
        join(&mut world, PLAYER, MOB_AT.x);
        let trap = all_of(&world, TRAP)[0];
        let hits = |world: &mut SimWorld, now_ms: u64| -> Vec<u32> {
            world.run_slice_signals(now_ms);
            world.tick_spell_areas(now_ms);
            let hits = world.take_spell_area_mob_hits().into_iter();
            hits.filter_map(|hit| match hit {
                AttackOutcome::Hit { target, amount } => (target == PLAYER).then_some(amount),
                _ => None,
            })
            .collect()
        };
        assert_eq!(hits(&mut world, NOW + TICK_MS), [OWN]);
        signal(&mut world, trap, "Boom", NOW + 2 * TICK_MS);
        let mob = world.mobs.get_mut(mob_entity(0)).expect("the mob");
        mob.health.take(u32::MAX);
        world.end_signals_of(mob_entity(0), NOW + 3 * TICK_MS);
        assert!(world.encounter_objects.stands(trap));
        hits(&mut world, NOW + 4 * TICK_MS);
        assert_eq!(hits(&mut world, NOW + 1_000 + 2 * TICK_MS), [OWN]);
    }

    /// `ai_fl_adiana_shadow`: `DeathTrigger` starts two delayed events, 0.5 and 1.0 s, and the slice
    /// goes. a trigger that only the clients act on sets nothing off
    #[test]
    fn a_creature_goes_as_its_own_trigger_says() {
        let goes = serde_json::json!({ "gone_ms": 1_500 });
        let signals = serde_json::json!({ "named": [named("DeathTrigger", 4, &goes)] });
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        as_creature(&mut world, &signals);
        let shadow = mob_entity(0);
        runs_own(&mut world, "EnableVFX", false, NOW);
        assert!(world.signal_things.is_empty());
        runs_own(&mut world, "DeathTrigger", false, NOW);
        assert_eq!(world.signal_things.len(), 1);
        let mob = world.mobs.get_mut(shadow).expect("the shadow");
        mob.health.take(u32::MAX);
        world.mobs.died(shadow, NOW + TICK_MS);
        world.run_slice_signals(NOW + 1_499);
        assert!(world.mobs.has_body(shadow));
        world.run_slice_signals(NOW + 1_500);
        assert!(!world.mobs.has_body(shadow));
        assert!(world.signal_things.is_empty());
    }

    /// `lost_twinjesters_stdclone_wrong`: `Check_Death` hits all near it 0.1 s after its death, and
    /// its body goes at 2.0 s. what it did while it lived ends with it
    #[test]
    fn a_clone_blows_up_as_it_dies_and_its_body_goes() {
        let blast = |from_ms: u64, every_ms: Option<u64>| {
            serde_json::json!({
                "every_ms": every_ms,
                "damage_row": TEST_MOB_ROW,
                "from_ms": from_ms,
                "until_ms": every_ms.is_none().then_some(from_ms),
                "entity": every_ms.map(|_| 8),
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 5.0 }),
            })
        };
        let lives = serde_json::json!({ "pulses": [blast(0, Some(500))] });
        let dies = serde_json::json!({ "pulses": [blast(100, None)], "gone_ms": 2_000 });
        let signals = serde_json::json!({
            "named": [named("Charge", 4, &lives), named("Check_Death", 5, &dies)],
        });
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        as_creature(&mut world, &signals);
        let clone = mob_entity(0);
        runs_own(&mut world, "Charge", false, NOW);
        assert_eq!(world.spell_areas.len(), 1);
        assert!(world.spell_areas[0].spell.attach_to_owner);
        assert!(world.spell_areas[0].ends_with_caster);
        let mob = world.mobs.get_mut(clone).expect("the clone");
        mob.health.take(u32::MAX);
        world.mobs.died(clone, NOW);
        runs_own(&mut world, "Check_Death", true, NOW);
        let lasts = |world: &SimWorld| {
            let areas = world.spell_areas.iter();
            areas.filter(|area| !area.ends_with_caster).count()
        };
        assert_eq!(lasts(&world), 0, "not yet");
        world.run_slice_signals(NOW + 100);
        assert_eq!(lasts(&world), 1);
        world.run_slice_signals(NOW + 1_999);
        assert!(world.mobs.has_body(clone));
        world.run_slice_signals(NOW + 2_000);
        assert!(!world.mobs.has_body(clone));
    }

    /// `corrupted_leviathan`: 1.0 s after its death an area on the body gives those near an effect, and
    /// it ends with the body. retail (404, 367, 1028): its arms die 1.3 to 2.0 s after it.
    /// `legion_desert_coyote_elite` (1026, 11 of 11): the spawner of its hound comes with its death and
    /// stands on without it
    #[test]
    fn the_death_of_a_creature_turns_on_its_area_and_brings_its_things() {
        const AREA: u64 = 11;
        const AFTER_MS: u64 = 1_000;
        let mut trap = spawn(TRAP, 1, 10);
        trap["stays"] = true.into();
        let shield = spawn(SHIELD, 2, 10);
        let signals = serde_json::json!({
            "broken": {
                "turns": [{ "entity": AREA, "at_ms": AFTER_MS, "on": true }],
                "spawns": [trap, shield],
            },
            "areas": [{
                "entity": AREA,
                "effects": ["AI_Fulgoris_Victory"],
                "remove_on_exit": true,
                "reapply_ms": 250,
                "hits": PulseTargets::Players,
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 50.0 }),
            }],
        });
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        let none = serde_json::json!({});
        as_creature_with(
            &mut world,
            &signals,
            &[(TRAP, none.clone()), (SHIELD, none)],
        );
        join(&mut world, PLAYER, MOB_AT.x);
        let coyote = mob_entity(0);
        world.run_slice_signals(NOW);
        assert!(world.signal_things.is_empty(), "it lives");

        let mob = world.mobs.get_mut(coyote).expect("the coyote");
        mob.health.take(u32::MAX);
        // a corpse from another sim, dead for a time
        world.mobs.died(coyote, NOW - TICK_MS);
        world.mobs.died(coyote, NOW);
        world.signal_mob_died(coyote, NOW - TICK_MS);
        assert!(world.signal_things.is_empty(), "it died there");
        world.run_slice_signals(NOW + TICK_MS);
        let trap = all_of(&world, TRAP);
        assert_eq!((trap.len(), all_of(&world, SHIELD).len()), (1, 1));
        let held = |world: &SimWorld| {
            let mut things = world.signal_things.iter();
            let body = things.find(|thing| thing.number == coyote);
            body.map(|thing| thing.inside[0].len())
        };
        world.run_slice_signals(NOW + AFTER_MS - 1);
        assert_eq!(held(&world), Some(0));
        world.run_slice_signals(NOW + AFTER_MS);
        assert_eq!(held(&world), Some(1));

        world.mobs.bury(coyote);
        world.run_slice_signals(NOW + AFTER_MS + TICK_MS);
        assert_eq!(held(&world), None);
        assert!(world.encounter_objects.stands(trap[0]));
        assert!(all_of(&world, SHIELD).is_empty(), "it went with the body");
    }

    /// `anubianguardian_brute_boss`: `Enable_Obelisk_Damage` opens a volume and
    /// `Disable_Obelisk_Damage` closes it. it opens one time, and it ends as the mob comes back
    #[test]
    fn a_later_trigger_closes_the_volume_of_an_earlier_one() {
        const VOLUME: u64 = 8;
        let open = serde_json::json!({ "pulses": [{
            "every_ms": 1_000,
            "damage_row": TEST_MOB_ROW,
            "entity": VOLUME,
            "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: 2.0 }),
        }]});
        let close = serde_json::json!({ "turns": [{ "entity": VOLUME, "on": false }] });
        let signals = serde_json::json!({
            "named": [named("Enable", 4, &open), named("Disable", 5, &close)],
        });
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        as_creature(&mut world, &signals);
        runs_own(&mut world, "Enable", false, NOW);
        runs_own(&mut world, "Enable", false, NOW + TICK_MS);
        assert_eq!(world.spell_areas.len(), 1);
        runs_own(&mut world, "Disable", false, NOW + 2 * TICK_MS);
        assert!(world.spell_areas.is_empty());
        runs_own(&mut world, "Enable", false, NOW + 3 * TICK_MS);
        assert_eq!(world.spell_areas.len(), 1);
        world.renew_signals_of(mob_entity(0), NOW + 4 * TICK_MS);
        assert!(world.spell_areas.is_empty() && world.signal_things.is_empty());
    }

    /// retail: a mine of the priest outlives its spawner (893), and with the sandworm went a pool
    /// that its own spawner leaves behind (968, 1790445633530)
    #[test]
    fn what_stays_outlives_its_bringer_and_goes_with_its_mob() {
        let mut stays = spawn(SHIELD, 3, 0);
        stays["stays"] = true.into();
        let deeds = serde_json::json!({ "spawns": [spawn(TRAP, 2, 0), stays] });
        let stage = serde_json::json!({ "named": [named("Chomp", 4, &deeds)] });
        let none = serde_json::json!({});
        let left = |ends: fn(&mut SimWorld)| {
            let mut world = world_with(&[
                (STAGE, stage.clone()),
                (TRAP, none.clone()),
                (SHIELD, none.clone()),
            ]);
            let number = place(&mut world, STAGE);
            signal(&mut world, number, "Chomp", NOW);
            world.encounter_objects.remove(number);
            world.run_slice_signals(NOW + TICK_MS);
            let slices = |world: &SimWorld| -> Vec<String> {
                let things = world.signal_things.iter();
                things
                    .filter_map(|thing| world.encounter_objects.slice_of(thing.number))
                    .map(str::to_owned)
                    .collect()
            };
            assert_eq!(slices(&world), [SHIELD]);
            ends(&mut world);
            world.run_slice_signals(NOW + 3 * TICK_MS);
            slices(&world).len()
        };
        assert_eq!(left(|_| ()), 1);
        let dies = |world: &mut SimWorld| {
            let mob = world.mobs.get_mut(mob_entity(0)).expect("the mob");
            mob.health.take(u32::MAX);
        };
        assert_eq!(left(dies), 0);
        assert_eq!(
            left(|world| world.end_signals_of(mob_entity(0), NOW + 2 * TICK_MS)),
            0
        );
    }

    /// retail: a poison cloud goes 3.0 s after it came, with its arrow and not by its slice; the
    /// pool of an explosive arrow stood on after its archer (956); the dust of a ball has no end of
    /// its own and goes with its mob. a reset takes them all
    #[test]
    fn what_a_shot_leaves_ends_by_itself_or_with_its_shot() {
        const CLOUD: &str = "slices/characters/bt/poison_cloud.dynamicslice";
        const DUST: &str = "slices/vfx/dust_explosion_01.dynamicslice";
        const SLICE_MS: u64 = 30_000;
        const SHOT_MS: u64 = 3_000;
        let boss = mob_entity(0);
        let world_of = || {
            let goes = serde_json::json!({ "loads": { "gone_ms": SLICE_MS } });
            let mut world = world_with(&[(CLOUD, goes), (DUST, serde_json::json!({}))]);
            let things = [([1; 16], Some(SHOT_MS)), ([1; 16], None), ([2; 16], None)];
            for (asset, lasts_ms) in things {
                let bringer = Bringer {
                    landed: true,
                    lasts_ms,
                    ..Bringer::mob(boss)
                };
                assert!(world.bring_thing(&asset, (MOB_AT, 0.0), bringer, NOW));
            }
            world
        };
        let mut world = world_of();
        let numbers: Vec<u64> = world.signal_things.iter().map(|own| own.number).collect();
        let stand = |world: &SimWorld| -> Vec<bool> {
            let numbers = numbers.iter();
            numbers
                .map(|number| world.encounter_objects.stands(*number))
                .collect()
        };
        world.run_slice_signals(NOW + SHOT_MS - 1);
        assert_eq!(stand(&world), [true, true, true]);
        let mob = world.mobs.get_mut(boss).expect("the boss");
        mob.health.take(u32::MAX);
        world.run_slice_signals(NOW + SHOT_MS - 1);
        assert_eq!(stand(&world), [true, true, false]);
        world.run_slice_signals(NOW + SHOT_MS);
        assert_eq!(stand(&world), [false, true, false]);
        world.run_slice_signals(NOW + SLICE_MS);
        assert_eq!(stand(&world), [false, false, false]);

        let mut world = world_of();
        world.end_signals_of(boss, NOW + 1);
        assert!(world.signal_things.is_empty());
    }

    /// a boss brings three things. his clip lets the oldest go, and the tombstone of the cryptkeeper
    /// that his death brings stands on after him, as in retail, until its slice ends it
    #[test]
    fn a_clip_lets_one_go_and_the_thing_of_a_death_stands_on() {
        const SHIELD: &str = "slices/characters/auras/mage_arcane_shield.dynamicslice";
        const TOMBSTONE: &str = "slices/characters/cryptkeeper_tombstone_minion.dynamicslice";
        const STANDS_MS: u64 = 6_000;
        let (shield, tombstone) = ([1; 16], [2; 16]);
        let goes = serde_json::json!({ "loads": { "gone_ms": STANDS_MS } });
        let mut world = world_with(&[(SHIELD, serde_json::json!({})), (TOMBSTONE, goes)]);
        let boss = mob_entity(0);
        let comes = |world: &mut SimWorld, asset: &[u8; 16], bringer: Bringer| {
            assert!(world.bring_thing(asset, (MOB_AT, 0.0), bringer, NOW));
            world.signal_things.last().expect("a thing").number
        };
        let first = comes(&mut world, &shield, Bringer::mob(boss));
        let second = comes(&mut world, &shield, Bringer::mob(boss));
        let of_death = Bringer {
            alone: true,
            ..Bringer::mob(boss)
        };
        let grave = comes(&mut world, &tombstone, of_death);
        assert_eq!(world.mobs.objects_of(boss), [first, second]);
        world.let_thing_go(boss, &tombstone, NOW);
        world.let_thing_go(boss, &shield, NOW);
        let stand = |world: &SimWorld| {
            [first, second, grave].map(|number| world.encounter_objects.stands(number))
        };
        assert_eq!(stand(&world), [false, true, true]);

        let mob = world.mobs.get_mut(boss).expect("the boss");
        mob.health.take(u32::MAX);
        assert!(world.bring_thing(&shield, (MOB_AT, 0.0), Bringer::mob(boss), NOW));
        world.run_slice_signals(NOW + STANDS_MS - 1);
        assert_eq!(stand(&world), [false, false, true]);
        assert_eq!(world.signal_things.len(), 1, "none comes for the dead");
        world.run_slice_signals(NOW + STANDS_MS);
        assert_eq!(stand(&world), [false; 3]);
    }

    /// retail (952): each wave of the storm of the brute admiral was one of the four slices of its
    /// alias, and each of the four came
    #[test]
    fn a_spawner_of_an_alias_brings_one_of_its_slices_each_time() {
        const WAVES: u64 = 60;
        let mut wave = spawn(TRAP, 2, 0);
        wave["share"] = 100.into();
        wave["others"] = serde_json::json!([{ "slice": SHIELD, "asset": asset(3), "share": 100 }]);
        let deeds = serde_json::json!({ "spawns": [wave] });
        let storm = serde_json::json!({ "named": [named("North", 4, &deeds)] });
        let none = serde_json::json!({});
        let mut world = world_with(&[(STAGE, storm), (TRAP, none.clone()), (SHIELD, none)]);
        let number = place(&mut world, STAGE);
        for wave in 1..=WAVES {
            signal(&mut world, number, "North", NOW + wave * TICK_MS);
            assert_eq!(brought(&world, number).len() as u64, wave);
        }
        let came = brought(&world, number);
        for slice in [TRAP, SHIELD] {
            let is_it = |own: &&u64| world.encounter_objects.slice_of(**own) == Some(slice);
            assert!(came.iter().any(|own| is_it(&own)), "{slice}");
        }
    }

    /// retail (1006, slot 35): the last hit on the tissue was at 1792785532403, its delayed event 16
    /// was done at 1792785533403, and it went at 1792785533419
    #[test]
    fn a_broken_tissue_goes_a_second_later_and_none_comes_for_the_dead() {
        use super::super::encounter_roots::tests::{TISSUE_ASSET, tissue_table};
        const DELAY: u64 = 16;
        const DONE_MS: u64 = 1_000;
        const GONE_MS: u64 = 1_016;
        let signals = serde_json::json!({ "broken": {
            "timers": [{ "component": 15, "runs_s": 0.0 }, { "component": DELAY, "runs_s": 1.0 }],
            "gone_ms": DONE_MS,
        }});
        let mut world = world_with(&[]);
        world.encounter_objects = EncounterObjects::build(&tissue_table(&signals.to_string()));
        let (mob, at) = (mob_entity(0), (MOB_AT, 0.0));
        let bringer = Bringer::mob(mob);
        assert!(
            !world.bring_thing(&[2; 16], at, bringer, NOW),
            "a creature or a spell"
        );
        assert!(world.bring_thing(&TISSUE_ASSET, at, bringer, NOW));
        let number = world.signal_things[0].number;
        world.encounter_objects.hurt(number, u32::MAX, NOW);
        world.signal_thing_broken(number, PLAYER, NOW);
        world.run_slice_signals(NOW + DONE_MS);
        let done = Some(MemberState::DelayedEvent(DELAY_DONE));
        assert_eq!(state(&world, number, DELAY), done);
        world.run_slice_signals(NOW + GONE_MS);
        assert!(!world.encounter_objects.stands(number));
        let state = world.mobs.get_mut(mob).expect("the mob");
        state.health.take(u32::MAX);
        assert!(world.bring_thing(&TISSUE_ASSET, at, bringer, NOW));
        assert!(world.signal_things.is_empty());
    }

    /// retail (939 and 990): the caster spawner and the bridge of Commander Loth stand as objects
    /// though their targets name mobs; his weak point, which only goes, is a mob
    #[test]
    fn a_slice_whose_signal_makes_something_stands_as_an_object() {
        let spawns = serde_json::json!({ "spawns": [spawn(TRAP, 2, 2_000)] });
        let plays = serde_json::json!({ "timelines": [{ "component": 9, "length_s": 3.9 }] });
        let goes = serde_json::json!({ "gone_ms": 500 });
        let kind = |deeds| serde_json::json!({ "named": [named("Enable_Spawn", 4, &deeds)] });
        let world = world_with(&[
            (STAGE, kind(spawns)),
            (SHIELD, kind(plays)),
            (TRAP, kind(goes)),
        ]);
        let stands = |slice| world.encounter_objects.stands_as_object(slice);
        assert_eq!([STAGE, SHIELD, TRAP].map(stands), [true, true, false]);
    }

    /// retail (957, 964, 857): the first tiger lies until the other falls, then both end
    #[test]
    fn each_tiger_at_the_door_gets_a_stack_of_each_volume() {
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};

        use super::super::tests::{
            MANY, MAX_PLAYERS, looks_with_body, settings, table, world_with_combat,
        };
        use crate::mobs::tests::{door_combat, reads_its_vitals_state};
        use nw_world::records::VitalsSpawn;
        const EFFECT: &str = "AI_Joven_Oro_Death";
        const BODY_S: f32 = 300.0;
        const VOLUME: u64 = 0x14e7;
        const RADIUS_M: f32 = 80.0;
        let signals = serde_json::json!({
            "named": [named("TriggerDeath", 4, &serde_json::json!({
                "turns": [{ "entity": VOLUME, "on": true }],
            }))],
            "areas": [{
                "entity": VOLUME,
                "effects": [EFFECT],
                "remove_on_exit": true,
                "hits": PulseTargets::Mobs("AI".to_owned()),
                "shape": PulseShape::Solid(ShapeKind::Sphere { radius_m: RADIUS_M }),
            }],
        });
        // as `world_of`, with a combat whose tree reads its vitals state
        let mut world = world_with_combat(
            settings(MANY, MAX_PLAYERS),
            door_combat(reads_its_vitals_state),
        );
        world.set_table(&table(&["sim-a"])).expect("table");
        // the asset of the look of the test mob carries `signals` as a creature
        // (`TownPropsFile::creatures`, as `signals_in` reads it)
        let vitals_id = world.mobs.vitals_of(mob_entity(0)).expect("its row");
        let content = Arc::make_mut(&mut world.content);
        content.mob_looks = looks_with_body(vitals_id, BODY_S, BODY_S);
        let look = content.mob_looks.look(vitals_id, None).expect("its look");
        let asset = look.asset.id;
        let props = serde_json::json!({
            "props": [],
            "creatures": [{ "asset": hex::encode(asset), "slice": "tiger", "signals": signals }],
        });
        let props = TownProps::parse(&props.to_string()).expect("table");
        world.encounter_objects = EncounterObjects::build(&props);
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: EFFECT.to_owned(),
                    base_duration_s: Some(-1.0),
                    stack_max: Some(2),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        let first = mob_entity(0);
        let at = world.mobs.get(first).expect("the first").position;
        let beside = VitalsSpawn {
            position: [at.x + 1.0, at.y, at.z],
            ..test_spawn(at.x)
        };
        let second = world.mobs.spawn_gm(beside, None, None).expect("the second");
        for tiger in [first, second] {
            world.mobs.wake(tiger);
        }
        let stacks = |world: &SimWorld, mob: u64| {
            let rules = &world.content.status_effects;
            let held = world.mob_effects.get(&mob);
            held.map_or(0, |held| held.held_view(rules).effect_stacks(EFFECT))
        };
        let fall = |world: &mut SimWorld, mob: u64, now_ms: u64| {
            let most = world.mobs.get(mob).expect("mob").health.max();
            world.mob_takes_from_mob(mob, mob, (most, false), now_ms);
            // the tree's `r_deathsdoor`
            world.mobs.send_signal(RemoteSignal {
                sender: mob,
                target: mob,
                name: "TriggerDeath".to_owned(),
                told: false,
                dying: false,
            });
            world.run_slice_signals(now_ms);
        };
        fall(&mut world, first, NOW);
        assert_eq!((stacks(&world, first), stacks(&world, second)), (1, 1));
        fall(&mut world, second, NOW + TICK_MS);
        assert_eq!((stacks(&world, first), stacks(&world, second)), (2, 2));
    }
}
