// SPDX-License-Identifier: AGPL-3.0-or-later
//! what the named triggers of the tagged slices and of the creatures do on the server
//! ([`SliceSignals`]), and what the slices that they bring out do by themselves.
//!
//! a trigger sends its events (`m_entitiesToTrigger`) and [`EventSlice::happens`] follows them: a
//! delayed event starts, a timeline plays, a spawner that waits for its trigger spawns, a volume
//! hits or watches, the slice goes. Observed (retail): the times of the clips and delays are those
//! of the states and cards that came (`firenaga_flamevent_spawner`, `magmaball_spawner`,
//! `enc_quest_yonasboss01`, `ice_torso_boss_bridge`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::player_abilities::{PulsePath, PulseShape, PulseTargets, PulseVolume};
use nw_content::slice_signals::{
    SignalArea, SignalChoice, SignalDeeds, SignalInteract, SignalLap, SignalPlace, SignalSpawn,
    SignalStop, SignalTake, SignalTimeline, SignalTimer, SignalTurn, SignalWatch, SliceSignal,
    SliceSignals, SpawnRow, StageEvent, StageSignals,
};
use nw_content::tree_things::SPAWNED_BY_CODE;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::{DEPLETED_GATHERABLE, HEALTHY_GATHERABLE};
use nw_world::effect_areas::{SliceArea, slice_areas};
use nw_world::level_script::{
    Action, AliasSlice, SPAWNER_SETTINGS_TYPE, ScriptEntity, SliceScript, SpawnerKind, Transform,
    alias_slices,
};
use nw_world::prefab_slices::{ALC, GATHERABLE_CONTROLLER, VITALS};
use nw_world::slice_components::{SlicePart, replicated_components};
use nw_world::slice_data::GUID_LEN;
use nw_world::slice_triggers::{
    SliceTriggerError, TRIGGER_ENTITY_COMPONENT_TYPE, TRIGGER_NAME, TriggeredEntity, slice_triggers,
};

use super::{
    EVERY_MOB, Played, TimelineAssets, removal_s, rigid_of, shape_of, takers_of, targets_of,
    timeline_paths, whole_ms,
};
use crate::ai_data::launchers::metres;
use crate::ai_data::nw_tags;
use crate::collision::PakIndex;
use crate::dungeon_scripts::affine_of;
use crate::effect_areas::EffectAreasBuildError;
use crate::error::ToolError;
use crate::gatherable_states::{gatherable_states, way_events};
use crate::slice_events::{
    ACTIVATE, DEACTIVATE, Event, EventSlice, Happening, TRIGGER, Timed, event, event_value,
};
use crate::slice_spawns::{SliceSpawner, SliceSpawns, spawn_places};
use crate::slice_states::{INTERACT, TIMELINE};
use crate::tutorial_entities::{entered, left};
use crate::war_forts::Slice;
use crate::world::stream_of;

/// the start of the filters of a mob's body (`AICharacterCollider_Lost`). a volume with one meets
/// every character (`default.collisionfilters`); only the mobs are taken here, as retail showed it
/// for the arm of the leviathan
const CHARACTER_COLLIDER_FILTER: &str = "AICharacterCollider";

/// what is read of a slice beside its named triggers, watches and areas
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    Triggers,
    /// what the death event of its vitals does too, and the gather that a trigger opens
    Death,
    /// all that it does by itself
    Whole,
}

/// whether what the spawner among `parts`, those of one entity, brought goes as its slice goes. the
/// settings of a spawner say it (`m_destroySpawnsOnDestroyed`), and a prefab spawner without them
/// says it itself (`m_removeWhenSpawnerDestroyed`).
///
/// Observed (retail): the mines of the restless priest outlive their spawner, the gas of a tissue
/// its tissue and the pool of a bite its chomp; the targets of the sandworm go with their master,
/// and the trap, the shield and the orb of Yonas with his root
pub(crate) fn takes_its_spawns(parts: &[SlicePart<'_>]) -> bool {
    let settings = parts
        .iter()
        .find(|part| part.class == SPAWNER_SETTINGS_TYPE);
    match settings {
        Some(settings) => settings.flag("m_destroySpawnsOnDestroyed"),
        None => parts
            .iter()
            .any(|part| part.flag("m_removeWhenSpawnerDestroyed")),
    }
}

/// the signals of slices, by pak path
pub(crate) type SignalsBySlice = BTreeMap<String, SliceSignals>;

/// the slices of alias assets, by the pak path of the alias
type Aliases = HashMap<String, Vec<SignalChoice>>;

/// what the slices of encounters bring for their stages, by pak path
pub(crate) type StagesBySlice = BTreeMap<String, StageSignals>;

/// the slices that the signals `signals` bring out
pub(crate) fn brought_out(signals: &SignalsBySlice) -> BTreeSet<String> {
    brought_by(signals.values().flat_map(SliceSignals::all_deeds))
}

/// the slices that `deeds` bring out
pub(crate) fn brought_by<'a>(deeds: impl Iterator<Item = &'a SignalDeeds>) -> BTreeSet<String> {
    let spawns = deeds.flat_map(|deeds| &deeds.spawns);
    let choices = spawns.flat_map(SignalSpawn::choices);
    choices.map(|choice| choice.slice.clone()).collect()
}

/// the signals of those of the slices `paths` that have a networked tag, whose spawners `spawns`
/// holds
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn tagged_signals(
    index: &PakIndex,
    spawns: &SliceSpawns,
    paths: &[String],
) -> Result<SignalsBySlice, ToolError> {
    let is_tagged = |slice: &Slice| !nw_tags(&slice.root).is_empty();
    signals_of(index, spawns, paths, is_tagged, Reads::Triggers)
}

/// what the own triggers and the death of those of the creature slices `paths` do on the server,
/// whose spawners `spawns` holds: the tree and the moves of a creature run the triggers
/// (`TriggerEntity`), its vitals send the death event (`m_onDeathEvent`). what only the clients act
/// on is left out, and so is what its own code brings already.
///
/// Observed (retail): the arms of the leviathan die 1.3 to 2.0 s after him (404, 367, 1028), by an
/// area that his death turns on after 1.0 s; a hound came with the death of 15 of 16 coyotes (839,
/// 1026), an avalancher 2.75 s after its dryad (725), a power-up with each thrall (433, 731)
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn creature_signals(
    index: &PakIndex,
    spawns: &SliceSpawns,
    paths: &[String],
) -> Result<SignalsBySlice, ToolError> {
    let sends = |slice: &Slice| {
        let mut parts = slice.parts().into_iter();
        parts.any(|part| [TRIGGER_ENTITY_COMPONENT_TYPE, VITALS].contains(&part.class))
    };
    let mut all = signals_of(index, spawns, paths, sends, Reads::Death)?;
    all.values_mut().for_each(keep_acting);
    all.retain(|_, signals| !(signals.named.is_empty() && signals.broken.is_empty()));
    Ok(all)
}

/// `signals` of a creature without what does nothing on the server, or only what its own code does
/// already. how long its body lies is in its prefab ([`crate::body_times`])
fn keep_acting(signals: &mut SliceSignals) {
    signals.named.retain_mut(|own| {
        drop_coded_spawns(&mut own.deeds);
        acts_on_server(&own.deeds)
    });
    let dies = &mut signals.broken;
    drop_coded_spawns(dies);
    dies.gone_ms = None;
    if !acts_on_server(dies) {
        *dies = SignalDeeds::default();
    }
    // a corpse is gathered by its prefab
    if signals.opens.is_none() {
        signals.gathering = SignalDeeds::default();
        signals.gathered = SignalDeeds::default();
    }
}

/// `deeds` without what [`SPAWNED_BY_CODE`] names
fn drop_coded_spawns(deeds: &mut SignalDeeds) {
    deeds.spawns.retain(|spawn| {
        let mut slices = spawn.choices().map(|choice| choice.slice.as_str());
        !slices.any(|slice| SPAWNED_BY_CODE.contains(&slice))
    });
}

/// whether `deeds` do more than show something: a creature sends no states of its timers and
/// timelines
fn acts_on_server(deeds: &SignalDeeds) -> bool {
    let shown_alone = SignalDeeds {
        timers: deeds.timers.clone(),
        timelines: deeds.timelines.clone(),
        stops: deeds.stops.clone(),
        ..SignalDeeds::default()
    };
    *deeds != shown_alone
}

