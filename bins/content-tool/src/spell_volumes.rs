// SPDX-License-Identifier: AGPL-3.0-or-later
//! the damage volumes of the spell slices ([`PulseVolume`]): when each comes on and goes off, its shape, and where its timelines move it.
//!
//! Observed (build 25810808): 98 slices of 103 spells hold volumes with a beat, 85 or more slices
//! volumes that hit one time. a delayed event or a clip of a
//! timeline turns a volume on and off ([`EventSlice::loads`]), and a clip of a timeline moves
//! its entity or one above it ([`nw_world::timeline_moves`]): the balls of
//! `evil_knight_fire_champion_worldboss_magmaball`, the beams of
//! `ion_lost_thorpe_hov_beamcontroller`, which turn 250 degrees in 10 s.
//!
//! Observed (retail, 45 of these spells): the slice goes when its `DestroyGDE` entity gets its
//! trigger, by a delayed event (`AnubianGuardian_Horus_Boss_Explosion` 1.0 s, 50 of 51) or by a
//! timeline (`AI_Mordred_Ritual` 7.4 to 7.5 s for a clip at 7.387 s).

use std::collections::{BTreeSet, HashMap};

use nw_content::generated::SpellData;
use nw_content::player_abilities::{
    PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume, SliceTouch,
};
use nw_content::player_attacks::ShapeKind;
use nw_formats::objectstream::Element;
use nw_formats::rigid::{
    Quat, Rigid, Vec3, cross, dot, length, lerp, quat_from_rows, quat_normalize, scale, sub,
};
use nw_formats::rnr::Affine;
use nw_world::camps::VITALS;
use nw_world::collision::Geometry;
use nw_world::dungeon_scripts::Detector;
use nw_world::effect_areas::{AreaPlay, AreaTurn, SliceArea, TriggerTurn};
use nw_world::level_script::timeline_asset_layers;
use nw_world::level_script::{
    ScriptEntity, SliceScript, TimelineLayer, Transform, VolumeDamage, slice_script,
};
use nw_world::timeline_moves::{MoveClip, moved_place, timeline_moves};

use crate::collision::detector_volume;
use crate::dungeon_scripts::{affine_of, shape_of_area};
use crate::gatherable_states::state_changes;
use crate::melee_shapes::MS_PER_SECOND;
use crate::slice_events::{
    ACTIVATE, DEACTIVATE, EventSlice, Happening, TRIGGER, Timed, timeline_path,
};
use crate::spell_slices::VITALS_ROW_FIELD;
use crate::tutorial_entities::entered;

/// the time between two poses of a volume that moves
const STEP_MS: u64 = 50;
/// how near two poses are one
const SAME_M: f32 = 1e-4;
const HALF: f32 = 0.5;
/// the collision filters (`default.collisionfilters`) that take players only
const PLAYER_FILTERS: [&str; 3] = ["OnlyPlayerTarget", "PlayerOnly", "DamageablePlayer"];
/// the filter that takes the ice around a player
const THING_FILTER: &str = "IceGauntlet_Entomb";
/// the filter that takes players and the mobs of [`DAMNED_CATEGORY`] (a burning powder barrel)
const DAMNED_FILTER: &str = "DamnedTarget";
const DAMNED_CATEGORY: &str = "Lost";
/// the filters that take the mobs of one category, and that category
const MOB_FILTERS: [(&str, &str); 7] = [
    ("AIAggroShareCast", "AI"),
    ("AICast", "AI"),
    ("AncientGuardianAggroCast", "AncientGuardian"),
    ("AngryEarthAggroShareCast", "AngryEarth"),
    ("CorruptedAggroShareCast", "Corrupted"),
    ("HercyneAggroShareCast", "Hercyne"),
    ("LostAggroShareCast", "Lost"),
];

/// the category of the mobs that a body with the collision filter `filter` counts among
pub(crate) fn mob_category(filter: &str) -> Option<&'static str> {
    let mut categories = MOB_FILTERS.iter().map(|(_, category)| *category);
    categories.find(|category| *category == filter)
}

/// the moves of the layers of a timeline, by the layer's id
type LayerMoves = Vec<([u8; 16], Vec<MoveClip>)>;

/// what the timeline assets of the spell slices hold, by path: the clips and the moves of each
/// layer
#[derive(Default)]
pub(crate) struct TimelineAssets {
    layers: HashMap<String, Vec<TimelineLayer>>,
    moves: HashMap<String, LayerMoves>,
}

impl TimelineAssets {
    /// takes the asset whose ObjectStream root is `root`; one with a broken clip time stays out
    pub(crate) fn take(&mut self, path: &str, root: &Element) {
        if let Ok(layers) = timeline_asset_layers(root) {
            self.layers.insert(path.to_owned(), layers);
            self.moves.insert(path.to_owned(), timeline_moves(root));
        }
    }
}

/// the paths of the timeline assets of the slice `root`
pub(crate) fn timeline_paths(root: &Element) -> BTreeSet<String> {
    nw_world::slice_components::slice_parts(root)
        .iter()
        .filter_map(timeline_path)
        .collect()
}

/// a layer that moves an entity: when its timeline starts, its clips, and the timeline's length
/// when it loops
struct Mover<'a> {
    entity: u64,
    starts_s: f32,
    clips: &'a [MoveClip],
    lap_s: Option<f32>,
}

/// a slice as it plays
struct Played<'a> {
    script: &'a SliceScript,
    happens: Vec<Timed>,
    movers: Vec<Mover<'a>>,
    removed_s: Option<f32>,
    /// the slice has a vitals row
    vitals: bool,
}

/// a damage volume of a slice
#[derive(Debug, Clone, PartialEq)]
pub struct SliceVolume {
    volume: PulseVolume,
    /// it hits with the damage row of its spell
    source_row: bool,
}

/// what the damage volumes of a spell slice do
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlicePulses {
    /// in slice order
    volumes: Vec<SliceVolume>,
    /// how long the slice stands by itself, ms
    life_ms: Option<u64>,
    /// one of its detection volumes takes players
    takes_players: bool,
    /// the volume that ends it as a player steps in
    touch: Option<TouchVolume>,
    /// what its volumes that leave a downed player be hit with
    sparing: Vec<SparingRow>,
}

/// the hit of a volume that does not end a player at death's door
#[derive(Debug, Clone, PartialEq)]
struct SparingRow {
    row: String,
    /// it hits with the damage row of its spell
    source_row: bool,
}

