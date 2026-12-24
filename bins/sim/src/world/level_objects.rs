// SPDX-License-Identifier: AGPL-3.0-or-later
//! The scripts that objects of a level run themselves ([`ObjectScript`]): the pillars, the
//! fountains and the maze pieces of the Cutlass Keys raid.
//!
//! An object's script starts when the level's script spawns the object, and ends when it goes. It
//! sees the object's own gatherables under their names, and what it does to them the level's
//! script hears one step later. A level's script that asks for the state of an object without
//! exactly one gatherable gets the name of the state its script is in (Inferred: `FUN_140f9bc30`
//! waits for the state names of the maze pieces, which have two plates each).
//!
//! The scripts talk with markers ([`ObjectMarker`]): each marker tells every volume for markers
//! it stands in, one step after it came. So the level's script hears what a pillar did before the
//! next pillar does (Inferred: the raid's script waits until both pillars are locked, and the
//! second one's last marker starts the first one again).

use std::collections::{BTreeMap, BTreeSet};

use nw_content::dungeon_gates::{Gate, GateLevel, ObjectArea, ObjectScript, object_child};
use nw_content::level_scripts::LevelScripts;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::BundleMember;
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::levels::{
    LevelAction, LevelEvent, LevelRunner, LevelView, Name, WHOLE,
};

use super::gates::seconds_ms;
use super::level_scripts::{ScriptEvent, script_member};

/// A marker that stands.
#[derive(Clone)]
struct LiveMarker {
    number: u64,
    /// The spawner it comes from.
    spawner: Name,
    ball: ObjectArea,
    /// When it goes; `None` for one that stays.
    until_ms: Option<u64>,
}

/// The run of an object's script.
#[derive(Clone)]
struct LiveObject {
    runner: LevelRunner<'static>,
    /// The number and the name of its state after the last step.
    state: Option<(u32, Name)>,
    /// Whether each entity that was switched is on.
    switched: BTreeMap<Name, bool>,
    /// The entities that come on later, and when.
    due: Vec<(u64, Name)>,
    /// What it hears in its next step.
    events: Vec<LevelEvent>,
    /// The markers in each of its volumes.
    inside: BTreeMap<Name, BTreeSet<u64>>,
    /// When a hit on it last counted.
    hit_ms: Option<u64>,
    /// The state number the clients have.
    shown: Option<u32>,
}

/// An object that runs a script.
#[derive(Clone)]
struct LevelObject {
    /// Its place in the level's gates.
    gate: usize,
    /// The script it stands under.
    parent: usize,
    name: Name,
    /// Its gatherables: the name a gate knows each by, and the one its own script uses.
    parts: Vec<(Name, Name)>,
    /// Its encounters: the name the level knows each by, and the one its own script uses.
    encounters: Vec<(Name, Name)>,
    script: ObjectScript,
    /// Its script before its first step.
    fresh: LevelRunner<'static>,
    live: Option<LiveObject>,
    markers: Vec<LiveMarker>,
}

/// The objects of a level that run scripts.
#[derive(Clone, Default)]
pub(super) struct LevelObjects {
    objects: Vec<LevelObject>,
    /// The number of the last marker.
    last_marker: u64,
}

/// What the objects did in a step.
#[derive(Default)]
pub(super) struct ObjectStep {
    /// To the gates and the encounters, each with the script it stands under.
    pub(super) actions: Vec<(usize, LevelAction)>,
    /// What the level's scripts hear of it.
    pub(super) events: Vec<ScriptEvent>,
}

fn crc_of(name: &str) -> Name {
    lowercase_crc32(name)
}

/// Whether `ball` touches `area`.
fn touches(ball: &ObjectArea, area: &ObjectArea) -> bool {
    let [x, y, z] = [0, 1, 2].map(|axis| ball.centre[axis] - area.centre[axis]);
    x.hypot(y).hypot(z) <= ball.radius_m + area.radius_m
}