/// what the slices `starts`, and those that they bring out, do by themselves; a creature does
/// nothing here
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn whole_signals(
    index: &PakIndex,
    spawns: &SliceSpawns,
    starts: BTreeSet<String>,
) -> Result<SignalsBySlice, ToolError> {
    let is_thing = |slice: &Slice| {
        let components = replicated_components(&slice.root);
        !components.iter().any(|component| component.class == ALC)
    };
    let mut all = SignalsBySlice::new();
    let mut next = starts;
    while !next.is_empty() {
        let paths: Vec<String> = next.into_iter().collect();
        let read = signals_of(index, spawns, &paths, is_thing, Reads::Whole)?;
        next = brought_out(&read);
        all.extend(read);
        next.retain(|path| !all.contains_key(path));
    }
    Ok(all)
}

/// what the encounter slices `paths`, whose spawners `spawns` holds, bring for their stages: as each
/// comes, with the events of the stages and in its volumes.
///
/// Observed (retail, 1,476 recordings): 57 kinds of such things have cards, as the console of
/// Fulgoris (548), the orb of Yonas (440), the cannonballs of the siren (1026) and the wall of
/// thorns of Typhon (954)
///
/// # Errors
///
/// Returns [`ToolError`] when a slice or a timeline cannot be read.
pub(crate) fn stage_signals(
    index: &PakIndex,
    spawns: &SliceSpawns,
    paths: &[String],
) -> Result<StagesBySlice, ToolError> {
    let stages = |reader: &SignalReader<'_>, _: &Slice| Ok(reader.stages());
    let mut all = read_with(index, spawns, paths, |_| true, stages)?;
    all.retain(|_, stages| !stages.is_empty());
    Ok(all)
}

/// the signals of those of the slices `paths` that `wanted` picks
fn signals_of(
    index: &PakIndex,
    spawns: &SliceSpawns,
    paths: &[String],
    wanted: impl Fn(&Slice) -> bool + Sync,
    reads: Reads,
) -> Result<SignalsBySlice, ToolError> {
    let signals =
        |reader: &SignalReader<'_>, slice: &Slice| reader.signals(&slice.root, &slice.path, reads);
    read_with(index, spawns, paths, wanted, signals)
}

/// what `read` finds in those of the slices `paths` that `wanted` picks
fn read_with<T>(
    index: &PakIndex,
    spawns: &SliceSpawns,
    paths: &[String],
    wanted: impl Fn(&Slice) -> bool + Sync,
    read: impl Fn(&SignalReader<'_>, &Slice) -> Result<T, ToolError>,
) -> Result<BTreeMap<String, T>, ToolError> {
    let mut slices = Vec::new();
    for (_, read) in index.read_each(paths, |path, bytes| {
        Slice::read(path, bytes).map(|slice| Some(slice).filter(&wanted))
    }) {
        slices.extend(read??);
    }
    let named: HashMap<String, String> = slices
        .iter()
        .flat_map(|slice| timeline_paths(&slice.root))
        .map(|path| (path.to_lowercase(), path))
        .collect();
    let entries: Vec<String> = named.keys().cloned().collect();
    let mut assets = TimelineAssets::default();
    for (path, root) in index.read_each(&entries, |path, bytes| stream_of(path, &bytes)) {
        assets.take(&named[&path], &root??);
    }
    let aliases = aliases_of(index, spawns, &slices)?;
    slices
        .iter()
        .map(|slice| {
            let reader = SignalReader {
                slice: EventSlice::new(&slice.root, &slice.script, &assets.layers),
                script: &slice.script,
                assets: &assets,
                spawners: spawns.of(&slice.path),
                slice_assets: spawns.assets(),
                aliases: &aliases,
            };
            Ok((slice.path.clone(), read(&reader, slice)?))
        })
        .collect()
}

/// the slices of the alias assets that the spawners of `slices` name.
///
/// Observed (952, 17 waves): the storm of the brute admiral takes each wave from one alias, the four
/// slices of it came 7, 5, 1 and 4 times
fn aliases_of(
    index: &PakIndex,
    spawns: &SliceSpawns,
    slices: &[Slice],
) -> Result<Aliases, ToolError> {
    let entities = slices.iter().flat_map(|slice| &slice.script.entities);
    let named: BTreeSet<&str> = entities
        .filter_map(|entity| entity.spawner.as_ref()?.alias.as_ref())
        .map(|alias| alias.path.as_str())
        .collect();
    let paths: Vec<String> = named.into_iter().map(str::to_owned).collect();
    let assets = spawns.assets();
    let by_guid: HashMap<&[u8; GUID_LEN], &String> =
        assets.iter().map(|(path, guid)| (guid, path)).collect();
    let mut aliases = Aliases::new();
    for (path, root) in index.read_each(&paths, |path, bytes| stream_of(path, &bytes)) {
        let entries = alias_slices(&root??).map_err(|source| ToolError::AliasEntries {
            path: path.clone(),
            source,
        })?;
        let choice = |entry: &AliasSlice| {
            let stored = assets.get_key_value(&entry.slice.path);
            let (slice, asset) = stored.or_else(|| {
                let path = by_guid.get(&entry.slice.guid)?;
                assets.get_key_value(*path)
            })?;
            Some(SignalChoice {
                slice: slice.clone(),
                asset: *asset,
                share: entry.percent,
            })
        };
        let mut choices = Vec::new();
        let mut lost = Vec::new();
        for entry in &entries {
            match choice(entry) {
                Some(choice) => choices.push(choice),
                None => lost.push(entry.slice.path.as_str()),
            }
        }
        if !lost.is_empty() {
            let (count, all) = (lost.len(), entries.len());
            let names = lost.join(", ");
            println!("signals: {path}: {count} of {all} slices are not in the catalog: {names}");
        }
        if choices.is_empty() && !lost.is_empty() {
            return Err(ToolError::AliasWithoutSlices(path));
        }
        aliases.insert(path, choices);
    }
    Ok(aliases)
}

/// a slice, and what its signals are read with
struct SignalReader<'a> {
    slice: EventSlice<'a>,
    script: &'a SliceScript,
    assets: &'a TimelineAssets,
    spawners: &'a [SliceSpawner],
    slice_assets: &'a HashMap<String, [u8; GUID_LEN]>,
    aliases: &'a Aliases,
}

/// a part that works while its entity and that of its volume are on
#[derive(Clone, Copy)]
struct Switched {
    entity: u64,
    volume: u64,
}