/// a volume of a slice that ends it as a player steps in
#[derive(Debug, Clone, PartialEq)]
struct TouchVolume {
    from_ms: u64,
    shape: PulseShape,
    path: PulsePath,
    /// the volumes that the touch turns on, their times from the touch
    volumes: Vec<SliceVolume>,
    gone_ms: u64,
}

impl SlicePulses {
    /// whether it has no damage volume
    pub(crate) fn is_empty(&self) -> bool {
        self.volumes.is_empty()
    }

    /// how long the slice stands by itself, ms; `None` for one without a damage volume too
    pub(crate) fn life_ms(&self) -> Option<u64> {
        self.life_ms.filter(|_| !self.is_empty())
    }

    /// the same, with or without a damage volume
    pub(crate) fn stands_ms(&self) -> Option<u64> {
        self.life_ms
    }

    /// what a player that steps into it sets off in a cast of the spell `row`
    pub(crate) fn touch(&self, row: &SpellData) -> Option<SliceTouch> {
        self.touch.as_ref().map(|own| SliceTouch {
            from_ms: own.from_ms,
            shape: own.shape.clone(),
            path: own.path.clone(),
            pulses: volumes_for(&own.volumes, row),
            gone_ms: own.gone_ms,
        })
    }

    /// its volumes in a cast of the spell `row`
    pub(crate) fn for_spell(&self, row: &SpellData) -> Vec<PulseVolume> {
        volumes_for(&self.volumes, row)
    }

    /// whether the hit of `own_row`, the damage row of its spell, leaves a downed player be.
    ///
    /// Observed (build 25810808): 65 spells have a volume with their own row and the flag; one
    /// (`AI_Naga_AngryEarth_MassiveAOE`) has a second one without it, which hits the forts
    pub(crate) fn spares_downed(&self, own_row: &str) -> bool {
        self.sparing
            .iter()
            .any(|own| own.source_row || own.row.eq_ignore_ascii_case(own_row))
    }

    /// whether the damage row of its spell hits nobody by itself: its volumes hit one time, and
    /// none takes players for the spell.
    ///
    /// Observed (retail, 7 recordings of `Isabella_Solo_Consume_Wave_1` to `_5`, whose own row
    /// `Consume_Multiple` goes to the cultists): one hit on the player for each wave that reached
    /// it, the `Stage_Transition_Pushback` of its volume.
    pub(crate) fn idles_own_row(&self) -> bool {
        let one_time = |own: &SliceVolume| own.volume.every_ms.is_none();
        !self.takes_players && self.volumes.iter().any(one_time)
    }
}

/// `volumes` in a cast of the spell `row`
fn volumes_for(volumes: &[SliceVolume], row: &SpellData) -> Vec<PulseVolume> {
    let alone = volumes.len() == 1;
    let own_row = row.damage_table_row.as_ref().filter(|own| !own.is_empty());
    volumes
        .iter()
        .filter_map(|own| {
            let source_row = own_row.filter(|_| own.source_row);
            let volume = PulseVolume {
                damage_row: source_row.unwrap_or(&own.volume.damage_row).clone(),
                ..own.volume.clone()
            };
            volume.for_spell(row, alone)
        })
        .collect()
}

/// what the damage volumes of the slice `root` do
pub(crate) fn slice_pulses(root: &Element, assets: &TimelineAssets) -> SlicePulses {
    let Ok(script) = slice_script(root) else {
        return SlicePulses::default();
    };
    let slice = EventSlice::new(root, &script, &assets.layers);
    let played = Played::of(&slice, &script, assets);
    let touches = |entity: &ScriptEntity| touch_of(&slice, &played, entity);
    let mut detectors = script.entities.iter().filter(|entity| entity.detects);
    SlicePulses {
        volumes: played.volumes(),
        life_ms: played.removed_s.map(whole_ms),
        takes_players: detectors.any(|entity| {
            let hits = targets_of(&entity.detection_filter);
            matches!(hits, PulseTargets::Players | PulseTargets::Foes) && touches(entity).is_none()
        }),
        touch: script.entities.iter().find_map(touches),
        sparing: script.entities.iter().flat_map(sparing_rows).collect(),
    }
}

/// when each of `areas`, the effect areas of the slice `root` (its `script`), is on and where it
/// goes: from the time that both its entity and its detection entity are on until one goes off;
/// `None` for one that nothing in the slice turns on.
///
/// Observed (build 25810808): the gas of Fulgoris is off as its slice comes and a delayed event
/// turns it on; 33 more areas of spells that take players are off as their slice comes
pub(crate) fn area_plays(
    root: &Element,
    script: &SliceScript,
    assets: &TimelineAssets,
    areas: &[SliceArea],
) -> Vec<Option<AreaPlay>> {
    let slice = EventSlice::new(root, script, &assets.layers);
    let played = Played::of(&slice, script, assets);
    let play = |area: &SliceArea| played.area_play(area.entity, area.detection_entity);
    areas.iter().map(play).collect()
}

/// what the changes of state and the named triggers of the gate slice `root` (its `script`) do to
/// `areas`, its effect areas that detect themselves; [`AreaTurn::area`] and [`TriggerTurn::area`]
/// are the place in `areas`
pub(crate) fn area_turns(
    root: &Element,
    script: &SliceScript,
    assets: &TimelineAssets,
    areas: &[SliceArea],
) -> (Vec<AreaTurn>, Vec<TriggerTurn>) {
    let slice = EventSlice::new(root, script, &assets.layers);
    let mut turns = Vec::new();
    for (from, to, happens) in state_changes(&slice) {
        let turned = turned_in(happens, areas).into_iter();
        turns.extend(turned.map(|(area, at_ms, on)| AreaTurn {
            from,
            to,
            area,
            at_ms,
            on,
        }));
    }
    let mut trigger_turns = Vec::new();
    for (trigger, happens) in slice.named_triggers() {
        let turned = turned_in(happens, areas).into_iter();
        trigger_turns.extend(turned.map(|(area, at_ms, on)| TriggerTurn {
            trigger: trigger.clone(),
            area,
            at_ms,
            on,
        }));
    }
    (turns, trigger_turns)
}