impl LiveObject {
    /// Entity `entity` of `script` comes on or goes off, and what is under it too.
    fn switch(&mut self, script: &ObjectScript, entity: Name, on: bool) {
        self.switched.insert(entity, on);
        let hits = script.hits.iter();
        for held in hits.flat_map(|hits| &hits.balls) {
            if held.above.iter().any(|above| crc_of(above) == entity) {
                self.switched.insert(crc_of(&held.ball.name), on);
            }
        }
    }
}

impl LevelObject {
    fn new(
        scripts: &'static LevelScripts,
        (index, gate): (usize, &Gate),
        script: &ObjectScript,
        seed: u64,
    ) -> Option<Self> {
        let Some(module) = scripts.module(crc_of(&script.script)) else {
            tracing::warn!(script = %script.script, "the level script table has no such script");
            return None;
        };
        let fresh = match LevelRunner::of_object(scripts, module, (gate, script), seed) {
            Ok(fresh) => fresh,
            Err(error) => {
                tracing::error!(script = %script.script, %error, "an object's script does not build");
                return None;
            }
        };
        let own = |name: &str| {
            if name == script.entity {
                WHOLE
            } else {
                crc_of(name)
            }
        };
        let parts = gate.parts.iter();
        let encounters = script.encounters.iter();
        Some(Self {
            gate: index,
            parent: gate.script,
            name: crc_of(&gate.name),
            parts: parts
                .map(|part| (crc_of(&part.name), own(&part.name)))
                .collect(),
            encounters: encounters
                .map(|child| (crc_of(&object_child(&gate.name, child)), crc_of(child)))
                .collect(),
            script: script.clone(),
            fresh,
            live: None,
            markers: Vec::new(),
        })
    }

    /// It comes, each gatherable in `state`.
    fn start(&mut self, state: Name) {
        let states: Vec<(Name, Name)> = self.parts.iter().map(|(_, own)| (*own, state)).collect();
        self.live = Some(LiveObject {
            runner: self.fresh.clone().with_objects(&states),
            state: None,
            switched: BTreeMap::new(),
            due: Vec::new(),
            events: Vec::new(),
            inside: BTreeMap::new(),
            hit_ms: None,
            shown: None,
        });
    }

    /// It goes, and what it spawned with it (`m_removeWhenSpawnerDestroyed`).
    fn stop(&mut self) -> Vec<LevelAction> {
        self.markers.clear();
        if self.live.take().is_none() {
            return Vec::new();
        }
        let encounters = self.encounters.iter();
        encounters
            .map(|(name, _)| LevelAction::Despawn(*name))
            .collect()
    }

    /// The script hears that the gatherable `child`, as a gate names it, is in `state`.
    fn hears_state(&mut self, child: Name, state: Name) {
        let Some(live) = &mut self.live else {
            return;
        };
        let parts = self.parts.iter();
        let named = parts.filter(|(name, _)| child == WHOLE || *name == child);
        live.events
            .extend(named.map(|(_, own)| LevelEvent::StateChanged {
                object: *own,
                child: WHOLE,
                state,
            }));
    }

    /// Spawner `spawner` spawns its marker at `now_ms`, with number `number`.
    fn mark(&mut self, spawner: Name, number: u64, now_ms: u64) {
        let mut markers = self.script.markers.iter();
        let Some(marker) = markers.find(|own| crc_of(&own.ball.name) == spawner) else {
            return;
        };
        if marker.alone && self.markers.iter().any(|own| own.spawner == spawner) {
            return;
        }
        self.markers.push(LiveMarker {
            number,
            spawner,
            ball: marker.ball.clone(),
            until_ms: marker
                .seconds
                .map(|seconds| now_ms.saturating_add(seconds_ms(seconds))),
        });
    }