impl SignalReader<'_> {
    /// the signals of the slice at `path`, whose ObjectStream root is `root`
    fn signals(&self, root: &Element, path: &str, reads: Reads) -> Result<SliceSignals, ToolError> {
        let areas = slice_areas(root).map_err(EffectAreasBuildError::from)?;
        let mut switched: Vec<Switched> = areas
            .iter()
            .map(|area| Switched {
                entity: area.entity,
                volume: area.detection_entity,
            })
            .collect();
        let watched = self.watched();
        switched.extend(watched.iter().map(|(own, _, _)| *own));
        for own in self
            .script
            .entities
            .iter()
            .filter(|own| own.pulse.is_some())
        {
            if !switched.iter().any(|known| known.entity == own.id) {
                switched.push(Switched {
                    entity: own.id,
                    volume: own.id,
                });
            }
        }
        let loads = self.slice.loads();
        let at_start = on_from_start(&loads);
        let opens = self.closed_interact(&at_start);
        let opens = opens.filter(|_| reads == Reads::Death);
        switched.extend(opens.map(|own| Switched {
            entity: own.entity,
            volume: own.entity,
        }));
        let after = |events: Vec<Event>| {
            let happens = events.into_iter().flat_map(|sent| self.slice.happens(sent));
            self.deeds(happens.collect(), &switched, &at_start)
        };
        let triggers = match slice_triggers(root) {
            // a slice with a trigger that has no name runs none, as in the ai data
            Err(SliceTriggerError::Missing(_, TRIGGER_NAME)) => Vec::new(),
            read => read.map_err(|source| ToolError::SliceTriggers {
                path: path.to_owned(),
                source,
            })?,
        };
        let named = triggers.into_iter().map(|trigger| {
            let events = trigger.entities.iter().map(event_of).collect();
            SliceSignal {
                child: trigger.main ^ trigger.owner,
                component: trigger.component,
                deeds: after(events),
                name: trigger.name,
            }
        });
        let mut signals = SliceSignals {
            named: named.collect(),
            opens,
            watches: watched
                .into_iter()
                .filter_map(|(own, on_exit, events)| self.watch(own, on_exit, after(events)))
                .collect(),
            ..SliceSignals::default()
        };
        if reads == Reads::Whole {
            signals.loads = self.deeds(loads, &switched, &at_start);
        }
        if reads == Reads::Whole || opens.is_some() {
            signals.gathering = after(self.gathering_starts());
            let states = gatherable_states(&self.slice, |_| true);
            signals.gathered = after(way_events(&states, HEALTHY_GATHERABLE, DEPLETED_GATHERABLE));
        }
        if reads != Reads::Triggers {
            signals.broken = after(self.breaks());
        }
        signals.areas = areas
            .iter()
            .flat_map(|area| self.signal_areas(area))
            .collect();
        Ok(only_switched_on(signals))
    }

    /// what the encounter of the slice brings for its stages. what else the events do goes out as the
    /// states of its root (`EncounterRoots::entity_event` of the sim)
    fn stages(&self) -> StageSignals {
        let watched = self.watched();
        let switched: Vec<Switched> = watched.iter().map(|(own, _, _)| *own).collect();
        let loads = self.slice.loads();
        let at_start = on_from_start(&loads);
        let brings = |happens: Vec<Timed>| {
            let takes = self.takes(&happens);
            let all = self.deeds(happens, &switched, &at_start);
            SignalDeeds {
                spawns: all.spawns,
                turns: all.turns,
                takes,
                ..SignalDeeds::default()
            }
        };
        let after = |events: Vec<Event>| {
            let happens = events.into_iter().flat_map(|sent| self.slice.happens(sent));
            brings(happens.collect())
        };
        let watches: Vec<SignalWatch> = watched
            .into_iter()
            .filter_map(|(own, on_exit, events)| self.watch(own, on_exit, after(events)))
            .filter(|watch| !watch.deeds.spawns.is_empty())
            .collect();
        let own = SliceSignals {
            loads: brings(loads),
            watches,
            ..SliceSignals::default()
        };
        let mut events: Vec<StageEvent> = Vec::new();
        for sent in self.sent_by_stages() {
            let (entity, event) = (sent.entity, sent.kind);
            let mut known = events.iter();
            if known.any(|own| (own.entity, own.event) == (entity, event)) {
                continue;
            }
            events.push(StageEvent {
                entity,
                event,
                deeds: after(vec![sent]),
            });
        }
        only_that_brings(StageSignals { own, events })
    }

    /// the events that the stages of the encounter send, those that reach the children too first
    fn sent_by_stages(&self) -> Vec<Event> {
        let stages = self.script.entities.iter();
        let stages = stages.filter_map(|entity| entity.stage.as_ref());
        let actions = stages.flat_map(|stage| stage.start_actions.iter().chain(&stage.end_actions));
        let mut sent: Vec<Event> = actions.filter_map(sent_by).collect();
        sent.sort_by_key(|event| !event.recursive);
        sent
    }

    /// the things that go in `happens`: their spawner goes off and takes them with it
    /// (`m_destroySpawnsOnDeactivate`)
    fn takes(&self, happens: &[Timed]) -> Vec<SignalTake> {
        let mut takes = Vec::new();
        for (what, at_s) in happens {
            let Happening::Reached {
                entity,
                kind: DEACTIVATE,
            } = *what
            else {
                continue;
            };
            let own = self.script.entity(entity).filter(|own| {
                let rules = own.spawner.as_ref();
                rules.is_some_and(|rules| rules.destroys_spawns_on_deactivate)
            });
            let brought = own.map_or_else(Vec::new, |own| self.brought_by(own));
            for choice in brought.into_iter().flat_map(|(choices, _)| choices) {
                let take = SignalTake {
                    slice: choice.slice,
                    at_ms: whole_ms(*at_s),
                };
                push_new(&mut takes, take);
            }
        }
        takes
    }

    /// the effect volume `area`, once for each group of bodies that it takes; none for one without a
    /// shape
    fn signal_areas(&self, area: &SliceArea) -> Vec<SignalArea> {
        let Some((filter, shape, path)) = self.standing(area.detection_entity) else {
            return Vec::new();
        };
        let takers = if filter.starts_with(CHARACTER_COLLIDER_FILTER) {
            vec![PulseTargets::Mobs(EVERY_MOB.to_owned())]
        } else {
            takers_of(filter, false)
        };
        let of = |hits| SignalArea {
            entity: area.entity,
            effects: area.effects.clone(),
            removes: area.removes.clone(),
            remove_on_exit: area.rules.remove_on_exit,
            initial_delay_ms: area.rules.initial_delay_ms,
            reapply_ms: area.rules.reapply_ms,
            hits,
            shape: shape.clone(),
            path: path.clone(),
        };
        takers.into_iter().map(of).collect()
    }

    /// the volume events of the slice, and what its hit volumes send as they hurt somebody: what
    /// switches each, whether it waits for a step out, and what it sends.
    ///
    /// Observed (retail, 193 at 1790876569007 and 1051 at 1796240443673): the root of the open
    /// world's mammoth goes 0.5 s after the mammoth steps on it and loses health
    fn watched(&self) -> Vec<(Switched, bool, Vec<Event>)> {
        let parts = self.slice.entities.values().flat_map(|own| &own.parts);
        parts
            .flat_map(|part| {
                let own = |on_exit: bool, sends: Option<(u64, Vec<Event>)>| {
                    let (volume, events) = sends?;
                    let entity = part.entity_id;
                    let sends = !events.is_empty();
                    sends.then_some((Switched { entity, volume }, on_exit, events))
                };
                [
                    own(false, entered(part)),
                    own(true, left(part)),
                    own(false, hurt(part)),
                ]
            })
            .flatten()
            .collect()
    }

    /// the volume event switched by `own`, which does `deeds`; `None` when it does nothing on the
    /// server or its volume has no shape
    fn watch(&self, own: Switched, on_exit: bool, deeds: SignalDeeds) -> Option<SignalWatch> {
        let (hits, shape, path) = self.volume(own.volume).filter(|_| !deeds.is_empty())?;
        Some(SignalWatch {
            entity: own.entity,
            hits,
            on_exit,
            shape,
            path,
            deeds,
        })
    }

    /// who the detection volume of the entity `id` takes, its shape, and where it is; `None` for one
    /// without a shape
    fn volume(&self, id: u64) -> Option<(PulseTargets, PulseShape, PulsePath)> {
        let (filter, shape, path) = self.standing(id)?;
        let hits = if filter.starts_with(CHARACTER_COLLIDER_FILTER) {
            PulseTargets::Mobs(EVERY_MOB.to_owned())
        } else {
            targets_of(filter)
        };
        Some((hits, shape, path))
    }

    /// the collision filter of the detection volume of the entity `id`, its shape, and where it is;
    /// `None` for one without a shape
    fn standing(&self, id: u64) -> Option<(&str, PulseShape, PulsePath)> {
        let entity = self.script.entity(id)?;
        let (shape, local) = shape_of(self.script, entity);
        let place = rigid_of(&affine_of(&self.script.spawned_placement_of(id)));
        let path = PulsePath {
            poses: vec![place.then_local(&local)],
            ..PulsePath::default()
        };
        let filter = entity.detection_filter.as_str();
        (shape != PulseShape::OfItsSpell).then_some((filter, shape, path))
    }

    /// what the gatherables of the slice send as a gather starts
    fn gathering_starts(&self) -> Vec<Event> {
        let parts = self.slice.entities.values().flat_map(|own| &own.parts);
        parts
            .filter(|part| part.class == GATHERABLE_CONTROLLER)
            .filter_map(|part| event(part.field("m_gatheringStartEvent")?))
            .collect()
    }

    /// the interact of the slice that is not among `at_start`, the entities that are on from the
    /// start; `None` for a slice without a gatherable
    fn closed_interact(&self, at_start: &BTreeSet<u64>) -> Option<SignalInteract> {
        let mut parts = self.slice.entities.values().flat_map(|own| &own.parts);
        let mut closed = parts.clone().filter_map(|part| {
            let is_closed = part.class == INTERACT && !at_start.contains(&part.entity_id);
            Some(SignalInteract {
                entity: part.entity_id,
                component: index_of(part).filter(|_| is_closed)?,
            })
        });
        let gathered = parts.any(|part| part.class == GATHERABLE_CONTROLLER);
        closed.next().filter(|_| gathered)
    }

    /// what the vitals of the slice send as a hit breaks it or as the creature dies
    fn breaks(&self) -> Vec<Event> {
        let parts = self.slice.entities.values().flat_map(|own| &own.parts);
        parts
            .filter(|part| part.class == VITALS)
            .filter_map(|part| event(part.field("m_onDeathEvent")?))
            .collect()
    }

    /// what `happens` comes to on the server. `switched` are the parts to tell of, `at_start` the
    /// entities that are on from the start
    fn deeds(
        &self,
        happens: Vec<Timed>,
        switched: &[Switched],
        at_start: &BTreeSet<u64>,
    ) -> SignalDeeds {
        let gone_s = removal_s(self.script, &happens);
        let happens: Vec<Timed> = happens
            .into_iter()
            .filter(|(_, at_s)| gone_s.is_none_or(|gone_s| *at_s <= gone_s))
            .collect();
        let played = Played::with(&self.slice, self.script, self.assets, happens);
        let volumes = played.volumes().into_iter().map(|own| {
            let open = own.volume.every_ms.is_some() && own.volume.until_ms.is_none();
            PulseVolume {
                entity: open.then_some(own.entity),
                ..own.volume
            }
        });
        let mut deeds = SignalDeeds {
            spawns: self.spawns(&played.happens),
            pulses: volumes
                .filter(|volume| volume.shape != PulseShape::OfItsSpell)
                .collect(),
            turns: turns(&played.happens, switched, at_start),
            gone_ms: gone_s.map(whole_ms),
            ..SignalDeeds::default()
        };
        for (what, at_s) in &played.happens {
            let at_ms = whole_ms(*at_s);
            match *what {
                // one that never ends runs no time
                Happening::DelayStarts { component, delay_s } if delay_s >= 0.0 => {
                    let timer = SignalTimer {
                        component,
                        at_ms,
                        runs_s: delay_s,
                    };
                    push_new(&mut deeds.timers, timer);
                }
                Happening::Timeline(start) => {
                    let (length_s, loops) = self.timeline(start.component);
                    let timeline = SignalTimeline {
                        component: start.component,
                        at_ms,
                        length_s,
                        loops,
                    };
                    push_new(&mut deeds.timelines, timeline);
                }
                Happening::TimelineStops { component, at } => {
                    let stop = SignalStop {
                        component,
                        at_ms,
                        place: at,
                    };
                    push_new(&mut deeds.stops, stop);
                }
                _ => {}
            }
        }
        deeds.timers.retain(|timer| timer.component > 0);
        deeds.timelines.retain(|timeline| timeline.component > 0);
        deeds.stops.retain(|stop| stop.component > 0);
        deeds
    }

    /// how long the timeline of the component `component` is, seconds, and whether it goes round
    fn timeline(&self, component: u64) -> (f32, bool) {
        let mut parts = self.slice.entities.values().flat_map(|own| &own.parts);
        let part = parts.find(|part| part.class == TIMELINE && index_of(part) == Some(component));
        part.map_or((0.0, false), |part| {
            (self.slice.round(part).1, part.flag("LOOP"))
        })
    }

    /// the slices that come out in `happens`. a spawner that waits for its trigger spawns with it,
    /// one that spawns by itself as its entity comes on.
    fn spawns(&self, happens: &[Timed]) -> Vec<SignalSpawn> {
        let laps = self.laps(happens);
        let mut spawns = Vec::new();
        for (what, at_s) in happens {
            let Happening::Reached { entity, kind } = *what else {
                continue;
            };
            let Some(own) = self.script.entity(entity) else {
                continue;
            };
            if !comes_out(own, kind) {
                continue;
            }
            let at_ms = whole_ms(*at_s);
            let keeps = own
                .rules
                .filter(|rules| rules.kind == SpawnerKind::Area)
                .map_or(1, |rules| rules.live_count);
            for (choices, places) in self.brought_by(own) {
                let mut choices = choices.into_iter();
                let Some(first) = choices.next() else {
                    continue;
                };
                let places: Vec<SignalPlace> = places
                    .iter()
                    .map(|place| SignalPlace {
                        at: metres(place.translation),
                        yaw_rad: place.facing_rad(),
                    })
                    .collect();
                let most = u32::try_from(places.len()).unwrap_or(u32::MAX);
                let spawn = SignalSpawn {
                    at_ms,
                    first,
                    others: choices.collect(),
                    stays: self.leaves_its_spawns(entity),
                    count: keeps.min(most),
                    places,
                    lap: laps.get(&(entity, at_ms)).copied(),
                    again_ms: comes_again_ms(own),
                    row: row_of(own),
                };
                push_new(&mut spawns, spawn);
            }
        }
        spawns
    }

    /// what the spawners of the entity `own` bring, one of the choices at each of the places
    fn brought_by(&self, own: &ScriptEntity) -> Vec<(Vec<SignalChoice>, Vec<Transform>)> {
        let spawners = self
            .spawners
            .iter()
            .filter(|spawner| spawner.entity == own.id);
        let of_slices = spawners.filter_map(|spawner| {
            let choice = SignalChoice {
                slice: spawner.slice.clone(),
                asset: *self.slice_assets.get(&spawner.slice)?,
                share: 0,
            };
            Some((vec![choice], spawner.places.clone()))
        });
        let rules = own.spawner.as_ref();
        let of_alias = rules
            .filter(|rules| rules.slice.is_none() && !rules.client_spawned)
            .and_then(|rules| self.aliases.get(&rules.alias.as_ref()?.path))
            .map(|choices| (choices.clone(), spawn_places(self.script, own)));
        of_slices.chain(of_alias).collect()
    }

    /// whether what the spawner in `entity` brought stays as the slice goes
    fn leaves_its_spawns(&self, entity: u64) -> bool {
        let own = self.slice.entities.get(&entity);
        !takes_its_spawns(own.map_or(&[][..], |own| own.parts.as_slice()))
    }

    /// the round that brings each trigger of an entity again, by the entity and the time of its
    /// first trigger
    fn laps(&self, happens: &[Timed]) -> BTreeMap<(u64, u64), SignalLap> {
        let mut laps = BTreeMap::new();
        for (what, starts_s) in happens {
            let Happening::Plays {
                entity,
                part,
                loops: true,
            } = *what
            else {
                continue;
            };
            let Some(part) = self.slice.entities[&entity].parts.get(part) else {
                continue;
            };
            let Some(component) = index_of(part) else {
                continue;
            };
            let (round, length_s) = self.slice.round(part);
            let lap = SignalLap {
                component,
                every_ms: whole_ms(length_s),
            };
            for (what, at_s) in round.into_iter().filter(|_| lap.every_ms > 0) {
                if let Happening::Reached { entity, .. } = what {
                    laps.insert((entity, whole_ms(starts_s + at_s)), lap);
                }
            }
        }
        laps
    }
}

