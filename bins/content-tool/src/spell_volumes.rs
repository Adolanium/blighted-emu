// SPDX-License-Identifier: AGPL-3.0-or-later
//! the volumes of the spell slices that hurt ([`PulseVolume`]) or give status effects
//! ([`GiftVolume`]): when each comes on and goes off, its shape, and where its timelines move it;
//! and the spells that the slices cast by themselves ([`SliceCast`]).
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

pub(crate) mod signals;

use std::collections::{BTreeSet, HashMap};

use nw_content::generated::SpellData;
use nw_content::player_abilities::{
    CastNear, GiftVolume, PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume, SliceCast,
    SliceTouch,
};
use nw_content::player_attacks::ShapeKind;
use nw_content::slice_signals::SignalArea;
use nw_formats::objectstream::Element;
use nw_formats::rigid::{
    Quat, Rigid, Vec3, cross, dot, length, lerp, quat_from_rows, quat_normalize, scale, sub,
};
use nw_formats::rnr::Affine;
use nw_world::camps::VITALS;
use nw_world::collision::Geometry;
use nw_world::dungeon_scripts::Detector;
use nw_world::effect_areas::{AreaPlay, AreaTurn, SliceArea, TriggerTurn, slice_areas};
use nw_world::level_script::timeline_asset_layers;
use nw_world::level_script::{
    ScriptEntity, SliceScript, TimelineLayer, Transform, VolumeDamage, slice_script,
};
use nw_world::slice_components::{SlicePart, slice_parts};
use nw_world::timeline_moves::{MoveClip, moved_place, timeline_moves};

use crate::collision::detector_volume;
use crate::dungeon_scripts::{affine_of, shape_of_area};
use crate::gatherable_states::state_changes;
use crate::melee_shapes::MS_PER_SECOND;
use crate::slice_events::{
    ACTIVATE, DEACTIVATE, EventSlice, Happening, TRIGGER, Timed, timeline_path,
};
use crate::spell_slices::VITALS_ROW_FIELD;
use crate::spell_throws::AutoSpell;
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
/// the category of every mob
const EVERY_MOB: &str = "AI";
/// the filters that take players and every mob
const BODY_FILTERS: [&str; 3] = [
    "CharacterDamageableTarget",
    "CharacterTarget",
    "ExplosionCast",
];
/// the `TargetTypes` of a spell for the friends of its caster
const FRIENDS: &str = "Friend";
/// the filters that take the mobs of one category, and that category
const MOB_FILTERS: [(&str, &str); 26] = [
    ("AI", EVERY_MOB),
    ("AIAggroShareCast", EVERY_MOB),
    ("AICast", EVERY_MOB),
    // it takes structures too
    ("AIDamageableStructureCast", EVERY_MOB),
    ("AncientGuardianAggroCast", "AncientGuardian"),
    ("AncientGuardianAlly", "AncientGuardian"),
    ("AngryEarthAggroShareCast", "AngryEarth"),
    ("AngryEarthAlly", "AngryEarth"),
    ("CorruptedAggroShareCast", "Corrupted"),
    ("CorruptedAlly", "Corrupted"),
    ("DamnedAggroShareCast", "Corrupted"),
    ("DryadAlly", "Dryad"),
    ("EncounterElementOne_Cast", "EncounterElementOne"),
    ("EncounterElementThree_Cast", "EncounterElementThree"),
    ("EncounterElementTwo_Cast", "EncounterElementTwo"),
    ("HercyneAggroShareCast", "Hercyne"),
    ("HercyneAlly", "Hercyne"),
    ("HumanAggroShareCast", "Human"),
    ("HumanAlly", "Human"),
    ("LostAggroShareCast", "Lost"),
    ("LostAlly", "Lost"),
    ("OnlyPredatorTarget", "Predator"),
    ("PredatorAggroShareCast", "Predator"),
    ("PredatorAlly", "Predator"),
    ("PreyAggroShareCast", "Prey"),
    ("WildlifeAggroCast", "Wildlife"),
];
/// the filters that take no player and no family of mobs, and the category that they take. the
/// obelisk of the brute boss is the one creature of the first, the powder barrels are of the third
const STRUCTURE_FILTERS: [(&str, &str); 6] = [
    ("AIBossSpell", "WarAttackersRestriction"),
    ("AIBossSpellCast", "WarAttackersRestriction"),
    ("Damageable_ByAll_NotTraversable", "Damageable"),
    ("DamageableStructureCast", "DamageableStructure"),
    ("Structure", "Structure"),
    ("StructureOnlyCast", "Structure"),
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
    slice_parts(root).iter().filter_map(timeline_path).collect()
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
    /// its entity
    entity: u64,
    volume: PulseVolume,
    /// it hits with the damage row of its spell
    source_row: bool,
}