    /// Entity `entity` gets a trigger at `now_ms`: its spawner spawns a marker with number
    /// `number`, and what it switches on comes on later.
    fn trigger(&mut self, entity: Name, number: u64, now_ms: u64) {
        let Some(live) = &mut self.live else {
            return;
        };
        let own = if entity == WHOLE {
            crc_of(&self.script.entity)
        } else {
            entity
        };
        let switches = self.script.switches.iter();
        live.due.extend(
            switches
                .filter(|switch| crc_of(&switch.trigger) == own)
                .map(|switch| {
                    let at_ms = now_ms.saturating_add(seconds_ms(switch.delay_s));
                    (at_ms, crc_of(&switch.entity))
                }),
        );
        let mut markers = self.script.markers.iter();
        if markers.any(|marker| marker.on_trigger && crc_of(&marker.ball.name) == own) {
            self.mark(own, number, now_ms);
        }
    }

    /// What its script sees; `common` is what every script of the level sees.
    fn view(&self, live: &LiveObject, common: &LevelView) -> LevelView {
        let switches = self.script.switches.iter();
        LevelView {
            off: switches
                .filter(|switch| switch.off)
                .map(|switch| crc_of(&switch.entity))
                .collect(),
            switched: live.switched.clone(),
            ..common.clone()
        }
    }

    /// Its script takes a step of `seconds` to `now_ms`, with the markers `standing` in the level.
    /// Gives what it did.
    fn step(
        &mut self,
        common: &LevelView,
        standing: &[(u64, ObjectArea)],
        (seconds, now_ms): (f32, u64),
    ) -> Result<Vec<LevelAction>, MachineError> {
        let Some(mut live) = self.live.take() else {
            return Ok(Vec::new());
        };
        let (due, later) = live.due.iter().partition(|(at_ms, _)| *at_ms <= now_ms);
        live.due = later;
        let due: Vec<(u64, Name)> = due;
        for (_, entity) in due {
            live.switch(&self.script, entity, true);
        }
        for area in &self.script.areas {
            let name = crc_of(&area.name);
            let touching = standing.iter().filter(|(_, ball)| touches(ball, area));
            let is: BTreeSet<u64> = touching.map(|(number, _)| *number).collect();
            let was = live.inside.insert(name, is.clone()).unwrap_or_default();
            let left = was.difference(&is).map(|_| LevelEvent::MarkerLeft(name));
            let came = is.difference(&was).map(|_| LevelEvent::MarkerEntered(name));
            live.events.extend(left.chain(came));
        }
        let events = std::mem::take(&mut live.events);
        let view = self.view(&live, common);
        let done = live.runner.step(view, &events, seconds)?;
        live.state = live.runner.state()?;
        self.live = Some(live);
        Ok(done)
    }

    /// Whether the entity of ball `ball` of its hits is on.
    fn is_hittable(&self, ball: usize) -> bool {
        let held = self
            .script
            .hits
            .as_ref()
            .and_then(|hits| hits.balls.get(ball));
        let Some((live, held)) = self.live.as_ref().zip(held) else {
            return false;
        };
        let switched = live.switched.get(&crc_of(&held.ball.name)).copied();
        switched.unwrap_or(!held.off)
    }
}

impl LevelObjects {
    /// The objects of `level` that run scripts; `None` when one of the scripts does not build
    /// (logged).
    pub(super) fn new(
        scripts: &'static LevelScripts,
        level: &GateLevel,
        seed: u64,
    ) -> Option<Self> {
        let gates = level.gates.iter().enumerate();
        let objects =
            gates.filter_map(|(index, gate)| Some((index, gate, gate.object.as_deref()?)));
        let objects: Option<Vec<LevelObject>> = objects
            .map(|(index, gate, script)| LevelObject::new(scripts, (index, gate), script, seed))
            .collect();
        Some(Self {
            objects: objects?,
            last_marker: 0,
        })
    }