/// whether the spawner of `own` spawns as an event of kind `kind` gets to it: one that waits for its
/// trigger does with that, one that spawns by itself as its entity comes on
pub(crate) fn comes_out(own: &ScriptEntity, kind: u32) -> bool {
    let on_enable = own.rules.is_some_and(|rules| rules.spawn_on_enable);
    own.spawner.as_ref().is_some_and(|rules| match kind {
        TRIGGER => rules.on_trigger,
        ACTIVATE => rules.on_initialize || on_enable,
        _ => false,
    })
}

/// the event that the action `action` of a stage sends
pub(crate) fn sent_by(action: &Action) -> Option<Event> {
    let Action::EntityEvent {
        entity,
        event,
        recursive,
        local_player_only,
    } = action
    else {
        return None;
    };
    Some(Event {
        entity: *entity,
        kind: event_value(*event),
        recursive: *recursive,
        local_player_only: *local_player_only,
    })
}

/// the entities that are on from the start in `loads`
fn on_from_start(loads: &[Timed]) -> BTreeSet<u64> {
    let on = loads.iter().filter_map(|(what, at_s)| match what {
        Happening::Reached {
            entity,
            kind: ACTIVATE,
        } if *at_s <= 0.0 => Some(*entity),
        _ => None,
    });
    on.collect()
}