/// a volume of a slice that gives status effects
#[derive(Debug, Clone, PartialEq)]
pub struct SliceGift {
    /// its collision filter says who takes them ([`takers_of`])
    filter: String,
    volume: GiftVolume,
}

/// what the volumes of a spell slice do
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlicePulses {
    /// those that hurt, in slice order
    volumes: Vec<SliceVolume>,
    /// those that give status effects, in slice order
    gifts: Vec<SliceGift>,
    /// the spells that it casts by itself, in slice order
    casts: Vec<SliceCast>,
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
    gifts: Vec<SliceGift>,
    gone_ms: u64,
}

impl SlicePulses {
    /// how long the slice stands by itself, ms
    pub(crate) const fn life_ms(&self) -> Option<u64> {
        self.life_ms
    }

    /// the spells that it casts by itself
    pub(crate) fn casts(&self) -> &[SliceCast] {
        &self.casts
    }

    /// its volumes that give effects in a cast of the spell `row`, without those that the effect
    /// areas of its slice give to players
    pub(crate) fn gifts(&self, row: &SpellData) -> Vec<GiftVolume> {
        gifts_for(&self.gifts, row, |volume| !is_effect_area(volume))
    }

    /// all of them, for a shot of a rain, which has no effect areas
    pub(crate) fn shot_gifts(&self, row: &SpellData) -> Vec<GiftVolume> {
        gifts_for(&self.gifts, row, |_| true)
    }

    /// when the first of those that the effect areas give comes on
    pub(crate) fn areas_from_ms(&self, row: &SpellData) -> Option<u64> {
        let of_areas = gifts_for(&self.gifts, row, is_effect_area).into_iter();
        of_areas.map(|volume| volume.from_ms).min()
    }