/// the `areas` that detect themselves and go on or off in `happens`: the place of each, when, ms,
/// and whether it goes on
fn turned_in(happens: Vec<Timed>, areas: &[SliceArea]) -> Vec<(usize, u64, bool)> {
    let mut turned = Vec::new();
    for (what, at_s) in happens {
        let Happening::Reached {
            entity,
            kind: kind @ (ACTIVATE | DEACTIVATE),
        } = what
        else {
            continue;
        };
        let own = areas.iter().enumerate();
        let own = own.filter(|(_, area)| [area.entity, area.detection_entity] == [entity; 2]);
        turned.extend(own.map(|(area, _)| (area, whole_ms(at_s), kind == ACTIVATE)));
    }
    turned
}

/// what the volumes of `entity` that leave a downed player be hit with
fn sparing_rows(entity: &ScriptEntity) -> impl Iterator<Item = SparingRow> + '_ {
    let bursts = entity.bursts.iter().map(|burst| &burst.damage);
    let pulse = entity.pulse.iter().map(|pulse| &pulse.damage);
    let hits = bursts
        .chain(pulse)
        .map(|hit| (hit.spares_downed, &hit.row, hit.source_row));
    let explosions = entity
        .explosions
        .iter()
        .map(|hit| (hit.spares_downed, &hit.row, false));
    hits.chain(explosions)
        .filter(|(spares_downed, ..)| *spares_downed)
        .map(|(_, row, source_row)| SparingRow {
            row: row.clone(),
            source_row,
        })
}

/// what the detection volume of `entity` in `slice`, which plays as `played`, sets off as a player
/// steps in; `None` for one that takes no player or does not end the slice
fn touch_of(
    slice: &EventSlice<'_>,
    played: &Played<'_>,
    entity: &ScriptEntity,
) -> Option<TouchVolume> {
    if !(entity.detects && PLAYER_FILTERS.contains(&entity.detection_filter.as_str())) {
        return None;
    }
    let parts = slice.entities.values().flat_map(|own| &own.parts);
    let enters = parts
        .filter_map(entered)
        .filter(|(volume, _)| *volume == entity.id);
    let happens: Vec<Timed> = enters
        .flat_map(|(_, sent)| sent)
        .flat_map(|event| slice.happens(event))
        .collect();
    let gone_s = removal_s(played.script, &happens)?;
    let (from_ms, until_ms) = played.on_ms(entity.id)?;
    let (shape, local) = shape_of(played.script, entity);
    let after = Played {
        script: played.script,
        happens,
        movers: Vec::new(),
        removed_s: Some(gone_s),
        vitals: played.vitals,
    };
    Some(TouchVolume {
        from_ms,
        shape,
        path: played.path(entity.id, &local, (from_ms, until_ms)),
        volumes: after.volumes(),
        gone_ms: whole_ms(gone_s),
    })
}

/// when the trigger of an entity that takes the slice away comes in `happens`
fn removal_s(script: &SliceScript, happens: &[Timed]) -> Option<f32> {
    first(happens, |entity, kind| {
        kind == TRIGGER && script.entity(entity).is_some_and(|own| own.destroys_slice)
    })
}

impl<'a> Played<'a> {
    fn of(slice: &EventSlice<'_>, script: &'a SliceScript, assets: &'a TimelineAssets) -> Self {
        let happens = slice.loads();
        let removed_s = removal_s(script, &happens);
        let mut movers = Vec::new();
        for (what, starts_s) in &happens {
            let Happening::Plays {
                entity,
                part,
                loops,
            } = what
            else {
                continue;
            };
            let path = slice.entities[entity].parts.get(*part);
            let Some(path) = path.and_then(timeline_path) else {
                continue;
            };
            let (Some(layers), Some(moves)) = (assets.layers.get(&path), assets.moves.get(&path))
            else {
                continue;
            };
            let clips = layers.iter().flat_map(|layer| &layer.clips);
            let length_s = clips.map(|clip| clip.end_s).fold(0.0, f32::max);
            let bound = script
                .entity(*entity)
                .map_or(&[][..], |own| own.timeline_layers.as_slice());
            movers.extend(bound.iter().flat_map(|(layer, moved)| {
                let clips = moves.iter().filter(move |(id, _)| id == layer);
                clips.map(move |(_, clips)| Mover {
                    entity: *moved,
                    starts_s: *starts_s,
                    clips,
                    lap_s: (*loops && length_s > 0.0).then_some(length_s),
                })
            }));
        }
        let mut parts = slice.entities.values().flat_map(|entity| &entity.parts);
        let vitals = parts.any(|part| {
            let row = (part.class == VITALS).then(|| part.text(VITALS_ROW_FIELD));
            row.flatten().is_some_and(|row| !row.is_empty())
        });
        Self {
            script,
            happens,
            movers,
            removed_s,
            vitals,
        }
    }

    /// its damage volumes, in slice order
    fn volumes(&self) -> Vec<SliceVolume> {
        let entities = self.script.entities.iter();
        entities
            .flat_map(|entity| {
                let beats = self.volume(entity).into_iter();
                beats.chain(self.bursts(entity))
            })
            .collect()
    }

    /// when the entity `id` comes on and goes off, ms; `None` for one that nothing turns on
    fn on_ms(&self, id: u64) -> Option<(u64, Option<u64>)> {
        let on_s = first(&self.happens, |entity, kind| {
            entity == id && kind == ACTIVATE
        })?;
        let off_s = self
            .happens
            .iter()
            .filter(|(_, at_s)| *at_s > on_s)
            .filter(|(what, _)| {
                *what
                    == Happening::Reached {
                        entity: id,
                        kind: DEACTIVATE,
                    }
            })
            .map(|(_, at_s)| *at_s)
            .min_by(f32::total_cmp);
        let until_s = [off_s, self.removed_s]
            .into_iter()
            .flatten()
            .reduce(f32::min);
        until_s
            .is_none_or(|until_s| until_s > on_s)
            .then(|| (whole_ms(on_s), until_s.map(whole_ms)))
    }

    /// how the area of `entity` that detects with `detection_entity` plays ([`area_plays`])
    fn area_play(&self, entity: u64, detection_entity: u64) -> Option<AreaPlay> {
        let (from_ms, until_ms) = self.on_ms(entity)?;
        let (seen_ms, unseen_ms) = self.on_ms(detection_entity)?;
        let from_ms = from_ms.max(seen_ms);
        let until_ms = until_ms.into_iter().chain(unseen_ms).min();
        if until_ms.is_some_and(|until_ms| until_ms <= from_ms) {
            return None;
        }
        let path = self.path(detection_entity, &Rigid::IDENTITY, (from_ms, until_ms));
        Some(AreaPlay {
            from_ms,
            until_ms,
            path: Some(path).filter(|path| path.step_ms > 0),
        })
    }