/// what the hit volume `part` sends as it hurts somebody, and its own entity; `None` for another
/// component
fn hurt(part: &SlicePart<'_>) -> Option<(u64, Vec<Event>)> {
    let sent = event(part.field("m_onDamageDamageable")?)?;
    Some((part.entity_id, vec![sent]))
}

/// the event of an entry of a named trigger
fn event_of(sent: &TriggeredEntity) -> Event {
    Event {
        entity: sent.entity,
        kind: event_value(sent.event),
        recursive: sent.apply_recursively,
        local_player_only: sent.local_player_only,
    }
}

/// the component of `part`, as its states name it; `None` for one that sends none
fn index_of(part: &SlicePart<'_>) -> Option<u64> {
    let index = part.number("m_replicationIndex")?;
    (index > 0).then_some(u64::from(index))
}

/// `new` joins `list` when it is not there yet
fn push_new<T: PartialEq>(list: &mut Vec<T>, new: T) {
    if !list.contains(&new) {
        list.push(new);
    }
}

/// when each of `switched` goes on and off in `happens`; `at_start` are the entities that are on
/// from the start of the slice
fn turns(happens: &[Timed], switched: &[Switched], at_start: &BTreeSet<u64>) -> Vec<SignalTurn> {
    let is_on = |id: u64, by_s: f32| {
        let comes_on = |(what, at_s): &Timed| {
            let on = Happening::Reached {
                entity: id,
                kind: ACTIVATE,
            };
            *what == on && *at_s <= by_s
        };
        at_start.contains(&id) || happens.iter().any(comes_on)
    };
    let mut turns = Vec::new();
    for own in switched {
        for (what, at_s) in happens {
            let Happening::Reached { entity, kind } = *what else {
                continue;
            };
            if entity != own.entity && entity != own.volume {
                continue;
            }
            let on = match kind {
                ACTIVATE if is_on(own.entity, *at_s) && is_on(own.volume, *at_s) => true,
                DEACTIVATE => false,
                _ => continue,
            };
            let turn = SignalTurn {
                entity: own.entity,
                at_ms: whole_ms(*at_s),
                on,
            };
            push_new(&mut turns, turn);
        }
    }
    turns
}

/// the shortest and longest time until the area spawner of `own` brings another for one that went;
/// `None` for one that does not keep its number, or whose spawns go as it goes off, as for the mobs
/// of an area spawner (`area_refill` of the dungeon scripts).
///
/// Observed (retail, 643): the ghost lights of Isabella's fight live 9.0 s, 410 went and others came
/// for them, at most 17 stood
fn comes_again_ms(own: &ScriptEntity) -> Option<[u64; 2]> {
    let spawner = own.spawner.as_ref()?;
    let rules = own.rules.filter(|rules| {
        let keeps = rules.kind == SpawnerKind::Area && rules.maintain_population;
        keeps && !spawner.destroys_spawns_on_deactivate
    })?;
    Some(rules.respawn_s.map(whole_ms))
}

/// the rows and the level that the spawner of `own` gives its creature
fn row_of(own: &ScriptEntity) -> Option<SpawnRow> {
    let gives = own.variant.as_ref();
    let gives = gives.filter(|variant| !variant.vitals_id.is_empty())?;
    Some(SpawnRow {
        vitals_id: lowercase_crc32(&gives.vitals_id),
        category_id: lowercase_crc32(&gives.category_id),
        level: gives.level,
    })
}

/// the entities that one of `deeds` turns on
fn turned_on<'a>(deeds: impl Iterator<Item = &'a SignalDeeds>) -> BTreeSet<u64> {
    let turns = deeds.flat_map(|deeds| &deeds.turns);
    turns
        .filter(|turn| turn.on)
        .map(|turn| turn.entity)
        .collect()
}

/// `stages` without the watches that nothing turns on, the turns of what is no watch, and the events
/// that do nothing
fn only_that_brings(mut stages: StageSignals) -> StageSignals {
    let turned_on = turned_on(stages.all_deeds());
    let watches = &mut stages.own.watches;
    watches.retain(|own| turned_on.contains(&own.entity));
    let there: BTreeSet<u64> = watches.iter().map(|own| own.entity).collect();
    let watched = watches.iter_mut().map(|own| &mut own.deeds);
    let sent = stages.events.iter_mut().map(|sent| &mut sent.deeds);
    for deeds in watched.chain(sent).chain([&mut stages.own.loads]) {
        deeds.turns.retain(|turn| there.contains(&turn.entity));
    }
    stages.events.retain(|sent| !sent.deeds.is_empty());
    stages
}

/// `signals` without the watches and areas that nothing of it turns on, without an interact that no
/// named trigger turns on (that of Liang comes with his death: he is gathered by his prefab), and
/// without the
/// turns of what is not there. a damage volume opens by itself: only the turn that closes one that a signal
/// leaves open stays
fn only_switched_on(mut signals: SliceSignals) -> SliceSignals {
    let turned_on = turned_on(signals.all_deeds());
    signals
        .watches
        .retain(|own| turned_on.contains(&own.entity));
    signals.areas.retain(|own| turned_on.contains(&own.entity));
    let by_name = self::turned_on(signals.named.iter().map(|own| &own.deeds));
    signals.opens = signals.opens.filter(|own| by_name.contains(&own.entity));
    let watches = signals.watches.iter().map(|own| own.entity);
    let there: BTreeSet<u64> = watches
        .chain(signals.areas.iter().map(|own| own.entity))
        .chain(signals.opens.map(|own| own.entity))
        .collect();
    let volumes = signals.all_deeds().flat_map(|deeds| &deeds.pulses);
    let open: BTreeSet<u64> = volumes.filter_map(|volume| volume.entity).collect();
    let stays = |turn: &SignalTurn| {
        there.contains(&turn.entity) || (!turn.on && open.contains(&turn.entity))
    };
    let named = signals.named.iter_mut().map(|own| &mut own.deeds);
    let watched = signals.watches.iter_mut().map(|own| &mut own.deeds);
    let own = [
        &mut signals.loads,
        &mut signals.gathering,
        &mut signals.gathered,
        &mut signals.broken,
    ];
    for deeds in own.into_iter().chain(named).chain(watched) {
        deeds.turns.retain(stays);
    }
    signals
}

#[cfg(test)]
mod tests {
    use nw_content::dungeon_gates::StopPlace;
    use nw_world::collision::Geometry;
    use nw_world::level_script::{
        AssetRef, DESTROY_GDE_TYPE, EncounterStage, PREFAB_SPAWNER_TYPE, Spawner, SpawnerRules,
        VitalsVariant, slice_script,
    };
    use nw_world::slice_triggers::{TRIGGER_ENTITY_COMPONENT_TYPE, TriggerEvent};

    use super::*;
    use crate::gatherable_states::STATE_EVENTS;
    use crate::slice_events::UNTRIGGER;
    use crate::slice_events::tests::{CLIP_S, DELAY_S, LAP_S, delay, looped, triggers};
    use crate::slice_states::tests::{component, element, slice_of};
    use crate::tutorial_entities::VOLUME_EVENTS;
    use crate::war_forts::DAMAGE_VOLUME;

    const ROOT: u64 = 1;
    const NOW: u64 = 2;
    const LATER: u64 = 3;
    const GOES: u64 = 4;
    const VOLUME: u64 = 5;
    const TRIGGER_ID: u64 = 0x0db2_7d1c_ed36_c354;
    const TRAP: &str = "slices/trap.dynamicslice";
    const TRAP_ASSET: [u8; GUID_LEN] = [7; GUID_LEN];
    const RADIUS_M: f32 = 4.0;

