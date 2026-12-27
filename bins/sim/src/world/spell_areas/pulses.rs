// SPDX-License-Identifier: AGPL-3.0-or-later
//! The volumes of a spell's slice that hit at a beat ([`PulseVolume`]): the areas of the bosses, the
//! spinning swords of a player, and the grave digger's siphon, which an effect of the mob casts
//! ([`super::effect_casts`]): it hangs on the mob, turns with it and goes with the effect.
//!
//! Observed (retail, 45 spells): a target is hit as soon as the volume is on and holds it, then at
//! each beat of the volume; one that leaves and comes back starts anew. 33 siphons in 24
//! recordings: a player that comes into the wedge is hit at once, again a median 54 ms later and
//! 352 ms after the first; then each 367 ms, the 0.35 s of the slice in whole ticks.
//!
//! A mob's volume with the row of its own spell hits twice at the entry: the spell's hit and the
//! volume's. Observed (retail): `AI_GraveDigger_Siphon`, `AI_Evil_Knight_Fire_Champion_Eruption`,
//! `AnubianGuardian_Horus_Boss_Explosion` and
//! `AI_Trial_Quest_Seraphim_Boss_Mute_Seraph_Cataclysm_FireAOE`; a player's
//! `Rune_SpinningSwords_AttachedToPlayer` hit once, then each 0.7 s.

use nw_content::player_abilities::{
    GiftVolume, PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume, SliceTouch,
};
use nw_content::player_attacks::ShapeKind;
use nw_formats::rigid::{Rigid, lerp, scale, sub};
use nw_sim_core::character::PLAYER_RADIUS_M;
use nw_world::collision_index::Bounds;
use nw_world::territory_areas::polygon_holds;

use super::super::hit_shape::{PLAYER_CAPSULE, SweptShape, body_frame, half_sides};
use super::mob_buff_areas::{body_line, gap};
use super::*;
use crate::mobs::{Capsule, HitBox};

/// From the first hit on a player that comes into an area that hangs on its mob to the second.
const SECOND_HIT_MS: u64 = 50;
const HALF: f32 = 0.5;

/// The effect that holds the area of its spell open.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pulses {
    /// The effect that casts the spell (CRC-32 of its lowercase id).
    pub(super) effect: u32,
}

/// A target in a volume with a beat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Inside {
    /// The volume, by index in its spell's.
    volume: usize,
    target: u64,
    /// The second hit, while it is still to come.
    second_ms: Option<u64>,
    /// The next hit of the beat.
    next_ms: u64,
}

impl Inside {
    /// Whether a hit is due at `now_ms`; the one after it then waits its time.
    fn hits(&mut self, every_ms: Option<u64>, now_ms: u64) -> bool {
        if self.second_ms.is_some_and(|second_ms| now_ms >= second_ms) {
            self.second_ms = None;
            return true;
        }
        let due = now_ms >= self.next_ms;
        if due {
            self.next_ms = after(now_ms, every_ms);
        }
        due
    }
}

/// The next hit of a beat of `every_ms` after one at `now_ms`; a volume without a beat has none.
fn after(now_ms: u64, every_ms: Option<u64>) -> u64 {
    every_ms.map_or(u64::MAX, |every_ms| now_ms.saturating_add(every_ms))
}