    /// the volume of `entity`; `None` for one with no beat, or that nothing of the slice turns on
    fn volume(&self, entity: &ScriptEntity) -> Option<SliceVolume> {
        let pulse = entity.pulse.as_ref()?;
        let on_ms = self.on_ms(entity.id)?;
        let (shape, local) = shape_of(self.script, entity);
        let place = (entity.id, &local);
        let volume = PulseVolume {
            every_ms: Some(whole_ms(pulse.rate_s)),
            hits: targets_of(&entity.detection_filter),
            needs_sight: pulse.stops.walls,
            unblockable: !pulse.stops.blocks,
            ..self.of_damage(&pulse.damage, shape, place, on_ms)
        };
        Some(SliceVolume {
            volume,
            source_row: pulse.damage.source_row,
        })
    }

    /// the volumes of `entity` that hit one time, each as often as something turns it on or
    /// triggers it before the slice goes
    fn bursts<'b>(&'b self, entity: &'b ScriptEntity) -> impl Iterator<Item = SliceVolume> + 'b {
        let times = |on_trigger_only: bool| -> BTreeSet<u64> {
            let fires = |what: &Happening| {
                matches!(what, Happening::Reached { entity: id, kind } if *id == entity.id
                    && (*kind == TRIGGER || (*kind == ACTIVATE && !on_trigger_only)))
            };
            self.happens
                .iter()
                .filter(|(what, _)| fires(what))
                .filter(|(_, at_s)| self.removed_s.is_none_or(|removed_s| *at_s <= removed_s))
                .map(|(_, at_s)| whole_ms(*at_s))
                .collect()
        };
        entity.bursts.iter().flat_map(move |burst| {
            let own = burst.shape.as_ref();
            let own = own.and_then(|shape| solid_of(&detector_volume(shape, [0.0; 3], &HERE)?));
            let (shape, local) = own.map_or_else(
                || shape_of(self.script, entity),
                |(solid, place)| (PulseShape::Solid(solid), place),
            );
            let times = times(burst.on_trigger_only).into_iter();
            let targets = targets_of(&burst.filter);
            let targets = [Some(targets), also_taken(&burst.filter)];
            let hits = times.flat_map(move |at_ms| {
                let targets = targets.clone().into_iter().flatten();
                targets.map(move |hits| (at_ms, hits))
            });
            hits.map(move |(at_ms, hits)| SliceVolume {
                source_row: burst.damage.source_row,
                volume: PulseVolume {
                    hits,
                    needs_sight: burst.stops.walls,
                    unblockable: !burst.stops.blocks,
                    ..self.of_damage(
                        &burst.damage,
                        shape.clone(),
                        (entity.id, &local),
                        (at_ms, Some(at_ms)),
                    )
                },
            })
        })
    }

    /// a volume that hits with `damage` in `shape`, `local` in the entity `id`, in the time from
    /// `from_ms` to `until_ms`
    fn of_damage(
        &self,
        damage: &VolumeDamage,
        shape: PulseShape,
        (id, local): (u64, &Rigid),
        (from_ms, until_ms): (u64, Option<u64>),
    ) -> PulseVolume {
        PulseVolume {
            every_ms: None,
            damage_table: (!damage.table.is_empty()).then(|| damage.table.clone()),
            damage_row: damage.row.clone(),
            base: self.base_of(damage),
            from_ms,
            until_ms,
            hits: PulseTargets::Players,
            needs_sight: false,
            unblockable: false,
            spares_downed: damage.spares_downed,
            shape,
            path: self.path(id, local, (from_ms, until_ms)),
        }
    }

    /// whose base damage a volume with `damage` hits with
    fn base_of(&self, damage: &VolumeDamage) -> PulseBase {
        if damage.vitals_base && self.vitals {
            PulseBase::Vitals
        } else if damage.source_base {
            PulseBase::Caster
        } else {
            PulseBase::Fixed(damage.base_damage)
        }
    }

    /// the movers of `entity` and of those above it
    fn moves_of(&self, entity: u64) -> impl Iterator<Item = &Mover<'a>> {
        self.movers
            .iter()
            .filter(move |mover| self.script.is_under(entity, mover.entity))
    }

    /// where the entity `id` is in its slice, `at_s` after the slice starts
    fn place(&self, id: u64, at_s: f32) -> Transform {
        if self.moves_of(id).next().is_none() {
            return self.script.placement_of(id);
        }
        let Some(entity) = self.script.entity(id) else {
            return Transform::default();
        };
        let movers = self.movers.iter();
        let own = movers
            .filter(|mover| mover.entity == id && mover.starts_s <= at_s)
            .fold(entity.local, |place, mover| {
                let into_s = at_s - mover.starts_s;
                let into_s = mover.lap_s.map_or(into_s, |lap_s| into_s % lap_s);
                moved_place(&place, mover.clips, into_s)
            });
        match entity.parent {
            Some(parent) => self.place(parent, at_s).then(&own),
            None => own,
        }
    }

    /// the way of a volume on the entity `id`, which is on from `from_ms` to `until_ms` and has its
    /// shape at `local` in it
    fn path(&self, id: u64, local: &Rigid, (from_ms, until_ms): (u64, Option<u64>)) -> PulsePath {
        let pose = |at_ms: u64| {
            // times of seconds
            #[allow(clippy::cast_precision_loss)]
            let at_s = (at_ms as f64 / MS_PER_SECOND) as f32;
            rigid_of(&affine_of(&self.place(id, at_s))).then_local(local)
        };
        // the end of its last move that does not come again, and the lap of the one that does
        let once_ms = self
            .moves_of(id)
            .filter(|mover| mover.lap_s.is_none())
            .flat_map(|mover| mover.clips.iter().map(|clip| mover.starts_s + clip.end_s))
            .fold(0.0, f32::max);
        let once_ms = whole_ms(once_ms).max(from_ms);
        let lap_ms = self
            .moves_of(id)
            .filter_map(|mover| mover.lap_s)
            .reduce(f32::max)
            .map(whole_ms);
        let ends_ms = once_ms + lap_ms.unwrap_or_default();
        let ends_ms = until_ms.map_or(ends_ms, |until_ms| ends_ms.min(until_ms));
        let steps = (ends_ms - from_ms).div_ceil(STEP_MS);
        let poses: Vec<Rigid> = (0..=steps)
            .map(|step| pose(from_ms + step * STEP_MS))
            .collect();
        let stands = |pose: &Rigid| {
            length(sub(pose.translation, poses[0].translation)) < SAME_M
                && (0..4).all(|part| (pose.rotation[part] - poses[0].rotation[part]).abs() < SAME_M)
        };
        if poses.iter().all(stands) {
            return PulsePath {
                step_ms: 0,
                poses: poses[..1].to_vec(),
                lap_from: None,
            };
        }
        let goes_on = until_ms.is_none_or(|until_ms| until_ms > ends_ms);
        PulsePath {
            step_ms: STEP_MS,
            poses,
            lap_from: lap_ms
                .filter(|_| goes_on)
                .and_then(|_| u32::try_from((once_ms - from_ms).div_ceil(STEP_MS)).ok()),
        }
    }
}