    /// the named trigger `name` that sends `sends`: an entity and what happens to it
    fn named(name: &str, sends: &[(u64, u32)]) -> Element {
        let entry = |(entity, kind): &(u64, u32)| {
            let id = element("id", &entity.to_be_bytes(), Vec::new());
            let to = element("EntityId", &[], vec![id]);
            element(
                "element",
                &[],
                vec![
                    element("m_entityRef", &[], vec![to]),
                    element("m_type", &kind.to_be_bytes(), Vec::new()),
                    element("m_applyRecursively", &[0], Vec::new()),
                    element("m_localPlayerOnly", &[0], Vec::new()),
                ],
            )
        };
        let entries = sends.iter().map(entry).collect();
        component(
            TRIGGER_ENTITY_COMPONENT_TYPE,
            0,
            vec![
                element("Id", &TRIGGER_ID.to_be_bytes(), Vec::new()),
                element("m_triggerName", name.as_bytes(), Vec::new()),
                element("m_entitiesToTrigger", &[], entries),
            ],
        )
    }

    /// a component that does nothing: an entity without one is not read
    fn holds_nothing() -> Element {
        component([9; GUID_LEN], 0, Vec::new())
    }

    /// a spawner that waits for its trigger, in the entity `entity`
    fn waits(entity: u64) -> (u64, Spawner) {
        let spawner = Spawner {
            on_trigger: true,
            ..Spawner::default()
        };
        (entity, spawner)
    }

    /// the script of `root` with the spawners `waiting` in it
    fn script_with(root: &Element, waiting: Vec<(u64, Spawner)>) -> SliceScript {
        let mut script = slice_script(root).expect("script");
        for (id, spawner) in waiting {
            let own = script.entities.iter_mut().find(|own| own.id == id);
            own.expect("entity").spawner = Some(spawner);
        }
        script
    }

    /// what the spawner in `entity` spawns, `places` metres to the east
    fn brings(entity: u64, places: &[f64]) -> SliceSpawner {
        let place = |x: &f64| Transform {
            translation: [*x, 0.0, 0.0],
            ..Transform::default()
        };
        SliceSpawner {
            entity,
            slice: TRAP.to_owned(),
            on_initialize: false,
            at_start: false,
            persists: false,
            places: places.iter().map(place).collect(),
        }
    }

    fn read(
        root: &Element,
        script: &SliceScript,
        assets: &TimelineAssets,
        spawners: &[SliceSpawner],
    ) -> SliceSignals {
        read_with(root, script, assets, spawners, &Aliases::new())
    }

    fn read_with(
        root: &Element,
        script: &SliceScript,
        assets: &TimelineAssets,
        spawners: &[SliceSpawner],
        aliases: &Aliases,
    ) -> SliceSignals {
        read_as(root, script, assets, (spawners, aliases), Reads::Whole)
    }

    fn read_as(
        root: &Element,
        script: &SliceScript,
        assets: &TimelineAssets,
        (spawners, aliases): (&[SliceSpawner], &Aliases),
        reads: Reads,
    ) -> SliceSignals {
        let reader = SignalReader {
            slice: EventSlice::new(root, script, &assets.layers),
            script,
            assets,
            spawners,
            slice_assets: &HashMap::from([(TRAP.to_owned(), TRAP_ASSET)]),
            aliases,
        };
        reader.signals(root, TRAP, reads).expect("signals")
    }

    /// a spawner of an area waits for the trigger of a stage. as it goes off it takes what it brought,
    /// or it keeps its number until then
    #[test]
    fn the_events_of_the_stages_bring_and_take_what_a_spawner_makes() {
        const STAGE: u64 = 6;
        const AGAIN_S: [f32; 2] = [2.0, 7.0];
        let root = slice_of(vec![
            (ROOT, true, vec![holds_nothing()]),
            (STAGE, true, vec![holds_nothing()]),
            (NOW, true, vec![holds_nothing()]),
            (LATER, true, vec![holds_nothing()]),
        ]);
        let sends = |entity, event| Action::EntityEvent {
            entity,
            event,
            recursive: false,
            local_player_only: false,
        };
        let stages = |rules: SpawnerRules, destroys_spawns_on_deactivate: bool| {
            let spawner = Spawner {
                destroys_spawns_on_deactivate,
                ..waits(NOW).1
            };
            let mut script = script_with(&root, vec![(NOW, spawner)]);
            for own in &mut script.entities {
                if own.id == NOW {
                    own.rules = Some(rules);
                }
                if own.id == STAGE {
                    own.stage = Some(EncounterStage {
                        start_actions: vec![
                            sends(NOW, TriggerEvent::Trigger),
                            sends(LATER, TriggerEvent::Trigger),
                        ],
                        end_actions: vec![sends(NOW, TriggerEvent::Deactivate)],
                        ..EncounterStage::default()
                    });
                }
            }
            let assets = TimelineAssets::default();
            let reader = SignalReader {
                slice: EventSlice::new(&root, &script, &assets.layers),
                script: &script,
                assets: &assets,
                spawners: &[brings(NOW, &[0.0, 1.0, 2.0])],
                slice_assets: &HashMap::from([(TRAP.to_owned(), TRAP_ASSET)]),
                aliases: &Aliases::new(),
            };
            reader.stages()
        };
        let area = SpawnerRules {
            kind: SpawnerKind::Area,
            live_count: 2,
            respawn_s: AGAIN_S,
            spawn_on_enable: false,
            respawn_after_death: false,
            maintain_population: true,
        };
        let kept = stages(area, false);
        assert_eq!(kept.events.len(), 1, "the other entity does nothing");
        let brought = kept.event(NOW, TRIGGER).expect("its trigger");
        assert_eq!((brought.spawns[0].at_ms, brought.spawns[0].count), (0, 2));
        assert_eq!(brought.spawns[0].again_ms, Some([2_000, 7_000]));

        let taken = stages(area, true);
        let brought = taken.event(NOW, TRIGGER).expect("its trigger");
        assert_eq!(brought.spawns[0].again_ms, None);
        let takes = &taken.event(NOW, DEACTIVATE).expect("its end").takes;
        assert_eq!(takes.len(), 1);
        assert_eq!((takes[0].slice.as_str(), takes[0].at_ms), (TRAP, 0));
    }

    /// `admiralbrute_cannonstorm_wave`: a side takes its wave from an alias of four slices with 100
    /// each. retail had all four (952)
    #[test]
    fn a_spawner_of_an_alias_brings_one_of_its_slices() {
        const STORM: &str = "boss_aliases/storm.aliasasset";
        const SHARE: u32 = 100;
        let root = slice_of(vec![
            (ROOT, true, vec![named("South", &[(NOW, TRIGGER)])]),
            (NOW, true, vec![holds_nothing()]),
        ]);
        let (entity, waits) = waits(NOW);
        let of_alias = Spawner {
            alias: Some(AssetRef {
                path: STORM.to_owned(),
                ..AssetRef::default()
            }),
            ..waits
        };
        let script = script_with(&root, vec![(entity, of_alias)]);
        let waves: Vec<SignalChoice> = [2_u8, 4, 6, 8]
            .into_iter()
            .map(|wave| SignalChoice {
                slice: format!("slices/wave_{wave}.dynamicslice"),
                asset: [wave; GUID_LEN],
                share: SHARE,
            })
            .collect();
        let aliases = Aliases::from([(STORM.to_owned(), waves.clone())]);
        let assets = TimelineAssets::default();
        let signals = read_with(&root, &script, &assets, &[], &aliases);
        let [spawn] = signals.named[0].deeds.spawns.as_slice() else {
            panic!("one spawn: {signals:?}");
        };
        assert_eq!((spawn.count, spawn.places.len()), (1, 1));
        assert!(spawn.choices().eq(&waves));
        let of_storm = SignalsBySlice::from([(String::new(), signals)]);
        let all: BTreeSet<String> = waves.into_iter().map(|wave| wave.slice).collect();
        assert_eq!(brought_out(&of_storm), all);
    }

    /// retail: the mines of the restless priest stand on as their spawner goes (893, 943 and 950),
    /// the targets of the sandworm go with their master (968)
    #[test]
    fn a_spawn_stays_or_goes_as_its_spawner_says() {
        let stays = |class, rule: &str, value: u8| {
            let rule = element(rule, &[value], Vec::new());
            let root = slice_of(vec![
                (ROOT, true, vec![named("Drop", &[(NOW, TRIGGER)])]),
                (NOW, true, vec![component(class, 0, vec![rule])]),
            ]);
            let script = script_with(&root, vec![waits(NOW)]);
            let spawners = [brings(NOW, &[1.0])];
            let signals = read(&root, &script, &TimelineAssets::default(), &spawners);
            signals.named[0].deeds.spawns[0].stays
        };
        let (settings, prefab) = (SPAWNER_SETTINGS_TYPE, PREFAB_SPAWNER_TYPE);
        assert!(stays(settings, "m_destroySpawnsOnDestroyed", 0));
        assert!(!stays(settings, "m_destroySpawnsOnDestroyed", 1));
        assert!(stays(prefab, "m_removeWhenSpawnerDestroyed", 0));
        assert!(!stays(prefab, "m_removeWhenSpawnerDestroyed", 1));
    }