    /// what a player that steps into it sets off in a cast of the spell `row`
    pub(crate) fn touch(&self, row: &SpellData) -> Option<SliceTouch> {
        self.touch.as_ref().map(|own| SliceTouch {
            from_ms: own.from_ms,
            shape: own.shape.clone(),
            path: own.path.clone(),
            pulses: volumes_for(&own.volumes, row),
            gifts: gifts_for(&own.gifts, row, |_| true),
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

/// whether the `effect-areas` table has `volume` too: it takes players, and has a shape of its own
fn is_effect_area(volume: &GiftVolume) -> bool {
    let players = matches!(volume.area.hits, PulseTargets::Players | PulseTargets::Foes);
    players && volume.area.shape != PulseShape::OfItsSpell
}

/// those of `gifts` that are `wanted`, in a cast of the spell `row`
fn gifts_for(
    gifts: &[SliceGift],
    row: &SpellData,
    wanted: fn(&GiftVolume) -> bool,
) -> Vec<GiftVolume> {
    let for_friends = row.target_types.as_deref() == Some(FRIENDS);
    let taken = gifts.iter().flat_map(|own| {
        let takers = takers_of(&own.filter, for_friends).into_iter();
        takers.map(|hits| {
            let mut volume = own.volume.clone();
            volume.area.hits = hits;
            volume
        })
    });
    taken
        .filter(wanted)
        .filter_map(|volume| volume.for_spell(row))
        .collect()
}

/// who gets the effects of a volume with the collision filter `filter`, in the slice of a spell for
/// friends when `for_friends`: the filter alone says it (client code, `FUN_143fe7660`).
///
/// Inferred: one without a filter takes everybody (the reforge of the grunt master is for his
/// grunts), but a spell for friends no player
fn takers_of(filter: &str, for_friends: bool) -> Vec<PulseTargets> {
    let mobs = PulseTargets::Mobs(EVERY_MOB.to_owned());
    if filter.is_empty() && for_friends {
        vec![mobs]
    } else if filter.is_empty() || BODY_FILTERS.contains(&filter) {
        vec![PulseTargets::Players, mobs]
    } else {
        let others = also_taken(filter).into_iter();
        std::iter::once(targets_of(filter)).chain(others).collect()
    }
}

/// whether the slice `root` has a volume that hurts or gives effects, casts a spell or goes by itself
///
/// # Errors
///
/// gives why it does not read
pub(crate) fn acts_by_itself(root: &Element) -> Result<bool, String> {
    let script = slice_script(root).map_err(|fault| fault.to_string())?;
    let areas = slice_areas(root).map_err(|fault| fault.to_string())?;
    let acts = |entity: &ScriptEntity| {
        entity.pulse.is_some() || !entity.bursts.is_empty() || entity.destroys_slice
    };
    let casts = |part: &SlicePart<'_>| AutoSpell::of(part).is_some();
    Ok(
        !areas.is_empty()
            || script.entities.iter().any(acts)
            || slice_parts(root).iter().any(casts),
    )
}

/// what the volumes of the slice `root` do, and the entity and the effects of each that gives
/// effects but that nothing of the slice turns on
///
/// # Errors
///
/// gives why the slice does not read
pub(crate) fn slice_pulses(
    root: &Element,
    assets: &TimelineAssets,
) -> Result<(SlicePulses, Vec<String>), String> {
    let script = slice_script(root).map_err(|fault| fault.to_string())?;
    let areas = slice_areas(root).map_err(|fault| fault.to_string())?;
    let slice = EventSlice::new(root, &script, &assets.layers);
    let played = Played::of(&slice, &script, assets);
    let touches = |entity: &ScriptEntity| touch_of((&slice, &areas), &played, entity);
    let mut detectors = script.entities.iter().filter(|entity| entity.detects);
    let touch = script.entities.iter().find_map(touches);
    let gifts = played.gifts(&areas);
    let of_touch = touch.iter().flat_map(|touch| &touch.gifts);
    let on: BTreeSet<u64> = gifts
        .iter()
        .chain(of_touch)
        .map(|gift| gift.volume.area.entity)
        .collect();
    let off = areas.iter().filter(|area| !on.contains(&area.entity));
    let off = off
        .map(|area| format!("nothing turns on {} {:?}", area.entity, area.effects))
        .collect();
    let pulses = SlicePulses {
        volumes: played.volumes(),
        gifts,
        casts: played.casts(&slice),
        life_ms: played.removed_s.map(whole_ms),
        takes_players: detectors.any(|entity| {
            let hits = targets_of(&entity.detection_filter);
            matches!(hits, PulseTargets::Players | PulseTargets::Foes) && touches(entity).is_none()
        }),
        touch,
        sparing: script.entities.iter().flat_map(sparing_rows).collect(),
    };
    Ok((pulses, off))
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

/// what the detection volume of `entity` in `slice` with the effect volumes `areas`, which plays as
/// `played`, sets off as a player steps in; `None` for one that takes no player or does not end the
/// slice
fn touch_of(
    (slice, areas): (&EventSlice<'_>, &[SliceArea]),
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
        gifts: after.gifts(areas),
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
    /// as it plays from its start
    fn of(slice: &EventSlice<'_>, script: &'a SliceScript, assets: &'a TimelineAssets) -> Self {
        Self::with(slice, script, assets, slice.loads())
    }

    /// as `happens` makes it play
    fn with(
        slice: &EventSlice<'_>,
        script: &'a SliceScript,
        assets: &'a TimelineAssets,
        happens: Vec<Timed>,
    ) -> Self {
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

    /// those of `areas` that something turns on, in slice order: each while its own entity and that
    /// of its volume are on
    fn gifts(&self, areas: &[SliceArea]) -> Vec<SliceGift> {
        let on = |area: &SliceArea| {
            let detector = self.script.entity(area.detection_entity)?;
            let (own_ms, own_until_ms) = self.on_ms(area.entity)?;
            let (from_ms, until_ms) = self.on_ms(detector.id)?;
            let from_ms = from_ms.max(own_ms);
            let until_ms = until_ms.into_iter().chain(own_until_ms).min();
            if until_ms.is_some_and(|until_ms| until_ms <= from_ms) {
                return None;
            }
            let (shape, local) = shape_of(self.script, detector);
            let area = SignalArea {
                entity: area.entity,
                effects: area.effects.clone(),
                removes: area.removes.clone(),
                remove_on_exit: area.rules.remove_on_exit,
                initial_delay_ms: area.rules.initial_delay_ms,
                reapply_ms: area.rules.reapply_ms,
                hits: PulseTargets::Players,
                shape,
                path: self.path(detector.id, &local, (from_ms, until_ms)),
            };
            Some(SliceGift {
                filter: detector.detection_filter.clone(),
                volume: GiftVolume {
                    from_ms,
                    until_ms,
                    area,
                },
            })
        };
        areas.iter().filter_map(on).collect()
    }

    /// the spells that the entities of `slice` that something turns on cast by themselves
    fn casts(&self, slice: &EventSlice<'_>) -> Vec<SliceCast> {
        let placed = |id: u64, at_ms: u64| rigid_of(&affine_of(&self.place(id, seconds(at_ms))));
        let near = |watcher: u64| {
            let (volume, _) = slice
                .entities
                .get(&watcher)?
                .parts
                .iter()
                .find_map(entered)?;
            let (shape, local) = shape_of(self.script, self.script.entity(volume)?);
            Some(CastNear {
                shape,
                place: placed(volume, 0).then_local(&local),
            })
        };
        let entities = self.script.entities.iter();
        let own = entities.filter_map(|entity| {
            let mut parts = slice.entities.get(&entity.id)?.parts.iter();
            let cast = parts.find_map(AutoSpell::of)?;
            let (on_ms, off_ms) = self.on_ms(entity.id)?;
            let from_ms = on_ms + cast.after_ms;
            let over_ms = cast.lasts_ms.map(|lasts_ms| on_ms + lasts_ms);
            Some(SliceCast {
                spell: cast.spell,
                from_ms,
                until_ms: off_ms.into_iter().chain(over_ms).min(),
                every_ms: cast.every_ms,
                place: placed(entity.id, from_ms),
                near: cast.near.and_then(near),
            })
        });
        own.filter(|cast| cast.until_ms.is_none_or(|until_ms| cast.from_ms < until_ms))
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
            entity: entity.id,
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
                entity: entity.id,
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
            entity: None,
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
        let pose =
            |at_ms: u64| rigid_of(&affine_of(&self.place(id, seconds(at_ms)))).then_local(local);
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

/// `at_ms` in seconds
#[allow(clippy::cast_precision_loss, reason = "times of seconds")]
fn seconds(at_ms: u64) -> f32 {
    (at_ms as f64 / MS_PER_SECOND) as f32
}

/// who the collision filter `filter` takes
fn targets_of(filter: &str) -> PulseTargets {
    let mut one_category = MOB_FILTERS.iter().chain(&STRUCTURE_FILTERS);
    if let Some((_, category)) = one_category.find(|(name, _)| *name == filter) {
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

    use nw_world::effect_areas::{AreaRules, AreaTargets};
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
            touch_of((&slice, &[]), &played, &own)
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

    /// the numbers of `anubian_lotus_scarab_ancient_sun_player`; `typhon_spell_risingthorn_cast` looks
    /// for nobody. an entity that nothing turns on casts nothing (the split of the gorilla's orb)
    #[test]
    fn a_slice_casts_by_itself_from_the_entities_that_are_on() {
        const BEAM: &str = "Anubian_Lotus_Scarab_Ancient_Sun_Beam_Player";
        let float = |name: &str, value: f32| element(name, &value.to_be_bytes(), Vec::new());
        let names = |name: &str, id: u64| {
            let id = element("id", &id.to_be_bytes(), Vec::new());
            element(name, &[], vec![id])
        };
        let caster = |near: Option<u64>| {
            let spell = element("m_spellName", BEAM.as_bytes(), Vec::new());
            let entry = element("element", &[], vec![spell]);
            let mut fields = vec![
                element("m_spellEntries", &[], vec![entry]),
                float("m_lifetime", 21.5),
                float("m_initialCastDelay", 0.1),
                float("m_cooldown", 7.0),
            ];
            fields.extend(near.map(|near| names("m_detectionVolumeEventEntityId", near)));
            component([7; 16], 2, fields)
        };
        let watches = component(
            VOLUME_EVENTS,
            1,
            vec![names("m_detectionVolumeEntity", VOLUME)],
        );
        let casts = |on: bool, near: Option<u64>| {
            let root = slice_of(vec![
                (VOLUME, true, Vec::new()),
                (ARM, true, vec![watches.clone()]),
                (REMOVES, on, vec![caster(near)]),
            ]);
            assert_eq!(acts_by_itself(&root), Ok(true));
            let (pulses, _) = slice_pulses(&root, &TimelineAssets::default()).expect("a slice");
            pulses.casts().to_vec()
        };
        let own = casts(true, Some(ARM));
        let [cast] = &own[..] else {
            panic!("one spell: {own:?}");
        };
        assert_eq!(cast.spell, BEAM);
        let times = (cast.from_ms, cast.until_ms, cast.every_ms);
        assert_eq!(times, (100, Some(21_500), Some(7_000)));
        assert!(cast.near.is_some());
        assert_eq!(casts(true, None)[0].near, None);
        assert!(casts(false, None).is_empty());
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

    /// the area lies on its own entity or on the one above it, and gives only while both are on
    #[test]
    fn an_effect_volume_gives_while_it_and_its_area_are_on() {
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    pulse: None,
                    ..volume()
                },
                ScriptEntity {
                    id: ARM,
                    ..ScriptEntity::default()
                },
            ],
        };
        let area = SliceArea {
            entity: ARM,
            detection_entity: VOLUME,
            effects: vec!["Test_Gas".to_owned()],
            removes: Vec::new(),
            rules: AreaRules {
                remove_on_exit: true,
                initial_delay_ms: 500,
                reapply_ms: 500,
            },
            targets: AreaTargets::All,
        };
        let gifts = |happens: Vec<Timed>| {
            let played = Played {
                script: &script,
                happens,
                movers: Vec::new(),
                removed_s: None,
                vitals: false,
            };
            played.gifts(std::slice::from_ref(&area))
        };
        let of_area = |kind: u32| Happening::Reached { entity: ARM, kind };
        let on = [(reached(ACTIVATE), 1.0), (of_area(ACTIVATE), 1.5)];
        assert!(gifts(on[..1].to_vec()).is_empty(), "its area is off");
        let [gift] = &gifts(on.to_vec())[..] else {
            panic!("one volume");
        };
        assert_eq!((gift.volume.from_ms, gift.volume.until_ms), (1_500, None));
        let own = &gift.volume.area;
        assert_eq!((own.initial_delay_ms, own.reapply_ms), (500, 500));
        let sphere = ShapeKind::Sphere { radius_m: RADIUS_M };
        assert_eq!(own.shape, PulseShape::Solid(sphere));
        let off = [on[0], on[1], (of_area(DEACTIVATE), 2.0)];
        assert_eq!(gifts(off.to_vec())[0].volume.until_ms, Some(2_000));
        let before = [on[0], (reached(DEACTIVATE), 1.25), on[1]];
        assert!(gifts(before.to_vec()).is_empty(), "never both");

        // a volume for everybody: the effect areas give it to players, its spell to mobs
        let own = SlicePulses {
            gifts: vec![SliceGift {
                filter: String::new(),
                volume: gift.volume.clone(),
            }],
            ..SlicePulses::default()
        };
        let hits = |volumes: Vec<GiftVolume>| -> Vec<PulseTargets> {
            volumes.into_iter().map(|volume| volume.area.hits).collect()
        };
        let mobs = PulseTargets::Mobs(EVERY_MOB.to_owned());
        assert_eq!(hits(own.gifts(&row(None))), std::slice::from_ref(&mobs));
        assert_eq!(own.areas_from_ms(&row(None)), Some(1_500));
        assert_eq!(
            hits(own.shot_gifts(&row(None))),
            [PulseTargets::Players, mobs]
        );
    }

    fn row(own: Option<&str>) -> SpellData {
        serde_json::from_value(serde_json::json!({
            "spell_id": "Spell", "damage_table_row": own,
        }))
        .expect("row")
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
        let on = vec![(reached(ACTIVATE), 1.0)];
        let volume = PulseVolume {
            every_ms: None,
            ..played(&script(), on, Vec::new(), None).expect("a volume")
        };
        let slice = |takes_players: bool| SlicePulses {
            volumes: [true, false]
                .map(|source_row| SliceVolume {
                    entity: 1,
                    volume: volume.clone(),
                    source_row,
                })
                .to_vec(),
            gifts: Vec::new(),
            casts: Vec::new(),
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
        const SOLID_BODY: &str = "Structure";
        for filter in ["", "OnlyPlayerTarget", "DamageablePlayer"] {
            assert_eq!(targets_of(filter), PulseTargets::Players, "{filter}");
        }
        // `default.collisionfilters` (build 25810808): the category that each one meets
        for (filter, category) in [
            ("AngryEarthAggroShareCast", "AngryEarth"),
            ("OnlyPredatorTarget", "Predator"),
            ("PredatorAggroShareCast", "Predator"),
            ("PreyAggroShareCast", "Prey"),
            ("AIBossSpell", "WarAttackersRestriction"),
            ("StructureOnlyCast", "Structure"),
        ] {
            let taken = PulseTargets::Mobs(category.to_owned());
            assert_eq!(targets_of(filter), taken, "{filter}");
        }
        assert_eq!(
            mob_category(SOLID_BODY),
            None,
            "a wall is no body that a hit meets"
        );
        for (filter, category) in MOB_FILTERS.iter().chain(&STRUCTURE_FILTERS) {
            let taken = PulseTargets::Mobs((*category).to_owned());
            assert_eq!(takers_of(filter, false), [taken], "{filter}");
        }
        let every_mob = PulseTargets::Mobs(EVERY_MOB.to_owned());
        let all = [PulseTargets::Players, every_mob.clone()];
        for filter in BODY_FILTERS.into_iter().chain([""]) {
            assert_eq!(takers_of(filter, false), all, "{filter}");
        }
        assert_eq!(takers_of("", true), [every_mob]);
        assert_eq!(takers_of("OnlyPlayerTarget", true), [PulseTargets::Players]);
        assert_eq!(targets_of("CharacterTarget"), PulseTargets::Foes);
        assert_eq!(targets_of("IceGauntlet_Entomb"), PulseTargets::Things);
        assert_eq!(also_taken("CharacterTarget"), None);
        let lost = PulseTargets::Mobs("Lost".to_owned());
        assert_eq!(also_taken("DamnedTarget"), Some(lost));
    }
}