/// when the first event of `happens` for which `wanted` holds (its entity and kind) comes
fn first(happens: &[Timed], wanted: impl Fn(u64, u32) -> bool) -> Option<f32> {
    happens
        .iter()
        .filter(|(what, _)| {
            matches!(what, Happening::Reached { entity, kind } if wanted(*entity, *kind))
        })
        .map(|(_, at_s)| *at_s)
        .min_by(f32::total_cmp)
}

/// a time of the slice in whole ms
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a slice's times are seconds"
)]
fn whole_ms(at_s: f32) -> u64 {
    (f64::from(at_s) * MS_PER_SECOND).round() as u64
}

/// who the collision filter `filter` takes
fn targets_of(filter: &str) -> PulseTargets {
    if let Some((_, category)) = MOB_FILTERS.iter().find(|(name, _)| *name == filter) {
        PulseTargets::Mobs((*category).to_owned())
    } else if filter.is_empty() || PLAYER_FILTERS.contains(&filter) {
        PulseTargets::Players
    } else if filter == THING_FILTER {
        PulseTargets::Things
    } else {
        PulseTargets::Foes
    }
}

/// the mobs that the collision filter `filter` takes with the players
fn also_taken(filter: &str) -> Option<PulseTargets> {
    (filter == DAMNED_FILTER).then(|| PulseTargets::Mobs(DAMNED_CATEGORY.to_owned()))
}

/// the place of an entity in itself
const HERE: Affine = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// the shape of the volume of `entity`, and where it is in it, by the rules of the effect areas
/// ([`shape_of_area`]).
///
/// Observed (client): a volume with a beat takes the targets that its detection volume tells it of
/// (`FUN_1467e4c10` as one enters, `FUN_1467e76a0` as one leaves) and has no shape of its own.
/// Observed (build 25810808): of 210 of them 1 has the exact flag and 5, all upright balls, ignore
/// the height; each shape entity that one names is the entity itself. Only the kinds of shape
/// with a proof take the box around them ([`PulseShape::Boxed`])
fn shape_of(script: &SliceScript, entity: &ScriptEntity) -> (PulseShape, Rigid) {
    let spells = (PulseShape::OfItsSpell, Rigid::IDENTITY);
    let Some((detector, boxed)) = shape_of_area(script, entity, |_| HERE) else {
        return spells;
    };
    let named = entity
        .detection_shape_entity
        .and_then(|id| script.entity(id));
    let prism = named
        .and_then(|named| named.prism.as_ref())
        .or(entity.prism.as_ref());
    let solid = solid_of(&detector).map(|(solid, place)| (PulseShape::Solid(solid), place));
    let Some((shape, place)) = solid.or_else(|| {
        let shape = PulseShape::Prism {
            corners: prism?.corners.clone(),
            height_m: prism?.height,
        };
        Some((shape, Rigid::IDENTITY))
    }) else {
        return spells;
    };
    let boxes = matches!(
        shape,
        PulseShape::Prism { .. } | PulseShape::Solid(ShapeKind::Cylinder { .. })
    );
    if boxed && boxes {
        (PulseShape::Boxed(Box::new(shape)), place)
    } else {
        (shape, place)
    }
}