    /// `ai_fl_adiana_shadow`: `DeathTrigger` starts a delay that ends the slice. a trigger that only
    /// shows something is for the clients alone
    #[test]
    fn a_creature_keeps_the_triggers_that_act_on_the_server() {
        const SHOWS: u64 = 6;
        let root = slice_of(vec![
            (
                ROOT,
                true,
                vec![
                    named("DeathTrigger", &[(ROOT, TRIGGER)]),
                    delay(9, "m_startDelayOnTrigger", Some(GOES)),
                ],
            ),
            (GOES, true, vec![component(DESTROY_GDE_TYPE, 0, Vec::new())]),
            (
                SHOWS,
                true,
                vec![
                    named("EnableVFX", &[(SHOWS, TRIGGER)]),
                    delay(10, "m_startDelayOnTrigger", None),
                ],
            ),
        ]);
        let script = script_with(&root, Vec::new());
        let mut signals = read(&root, &script, &TimelineAssets::default(), &[]);
        assert_eq!(signals.named.len(), 2);
        keep_acting(&mut signals);
        let [dies] = signals.named.as_slice() else {
            panic!("one trigger: {signals:?}");
        };
        assert_eq!(dies.name, "DeathTrigger");
        assert_eq!(dies.deeds.gone_ms, Some(whole_ms(DELAY_S)));
    }

    /// `legion_desert_coyote_elite`: its death brings a spawner that names the row of its hound, and
    /// its body goes by its prefab. a death that only shows something is for the clients alone
    #[test]
    fn a_creature_keeps_what_its_death_brings() {
        const HOUND: &str = "Damned_Hound_62";
        const HOUND_LEVEL: u32 = 64;
        let dies = |brings_hound: bool| {
            let root = slice_of(vec![
                (
                    ROOT,
                    true,
                    vec![component(VITALS, 1, vec![triggers("m_onDeathEvent", NOW)])],
                ),
                (
                    NOW,
                    true,
                    vec![
                        delay(8, "m_startDelayOnTrigger", Some(LATER)),
                        delay(9, "m_startDelayOnTrigger", Some(GOES)),
                    ],
                ),
                (LATER, true, vec![holds_nothing()]),
                (GOES, true, vec![component(DESTROY_GDE_TYPE, 0, Vec::new())]),
            ]);
            let waiting = brings_hound.then(|| waits(LATER)).into_iter().collect();
            let mut script = script_with(&root, waiting);
            let spawner = script.entities.iter_mut().find(|own| own.id == LATER);
            spawner.expect("entity").variant = Some(VitalsVariant {
                vitals_id: HOUND.to_owned(),
                level: HOUND_LEVEL,
                ..VitalsVariant::default()
            });
            let spawners = [brings(LATER, &[0.0])];
            let mut signals = read(&root, &script, &TimelineAssets::default(), &spawners);
            assert!(signals.broken.gone_ms.is_some());
            keep_acting(&mut signals);
            signals.broken
        };
        let deeds = dies(true);
        assert_eq!(deeds.gone_ms, None);
        let [hound] = deeds.spawns.as_slice() else {
            panic!("one hound: {deeds:?}");
        };
        assert_eq!(hound.at_ms, whole_ms(DELAY_S));
        let row = SpawnRow {
            vitals_id: lowercase_crc32(HOUND),
            category_id: 0,
            level: HOUND_LEVEL,
        };
        assert_eq!(hound.row, Some(row));
        assert!(dies(false).is_empty());
    }

    /// `isabella_lair_phase2`: `ActivateInteract` turns on her interact, which is off in the slice.
    /// as she is emptied it goes off again and a spawner brings the mark of her end. a creature
    /// whose interact is on from the start is gathered as a corpse, by its prefab
    #[test]
    fn a_creature_keeps_the_gather_that_a_trigger_opens() {
        const DEPLETED: u64 = 6;
        const COMPONENT: u32 = 29;
        /// where the state is among the entities, and the name in an entity
        const STATE_AT: usize = 2;
        const NAME_AT: usize = 1;
        let read = |on_from_start: bool, by_death: bool| {
            let opener = if by_death {
                component(VITALS, 1, vec![triggers("m_onDeathEvent", GOES)])
            } else {
                named("ActivateInteract", &[(NOW, ACTIVATE)])
            };
            let send = |to: u64, kind: u32| {
                element(
                    "m_onStateEnterEvent",
                    &[],
                    vec![
                        element(
                            "m_entityRef",
                            &[],
                            vec![element("id", &to.to_be_bytes(), Vec::new())],
                        ),
                        element("m_type", &kind.to_be_bytes(), Vec::new()),
                        element("m_applyRecursively", &[1], Vec::new()),
                        element("m_localPlayerOnly", &[0], Vec::new()),
                    ],
                )
            };
            let mut state_class = [0; GUID_LEN];
            state_class[..4].copy_from_slice(&STATE_EVENTS.to_be_bytes());
            let reroute = element(
                "m_events",
                &[],
                vec![send(NOW, DEACTIVATE), send(LATER, ACTIVATE)],
            );
            let mut root = slice_of(vec![
                (
                    ROOT,
                    true,
                    vec![opener, component(GATHERABLE_CONTROLLER, 5, Vec::new())],
                ),
                (
                    NOW,
                    on_from_start,
                    vec![component(INTERACT, COMPONENT, Vec::new())],
                ),
                (
                    DEPLETED,
                    true,
                    vec![component(state_class, 0, vec![send(GOES, TRIGGER)])],
                ),
                (
                    GOES,
                    false,
                    vec![component([9; GUID_LEN], 0, vec![reroute])],
                ),
                (LATER, false, vec![holds_nothing()]),
            ]);
            let entities = &mut root.children[0].children[0].children[0].children;
            entities[STATE_AT].children[NAME_AT] = element("Name", b"Depleted", Vec::new());
            let comes = Spawner {
                on_initialize: true,
                ..Spawner::default()
            };
            let script = script_with(&root, vec![(LATER, comes)]);
            let spawners = [brings(LATER, &[0.0])];
            let own = (&spawners[..], &Aliases::new());
            let assets = TimelineAssets::default();
            let mut signals = read_as(&root, &script, &assets, own, Reads::Death);
            keep_acting(&mut signals);
            signals
        };
        let her = read(false, false);
        let opens = SignalInteract {
            entity: NOW,
            component: u64::from(COMPONENT),
        };
        assert_eq!(her.opens, Some(opens));
        let turn = |on: bool| SignalTurn {
            entity: NOW,
            at_ms: 0,
            on,
        };
        assert_eq!(her.named[0].deeds.turns, [turn(true)]);
        assert_eq!(her.gathered.turns, [turn(false)]);
        assert_eq!(her.gathered.spawns.len(), 1);

        // `abominable_liang_msq`: his death turns the interact on
        for other in [read(true, false), read(false, true)] {
            assert_eq!(other.opens, None);
            assert!(other.gathered.is_empty());
        }
    }