/// How far the point `at` is from the side `from` - `to`.
fn side_gap(at: [f32; 2], from: [f32; 2], to: [f32; 2]) -> f32 {
    let side = [to[0] - from[0], to[1] - from[1]];
    let away = [at[0] - from[0], at[1] - from[1]];
    let square = side[0] * side[0] + side[1] * side[1];
    let along = if square > 0.0 {
        ((away[0] * side[0] + away[1] * side[1]) / square).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (away[0] - along * side[0]).hypot(away[1] - along * side[1])
}

/// Whether the body of a player at `feet` meets the upright prism of `corners` and `height_m` in
/// the frame `frame`.
fn in_prism((corners, height_m): (&[[f32; 2]], f32), frame: &Rigid, feet: Position) -> bool {
    let [x, y, z] = frame.inverse().apply([feet.x, feet.y, feet.z]);
    let across = if polygon_holds(corners, x, y) {
        0.0
    } else {
        corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .map(|(from, to)| side_gap([x, y], *from, *to))
            .fold(f32::INFINITY, f32::min)
    };
    let rise = gap(body_line(Position { x, y, z }), [0.0, height_m]);
    across.hypot(rise) <= PLAYER_RADIUS_M
}

/// the box around `shape` along its own axes; `None` for a shape that its spell gave none
fn own_box(shape: &PulseShape) -> Option<Bounds> {
    match shape {
        PulseShape::OfItsSpell => None,
        PulseShape::Boxed(shape) => own_box(shape),
        PulseShape::Solid(shape) => {
            let half = half_sides(*shape);
            Some(Bounds::around([scale(half, -1.0), half]))
        }
        PulseShape::Prism { corners, height_m } => {
            let ends = |[x, y]: &[f32; 2]| [0.0, *height_m].map(|z| [*x, *y, z]);
            Some(Bounds::around(corners.iter().flat_map(ends)))
        }
    }
}

/// whether a volume that comes on at `from_ms` of its spell came on since `was_ms`, the last tick
/// (`None`: there was none), and until `until_ms`
pub(super) fn came_on(from_ms: u64, was_ms: Option<u64>, until_ms: u64) -> bool {
    from_ms <= until_ms && was_ms.is_none_or(|was_ms| from_ms > was_ms)
}

/// A volume from the last tick to this one, in the world.
pub(super) enum Placed<'a> {
    Prism {
        ground: (&'a [[f32; 2]], f32),
        frame: Rigid,
    },
    Swept(SweptShape),
}

impl<'a> Placed<'a> {
    /// `shape` that goes from `from` to `to`; `None` for one that its spell gave none.
    pub(super) fn of(shape: &'a PulseShape, from: Rigid, to: Rigid) -> Option<Self> {
        match shape {
            PulseShape::OfItsSpell => None,
            PulseShape::Prism { corners, height_m } => Some(Self::Prism {
                ground: (corners, *height_m),
                frame: to,
            }),
            PulseShape::Solid(shape) => Some(Self::Swept(SweptShape {
                shape: *shape,
                from,
                to,
            })),
            PulseShape::Boxed(shape) => {
                // the box around the turned own box, as `area_volume` of the content tool does it
                let own = own_box(shape)?;
                let [before, now] = [from, to].map(|pose| own.moved(|corner| pose.apply(corner)));
                let middle = |sides: &Bounds| lerp(sides.min(), sides.max(), HALF);
                Some(Self::Swept(SweptShape {
                    shape: ShapeKind::Box {
                        half_extents_m: scale(sub(now.max(), now.min()), HALF),
                    },
                    from: Rigid::translation(middle(&before)),
                    to: Rigid::translation(middle(&now)),
                }))
            }
        }
    }

    /// Where it is now.
    fn at(&self) -> Position {
        let [x, y, z] = match self {
            Self::Prism { frame, .. } => frame.translation,
            Self::Swept(swept) => swept.to.translation,
        };
        Position { x, y, z }
    }

    /// How far it goes around there.
    fn reach_m(&self) -> f32 {
        match self {
            Self::Prism { ground, .. } => ground
                .0
                .iter()
                .map(|corner| corner[0].hypot(corner[1]))
                .fold(0.0, f32::max),
            Self::Swept(swept) => swept.reach_m(),
        }
    }

    /// Whether it meets the capsule `body` that stands at `at`.
    fn meets(&self, at: Position, body: Capsule) -> bool {
        match self {
            Self::Prism { ground, frame } => in_prism(*ground, frame, at),
            Self::Swept(swept) => swept.touches(at, body),
        }
    }

    /// Whether it meets `hit_box`.
    fn meets_box(&self, hit_box: &HitBox) -> bool {
        matches!(self, Self::Swept(swept) if swept.touches_box(hit_box))
    }
}

impl SpellArea {
    /// Its volumes with a beat end at `now_ms`.
    pub(super) fn pulses_over(&self, now_ms: u64) -> bool {
        !self.spell.has_volumes() || self.pulses_end_ms().is_some_and(|end_ms| now_ms >= end_ms)
    }

    /// When its volumes with a beat end; `None` for as long as its caster lives. A player's end
    /// with the area at the latest.
    pub(super) fn pulses_end_ms(&self) -> Option<u64> {
        let own = self
            .spell
            .pulses_end_ms()
            .map(|end_ms| self.starts_ms.saturating_add(end_ms));
        own.or_else(|| (!matches!(self.caster, AreaCaster::Mob { .. })).then_some(self.ends_ms))
    }

    /// Whether the hit of the row of its spell is that of one of its volumes with a beat, which
    /// gives it then.
    pub(super) fn pulses_own_row(&self) -> bool {
        let own = self.spell.damage_row.as_deref();
        self.spell
            .pulses
            .iter()
            .any(|volume| Some(volume.damage_row.as_str()) == own)
    }
}

/// whether a volume of a mob that hits `hits` takes players
const fn takes_players(hits: &PulseTargets) -> bool {
    matches!(hits, PulseTargets::Players | PulseTargets::Foes)
}

impl SimWorld {
    /// Whether mob `mob` lives and holds the effect that casts `pulses`.
    pub(super) fn holds_pulses(&self, mob: u64, pulses: &Pulses) -> bool {
        self.mob_holds((mob, pulses.effect))
    }

    /// Whether mob `mob` is here and alive.
    pub(in crate::world) fn mob_lives(&self, mob: u64) -> bool {
        self.mobs.lives(mob)
    }

    /// whether mob `source` lives, or the object `source` stands, which hits by itself
    pub(super) fn mob_or_thing_stands(&self, source: u64) -> bool {
        self.mob_lives(source) || self.encounter_objects.stands(source)
    }

    /// Where `area` is and how it is turned now: one that hangs on its owner turns with it.
    pub(in crate::world) fn area_frame(&self, area: &SpellArea) -> Rigid {
        if let Some(rotation) = area.turn {
            let Position { x, y, z } = area.centre;
            return Rigid {
                rotation,
                translation: [x, y, z],
            };
        }
        let look = |entity: Entity| Some(self.world.get::<Player>(entity)?.view?.yaw);
        let turned = match (area.holder, &area.caster) {
            _ if !area.spell.attach_to_owner => None,
            (AreaHolder::Caster, AreaCaster::Mob { .. }) => self.mobs.facing(area.source),
            (AreaHolder::Caster, AreaCaster::Player { entity, .. }) => look(*entity),
            (AreaHolder::Target(target), _) => self
                .mobs
                .facing(target)
                .or_else(|| look(self.player_entity(target)?)),
            (AreaHolder::Friend(bits), _) => look(Entity::from_bits(bits)),
            (AreaHolder::Level, _) | (AreaHolder::Caster, AreaCaster::GameMode) => None,
        };
        body_frame(area.centre, turned.unwrap_or(area.yaw))
    }

    /// a player that steps into the touch volume of the mob's `area` turns its other volumes on and
    /// ends it ([`SliceTouch`])
    pub(super) fn touch_pass(&mut self, area: &mut SpellArea, now_ms: u64) {
        let since_ms = now_ms.saturating_sub(area.starts_ms);
        let by_mob = matches!(area.caster, AreaCaster::Mob { .. });
        let Some(touch) = area
            .spell
            .touch
            .take_if(|touch| by_mob && since_ms >= touch.from_ms)
        else {
            return;
        };
        let frame = self.area_frame(area);
        let pose = touch.path.pose_at(since_ms - touch.from_ms);
        let met = pose
            .map(|pose| frame.then_local(&pose))
            .and_then(|at| Placed::of(&touch.shape, at, at))
            .is_some_and(|placed| {
                !self
                    .targets_met(&area.caster, &PulseTargets::Players, &placed)
                    .is_empty()
            });
        if !met {
            area.spell.touch = Some(touch);
            return;
        }
        let SliceTouch {
            pulses,
            gifts,
            gone_ms,
            ..
        } = *touch;
        let later = |at_ms: u64| at_ms.saturating_add(since_ms);
        area.spell
            .pulses
            .extend(pulses.into_iter().map(|volume| PulseVolume {
                from_ms: later(volume.from_ms),
                until_ms: volume.until_ms.map(later),
                ..volume
            }));
        area.spell
            .gifts
            .extend(gifts.into_iter().map(|gift| GiftVolume {
                from_ms: later(gift.from_ms),
                until_ms: gift.until_ms.map(later),
                ..gift
            }));
        let life_ms = area.spell.slice_life_ms;
        area.spell.slice_life_ms = Some(life_ms.unwrap_or(u64::MAX).min(later(gone_ms)));
        let gone_ms = now_ms.saturating_add(gone_ms);
        area.ends_ms = area.ends_ms.min(gone_ms);
        area.thing_ends_ms = area.thing_ends_ms.min(gone_ms);
        if let Some(number) = area.entity {
            self.keep_spell_entity(number, gone_ms);
        }
    }

    /// The hits of the volumes with a beat of `area` at `now_ms`, each target at its own beat. The
    /// hits of a mob's go to [`SimWorld::take_spell_area_mob_hits`].
    pub(super) fn pulse_pass(
        &mut self,
        area: &mut SpellArea,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let (over, end_ms) = (area.pulses_over(now_ms), area.pulses_end_ms());
        let volumes = std::mem::take(&mut area.spell.pulses);
        let by_mob = matches!(area.caster, AreaCaster::Mob { .. });
        let mut results = Vec::new();
        if !volumes.is_empty() {
            let frame = self.area_frame(area);
            let last = area.pulsed.replace((now_ms, frame));
            let (last_ms, last_frame) = last.unwrap_or((now_ms, frame));
            let since_ms = |at_ms: u64| at_ms.saturating_sub(area.starts_ms);
            let (was_ms, is_ms) = (since_ms(last_ms), since_ms(now_ms));
            // the volumes with one hit that came on since the last tick, one at the end too
            let until_ms = end_ms.map_or(is_ms, |end_ms| since_ms(end_ms).min(is_ms));
            let last_tick_ms = last.is_some().then_some(was_ms);
            for (index, volume) in volumes.iter().enumerate() {
                let hits_now = match volume.every_ms {
                    Some(_) => !over && volume.is_on(is_ms),
                    None => came_on(volume.from_ms, last_tick_ms, until_ms),
                };
                let met = if hits_now {
                    let pose =
                        |at_ms: u64| volume.path.pose_at(at_ms.saturating_sub(volume.from_ms));
                    pose(was_ms)
                        .zip(pose(is_ms))
                        .and_then(|(from, to)| {
                            Placed::of(
                                &volume.shape,
                                last_frame.then_local(&from),
                                frame.then_local(&to),
                            )
                        })
                        .map(|placed| {
                            let mut met = self.targets_met(&area.caster, &volume.hits, &placed);
                            if by_mob && !volume.spares_downed && takes_players(&volume.hits) {
                                met.extend(self.downed_met(&placed));
                            }
                            met.retain(|target| {
                                !volume.needs_sight || self.is_seen_from(placed.at(), *target)
                            });
                            met
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                results.extend(self.beat(area, (index, volume), &met, now_ms));
            }
        }
        area.spell.pulses = volumes;
        results
    }

    /// The beat of volume `index` of `area` for the targets `met` in it now.
    fn beat(
        &mut self,
        area: &mut SpellArea,
        (index, volume): (usize, &PulseVolume),
        met: &[u64],
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        area.inside
            .retain(|own| own.volume != index || met.contains(&own.target));
        let by_mob = matches!(area.caster, AreaCaster::Mob { .. });
        let own_row = area.spell.damage_row.as_ref() == Some(&volume.damage_row);
        let twice = by_mob && own_row && volume.every_ms.is_some();
        let mut results = Vec::new();
        for &target in met {
            let held = area
                .inside
                .iter_mut()
                .find(|own| own.volume == index && own.target == target);
            let hits = match held {
                Some(own) => usize::from(own.hits(volume.every_ms, now_ms)),
                None => {
                    // the hit of an area that hangs on its mob comes a tick or two later
                    let later = twice && area.spell.attach_to_owner;
                    area.inside.push(Inside {
                        volume: index,
                        target,
                        second_ms: later.then(|| now_ms.saturating_add(SECOND_HIT_MS)),
                        next_ms: after(now_ms, volume.every_ms),
                    });
                    1 + usize::from(twice && !later)
                }
            };
            for _ in 0..hits {
                results.extend(self.pulse_hit(area, volume, target, now_ms));
            }
        }
        results
    }

    /// The hit of `volume` of `area` on `target`.
    fn pulse_hit(
        &mut self,
        area: &SpellArea,
        volume: &PulseVolume,
        target: u64,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        let base_damage = match volume.base {
            PulseBase::Caster => None,
            PulseBase::Vitals => self.thing_damage(area),
            PulseBase::Fixed(base_damage) => Some(base_damage),
        };
        let own_table = match &area.caster {
            AreaCaster::Player { connection, .. } => {
                return Some(
                    self.hit_paced(
                        connection,
                        target,
                        &volume.damage_row,
                        None,
                        Pace::area(area.centre)
                            .toward(area.centre)
                            .with_base(base_damage),
                        now_ms,
                    ),
                );
            }
            AreaCaster::Mob { table } => table.as_deref(),
            AreaCaster::GameMode => None,
        };
        let table = volume.damage_table.as_deref().or(own_table)?;
        let row = RowHit {
            base_damage,
            unblockable: volume.unblockable,
            spares_downed: volume.spares_downed,
            ..RowHit::of(table, &volume.damage_row)
        };
        let place = (target, area.centre);
        let outcome = if self.mobs.get(target).is_some() {
            self.mob_area_hit_on_mob(area.source, place, row, now_ms)
        } else if self.is_spell_thing(target) {
            self.mob_area_hit_on_thing(area.source, place, row, now_ms)
        } else {
            self.mob_row_hit(area.source, place, row, now_ms)
        };
        self.spell_area_mob_hits.extend(outcome);
        None
    }

    /// the bodies of `hits` in the volume `shape` of a slice of the mobs that stands at `place`,
    /// `on_ms` after it came on
    pub(in crate::world) fn bodies_met(
        &mut self,
        (shape, path): (&PulseShape, &PulsePath),
        hits: &PulseTargets,
        (centre, yaw): (Position, f32),
        on_ms: u64,
    ) -> Vec<u64> {
        let pose = path.pose_at(on_ms);
        let at = pose.map(|pose| body_frame(centre, yaw).then_local(&pose));
        let Some(placed) = at.and_then(|at| Placed::of(shape, at, at)) else {
            return Vec::new();
        };
        self.targets_met(&AreaCaster::Mob { table: None }, hits, &placed)
    }

    /// `volume` of the slice of `thing`, which stands at `place`, comes on at `now_ms` for the mob
    /// `caster`, whose hits it gives; it moves with him when he is the thing, and ends with him when
    /// `with_caster`. a thing that a stage brought is its own caster and stands still
    pub(in crate::world) fn open_thing_pulse(
        &mut self,
        (caster, thing): (u64, u64),
        place: (Position, f32),
        (volume, with_caster): (PulseVolume, bool),
        now_ms: u64,
    ) {
        let from_ms = volume.from_ms;
        let lasting_ms = volume.until_ms.map(|until| until.saturating_sub(from_ms));
        let volume = PulseVolume {
            from_ms: 0,
            until_ms: lasting_ms,
            ..volume
        };
        let spell = SpellRow {
            // one hit needs no time
            slice_life_ms: lasting_ms.or(volume.every_ms.is_none().then_some(0)),
            pulses: vec![volume],
            attach_to_owner: caster == thing && self.mobs.get(thing).is_some(),
            ..SpellRow::default()
        };
        self.open_spell_area(SpellArea {
            // its thing shows it
            shown: true,
            ends_with_caster: with_caster,
            made_by: Some(thing),
            ..SpellArea::of_mob(caster, None, &spell, place, now_ms, 0.0)
        });
    }

    /// The targets of `hits` for `caster` that `placed` meets: its foes are the players for a mob,
    /// the mobs and its PvP foes for a player.
    pub(super) fn targets_met(
        &mut self,
        caster: &AreaCaster,
        hits: &PulseTargets,
        placed: &Placed<'_>,
    ) -> Vec<u64> {
        let player = caster.player();
        let meets = |at: Position, body: Capsule| placed.meets(at, body);
        match (hits, player) {
            (PulseTargets::Mobs(category), _) => {
                let mut met = self.mobs_met(Some(category), placed);
                met.extend(self.things_met(category, meets));
                met
            }
            (PulseTargets::Foes, Some(player)) => {
                let mut met = self.mobs_met(None, placed);
                met.extend(
                    self.foe_places(player)
                        .into_iter()
                        .filter(|(_, at, body)| placed.meets(*at, *body))
                        .map(|(number, _, _)| number),
                );
                met
            }
            (PulseTargets::Things, _) => self.foe_things_met(caster, meets),
            (PulseTargets::Players, Some(_)) => Vec::new(),
            (PulseTargets::Players | PulseTargets::Foes, None) => self
                .players_met((placed.at(), placed.reach_m()), |feet| {
                    placed.meets(feet, PLAYER_CAPSULE)
                })
                .into_iter()
                .filter_map(|player| Some(self.world.get::<Player>(player)?.number))
                .collect(),
        }
    }

    /// the players at death's door that `placed` meets: only a volume that does not spare them
    /// takes them
    fn downed_met(&mut self, placed: &Placed<'_>) -> Vec<u64> {
        let mut players = self.world.query::<(&Player, &Body, &Vitals)>();
        players
            .iter(&self.world)
            .filter(|(_, body, vitals)| {
                vitals.downed() && placed.meets(body.motion.position(), PLAYER_CAPSULE)
            })
            .map(|(player, ..)| player.number)
            .collect()
    }

    /// Whether nothing solid stands between `from` and the target `number`, each a man's middle
    /// over the ground: a wall of the level or a boulder.
    fn is_seen_from(&mut self, from: Position, number: u64) -> bool {
        let player = self.player_by_number(number);
        let feet = player
            .and_then(|player| Some(self.world.get::<Body>(player)?.motion.position()))
            .or_else(|| Some(self.mobs.get(number)?.position));
        let Some(feet) = feet else {
            return true;
        };
        let [from, to] = [from, feet].map(|at| Position {
            z: at.z + PLAYER_CAPSULE.height_m * HALF,
            ..at
        });
        !self.ground.blocked(from, to) && !self.is_covered(from, to)
    }

    /// The living mobs that `placed` meets, those of `category` alone when it names one.
    fn mobs_met(&self, category: Option<&str>, placed: &Placed<'_>) -> Vec<u64> {
        self.mob_states()
            .filter(|(mob, at, state)| {
                (state.health > 0 || self.mobs.at_door(*mob))
                    && category.is_none_or(|category| self.mobs.is_of_class(*mob, category))
                    && self.mobs.hit_box(*mob).map_or_else(
                        || placed.meets(*at, self.mobs.capsule(*mob)),
                        |hit_box| placed.meets_box(&hit_box),
                    )
            })
            .map(|(mob, _, _)| mob)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_abilities::PulsePath;
    use nw_content::status_effects::EffectSourceRow;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell, stand};
    use super::super::tests::tree_cast;
    use super::*;
    use crate::config::TICK_MS;
    use crate::mob_ai::test_support::TEST_MOB_ROW;
    use crate::world::passives::tests::{effect_row, fighting_mob, row};
    use crate::world::tests::NOW;

    const SIPHON: &str = "AI_GraveDigger_Siphon";
    const SIPHON_EFFECT: &str = "AI_Gravedigger_SiphonSpell";
    const LIFE_STEAL: &str = "AI_Gravedigger_SiphonLifeSteal";
    const WOUND: u32 = 50;

    /// The numbers of `undead_gravedigger_siphon`.
    fn wedge() -> PulseVolume {
        PulseVolume {
            every_ms: Some(350),
            damage_table: None,
            damage_row: TEST_MOB_ROW.to_owned(),
            base: PulseBase::Caster,
            from_ms: 0,
            until_ms: None,
            hits: PulseTargets::Players,
            needs_sight: false,
            unblockable: false,
            spares_downed: false,
            shape: PulseShape::Prism {
                corners: vec![[-0.25, 0.5], [0.25, 0.5], [1.25, 3.0], [-1.25, 3.0]],
                height_m: 3.25,
            },
            path: PulsePath::default(),
            entity: None,
        }
    }

    /// A mob that fights player 1, heals by its hits and has the siphon's effect on.
    fn digger() -> SimWorld {
        let siphon = SpellRow {
            attach_to_owner: true,
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            pulses: vec![wedge()],
            ..spell(SIPHON, None, -1, &[])
        };
        let effect = EffectSourceRow {
            cast_spell: Some(SIPHON.to_owned()),
            base_duration_s: Some(-1.0),
            ..effect_row(SIPHON_EFFECT)
        };
        let ability = row(serde_json::json!({
            "ability_id": LIFE_STEAL, "on_hit": true, "dmg_pct_to_health": 1.0,
        }));
        let mut world = fighting_mob(ability, vec![siphon], vec![effect]);
        turn_on(&mut world);
        world
    }

    fn turn_on(world: &mut SimWorld) {
        let rules = world.content.status_effects.clone();
        let rule = rules.by_id(SIPHON_EFFECT).expect("rule");
        let server_ms = world.server_ms;
        assert!(world.mob_effects.entry(mob()).or_default().add_by_id(
            &rules,
            SIPHON_EFFECT,
            1.0,
            mob(),
            server_ms
        ));
        world.cast_effect_spell(mob(), rule, NOW);
    }

    /// The place `across_m` to the right of the mob's look and `along_m` along it.
    fn beside(world: &SimWorld, across_m: f32, along_m: f32) -> Position {
        let (forward, right) = yaw_axes(world.mobs.facing(mob()).expect("facing"));
        let on = |axis: usize| right[axis] * across_m + forward[axis] * along_m;
        off(mob_at(world), [on(0), on(1), 0.0])
    }

    /// The ticks after the start, of `ticks`, in which a hit lands.
    fn hit_ticks(world: &mut SimWorld, ticks: std::ops::Range<u64>) -> Vec<u64> {
        ticks
            .filter(|tick| {
                world.tick_spell_areas(NOW + tick * TICK_MS);
                !world.take_spell_area_mob_hits().is_empty()
            })
            .collect()
    }

    /// Retail (33 siphons): a hit at once, a median 54 ms and 352 ms later, then each 11 ticks.
    #[test]
    fn a_siphon_hits_twice_on_entry_and_then_at_its_beat() {
        let mut world = digger();
        let ahead = beside(&world, 0.0, 1.2);
        stand(&mut world, ahead);
        assert_eq!(hit_ticks(&mut world, 0..34), [0, 2, 11, 22, 33]);
        let behind = beside(&world, 0.0, -1.2);
        stand(&mut world, behind);
        assert_eq!(hit_ticks(&mut world, 34..60), [0_u64; 0], "behind it");
        stand(&mut world, ahead);
        assert_eq!(
            hit_ticks(&mut world, 60..72),
            [60, 62, 71],
            "it starts anew"
        );
    }

    /// Retail: 282 of 299 heals are the amount of the hit.
    #[test]
    fn a_siphon_heals_its_mob_by_the_hit_and_ends_with_the_effect() {
        let mut world = digger();
        let ahead = beside(&world, 0.0, 1.2);
        stand(&mut world, ahead);
        world.mobs.get_mut(mob()).expect("mob").health.take(WOUND);
        let health = |world: &SimWorld| world.mobs.get(mob()).expect("mob").health.current();
        let hurt = health(&world);
        assert_eq!(hit_ticks(&mut world, 0..1), [0]);
        assert!(health(&world) > hurt, "it heals");
        world
            .mob_effects
            .get_mut(&mob())
            .expect("effects")
            .remove(lowercase_crc32(SIPHON_EFFECT));
        assert_eq!(hit_ticks(&mut world, 1..30), [0_u64; 0]);
        assert!(world.spell_areas.is_empty());
    }

    #[test]
    fn a_siphon_ends_with_the_death_of_its_mob_and_opens_once() {
        let mut world = digger();
        turn_on(&mut world);
        assert_eq!(world.spell_areas.len(), 1, "once");
        kill(&mut world);
        world.tick_spell_areas(NOW);
        assert!(world.spell_areas.is_empty());
    }

    /// The wedge takes a player by its body.
    #[test]
    fn the_wedge_is_ahead_of_its_mob_and_turns_with_it() {
        const HERE: Position = Position {
            x: 0.0,
            y: 0.0,
            z: 50.0,
        };
        let wedge = wedge();
        let meets = |yaw: f32, away: [f32; 3]| {
            let frame = body_frame(HERE, yaw);
            let placed = Placed::of(&wedge.shape, frame, frame).expect("shape");
            placed.meets(off(HERE, away), PLAYER_CAPSULE)
        };
        assert!(meets(0.0, [0.0, 1.2, 0.0]));
        assert!(meets(0.0, [0.0, 3.40, 0.0]), "its end and the body");
        assert!(!meets(0.0, [0.0, 3.42, 0.0]));
        assert!(!meets(0.0, [1.2, 1.2, 0.0]), "beside it");
        assert!(meets(0.0, [1.2, 2.9, 0.0]), "it is wide at its end");
        assert!(!meets(0.0, [0.0, 1.2, 4.0]), "over it");
        assert!(!meets(std::f32::consts::PI, [0.0, 1.2, 0.0]), "it turned");
        assert!(meets(std::f32::consts::PI, [0.0, -1.2, 0.0]));
    }

    /// Retail: a player beside the siphon's wedge and in the box around it was hit in 20 of 26
    /// samples. The box does not turn with the mob, it goes around the turned box of the wedge.
    #[test]
    fn a_boxed_volume_takes_who_is_in_the_box_around_it() {
        const HERE: Position = Position {
            x: 0.0,
            y: 0.0,
            z: 50.0,
        };
        let meets = |shape: PulseShape, yaw: f32, away: [f32; 3]| {
            let frame = body_frame(HERE, yaw);
            let shape = PulseShape::Boxed(Box::new(shape));
            let placed = Placed::of(&shape, frame, frame).expect("shape");
            placed.meets(off(HERE, away), PLAYER_CAPSULE)
        };
        let wedge = || wedge().shape;
        assert!(meets(wedge(), 0.0, [1.2, 1.2, 0.0]), "beside the wedge");
        assert!(!meets(wedge(), 0.0, [1.2, 3.42, 0.0]), "past its end");
        assert!(!meets(wedge(), 0.0, [1.2, 0.0, 0.0]), "short of it");
        assert!(meets(wedge(), std::f32::consts::PI, [1.2, -1.2, 0.0]));
        // an eighth of a turn: the box is wider than the wedge is anywhere
        let aslant = std::f32::consts::FRAC_PI_4;
        assert!(meets(wedge(), aslant, [-0.1, 2.9, 0.0]));
        assert!(
            meets(wedge(), aslant, [0.7, 1.2, 0.0]),
            "beside each corner"
        );
        assert!(!meets(wedge(), aslant, [1.0, 1.2, 0.0]));

        const RADIUS_M: f32 = 3.0;
        let pillar = || {
            PulseShape::Solid(ShapeKind::Cylinder {
                radius_m: RADIUS_M,
                half_height_m: 1.0,
            })
        };
        assert!(meets(pillar(), 0.0, [2.9, 2.9, 0.0]), "its corner");
        assert!(!meets(pillar(), 0.0, [3.5, 0.0, 0.0]));
        // retail: the core of the seraph's pyre, turned by 26 degrees, hit beside its circle
        assert!(meets(pillar(), aslant, [4.1, 4.1, 0.0]));
        assert!(!meets(pillar(), aslant, [4.7, 0.0, 0.0]));
    }

    const BOSS_SPELL: &str = "AI_Boss_Area";
    const OTHER_ROW: &str = "Test_Mob_Other";

    /// A round volume of `radius_m` that hits each second.
    fn round(radius_m: f32) -> PulseVolume {
        PulseVolume {
            every_ms: Some(1_000),
            shape: PulseShape::Solid(ShapeKind::Sphere { radius_m }),
            ..wedge()
        }
    }

    /// A mob that fights and has the spell `spell`.
    fn boss_with(spell: SpellRow) -> SimWorld {
        let ability = row(serde_json::json!({ "ability_id": LIFE_STEAL, "on_hit": true }));
        fighting_mob(ability, vec![spell], Vec::new())
    }

    /// A mob whose spell `spell` stands at the mob from [`NOW`].
    fn boss(spell: SpellRow) -> SimWorld {
        let mut world = boss_with(spell);
        let data = std::sync::Arc::clone(&world.combat.data);
        let spell = data.spell_by_id(BOSS_SPELL).expect("spell");
        let at = mob_at(&world);
        world.cast_mob_spell(mob(), spell, None, (at, NOW));
        world
    }

    fn boss_spell(duration_ms: i64, pulses: Vec<PulseVolume>) -> SpellRow {
        SpellRow {
            damage_row: Some(OTHER_ROW.to_owned()),
            target_types: None,
            pulses,
            ..spell(BOSS_SPELL, Some(5.0), duration_ms, &[])
        }
    }

    /// Retail: `AI_Evil_Knight_Fire_Champion_Eruption` and three more hit twice at once with the
    /// row of their spell; one of another row hits once.
    #[test]
    fn a_standing_area_hits_at_its_beat_and_twice_at_first_with_its_own_row() {
        let hits = |own_row: &str| {
            let mut world = boss(SpellRow {
                damage_row: Some(own_row.to_owned()),
                ..boss_spell(3_500, vec![round(4.0)])
            });
            let near = off(mob_at(&world), [0.0, 4.3, 0.0]);
            stand(&mut world, near);
            (0..=4_000 / TICK_MS)
                .filter_map(|tick| {
                    world.tick_spell_areas(NOW + tick * TICK_MS);
                    let hits = world.take_spell_area_mob_hits().len();
                    (hits > 0).then_some((tick * TICK_MS, hits))
                })
                .collect::<Vec<_>>()
        };
        let beats: Vec<u64> = (0..4_u64)
            .scan(0, |next, _| {
                let at = *next;
                *next = (at + 1_000_u64).next_multiple_of(TICK_MS);
                Some(at)
            })
            .collect();
        let of = |first: usize| {
            beats
                .iter()
                .map(|at| (*at, if *at == 0 { first } else { 1 }))
                .collect::<Vec<_>>()
        };
        assert_eq!(hits(OTHER_ROW), of(1));
        assert_eq!(hits(TEST_MOB_ROW), of(2));
    }

    #[test]
    fn endless_beats_of_a_fight_end_with_the_reset_of_its_mob() {
        let mut world = boss_with(boss_spell(-1, vec![round(4.0)]));
        tree_cast(&mut world, mob(), BOSS_SPELL, NOW);
        let near = off(mob_at(&world), [0.0, 2.0, 0.0]);
        stand(&mut world, near);
        assert_eq!(hit_ticks(&mut world, 0..1), [0]);
        world.mobs.end_reset(mob());
        world.cast_mob_spells(NOW + TICK_MS);
        assert!(world.spell_areas.is_empty());
        assert_eq!(hit_ticks(&mut world, 1..90), [0_u64; 0]);
    }

    /// Retail: `Dungeon_CutlassKeys00_TornadoTrap` hit for its own 6,000 times its row's 0.2, not
    /// for the damage of the siren that cast it.
    #[test]
    fn a_volume_with_its_own_base_damage_does_not_take_its_mobs() {
        const OWN: u32 = 60;
        let amount = |base| {
            let volume = PulseVolume { base, ..round(4.0) };
            let mut world = boss(boss_spell(3_000, vec![volume]));
            let near = mob_at(&world);
            stand(&mut world, near);
            world.tick_spell_areas(NOW);
            match world.take_spell_area_mob_hits()[..] {
                [AttackOutcome::Hit { amount, .. }] => amount,
                ref other => panic!("one hit: {other:?}"),
            }
        };
        assert_eq!(amount(PulseBase::Fixed(OWN)), OWN);
        assert_ne!(amount(PulseBase::Caster), OWN);
    }

    /// retail: a boss's `AI_Boss_Victory_Wipe` ended 13 downed players, its volume has no
    /// `m_doNotKillOnDeathsDoor`
    #[test]
    fn a_volume_ends_a_downed_player_unless_it_spares_him() {
        let hits = |spares_downed: bool| {
            let volume = PulseVolume {
                spares_downed,
                ..round(4.0)
            };
            let mut world = boss(boss_spell(3_000, vec![volume]));
            let near = mob_at(&world);
            stand(&mut world, near);
            crate::world::attack::tests::put_at_door(&mut world, 1, (NOW, 0));
            world.tick_spell_areas(NOW);
            world.take_spell_area_mob_hits()
        };
        assert!(hits(true).is_empty());
        assert_eq!(hits(false), [AttackOutcome::Killed { target: 1 }]);
    }

    #[test]
    fn a_volume_hits_only_while_it_is_on() {
        let late = PulseVolume {
            from_ms: 500,
            until_ms: Some(700),
            ..round(4.0)
        };
        let mut world = boss(boss_spell(3_000, vec![late]));
        let near = mob_at(&world);
        assert_eq!(hit_ticks(&mut world, 0..15), [0_u64; 0]);
        stand(&mut world, off(near, [0.0, 9.0, 0.0]));
        assert_eq!(hit_ticks(&mut world, 15..18), [0_u64; 0], "far away");
        stand(&mut world, near);
        assert_eq!(hit_ticks(&mut world, 18..19), [18]);
        assert_eq!(hit_ticks(&mut world, 19..90), [0_u64; 0], "it is off");
        assert!(world.spell_areas.is_empty(), "it ended");
    }

    /// Retail: `AI_Naga_AngryEarth_MassiveAOE` hit one time, 7.1 s after its card;
    /// `AI_Swamp_Archer_Volley` 16 times of 16 one time, 1.2 s after it, though its row is its
    /// spell's.
    #[test]
    fn a_volume_without_a_beat_hits_one_time_as_it_comes_on() {
        const ENDS_MS: u64 = 1_000;
        let burst = |from_ms: u64| PulseVolume {
            every_ms: None,
            from_ms,
            until_ms: Some(from_ms),
            damage_row: OTHER_ROW.to_owned(),
            ..round(4.0)
        };
        let hits = |from_ms: u64| {
            let mut world = boss(boss_spell(1_000, vec![burst(from_ms)]));
            let near = mob_at(&world);
            stand(&mut world, near);
            hit_ticks(&mut world, 0..90)
        };
        assert_eq!(hits(0), [0]);
        assert_eq!(hits(500), [500_u64.div_ceil(TICK_MS)]);
        assert_eq!(hits(ENDS_MS), [ENDS_MS.div_ceil(TICK_MS)], "as it ends");
    }

    /// A volume that its slice moves 20 m in 0.1 s passes no player by.
    #[test]
    fn a_moved_volume_hits_what_it_passes() {
        let pose = |ahead_m: f32| Rigid {
            translation: [0.0, ahead_m, 1.0],
            ..Rigid::IDENTITY
        };
        let fast = PulseVolume {
            path: PulsePath {
                step_ms: 100,
                poses: vec![pose(0.0), pose(20.0)],
                lap_from: None,
            },
            ..round(0.5)
        };
        let mut world = boss(boss_spell(2_000, vec![fast]));
        let on_the_way = beside(&world, 0.0, 7.0);
        stand(&mut world, on_the_way);
        assert_eq!(hit_ticks(&mut world, 0..30).len(), 1);
        let mut world = boss(boss_spell(
            2_000,
            vec![PulseVolume {
                path: PulsePath {
                    step_ms: 100,
                    poses: vec![pose(0.0), pose(20.0)],
                    lap_from: None,
                },
                ..round(0.5)
            }],
        ));
        let aside = beside(&world, 3.0, 7.0);
        stand(&mut world, aside);
        assert_eq!(hit_ticks(&mut world, 0..30), [0_u64; 0]);
    }

    /// Retail: 200 of 201 areas with `EndOnCasterDeath` went with their mob, 36 of 742 without it.
    #[test]
    fn an_area_goes_with_its_mob_when_its_row_says_so() {
        for ends in [true, false] {
            let mut world = boss(boss_spell(3_000, vec![round(4.0)]));
            world.spell_areas[0].ends_with_caster = ends;
            world.tick_spell_areas(NOW);
            kill(&mut world);
            world.tick_spell_areas(NOW + TICK_MS);
            assert_eq!(world.spell_areas.is_empty(), ends);
        }
        let mut endless = boss(boss_spell(-1, vec![round(4.0)]));
        endless.tick_spell_areas(NOW + 60_000);
        assert_eq!(endless.spell_areas.len(), 1, "no end but its mob's");
        kill(&mut endless);
        endless.tick_spell_areas(NOW + 60_000 + TICK_MS);
        assert!(endless.spell_areas.is_empty());
    }

    /// Retail: `Rune_SpinningSwords_AttachedToPlayer` hit once as it opened, then after 0.7 s and
    /// 1.4 s; its row is the row of its volume.
    #[test]
    fn a_players_attached_area_hits_once_at_first_and_goes_with_the_player() {
        use nw_formats::mannequin::CastKind;
        use nw_sim_core::Motion;

        use crate::combat::test_support::test_source;
        use crate::world::spell_areas::tests::world_of;
        use crate::world::tests::{join, test_spawn};
        const PLAYER: u64 = 1;
        const GAP_M: f32 = 2.0;
        const AWAY_M: f32 = 40.0;
        const BEAT_TICKS: u64 = 700_u64.div_ceil(TICK_MS);
        let source = test_source();
        let own_row = source.attacks[0].damage_id.clone();
        let mut world = world_of(source, test_spawn(0.0));
        join(&mut world, PLAYER, GAP_M);
        let entity = world.player_by_number(PLAYER).expect("player");
        let swords = SpellRow {
            attach_to_owner: true,
            cast_distance_m: Some(0.0),
            damage_row: Some(own_row.clone()),
            pulses: vec![PulseVolume {
                every_ms: Some(700),
                damage_row: own_row,
                hits: PulseTargets::Foes,
                ..round(4.0)
            }],
            ..spell(
                "Rune_SpinningSwords_AttachedToPlayer",
                Some(4.0),
                7_000,
                &[],
            )
        };
        world.cast_ability_spell(entity, "Test", &swords, CastKind::Plain, NOW);
        let hits = |world: &mut SimWorld, ticks: std::ops::Range<u64>| {
            ticks
                .flat_map(|tick| {
                    let results = world.tick_spell_areas(NOW + tick * TICK_MS);
                    let hits = results.iter().filter(|result| result.is_ok()).count();
                    std::iter::repeat_n(tick, hits)
                })
                .collect::<Vec<_>>()
        };
        let two_beats = 2 * BEAT_TICKS;
        assert_eq!(
            hits(&mut world, 0..two_beats + 1),
            [0, BEAT_TICKS, two_beats]
        );
        let limits = world.settings.limits;
        let mut body = world.world.get_mut::<Body>(entity).expect("body");
        let away = off(body.motion.position(), [AWAY_M, 0.0, 0.0]);
        body.motion = Motion::new(away, NOW, &limits);
        assert_eq!(
            hits(&mut world, two_beats + 1..two_beats + 2 * BEAT_TICKS),
            [0_u64; 0],
            "the swords went with the player"
        );
    }

    /// Client data: the volumes of `AI_Torso_Boss_Overload` name `AIAggroShareCast`.
    #[test]
    fn a_volume_for_mobs_hits_the_mobs_of_its_category() {
        let of = |category: &str| PulseVolume {
            hits: PulseTargets::Mobs(category.to_owned()),
            ..round(4.0)
        };
        let mut world = boss(boss_spell(1_000, vec![of("NoSuchCategory")]));
        world.tick_spell_areas(NOW);
        assert!(world.take_spell_area_mob_hits().is_empty());
        let class = {
            let mobs = &world.mobs;
            let own = mobs.ai().data().archetypes[0].classes.first().copied();
            own.map(|class| mobs.ai().data().name(class).to_owned())
        };
        let mut world = boss(boss_spell(1_000, vec![of(&class.expect("a class"))]));
        world.tick_spell_areas(NOW);
        let hits = world.take_spell_area_mob_hits();
        assert!(
            matches!(hits[..], [AttackOutcome::Hit { target, .. }] if target == mob()),
            "{hits:?}"
        );
    }
}