    /// What the gates and the encounters did, `events`, goes to the scripts of the objects.
    pub(super) fn heard(&mut self, events: &[ScriptEvent]) {
        for (script, event) in events {
            for own in &mut self.objects {
                match *event {
                    LevelEvent::StateChanged {
                        object,
                        child,
                        state,
                    } if object == own.name && *script == Some(own.parent) => {
                        own.hears_state(child, state);
                    }
                    // The one thing of an encounter that a script of an object listens to
                    // (Observed: `FUN_146b45150`, a maze piece).
                    LevelEvent::EncounterComplete(encounter) => {
                        let mut named = own.encounters.iter();
                        if let Some((_, child)) = named.find(|(name, _)| *name == encounter)
                            && let Some(live) = &mut own.live
                        {
                            live.events.push(LevelEvent::EncounterComplete(*child));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Script `script` of the level did `action` at `now_ms`. Gives what that does to the
    /// encounters of the objects.
    pub(super) fn follow(
        &mut self,
        script: usize,
        action: &LevelAction,
        now_ms: u64,
    ) -> Vec<LevelAction> {
        let (LevelAction::Spawn { object, .. }
        | LevelAction::Despawn(object)
        | LevelAction::SetState { object, .. }
        | LevelAction::SwitchChild { object, .. }
        | LevelAction::TriggerChild { object, .. }) = *action
        else {
            return Vec::new();
        };
        let mut done = Vec::new();
        for own in &mut self.objects {
            if own.name != object || own.parent != script {
                continue;
            }
            match *action {
                LevelAction::Spawn { state, .. } => own.start(state),
                LevelAction::Despawn(_) => done.extend(own.stop()),
                LevelAction::SetState { child, state, .. } => own.hears_state(child, state),
                LevelAction::SwitchChild { child, on, .. } => {
                    if let Some(live) = &mut own.live {
                        live.switch(&own.script, child, on);
                    }
                }
                LevelAction::TriggerChild { child, .. } => {
                    self.last_marker += 1;
                    own.trigger(child, self.last_marker, now_ms);
                }
                _ => {}
            }
        }
        done
    }

    /// Runs the scripts of the objects `seconds` on, to `now_ms`; `common` is what every script
    /// of the level sees. The markers that stood before the step are the ones they notice.
    pub(super) fn step(
        &mut self,
        common: &LevelView,
        seconds: f32,
        now_ms: u64,
    ) -> Result<ObjectStep, MachineError> {
        let mut standing = Vec::new();
        for own in &mut self.objects {
            own.markers
                .retain(|marker| marker.until_ms.is_none_or(|until| until > now_ms));
            let markers = own.markers.iter();
            standing.extend(markers.map(|marker| (marker.number, marker.ball.clone())));
        }
        let mut step = ObjectStep::default();
        for own in &mut self.objects {
            let before = own.live.as_ref().and_then(|live| live.state);
            for action in own.step(common, &standing, (seconds, now_ms))? {
                self.last_marker += 1;
                own.act(action, self.last_marker, now_ms, &mut step);
            }
            let state = own.live.as_ref().and_then(|live| live.state);
            if state != before
                && own.parts.len() != 1
                && let Some((_, state)) = state
            {
                step.events.push((
                    Some(own.parent),
                    LevelEvent::StateChanged {
                        object: own.name,
                        child: WHOLE,
                        state,
                    },
                ));
            }
        }
        Ok(step)
    }

    /// The balls that take the players' hits now, each with its number.
    pub(super) fn balls(&self) -> impl Iterator<Item = (usize, &ObjectArea)> {
        let numbered = self.numbered_balls().enumerate();
        numbered
            .filter(|(_, (own, ball))| self.objects[*own].is_hittable(*ball))
            .filter_map(|(number, (own, ball))| {
                let hits = self.objects[own].script.hits.as_ref()?;
                Some((number, &hits.balls[ball].ball))
            })
    }

    /// Every ball of the level: its object and its place in the object's hits.
    fn numbered_balls(&self) -> impl Iterator<Item = (usize, usize)> {
        self.objects.iter().enumerate().flat_map(|(index, own)| {
            let balls = own.script.hits.as_ref().map_or(0, |hits| hits.balls.len());
            (0..balls).map(move |ball| (index, ball))
        })
    }

    /// A player's hit meets ball `number` at `now_ms`; whether it takes hits now.
    pub(super) fn hit(&mut self, number: usize, now_ms: u64) -> bool {
        let Some((own, ball)) = self.numbered_balls().nth(number) else {
            return false;
        };
        let own = &mut self.objects[own];
        if !own.is_hittable(ball) {
            return false;
        }
        let Some((live, hits)) = own.live.as_mut().zip(own.script.hits.as_ref()) else {
            return false;
        };
        let cooldown_ms = seconds_ms(hits.cooldown_s);
        if live
            .hit_ms
            .is_some_and(|last| now_ms < last.saturating_add(cooldown_ms))
        {
            return true;
        }
        live.hit_ms = Some(now_ms);
        let trigger = crc_of(&hits.trigger);
        self.last_marker += 1;
        own.trigger(trigger, self.last_marker, now_ms);
        true
    }

    /// The states of the scripts that changed since the last call, each with its gate.
    pub(super) fn changed_members(&mut self) -> Vec<(usize, BundleMember)> {
        let objects = self.objects.iter_mut();
        objects
            .filter_map(|own| {
                let component = own.script.component?;
                let live = own.live.as_mut()?;
                let (state, _) = live.state?;
                (live.shown.replace(state) != Some(state))
                    .then(|| (own.gate, script_member(component, state)))
            })
            .collect()
    }
}

impl LevelObject {
    /// The name the level knows the encounter of its spawner `spawner` by.
    fn encounter(&self, spawner: Name) -> Option<Name> {
        let mut named = self.encounters.iter();
        named
            .find(|(_, own)| *own == spawner)
            .map(|(name, _)| *name)
    }

    /// Its script did `action` at `now_ms`; a marker it spawns takes number `number`.
    fn act(&mut self, action: LevelAction, number: u64, now_ms: u64, step: &mut ObjectStep) {
        match action {
            LevelAction::Spawn { object, state, .. } => match self.encounter(object) {
                Some(object) => step.actions.push((
                    self.parent,
                    LevelAction::Spawn {
                        object,
                        state,
                        slice: None,
                    },
                )),
                None => self.mark(object, number, now_ms),
            },
            LevelAction::Despawn(object) => {
                self.markers.retain(|marker| marker.spawner != object);
                let encounter = self.encounter(object).map(LevelAction::Despawn);
                step.actions
                    .extend(encounter.map(|action| (self.parent, action)));
            }
            LevelAction::SetState { object, state, .. } => {
                let alone = self.parts.len() == 1;
                for (name, _) in self.parts.iter().filter(|(_, own)| *own == object) {
                    let set = LevelAction::SetState {
                        object: self.name,
                        child: *name,
                        state,
                    };
                    step.actions.push((self.parent, set));
                    let changed = LevelEvent::StateChanged {
                        object: self.name,
                        child: if alone { WHOLE } else { *name },
                        state,
                    };
                    step.events.push((Some(self.parent), changed));
                }
            }
            LevelAction::Switch { object, on } => {
                if let Some(live) = &mut self.live {
                    live.switch(&self.script, object, on);
                }
            }
            LevelAction::Trigger(entity) => self.trigger(entity, number, now_ms),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_touches_a_volume_it_reaches() {
        const MARKER_M: f32 = 2.0;
        const AREA_M: f32 = 1.0;
        let ball = |up, radius_m| ObjectArea {
            name: String::new(),
            centre: [0.0, 0.0, up],
            radius_m,
        };
        let area = ball(0.0, AREA_M);
        assert!(touches(&ball(MARKER_M + AREA_M, MARKER_M), &area));
        assert!(!touches(&ball(MARKER_M + AREA_M + 0.1, MARKER_M), &area));
    }
}