    /// `enc_quest_yonasboss01`: `YonasLocationStart` brings the trap at once and the shield after
    /// the delay (8 of 8 in retail)
    #[test]
    fn a_signal_brings_one_slice_at_once_and_one_after_its_delay() {
        let root = slice_of(vec![
            (
                ROOT,
                true,
                vec![
                    named("YonasLocationStart", &[(NOW, TRIGGER), (ROOT, TRIGGER)]),
                    delay(9, "m_startDelayOnTrigger", Some(LATER)),
                ],
            ),
            (NOW, true, vec![holds_nothing()]),
            (LATER, true, vec![holds_nothing()]),
        ]);
        let script = script_with(&root, vec![waits(NOW), waits(LATER)]);
        let spawners = [brings(NOW, &[2.0]), brings(LATER, &[3.0])];
        let signals = read(&root, &script, &TimelineAssets::default(), &spawners);
        let [signal] = signals.named.as_slice() else {
            panic!("one trigger: {signals:?}");
        };
        assert_eq!((signal.child, signal.component), (0, TRIGGER_ID));
        let out: Vec<_> = signal
            .deeds
            .spawns
            .iter()
            .map(|spawn| (spawn.at_ms, spawn.count, spawn.places[0].at, spawn.lap))
            .collect();
        assert_eq!(
            out,
            [
                (0, 1, [2.0, 0.0, 0.0], None),
                (whole_ms(DELAY_S), 1, [3.0, 0.0, 0.0], None),
            ]
        );
        let timer = SignalTimer {
            component: 9,
            at_ms: 0,
            runs_s: DELAY_S,
        };
        assert_eq!(signal.deeds.timers, [timer]);
        assert_eq!(signal.deeds.gone_ms, None);
        assert!(signals.loads.is_empty(), "a spawner that waits stays shut");
        let of_root = SignalsBySlice::from([(String::new(), signals)]);
        assert_eq!(brought_out(&of_root), BTreeSet::from([TRAP.to_owned()]));
    }

    /// `evil_knight_fire_champion_magmaball_spawner`: the clips of a timeline that goes round bring
    /// a ball each round, until the untrigger stops it
    #[test]
    fn a_timeline_that_goes_round_brings_its_slices_each_round() {
        const COMPONENT: u32 = 6;
        let (timeline, layers) = looped(COMPONENT, NOW);
        let root = slice_of(vec![
            (
                ROOT,
                true,
                vec![
                    named("StartSpawning", &[(ROOT, TRIGGER)]),
                    named("StopSpawning", &[(ROOT, UNTRIGGER)]),
                    timeline,
                ],
            ),
            (NOW, true, vec![holds_nothing()]),
        ]);
        let script = script_with(&root, vec![waits(NOW)]);
        let assets = TimelineAssets {
            layers,
            ..TimelineAssets::default()
        };
        let signals = read(&root, &script, &assets, &[brings(NOW, &[1.0])]);
        let [start, stop] = signals.named.as_slice() else {
            panic!("two triggers: {signals:?}");
        };
        let lap = SignalLap {
            component: u64::from(COMPONENT),
            every_ms: whole_ms(LAP_S),
        };
        let out: Vec<_> = start
            .deeds
            .spawns
            .iter()
            .map(|own| (own.at_ms, own.lap))
            .collect();
        assert_eq!(out, [(whole_ms(CLIP_S), Some(lap))]);
        let plays = SignalTimeline {
            component: u64::from(COMPONENT),
            at_ms: 0,
            length_s: LAP_S,
            loops: true,
        };
        assert_eq!(start.deeds.timelines, [plays]);
        let stops = SignalStop {
            component: u64::from(COMPONENT),
            at_ms: 0,
            place: StopPlace::Here,
        };
        assert_eq!(stop.deeds.stops, [stops]);
        assert!(stop.deeds.spawns.is_empty());
    }

    /// `ice_torso_boss_shatter_target`: an area spawner keeps `m_liveCount` things on its places
    #[test]
    fn an_area_spawner_brings_as_many_as_it_keeps() {
        let root = slice_of(vec![
            (ROOT, true, vec![named("Drop", &[(NOW, TRIGGER)])]),
            (NOW, true, vec![holds_nothing()]),
        ]);
        let mut script = script_with(&root, vec![waits(NOW)]);
        let mut count = |live_count| {
            let own = script.entities.iter_mut().find(|own| own.id == NOW);
            own.expect("entity").rules = Some(SpawnerRules {
                kind: SpawnerKind::Area,
                live_count,
                respawn_s: [0.0; 2],
                spawn_on_enable: false,
                respawn_after_death: false,
                maintain_population: false,
            });
            let spawners = [brings(NOW, &[-3.0, 0.0, 3.0])];
            let signals = read(&root, &script, &TimelineAssets::default(), &spawners);
            signals.named[0].deeds.spawns[0].count
        };
        assert_eq!(count(2), 2);
        assert_eq!(count(5), 3, "no more than it has places");
    }

    /// `corruptedleviathan_eyeball`: what the death event of its vitals sends is what a hit that
    /// breaks it does
    #[test]
    fn a_death_event_is_what_a_break_does() {
        let root = slice_of(vec![
            (
                ROOT,
                true,
                vec![component(
                    VITALS,
                    1,
                    vec![triggers("m_onDeathEvent", LATER)],
                )],
            ),
            (LATER, true, vec![delay(8, "m_startDelayOnTrigger", None)]),
        ]);
        let script = slice_script(&root).expect("script");
        let signals = read(&root, &script, &TimelineAssets::default(), &[]);
        let timer = SignalTimer {
            component: 8,
            at_ms: 0,
            runs_s: DELAY_S,
        };
        assert_eq!(signals.broken.timers, [timer]);
        assert!(signals.loads.is_empty(), "not before it breaks");
    }

    /// `open_world_mammoth_earth_root`: as its volume hurts a predator, the mammoth, the slice goes
    #[test]
    fn a_hit_volume_that_hurts_somebody_ends_its_slice() {
        let hits = component(
            DAMAGE_VOLUME,
            1,
            vec![triggers("m_onDamageDamageable", GOES)],
        );
        let root = slice_of(vec![
            (ROOT, true, vec![holds_nothing()]),
            (VOLUME, true, vec![hits]),
            (GOES, true, vec![component(DESTROY_GDE_TYPE, 3, Vec::new())]),
        ]);
        let mut script = slice_script(&root).expect("script");
        for own in &mut script.entities {
            if own.id == VOLUME {
                own.detects = true;
                own.detection_filter = "OnlyPredatorTarget".to_owned();
                own.shape = Some(Geometry::Sphere { radius: RADIUS_M });
            }
        }
        let signals = read(&root, &script, &TimelineAssets::default(), &[]);
        let [watch] = signals.watches.as_slice() else {
            panic!("one watch: {signals:?}");
        };
        assert_eq!((watch.entity, watch.on_exit), (VOLUME, false));
        assert_eq!(watch.hits, PulseTargets::Mobs("Predator".to_owned()));
        assert_eq!(watch.deeds.gone_ms, Some(0));
        assert_eq!(signals.loads.gone_ms, None, "not before it hurts");
    }

    /// `yonascave_orb_interact`: it goes as a player steps out, once its volume is on. a watch that
    /// nothing turns on is left out
    #[test]
    fn a_step_out_ends_the_slice_once_the_watch_is_on() {
        let entry = element("element", &[], vec![triggers("m_event", GOES)]);
        let watched = element("id", &VOLUME.to_be_bytes(), Vec::new());
        let leaves = component(
            VOLUME_EVENTS,
            1,
            vec![
                element("m_detectionVolumeEntity", &[], vec![watched]),
                element("m_eventsOnExit", &[], vec![entry]),
            ],
        );
        let signals = |active: bool| {
            let root = slice_of(vec![
                (ROOT, active, vec![leaves.clone()]),
                (VOLUME, true, vec![holds_nothing()]),
                (GOES, true, vec![component(DESTROY_GDE_TYPE, 3, Vec::new())]),
            ]);
            let mut script = slice_script(&root).expect("script");
            for own in &mut script.entities {
                if own.id == VOLUME {
                    *own = ScriptEntity {
                        id: VOLUME,
                        detects: true,
                        detection_filter: "OnlyPlayerTarget".to_owned(),
                        shape: Some(Geometry::Sphere { radius: RADIUS_M }),
                        ..ScriptEntity::default()
                    };
                }
            }
            read(&root, &script, &TimelineAssets::default(), &[])
        };
        let on = signals(true);
        let [watch] = on.watches.as_slice() else {
            panic!("one watch: {on:?}");
        };
        assert!(watch.on_exit);
        assert_eq!(watch.hits, PulseTargets::Players);
        assert_eq!(watch.deeds.gone_ms, Some(0));
        let turn = SignalTurn {
            entity: ROOT,
            at_ms: 0,
            on: true,
        };
        assert_eq!(on.loads.turns, [turn]);
        assert!(signals(false).is_empty());
    }
}