/// the turn from up to the unit vector `axis`
fn turn_from_up(axis: Vec3) -> Quat {
    const UP: Vec3 = [0.0, 0.0, 1.0];
    const TURNED: f32 = 1e-6;
    let cos = dot(UP, axis);
    if cos + 1.0 < TURNED {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let [x, y, z] = cross(UP, axis);
    quat_normalize([x, y, z, 1.0 + cos])
}

/// the solid of `detector` about its middle, and that middle's place; `None` for another shape
fn solid_of(detector: &Detector) -> Option<(ShapeKind, Rigid)> {
    let place = rigid_of(&detector.place);
    let along = |from: Vec3, to: Vec3| {
        let away = sub(to, from);
        let long = length(away);
        let axis = if long > 0.0 {
            scale(away, long.recip())
        } else {
            [0.0, 0.0, 1.0]
        };
        let middle = Rigid {
            rotation: turn_from_up(axis),
            translation: lerp(from, to, HALF),
        };
        (long * HALF, middle)
    };
    let (shape, middle) = match detector.shape {
        Geometry::Sphere { radius } => (ShapeKind::Sphere { radius_m: radius }, Rigid::IDENTITY),
        Geometry::Box { half_extents } => (
            ShapeKind::Box {
                half_extents_m: half_extents,
            },
            Rigid::IDENTITY,
        ),
        Geometry::Capsule { from, to, radius } => {
            let (half_height_m, middle) = along(from, to);
            let shape = ShapeKind::Capsule {
                radius_m: radius,
                half_height_m,
            };
            (shape, middle)
        }
        Geometry::Cylinder { from, to, radius } => {
            let (half_height_m, middle) = along(from, to);
            let shape = ShapeKind::Cylinder {
                radius_m: radius,
                half_height_m,
            };
            (shape, middle)
        }
        _ => return None,
    };
    Some((shape, place.then_local(&middle)))
}

/// the turn and the place of `place`, without its scale
pub(crate) fn rigid_of(place: &Affine) -> Rigid {
    let mut rows = [[0.0; 3]; 3];
    for column in 0..3 {
        let long = (0..3)
            .map(|row| place[row][column] * place[row][column])
            .sum::<f32>()
            .sqrt();
        for (row, out) in rows.iter_mut().enumerate() {
            out[column] = if long > 0.0 {
                place[row][column] / long
            } else {
                f32::from(u8::from(row == column))
            };
        }
    }
    Rigid {
        rotation: quat_from_rows(rows),
        translation: std::array::from_fn(|row| place[row][3]),
    }
}

#[cfg(test)]
mod tests {
    use nw_world::effect_areas::PrismOutline;
    use nw_world::level_script::{
        CLIP_END_NAME, CLIP_START_NAME, DamageBurst, DamagePulse, HitStops, TIMELINE_CLIPS_NAME,
        TIMELINE_LAYERS_NAME,
    };

    use nw_world::level_script::{DESTROY_GDE_TYPE, DETECTION_VOLUME_TYPE};

    use super::*;
    use crate::slice_events::tests::{DELAY_S, delay, triggers};
    use crate::slice_states::tests::{component, element, slice_of};
    use crate::tutorial_entities::VOLUME_EVENTS;

    const VOLUME: u64 = 1;
    const ARM: u64 = 2;
    const REMOVES: u64 = 3;
    const RADIUS_M: f32 = 4.0;

    fn damage() -> VolumeDamage {
        VolumeDamage {
            table: "Table".to_owned(),
            row: "Row".to_owned(),
            source_base: true,
            ..VolumeDamage::default()
        }
    }

    fn volume() -> ScriptEntity {
        ScriptEntity {
            id: VOLUME,
            parent: Some(ARM),
            local: Transform {
                translation: [0.0, 3.0, 0.0],
                ..Transform::default()
            },
            shape: Some(Geometry::Sphere { radius: RADIUS_M }),
            pulse: Some(DamagePulse {
                rate_s: 0.25,
                damage: damage(),
                stops: HitStops::default(),
            }),
            ..ScriptEntity::default()
        }
    }

    fn script() -> SliceScript {
        SliceScript {
            entities: vec![
                volume(),
                ScriptEntity {
                    id: ARM,
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: REMOVES,
                    destroys_slice: true,
                    ..ScriptEntity::default()
                },
            ],
        }
    }

    /// as `ai_mammoth_permafrost_ball`: the touch starts a timer, and its end takes the slice away.
    /// the list that watches the volume may lie in another entity, as in
    /// `ice_commander_projectileattack_wave`
    #[test]
    fn a_volume_that_ends_its_slice_as_a_player_steps_in_is_a_touch() {
        let entry = element("element", &[], vec![triggers("m_event", ARM)]);
        let watched = element("id", &VOLUME.to_be_bytes(), Vec::new());
        let enters = component(
            VOLUME_EVENTS,
            1,
            vec![
                element("m_detectionVolumeEntity", &[], vec![watched]),
                element("m_eventsOnEnter", &[], vec![entry]),
            ],
        );
        let root = slice_of(vec![
            (
                VOLUME,
                true,
                vec![component(DETECTION_VOLUME_TYPE, 4, Vec::new())],
            ),
            (
                ARM,
                true,
                vec![enters, delay(2, "m_startDelayOnTrigger", Some(REMOVES))],
            ),
            (
                REMOVES,
                true,
                vec![component(DESTROY_GDE_TYPE, 3, Vec::new())],
            ),
        ]);
        let script = slice_script(&root).expect("script");
        let assets = TimelineAssets::default();
        let slice = EventSlice::new(&root, &script, &assets.layers);
        let played = Played::of(&slice, &script, &assets);
        assert_eq!(played.removed_s, None, "it stands until then");
        let touch = |filter: &str| {
            let own = ScriptEntity {
                id: VOLUME,
                detects: true,
                detection_filter: filter.to_owned(),
                shape: Some(Geometry::Sphere { radius: RADIUS_M }),
                ..ScriptEntity::default()
            };
            touch_of(&slice, &played, &own)
        };
        let own = touch(PLAYER_FILTERS[0]).expect("a touch");
        assert_eq!((own.from_ms, own.gone_ms), (0, whole_ms(DELAY_S)));
        assert_eq!(
            own.shape,
            PulseShape::Solid(ShapeKind::Sphere { radius_m: RADIUS_M })
        );
        assert_eq!(touch("AICast"), None, "no player");
    }

    const fn reached(kind: u32) -> Happening {
        Happening::Reached {
            entity: VOLUME,
            kind,
        }
    }

    fn played<'a>(
        script: &'a SliceScript,
        happens: Vec<Timed>,
        movers: Vec<Mover<'a>>,
        removed_s: Option<f32>,
    ) -> Option<PulseVolume> {
        let played = Played {
            script,
            happens,
            movers,
            removed_s,
            vitals: false,
        };
        Some(played.volume(&script.entities[0])?.volume)
    }

    #[test]
    fn a_volume_is_on_between_its_events_and_goes_with_its_slice() {
        let script = script();
        let on = (reached(ACTIVATE), 1.5);
        let times = |happens: Vec<Timed>, removed_s| {
            played(&script, happens, Vec::new(), removed_s)
                .map(|volume| (volume.from_ms, volume.until_ms))
        };
        assert_eq!(times(Vec::new(), None), None, "nothing turns it on");
        assert_eq!(times(vec![on], None), Some((1_500, None)));
        let switched = vec![on, (reached(DEACTIVATE), 2.0)];
        assert_eq!(times(switched.clone(), None), Some((1_500, Some(2_000))));
        assert_eq!(times(switched, Some(1.75)), Some((1_500, Some(1_750))));
        assert_eq!(times(vec![on], Some(1.0)), None, "its slice is gone");
    }

    #[test]
    fn a_volume_has_its_row_and_its_shape() {
        let script = script();
        let on = vec![(reached(ACTIVATE), 0.0)];
        let volume = played(&script, on, Vec::new(), None).expect("a volume");
        assert_eq!(volume.every_ms, Some(250));
        assert_eq!(volume.damage_table.as_deref(), Some("Table"));
        assert_eq!(volume.damage_row, "Row");
        let sphere = ShapeKind::Sphere { radius_m: RADIUS_M };
        assert_eq!(volume.shape, PulseShape::Solid(sphere));
        let [pose] = volume.path.poses[..] else {
            panic!("it stands: {:?}", volume.path);
        };
        assert!(length(sub(pose.translation, [0.0, 3.0, 0.0])) < SAME_M);
        let (shape, _) = shape_of(&script, &ScriptEntity::default());
        assert_eq!(shape, PulseShape::OfItsSpell);
    }

    /// `undead_gravedigger_siphon` names its own prism and has no exact flag, `LavaSpawn_Hit`
    /// ignores the height
    #[test]
    fn a_volume_takes_its_targets_by_the_rules_of_the_areas() {
        const HEIGHT_M: f32 = 3.0;
        const FAR_UP_M: f32 = 100.0;
        let corners = vec![[-0.5, 0.0], [0.5, 0.0], [0.0, 1.0]];
        let wedge = ScriptEntity {
            id: VOLUME,
            detects: true,
            detection_shape_entity: Some(VOLUME),
            prism: Some(PrismOutline {
                corners: corners.clone(),
                height: HEIGHT_M,
            }),
            ..ScriptEntity::default()
        };
        let shape = |entity: ScriptEntity| {
            let script = SliceScript {
                entities: vec![entity],
            };
            shape_of(&script, &script.entities[0]).0
        };
        let prism = PulseShape::Prism {
            corners,
            height_m: HEIGHT_M,
        };
        let exact = ScriptEntity {
            detects_exact_shape: true,
            ..wedge.clone()
        };
        assert_eq!(shape(exact), prism);
        assert_eq!(shape(wedge), PulseShape::Boxed(Box::new(prism)));
        let ball = ScriptEntity {
            detects: true,
            shape: Some(Geometry::Sphere { radius: RADIUS_M }),
            ..ScriptEntity::default()
        };
        let any_height = ScriptEntity {
            detects_any_height: true,
            ..ball.clone()
        };
        let own = PulseShape::Solid(ShapeKind::Sphere { radius_m: RADIUS_M });
        assert_eq!(shape(ball), own, "a ball stays one");
        let of = |shape: Geometry| ScriptEntity {
            detects: true,
            shape: Some(shape),
            ..ScriptEntity::default()
        };
        let (from, to, radius) = ([0.0; 3], [0.0, 0.0, HEIGHT_M], RADIUS_M);
        let pillar = shape(of(Geometry::Cylinder { from, to, radius }));
        assert!(matches!(pillar, PulseShape::Boxed(_)));
        // no recording shows the box around a beam
        let beam = shape(of(Geometry::Capsule { from, to, radius }));
        assert!(matches!(beam, PulseShape::Solid(ShapeKind::Capsule { .. })));
        let half_extents = [HEIGHT_M, RADIUS_M, RADIUS_M];
        let wall = shape(of(Geometry::Box { half_extents }));
        assert!(matches!(wall, PulseShape::Solid(ShapeKind::Box { .. })));
        let PulseShape::Solid(ShapeKind::Cylinder {
            radius_m,
            half_height_m,
        }) = shape(any_height)
        else {
            panic!("no upright column");
        };
        assert!((radius_m - RADIUS_M).abs() < SAME_M && half_height_m > FAR_UP_M);
    }

    /// `naga_angryearth_massiveaoe`: its volume hits one time, as its timeline turns it on
    #[test]
    fn a_volume_without_a_beat_hits_as_often_as_it_comes_on() {
        let script = SliceScript {
            entities: vec![ScriptEntity {
                pulse: None,
                parent: None,
                bursts: vec![DamageBurst {
                    damage: damage(),
                    shape: None,
                    filter: "AncientGuardianAggroCast".to_owned(),
                    stops: HitStops {
                        walls: true,
                        blocks: false,
                    },
                    on_trigger_only: false,
                }],
                ..volume()
            }],
        };
        let times = |happens: Vec<Timed>, removed_s| {
            let played = Played {
                script: &script,
                happens,
                movers: Vec::new(),
                removed_s,
                vitals: false,
            };
            let all = played.bursts(&script.entities[0]);
            all.map(|own| {
                let volume = own.volume;
                assert_eq!(volume.every_ms, None);
                assert!(volume.needs_sight && volume.unblockable);
                let guardians = PulseTargets::Mobs("AncientGuardian".to_owned());
                assert_eq!(volume.hits, guardians);
                volume.from_ms
            })
            .collect::<Vec<_>>()
        };
        let on = (reached(ACTIVATE), 7.0);
        assert_eq!(times(Vec::new(), None), [0_u64; 0]);
        assert_eq!(times(vec![on], Some(8.0)), [7_000]);
        assert_eq!(times(vec![on], Some(6.0)), [0_u64; 0], "its slice is gone");
        assert_eq!(
            times(vec![on, (reached(TRIGGER), 7.5)], None),
            [7_000, 7_500]
        );
    }

    /// `AI_Evil_Knight_Flamekeeper_Lava_Flow` casts the slice of `AI_EvilKnight_Ice_Spikes`, whose
    /// last spike alone has a row that stays; the wave of Isabella hits by its volume alone
    #[test]
    fn a_volume_takes_the_row_of_its_spell_and_a_wave_only_its_own() {
        let row = |own: Option<&str>| -> SpellData {
            serde_json::from_value(serde_json::json!({
                "spell_id": "Spell", "damage_table_row": own,
            }))
            .expect("row")
        };
        let on = vec![(reached(ACTIVATE), 1.0)];
        let volume = PulseVolume {
            every_ms: None,
            ..played(&script(), on, Vec::new(), None).expect("a volume")
        };
        let slice = |takes_players: bool| SlicePulses {
            volumes: [true, false]
                .map(|source_row| SliceVolume {
                    volume: volume.clone(),
                    source_row,
                })
                .to_vec(),
            life_ms: None,
            takes_players,
            touch: None,
            sparing: Vec::new(),
        };
        let rows = |own: Option<&str>| {
            let volumes = slice(false).for_spell(&row(own)).into_iter();
            volumes.map(|volume| volume.damage_row).collect::<Vec<_>>()
        };
        assert_eq!(rows(Some("Spell_Lava_Flow")), ["Spell_Lava_Flow", "Row"]);
        assert_eq!(rows(None), ["Row", "Row"]);
        assert!(slice(false).idles_own_row());
        assert!(!slice(true).idles_own_row());
        assert!(!SlicePulses::default().idles_own_row());
    }

    /// `AI_IoN_Lost_Thorpe_DomainOverlord_Puddle` asks for the damage of vitals that its slice does
    /// not have, and hits with its own 10,000
    #[test]
    fn a_volume_without_vitals_hits_with_its_own_base_damage() {
        const PUDDLE: u32 = 10_000;
        let script = script();
        let base = |vitals, (vitals_base, source_base)| {
            let played = Played {
                script: &script,
                happens: Vec::new(),
                movers: Vec::new(),
                removed_s: None,
                vitals,
            };
            played.base_of(&VolumeDamage {
                base_damage: PUDDLE,
                vitals_base,
                source_base,
                ..VolumeDamage::default()
            })
        };
        assert_eq!(base(false, (true, false)), PulseBase::Fixed(PUDDLE));
        assert_eq!(base(true, (true, false)), PulseBase::Vitals);
        assert_eq!(base(true, (false, true)), PulseBase::Caster);
        assert_eq!(base(true, (false, false)), PulseBase::Fixed(PUDDLE));
    }

    /// a timeline asset whose clip takes its layer 8 m ahead from 1 s to 2 s
    fn ahead() -> LayerMoves {
        let float = |name: &str, value: f32| element(name, &value.to_be_bytes(), Vec::new());
        let key = |at_s: f32, value: f32| {
            let mut fields = vec![element("IncomingType", &[0; 4], Vec::new())];
            fields.extend([float("Time", at_s), float("Value", value)]);
            for handle in ["IncomingHandle", "OutgoingHandle"] {
                fields.push(float(&format!("{handle}X"), 0.0));
                fields.push(float(&format!("{handle}Y"), 0.0));
            }
            element("element", &[], fields)
        };
        let axis =
            |keys: Vec<Element>| element("element", &[], vec![element("Keyframes", &[], keys)]);
        let axes = vec![
            axis(Vec::new()),
            axis(vec![key(0.0, 0.0), key(1.0, 8.0)]),
            axis(Vec::new()),
        ];
        let time = |name: u32, at_s: f32| Element::with_value(name, at_s.to_be_bytes().to_vec());
        let times = vec![time(CLIP_START_NAME, 1.0), time(CLIP_END_NAME, 2.0)];
        let clip = vec![
            element("BaseClass1", &[], times),
            element("TransformMode", &[0; 4], Vec::new()),
            element("TranslationCurve", &[], vec![element("Axes", &[], axes)]),
        ];
        let clip = element("element", &[], vec![element("element", &[], clip)]);
        let layer = vec![
            element("id", &[7; 16], Vec::new()),
            Element::with_children(TIMELINE_CLIPS_NAME, vec![clip]),
        ];
        let layer = element("element", &[], layer);
        let layers = Element::with_children(TIMELINE_LAYERS_NAME, vec![layer]);
        timeline_moves(&element("", &[], vec![layers]))
    }

    #[test]
    fn a_spells_own_row_spares_the_downed_as_its_volume_does() {
        let slice = |spares_downed: bool, source_row: bool| {
            let mut entity = volume();
            let pulse = entity.pulse.as_mut().expect("a pulse");
            pulse.damage.spares_downed = spares_downed;
            pulse.damage.source_row = source_row;
            SlicePulses {
                sparing: sparing_rows(&entity).collect(),
                ..SlicePulses::default()
            }
        };
        assert!(slice(true, false).spares_downed("row"));
        assert!(!slice(true, false).spares_downed("Other"));
        assert!(slice(true, true).spares_downed("Other"));
        assert!(!slice(false, true).spares_downed("Row"));
    }

    #[test]
    fn a_volume_moves_with_the_entity_above_it() {
        let script = script();
        let moves = ahead();
        let on = vec![(reached(ACTIVATE), 1.0)];
        let mover = |lap_s| {
            vec![Mover {
                entity: ARM,
                starts_s: 0.0,
                clips: &moves[0].1,
                lap_s,
            }]
        };
        let ahead_m =
            |path: &PulsePath, into_ms: u64| path.pose_at(into_ms).expect("a pose").translation[1];
        let once = played(&script, on.clone(), mover(None), None).expect("a volume");
        for (into_ms, wanted) in [(0, 3.0), (500, 7.0), (1_000, 11.0), (60_000, 11.0)] {
            let own = ahead_m(&once.path, into_ms);
            assert!((own - wanted).abs() < 1e-3, "{into_ms}: {own} {wanted}");
        }
        let laps = played(&script, on, mover(Some(2.0)), None).expect("a volume");
        for (into_ms, wanted) in [(500, 7.0), (2_500, 7.0), (20_500, 7.0)] {
            let own = ahead_m(&laps.path, into_ms);
            assert!((own - wanted).abs() < 1e-3, "{into_ms}: {own} {wanted}");
        }
    }

    #[test]
    fn an_area_plays_while_both_of_its_entities_are_on() {
        const AREA: u64 = 51;
        const SEER: u64 = 52;
        const NEVER: u64 = 53;
        let script = SliceScript::default();
        let event = |entity: u64, kind: u32, at_s: f32| (Happening::Reached { entity, kind }, at_s);
        let played = Played {
            script: &script,
            happens: vec![
                event(AREA, ACTIVATE, 0.0),
                event(SEER, ACTIVATE, 1.5),
                event(SEER, DEACTIVATE, 4.0),
            ],
            movers: Vec::new(),
            removed_s: Some(6.0),
            vitals: false,
        };
        let play = |entity: u64, detection_entity: u64| played.area_play(entity, detection_entity);
        let on = play(AREA, SEER).expect("on");
        assert_eq!((on.from_ms, on.until_ms), (1_500, Some(4_000)));
        assert_eq!(on.path, None, "it stands");
        let whole = play(AREA, AREA).expect("on");
        assert_eq!((whole.from_ms, whole.until_ms), (0, Some(6_000)));
        assert_eq!(play(AREA, NEVER), None);
    }

    #[test]
    fn a_volume_takes_whom_its_filter_takes() {
        for filter in ["", "OnlyPlayerTarget", "DamageablePlayer"] {
            assert_eq!(targets_of(filter), PulseTargets::Players, "{filter}");
        }
        assert_eq!(
            targets_of("AngryEarthAggroShareCast"),
            PulseTargets::Mobs("AngryEarth".to_owned())
        );
        assert_eq!(targets_of("CharacterTarget"), PulseTargets::Foes);
        assert_eq!(targets_of("IceGauntlet_Entomb"), PulseTargets::Things);
        assert_eq!(also_taken("CharacterTarget"), None);
        let lost = PulseTargets::Mobs("Lost".to_owned());
        assert_eq!(also_taken("DamnedTarget"), Some(lost));
    }
}
