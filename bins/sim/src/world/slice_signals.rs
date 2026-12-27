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
use nw_messages::{BundleMember, DelayedEventState, MemberState, TriggerAddress};
use nw_sim_core::{Position, weighted};
use nw_world::effect_areas::AreaRules;

use super::SimWorld;
use super::camps::put_member;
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
}

impl Bringer {
    /// a living mob
    pub(super) const fn mob(sender: u64) -> Self {
        Self {
            sender,
            owner: sender,
            by: None,
            alone: false,
        }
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
}

impl Source {
    /// whether it goes on without the mob: a player did it, or the death of the mob
    const fn outlives_mob(self) -> bool {
        matches!(
            self,
            Self::Gathering | Self::Gathered | Self::Broken | Self::Dying(_)
        )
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
    Pulse(PulseVolume),
    Gone,
}

/// what a thing did in a tick
#[derive(Debug, Default)]
struct Done {
    states: Vec<BundleMember>,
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
            breaker: None,
            due: Vec::new(),
            plays: BTreeMap::new(),
            on: BTreeMap::new(),
            met: vec![Vec::new(); signals.watches.len()],
            inside: vec![Vec::new(); signals.areas.len()],
            signals,
        }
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

    /// the first thing that is due by `now_ms`
    fn next_due(&mut self, now_ms: u64) -> Option<Due> {
        let due = self.due.iter().enumerate();
        let (at, _) = due
            .filter(|(_, due)| due.at_ms <= now_ms)
            .min_by_key(|(_, due)| due.at_ms)?;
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
        let mut kept = Vec::new();
        for mut thing in std::mem::take(&mut self.signal_things) {
            let bringer_gone = thing.by.is_some_and(|by| self.signal_place(by).is_none());
            let orphan = bringer_gone || (thing.of_mob && !self.sender_stands(&thing));
            let of_nobody = EncounterRoots::is_root(thing.number) && !self.sender_stands(&thing);
            let place = self.signal_place(thing.number);
            let Some(place) = place.filter(|_| !orphan && !of_nobody) else {
                if orphan {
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
            self.run_deeds(&mut thing, &mut done, now_ms);
            if !done.gone {
                self.step_watches(&mut thing, now_ms);
                self.run_deeds(&mut thing, &mut done, now_ms);
            }
            self.show_states(thing.number, std::mem::take(&mut done.states));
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
                self.end_areas_by(thing.number, now_ms);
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
    /// or the death of the mob did, or the end of the thing itself. its hits end with the mob
    fn goes_on_alone(&mut self, thing: &mut SignalThing) -> bool {
        thing
            .due
            .retain(|due| due.source.outlives_mob() || matches!(due.deed, Deed::Gone));
        let on = thing.on.iter();
        let ends: Vec<u64> = on
            .filter(|(_, on)| !on.source.outlives_mob())
            .map(|(entity, _)| *entity)
            .collect();
        for entity in ends {
            thing.on.remove(&entity);
            self.close_signal_areas(thing, entity);
        }
        !(thing.due.is_empty() && thing.on.is_empty())
    }

    /// whether a signal worked on the thing `number`, or it did something by itself
    pub(super) fn has_signal_thing(&self, number: u64) -> bool {
        let mut things = self.signal_things.iter();
        things.any(|thing| thing.number == number)
    }

    /// a player starts to gather the object `number` at `now_ms`
    pub(super) fn signal_thing_in_use(&mut self, number: u64, now_ms: u64) {
        let mut things = self.signal_things.iter_mut();
        if let Some(thing) = things.find(|thing| thing.number == number) {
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
    /// 8.0 and 7.0 s later at the longest
    pub(super) fn signal_thing_gathered(&mut self, number: u64, now_ms: u64) -> bool {
        let mut things = self.signal_things.iter_mut();
        let thing = things
            .find(|thing| thing.number == number)
            .filter(|thing| !thing.signals.gathered.is_empty());
        let Some(thing) = thing else {
            return false;
        };
        let signals = Arc::clone(&thing.signals);
        thing.start(Source::Gathered, &signals.gathered, now_ms);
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

    /// the place in the list of the thing `number`, which joins it when its slice has signals. it
    /// stands for some time already, so the volumes that its slice turns on are on
    fn signal_thing(&mut self, number: u64, sender: u64, now_ms: u64) -> Option<usize> {
        let mut things = self.signal_things.iter();
        if let Some(at) = things.position(|thing| thing.number == number) {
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
    fn signal_place(&self, number: u64) -> Option<(Position, f32)> {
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
    fn stands(&self, number: u64) -> bool {
        let mob = self.mobs.get(number);
        mob.is_none_or(|mob| !mob.health.is_dead()) && self.signal_place(number).is_some()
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
                    self.bring_spawn(thing, &spawn, now_ms);
                    if let Some(round_ms) = round_ms.filter(|round_ms| *round_ms > 0) {
                        let comes = Deed::Spawn { spawn, again };
                        thing.owe(source, at_ms.saturating_add(round_ms), comes);
                    }
                }
                Deed::Pulse(volume) => {
                    let caster = self.mobs.master_of(thing.sender);
                    let dying = thing.alone || matches!(source, Source::Dying(_));
                    if let Some(entity) = volume.entity {
                        self.end_volume_by(thing.number, entity, now_ms);
                    }
                    if dying || self.mob_lives(caster) {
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
        let number = thing.number;
        let members = if EncounterRoots::is_root(number) {
            self.encounter_roots.members(number)
        } else if EncounterObjects::is_object(number) {
            self.encounter_objects.members(number)
        } else {
            self.stations.members(number)
        };
        let shown = timeline_version(members.unwrap_or_default());
        let version = shown.max(timeline_version(&done.states)) + 1;
        if let Some(member) = timeline_member(component, &state(version)) {
            put_member(&mut done.states, member);
        }
    }

    /// the clients get the new `states` of `number`; a mob shows none
    fn show_states(&mut self, number: u64, states: Vec<BundleMember>) {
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

    /// what `spawn` of `thing` names comes out, each at a free place
    fn bring_spawn(&mut self, thing: &SignalThing, spawn: &SignalSpawn, now_ms: u64) {
        if spawn.places.is_empty() || !self.sender_stands(thing) {
            return;
        }
        let (at, yaw_rad) = thing.place;
        let bringer = Bringer {
            sender: thing.sender,
            owner: thing.sender,
            by: (!spawn.stays).then_some(thing.number),
            alone: thing.alone,
        };
        let slices: Vec<&SignalChoice> = spawn.choices().collect();
        let mut free = Vec::new();
        let mut creatures: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for _ in 0..spawn.count {
            if free.is_empty() {
                free.clone_from(&spawn.places);
            }
            let choices = u32::try_from(free.len()).unwrap_or(u32::MAX);
            let place = free.swap_remove(self.dice.below(choices) as usize);
            let at = turned_off(at, yaw_rad, place.at);
            let yaw_rad = yaw_rad + place.yaw_rad;
            let picked = weighted(|total| self.dice.below(total), &slices, |slice| slice.share);
            let picked = picked.map_or(&spawn.first, |picked| *picked);
            if self.encounter_objects.is_kind(&picked.slice) {
                self.thing_comes(&picked.slice, (at, yaw_rad), bringer, now_ms);
                continue;
            }
            let floor_m = self.mob_ground.floor_at(at.x, at.y, at.z);
            let z = floor_m.unwrap_or(at.z);
            let stands = (Position { z, ..at }, yaw_rad);
            creatures.entry(picked.asset).or_default().push(stands);
        }
        for (asset, places) in creatures {
            self.mobs.bring_out(thing.sender, asset, places, now_ms);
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
        } = bringer;
        let (at, yaw_rad) = place;
        let stands = [at.x, at.y, at.z];
        let owner = (!alone).then_some(owner);
        let number = self.spawn_tree_object(slice, stands, yaw_rad.to_degrees(), owner)?;
        let signals = self.encounter_objects.signals_of(number);
        let signals = signals.unwrap_or_default();
        let mut thing = SignalThing::new(number, Arc::clone(&signals), place, (sender, by), now_ms);
        thing.of_mob = !alone;
        thing.alone = alone;
        thing.start(Source::Loads, &signals.loads, now_ms);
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
        if (bringer.alone || self.stands(mob))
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
    use nw_content::player_abilities::{PulseShape, PulseTargets};
    use nw_content::player_attacks::ShapeKind;
    use nw_content::town_props::TownProps;

    use super::super::spell_areas::tests::{MOB_AT, world_of};
    use super::super::tests::{NOW, join, looks_with_body, test_spawn};
    use super::*;
    use crate::combat::test_support::test_source;
    use crate::mob_ai::test_support::TEST_MOB_ROW;
    use crate::mobs::{RemoteSignal, mob_entity};

    const STAGE: &str = "slices/stage.dynamicslice";
    const TRAP: &str = "slices/trap.dynamicslice";
    const SHIELD: &str = "slices/shield.dynamicslice";
    const PLAYER: u64 = 7;
    /// a tick
    const TICK_MS: u64 = 33;

    /// a world with a mob, whose objects are the slices of `kinds` with their signals
    fn world_with(kinds: &[(&str, serde_json::Value)]) -> SimWorld {
        let props: Vec<_> = kinds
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
            .collect();
        let table = serde_json::json!({ "props": props }).to_string();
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
        // who asked for them is gone
        let left = world.signal_things.len();
        world.signal_things[0].sender = u64::MAX;
        world.run_slice_signals(NOW + 42_000);
        assert_eq!(world.signal_things.len(), left);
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
        let whole = world.mobs.get(arm).expect("the arm").health.max();
        let loss = (f64::from(whole) * SHARE).round() as u32;
        let at = [MOB_AT.x, MOB_AT.y, MOB_AT.z];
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
        const BODY_S: f32 = 60.0;
        let vitals_id = world.mobs.vitals_of(mob_entity(0)).expect("its row");
        let mut content = (*world.content).clone();
        content.mob_looks = looks_with_body(vitals_id, BODY_S, BODY_S);
        let look = content.mob_looks.look(vitals_id, None);
        let creature = look.expect("its look").asset.id;
        world.content = Arc::new(content);
        let table = serde_json::json!({
            "props": [],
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

    /// a boss brings three things. his clip lets the oldest go, and the tombstone of the cryptkeeper
    /// that his death brings stands on after him, as in retail, until its slice ends it
    #[test]
    fn a_clip_lets_one_go_and_the_thing_of_a_death_stands_on() {
        const SHIELD: &str = "slices/characters/mage_arcane_shield.dynamicslice";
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
}
