// SPDX-License-Identifier: AGPL-3.0-or-later
//! the spells that the mobs throw ([`SpellThrow`]): the waves, orbs and hatchets of the bosses. Each is
//! a projectile entity of its own ([`super::super::shot_entity`]) that flies its way tick by tick.
//!
//! Observed (retail, 1,557 shots of 34 slices in 96 recordings): one with the collision filter
//! `PhysicsParticles_StaticsAndDynamics` goes through the players and hits each one time with its box;
//! any other ends on the first body. Both end on the level. Where one ends its second spell opens,
//! 0 to 34 ms later, and hangs on the body it met; at the end of its lifetime none does (0 of the
//! 1,557). An orb splits there ([`SpellSplit`]).

use nw_content::combat::PLAIN_SCALE;
use nw_content::player_attacks::ShapeKind;
use nw_content::spell_throws::{SpellSplit, SpellThrow, ThrowStart};
use nw_messages::projectile_state::ProjectileState;
use nw_sim_core::yaw_toward;

use super::super::hit_shape::{PLAYER_CAPSULE, SweptShape, body_frame};
use super::super::mob_shot::{lead, whole_ms};
use super::super::projectile::{AimLine, muzzle_of};
use super::super::shot_entity::{ProjectileSpawn, velocity};
use super::super::turrets::point_on;
use super::*;
use crate::mob_ai::ThrowAim;

/// from the end of a thrown spell to its second spell: the next tick
const SECOND_AFTER_MS: u64 = 1;
/// how often the way of a tick is halved to find where it meets the terrain: to a centimetre
const TERRAIN_HALVINGS: u32 = 8;

/// a spell that a mob threw, on its way
#[derive(Debug, Clone, PartialEq)]
pub(in crate::world) struct ThrownSpell {
    /// what it hits with; it starts with its flight
    area: SpellArea,
    /// the damage table of its mob
    table: Option<String>,
    /// the slot key of its projectile entity
    shot: Option<u64>,
    start: Position,
    line: AimLine,
    /// where it is
    at: Position,
    /// when it splits, once its flight is over
    splits_ms: Option<u64>,
}

/// where a throw starts and along which line it goes
type Way = (Position, AimLine);

/// where the mob of scale `scale` at `at`, that looks along `yaw`, throws `throw` from
fn start_of(throw: &SpellThrow, (at, yaw): (Position, f32), scale: f32) -> Position {
    match throw.start {
        ThrowStart::Character(offset_m) | ThrowStart::Place(offset_m) => {
            beside(at, yaw, offset_m.map(|metres| metres * scale))
        }
        ThrowStart::Joint(offset_m) => beside(at, yaw, offset_m),
    }
}

/// the way of a throw from `start` that aims at nobody, of a mob at `at` that looks along `yaw`: level,
/// but one that leaves the character goes to the ground [`SpellThrow::range_m`] ahead
fn way_ahead(
    throw: &SpellThrow,
    aim: ThrowAim,
    (at, yaw): (Position, f32),
    start: Position,
) -> AimLine {
    let sinks = matches!(throw.start, ThrowStart::Character(_)) && !aim.level;
    let level_pitch = if sinks {
        (start.z - at.z).atan2(throw.range_m)
    } else {
        0.0
    };
    AimLine {
        yaw: yaw + throw.turn_rad,
        // a pitch down is positive here
        pitch: throw
            .unaimed_pitch_rad
            .map_or(level_pitch, |up_rad| -up_rad),
    }
}

/// the way of a throw from `start` at a player who stands at `target` and moves at `velocity`, of a
/// mob at `at`: at the middle of the body, as `aim` says
fn way_at(
    throw: &SpellThrow,
    aim: ThrowAim,
    (at, start): (Position, Position),
    (target, velocity): (Position, [f32; 2]),
) -> AimLine {
    let flight_s = throw.flight.time_to(start.horizontal_distance(target));
    let target = match aim.lead_max_rad.zip(flight_s) {
        Some((most_rad, flight_s)) => lead(start, target, velocity, flight_s, most_rad),
        None => target,
    };
    let goal = beside(muzzle_of(target), yaw_toward(at, target), aim.offset_m);
    AimLine {
        yaw: yaw_toward(start, goal) + throw.turn_rad,
        pitch: if aim.level {
            0.0
        } else {
            (start.z - goal.z).atan2(start.horizontal_distance(goal))
        },
    }
}

/// the place `share` of the way from `from` to `to`
fn between(from: Position, to: Position, share: f32) -> Position {
    Position {
        x: from.x + (to.x - from.x) * share,
        y: from.y + (to.y - from.y) * share,
        z: from.z + (to.z - from.z) * share,
    }
}

/// how much of the way from `from` to `to` is behind where it is nearest to `point`
fn share_nearest(from: Position, to: Position, point: Position) -> f32 {
    let way = [to.x - from.x, to.y - from.y, to.z - from.z];
    let away = [point.x - from.x, point.y - from.y, point.z - from.z];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let square = dot(way, way);
    if square > 0.0 {
        (dot(away, way) / square).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl ThrownSpell {
    /// where it is `since_ms` after its start
    fn place(&self, throw: &SpellThrow, since_ms: u64) -> Position {
        // a flight of some seconds
        #[allow(clippy::cast_precision_loss)]
        let time_s = since_ms as f32 / MS_PER_S;
        let on_line = point_on(self.start, self.line, throw.flight.distance_at(time_s));
        Position {
            z: on_line.z - throw.flight.drop_at(time_s),
            ..on_line
        }
    }
}

impl SimWorld {
    /// mob `mob`, that stands at `at` and looks along `yaw`, throws `spell` as `cast` says
    pub(super) fn throw_mob_spell(
        &mut self,
        (mob, at, yaw): (u64, Position, f32),
        spell: &MobSpell,
        cast: &SpellCast,
        now_ms: u64,
    ) {
        let Some(throw) = spell.row.thrown.as_deref() else {
            return;
        };
        let start = start_of(throw, (at, yaw), self.mobs.model_scale(mob));
        let aims = cast.aim && throw.unaimed_pitch_rad.is_none();
        let target = cast.target.filter(|_| aims).map(|(target, seen_at)| {
            let now = self.shot_target(target);
            now.unwrap_or((seen_at, [0.0; 2]))
        });
        let line = match target {
            Some(target) => way_at(throw, cast.throw, (at, start), target),
            None => way_ahead(throw, cast.throw, (at, yaw), start),
        };
        let weapon = cast.weapon.as_deref();
        let weapon = weapon.and_then(|weapon| self.combat.data.thrown_weapon(weapon));
        self.launch_spell(
            (mob, spell, cast.table.as_deref()),
            (start, line),
            weapon,
            now_ms,
        );
    }

    /// the thrown spell `spell` of mob `mob`, whose damage table is `table`, starts its way `way`;
    /// `weapon` is the row of the weapon it shows
    fn launch_spell(
        &mut self,
        (mob, spell, table): (u64, &MobSpell, Option<&str>),
        (start, line): Way,
        weapon: Option<u32>,
        now_ms: u64,
    ) {
        let Some(area) = self.mob_spell_area(mob, spell, table, (start, now_ms)) else {
            return;
        };
        let area = SpellArea {
            yaw: line.yaw,
            holder: AreaHolder::Level,
            ..area
        };
        let shot = self.spawn_thrown_entity(&area, (start, line), weapon, now_ms);
        tracing::debug!(mob, spell = %spell.row.id, ?start, ?line, shot, "mob throws a spell");
        self.thrown_spells.push(ThrownSpell {
            area,
            table: table.map(str::to_owned),
            shot,
            start,
            line,
            at: start,
            splits_ms: None,
        });
    }

    /// spawns the projectile entity of the thrown spell `area` on its way; gives its slot key. `None`
    /// without a slice in the table.
    ///
    /// Observed (retail): the card, the states of the slice, nobody's ownership and the projectile
    /// state; one that goes through bodies, the blast of the empress and a siphon name their spell,
    /// the siphon with its whole state, on itself.
    fn spawn_thrown_entity(
        &mut self,
        area: &SpellArea,
        (start, line): Way,
        weapon: Option<u32>,
        now_ms: u64,
    ) -> Option<u64> {
        let throw = area.spell.thrown.as_deref()?;
        let spell = lowercase_crc32(&area.spell.id);
        let slice = self.content.spell_slices.of(None, spell).cloned()?;
        let shot = slice.shot?;
        let rest = rest_states(&slice)?;
        let table = match &area.caster {
            AreaCaster::Mob { table } => table.as_deref(),
            AreaCaster::Player { .. } | AreaCaster::GameMode => None,
        };
        let row = table.zip(area.spell.damage_row.as_deref());
        let damage = row.and_then(|(table, row)| {
            let index = self.mobs.ai().data().damage_row_index(table, row);
            if index.is_none() {
                tracing::warn!(table, row, "thrown spell: row not in its table");
            }
            Some((lowercase_crc32(table), index?))
        });
        let (damage_table, damage_row) = damage.unwrap_or_default();
        let spawn = ProjectileSpawn {
            asset: slice.asset,
            component: shot.component,
            position_component: None,
            state: ProjectileState {
                velocity: Some(velocity(line, throw.flight.base_speed_mps)),
                owner: Some(facet_entity(area.source)),
                ranged_attack: Some(throw.attack),
                thrown_weapon: weapon,
                damage_table: Some(damage_table),
                damage_row: Some(damage_row),
                ..ProjectileState::default()
            },
            muzzle: start,
            flying_ms: whole_ms(throw.flight.lifetime_s),
            stuck_ms: whole_ms(shot.stuck_s),
        };
        let place = WorldPosition::from_metres(start.x, start.y, start.z)?;
        let place = (place, yaw_rotation(line.yaw));
        let (siphon, names_spell, source) = (area.spell.siphon, throw.names_spell, area.source);
        let others = |gde_ref: [u8; RAW_ID_LEN]| {
            let state = if siphon {
                SpellState {
                    attachment: Some(spell_ref(gde_ref)),
                    ..spell_state(spell, place, source)
                }
            } else {
                SpellState {
                    spell: Some(spell),
                    ..SpellState::default()
                }
            };
            let mut states = spell_members(&slice, state, None);
            states.retain(|own| names_spell || !matches!(own.state, MemberState::Spell(_)));
            states.extend(rest);
            states
        };
        self.spawn_projectile_with(spawn, others, now_ms)
            .map(|(number, _)| number)
    }

    /// what `mob` and what it made threw goes: the fight is over
    pub(super) fn end_thrown_of(&mut self, mob: u64, now_ms: u64) {
        let mobs = &self.mobs;
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.thrown_spells)
            .into_iter()
            .partition(|thrown| mobs.comes_from(thrown.area.source, mob));
        self.thrown_spells = kept;
        for thrown in &gone {
            self.end_mob_area(&thrown.area, now_ms);
            if let Some(shot) = thrown.shot {
                self.end_shot_entity(shot);
            }
        }
    }

    /// the thrown spells go on to where they are at `now_ms`
    pub(super) fn tick_thrown_spells(&mut self, now_ms: u64) {
        for mut thrown in std::mem::take(&mut self.thrown_spells) {
            let Some(throw) = thrown.area.spell.thrown.take() else {
                continue;
            };
            if self.fly(&mut thrown, &throw, now_ms) {
                thrown.area.spell.thrown = Some(throw);
                self.thrown_spells.push(thrown);
            } else {
                self.end_gifts(&thrown.area, now_ms);
                if thrown.area.spell.clear_on_end {
                    self.clear_area(&thrown.area, &[], &thrown.area.players_in);
                }
            }
        }
    }

    /// `thrown` flies on as `throw` until `now_ms` and hits whom it meets; whether it goes on
    fn fly(&mut self, thrown: &mut ThrownSpell, throw: &SpellThrow, now_ms: u64) -> bool {
        if thrown.area.ends_with_caster && !self.mob_lives(thrown.area.source) {
            if let Some(shot) = thrown.shot {
                self.end_shot_entity(shot);
            }
            return false;
        }
        if let Some((splits_ms, split)) = thrown.splits_ms.zip(throw.split.as_ref()) {
            let splits = now_ms >= splits_ms;
            if splits {
                self.split(thrown, split, now_ms);
            }
            return !splits;
        }
        let since_ms = now_ms.saturating_sub(thrown.area.starts_ms);
        let life_ms = whole_ms(throw.flight.lifetime_s);
        let (from, to) = (thrown.at, thrown.place(throw, since_ms.min(life_ms)));
        let level = self.level_between(from, to);
        thrown.at = level.map_or(to, |(at, _)| at);
        thrown.area.centre = thrown.at;
        let table = match &thrown.area.caster {
            AreaCaster::Mob { table } => table.clone(),
            AreaCaster::Player { .. } | AreaCaster::GameMode => None,
        };
        let yaw = thrown.line.yaw;
        let frames = [from, thrown.at].map(|at| body_frame(at, yaw));
        if throw.passes_bodies {
            let shape = ShapeKind::Box {
                half_extents_m: throw.half_box_m,
            };
            let met = self.players_swept(shape, frames);
            self.mob_area_on_players(&mut thrown.area, table.as_deref(), &met, now_ms);
        } else if let Some((player, number, at)) =
            self.first_player_met((from, thrown.at), throw.radius_m, frames)
        {
            (thrown.at, thrown.area.centre) = (at, at);
            self.mob_area_on_players(&mut thrown.area, table.as_deref(), &[player], now_ms);
            if let Some(shot) = thrown.shot {
                self.shot_entity_hit(shot, (number, None), at, now_ms);
            }
            self.open_second(thrown, throw, AreaHolder::Target(number), now_ms);
            return false;
        }
        self.pulse_pass(&mut thrown.area, now_ms);
        self.gift_pass(&mut thrown.area, now_ms);
        if let Some((at, entity)) = level {
            if let Some(shot) = thrown.shot {
                self.shot_entity_on_level(shot, entity, at, now_ms);
            }
            self.open_second(thrown, throw, AreaHolder::Level, now_ms);
            return false;
        }
        if since_ms < life_ms {
            return true;
        }
        thrown.splits_ms = throw
            .split
            .as_ref()
            .map(|split| thrown.area.starts_ms + life_ms + split.after_ms);
        thrown.splits_ms.is_some()
    }

    /// where the way from `from` to `to` meets the level, a solid or the terrain, and the solid's
    /// entity; `None` when it meets neither
    fn level_between(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        if let Some(stop) = self.level_stop(from, to) {
            return Some((stop.at, stop.entity));
        }
        let under = |share: f32| {
            let at = between(from, to, share);
            let height = self.ground.height_at(at.x, at.y);
            height.is_some_and(|height| at.z <= height)
        };
        if !under(1.0) {
            return None;
        }
        let (mut above, mut below) = (0.0, 1.0);
        for _ in 0..TERRAIN_HALVINGS {
            let middle = (above + below) / 2.0;
            if under(middle) {
                below = middle;
            } else {
                above = middle;
            }
        }
        Some((between(from, to, below), None))
    }

    /// the players that `shape` meets on its way from the first of `frames` to the second
    fn players_swept(&mut self, shape: ShapeKind, [from, to]: [Rigid; 2]) -> Vec<Entity> {
        let [x, y, z] = to.translation;
        let swept = SweptShape { shape, from, to };
        self.players_met((Position { x, y, z }, swept.reach_m()), |feet| {
            swept.touches(feet, PLAYER_CAPSULE)
        })
    }

    /// the first player that a ball of `radius_m` meets on `way`, its number, and where the ball is then
    fn first_player_met(
        &mut self,
        (from, to): (Position, Position),
        radius_m: f32,
        frames: [Rigid; 2],
    ) -> Option<(Entity, u64, Position)> {
        let met = self.players_swept(ShapeKind::Sphere { radius_m }, frames);
        let places = met.into_iter().filter_map(|player| {
            let feet = self.world.get::<Body>(player)?.motion.position();
            let share = share_nearest(from, to, muzzle_of(feet));
            Some((player, share))
        });
        let (player, share) = places.min_by(|a, b| a.1.total_cmp(&b.1))?;
        let number = self.world.get::<Player>(player)?.number;
        Some((player, number, between(from, to, share)))
    }

    /// the second spell of `thrown` opens where it ended, on `holder`; a siphon only on a body
    fn open_second(
        &mut self,
        thrown: &ThrownSpell,
        throw: &SpellThrow,
        holder: AreaHolder,
        now_ms: u64,
    ) {
        let on_level = holder == AreaHolder::Level;
        let second = throw.second.as_ref();
        let Some(second) = second.filter(|second| !(second.siphon && on_level)) else {
            return;
        };
        let Some(known) = self.combat.data.spell_by_id(&second.id).cloned() else {
            return;
        };
        let spell = MobSpell {
            row: second.clone(),
            ..known
        };
        let place = (thrown.at, now_ms.saturating_add(SECOND_AFTER_MS));
        let table = thrown.table.as_deref();
        let Some(area) = self.mob_spell_area(thrown.area.source, &spell, table, place) else {
            return;
        };
        let area = area.cast_by(&thrown.area.spell).held_by(holder);
        let held_off_m = self.area_owner_at(&area).map_or([0.0; 3], |body| {
            let at = thrown.at;
            [at.x - body.x, at.y - body.y, at.z - body.z]
        });
        self.open_spell_area(SpellArea {
            held_off_m,
            ends_with_reset: true,
            ..area
        });
    }

    /// `thrown` splits as `split` where its flight ended: each shot starts at the offset of its own
    /// spell, seen along the way of `thrown`, and goes level
    fn split(&mut self, thrown: &ThrownSpell, split: &SpellSplit, now_ms: u64) {
        let Some(spell) = self.combat.data.spell_by_id(&split.spell).cloned() else {
            return;
        };
        let Some(throw) = spell.row.thrown.as_deref() else {
            return;
        };
        let start = start_of(throw, (thrown.at, thrown.line.yaw), PLAIN_SCALE);
        for turn_rad in &split.turns_rad {
            let line = AimLine {
                yaw: thrown.line.yaw + turn_rad,
                pitch: 0.0,
            };
            let caster = (thrown.area.source, &spell, thrown.table.as_deref());
            self.launch_spell(caster, (start, line), None, now_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_abilities::{
        PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume,
    };
    use nw_content::player_attacks::Flight;
    use nw_content::spell_slices::SpellSlices;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_sim_core::Ground;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell, stand};
    use super::*;
    use crate::config::TICK_MS;
    use crate::mob_ai::test_support::TEST_MOB_ROW;
    use crate::world::passives::tests::{fighting_mob, row};
    use crate::world::tests::NOW;

    const THROWN: &str = "AI_Thrown";
    const SECOND: &str = "AI_Thrown_Burst";
    const PIECE: &str = "AI_Thrown_Piece";
    const NEAR_M: f32 = 0.02;
    const NEAR_DEG: f32 = 0.1;

    /// the wave of the first phase of Isabella
    fn wave() -> SpellThrow {
        SpellThrow {
            attack: 100,
            flight: Flight {
                base_speed_mps: 10.0,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2: 0.0,
                lifetime_s: 1.0,
                launch: None,
            },
            range_m: 100.0,
            radius_m: 0.1,
            passes_bodies: true,
            start: ThrowStart::Character([0.0, 1.5, 1.25]),
            turn_rad: 0.0,
            unaimed_pitch_rad: None,
            half_box_m: [2.0, 0.5, 1.0],
            names_spell: true,
            second: None,
            split: None,
        }
    }

    /// a hatchet that ends on the first body and bursts there
    fn hatchet() -> SpellThrow {
        SpellThrow {
            passes_bodies: false,
            names_spell: false,
            second: Some(burst()),
            ..wave()
        }
    }

    /// `AttachToOwner` 1, as `AI_GhastlyHatchet_StickyHatchetBoom`
    fn burst() -> SpellRow {
        SpellRow {
            attach_to_owner: true,
            ..spell(SECOND, Some(3.0), 2_000, &[])
        }
    }

    fn thrown_row(id: &str, throw: SpellThrow) -> SpellRow {
        SpellRow {
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            thrown: Some(Box::new(throw)),
            ..spell(id, None, 1_000, &[])
        }
    }

    /// a mob that can throw `throw`, and a slice for each of its spells; player 1 is far away
    fn world_of(throw: SpellThrow) -> SimWorld {
        let ability = row(serde_json::json!({ "ability_id": "Test", "on_hit": true }));
        let piece = SpellThrow {
            start: ThrowStart::Place([0.0; 3]),
            second: None,
            ..wave()
        };
        let rows = vec![thrown_row(THROWN, throw), burst(), thrown_row(PIECE, piece)];
        let mut world = fighting_mob(ability, rows, Vec::new());
        let slice = |id: &str, asset: u8| {
            serde_json::json!({
                "spell": lowercase_crc32(id),
                "asset": format!("{asset:02x}").repeat(16),
                "spell_component": 4,
                "ownership_component": 1,
                "position_component": null,
                "members": [],
                "shot": { "component": 2, "stuck_s": 0.0 },
                "unfilled": [],
            })
        };
        let slices = serde_json::json!({ "spells": [slice(THROWN, 1), slice(PIECE, 2)] });
        std::sync::Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::parse(&slices.to_string()).expect("slices");
        let away = off(mob_at(&world), [200.0, 0.0, 0.0]);
        stand(&mut world, away);
        world
    }

    fn cast_at(target: Option<Position>, throw: ThrowAim) -> SpellCast {
        SpellCast {
            spell: THROWN.to_owned(),
            target: target.map(|at| (1, at)),
            aim: target.is_some(),
            throw,
            weapon: None,
            table: None,
        }
    }

    /// the mob, which looks along +y, throws at [`NOW`]
    fn throw(world: &mut SimWorld, cast: &SpellCast) {
        let data = std::sync::Arc::clone(&world.combat.data);
        let spell = data.spell_by_id(THROWN).expect("spell");
        let at = mob_at(world);
        world.throw_mob_spell((mob(), at, 0.0), spell, cast, NOW);
    }

    /// when each hit on a player came in the time from `from_ms` to `to_ms` after the throw
    fn run(world: &mut SimWorld, from_ms: u64, to_ms: u64) -> Vec<u64> {
        let ticks = (from_ms.next_multiple_of(TICK_MS)..=to_ms)
            .step_by(usize::try_from(TICK_MS).expect("a tick"));
        ticks
            .flat_map(|at_ms| {
                world.tick_spell_areas(NOW + at_ms);
                let hits = world.take_spell_area_mob_hits().len();
                std::iter::repeat_n(at_ms, hits)
            })
            .collect()
    }

    fn near(one: Position, other: Position) {
        let apart = one.horizontal_distance(other).hypot(one.z - other.z);
        assert!(apart < NEAR_M, "{one:?} is not {other:?}");
    }

    const MOB_AT: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 10.0,
    };

    /// Retail (medians): the sticky hatchet of the ghastly brute 0.97 m ahead and 1.53 m up, 1.40
    /// times its offset; the corrupted naga of any size at the place of its joint; an orb 4.5 m ahead.
    #[test]
    fn a_throw_starts_at_its_offset_as_big_as_its_mob() {
        const SCALE: f32 = 1.4;
        let of = |start: ThrowStart, yaw: f32| {
            let throw = SpellThrow { start, ..wave() };
            start_of(&throw, (MOB_AT, yaw), SCALE)
        };
        let offset_m = [0.0, 0.69, 1.1];
        near(
            of(ThrowStart::Character(offset_m), 0.0),
            off(MOB_AT, [0.0, 0.97, 1.54]),
        );
        let joint = [0.83, 2.9, 2.0];
        near(of(ThrowStart::Joint(joint), 0.0), off(MOB_AT, joint));
        // it looks along -x
        let west = std::f32::consts::FRAC_PI_2;
        near(
            of(ThrowStart::Place([1.0, 2.0, 0.5]), west),
            off(MOB_AT, [-2.8, 1.4, 0.7]),
        );
    }

    /// Retail: the waves of Isabella sink 0.7 degrees (1.25 m up over 100 m), the dive of the empress
    /// from the character 3.7 at a range of 20 m; the waves of Dracula, from the place, none; the one
    /// of the right hand turns 25 degrees.
    #[test]
    fn a_throw_at_nobody_goes_along_the_look_to_the_ground_at_its_range() {
        let line = |start: ThrowStart, range_m: f32, level: bool| {
            let throw = SpellThrow {
                start,
                range_m,
                turn_rad: 25_f32.to_radians(),
                ..wave()
            };
            let aim = ThrowAim {
                level,
                ..ThrowAim::default()
            };
            let from = start_of(&throw, (MOB_AT, 0.0), PLAIN_SCALE);
            way_ahead(&throw, aim, (MOB_AT, 0.0), from)
        };
        let up = [0.0, 0.0, 1.25];
        for (start, range_m, level, sinks_deg) in [
            (ThrowStart::Character(up), 100.0, false, 0.72),
            (ThrowStart::Character(up), 20.0, false, 3.58),
            (ThrowStart::Character(up), 100.0, true, 0.0),
            (ThrowStart::Place(up), 100.0, false, 0.0),
        ] {
            let line = line(start, range_m, level);
            assert!((line.pitch.to_degrees() - sinks_deg).abs() < NEAR_DEG);
            assert!((line.yaw.to_degrees() - 25.0).abs() < NEAR_DEG);
        }
    }

    /// Retail: the waves of the ice commander (44, at 0 degrees) and of Morgaine (95, at 5 degrees up)
    /// go along the look of the mob, and none at its target.
    #[test]
    fn a_wave_that_never_aims_goes_along_the_look_at_the_pitch_of_its_row() {
        for (pitch_deg, up) in [(0.0_f32, 0.0_f32), (-5.0, -5.0)] {
            let mut world = world_of(SpellThrow {
                unaimed_pitch_rad: Some(pitch_deg.to_radians()),
                ..wave()
            });
            let target = off(mob_at(&world), [6.0, 6.0, 0.0]);
            stand(&mut world, target);
            throw(&mut world, &cast_at(Some(target), ThrowAim::default()));
            let line = world.thrown_spells[0].line;
            assert!(line.yaw.abs() < 1e-4, "{line:?}");
            // a positive pitch of a line looks down
            assert!((line.pitch.to_degrees() + up).abs() < NEAR_DEG, "{line:?}");
        }
    }

    /// Retail: the bombs of a legion archer went 1.2 m over the feet of a still target, the
    /// hatchets 0.0 m; the shadow clones, level, 0.84 m as they started.
    #[test]
    fn an_aimed_throw_goes_through_the_middle_of_its_target() {
        const AWAY_M: f32 = 8.0;
        let target = off(MOB_AT, [0.0, AWAY_M, 1.0]);
        let start = off(MOB_AT, [0.0, 0.7, 1.5]);
        let over_feet_m = |aim: ThrowAim, moves: [f32; 2]| {
            let line = way_at(&wave(), aim, (MOB_AT, start), (target, moves));
            let run_m = start.horizontal_distance(target);
            let at_target = point_on(start, line, run_m / line.pitch.cos());
            (at_target.z - target.z, at_target.x - target.x)
        };
        let close = |(up, aside): (f32, f32), (up_m, aside_m): (f32, f32)| {
            assert!(
                (up - up_m).abs() < NEAR_M && (aside - aside_m).abs() < 0.05,
                "{up} {aside}"
            );
        };
        let plain = ThrowAim::default();
        close(over_feet_m(plain, [0.0; 2]), (1.0, 0.0));
        let low = ThrowAim {
            offset_m: [0.0, 0.0, -1.0],
            ..plain
        };
        close(over_feet_m(low, [0.0; 2]), (0.0, 0.0));
        let level = ThrowAim {
            level: true,
            ..plain
        };
        close(over_feet_m(level, [0.0; 2]), (0.5, 0.0));
        // a target that runs along +x: 0.73 s at 10 m/s
        let leads = ThrowAim {
            lead_max_rad: Some(0.5),
            ..plain
        };
        close(over_feet_m(leads, [2.0, 0.0]), (1.0, 1.46));
        close(over_feet_m(plain, [2.0, 0.0]), (1.0, 0.0));
    }

    /// Retail (Isabella, 1793222322079 unix ms): her wave goes through a player and hits it one time,
    /// up to its half width to the side.
    #[test]
    fn a_wave_hits_each_player_once_and_flies_on() {
        for (aside_m, hits) in [(0.0, 1), (2.3, 1), (2.6, 0)] {
            let mut world = world_of(wave());
            let at = off(mob_at(&world), [aside_m, 6.0, 0.0]);
            stand(&mut world, at);
            throw(&mut world, &cast_at(None, ThrowAim::default()));
            let met = run(&mut world, 0, 900);
            assert_eq!(met.len(), hits, "{aside_m} m to the side");
            // its front is 1.5 m ahead of the mob and 0.5 m deep: 3.6 m to go
            assert!(
                met.iter().all(|at_ms| (330..=430).contains(at_ms)),
                "{met:?}"
            );
            assert_eq!(world.thrown_spells.len(), 1, "it flies on");
            run(&mut world, 901, 1_100);
            assert!(world.thrown_spells.is_empty(), "its second is over");
            assert!(world.spell_areas.is_empty(), "nothing opens at its end");
        }
    }

    /// Retail: 334 sticky hatchets burst 0 to 34 ms after they met a body, and the burst went with
    /// the body.
    #[test]
    fn a_hatchet_ends_on_the_first_player_and_bursts_on_it() {
        let mut world = world_of(hatchet());
        let at = off(mob_at(&world), [0.0, 6.0, 0.0]);
        stand(&mut world, at);
        throw(&mut world, &cast_at(None, ThrowAim::default()));
        let met = run(&mut world, 0, 600);
        assert_eq!(met.len(), 1);
        assert!(world.thrown_spells.is_empty(), "it is over");
        let [burst] = &world.spell_areas[..] else {
            panic!("one burst");
        };
        assert_eq!(burst.spell.id, SECOND);
        assert_eq!(burst.holder, AreaHolder::Target(1));
        assert_eq!(burst.starts_ms, NOW + met[0] + SECOND_AFTER_MS);
        let held_m = burst.centre.horizontal_distance(at);
        run(&mut world, 601, 640);
        let moved = off(at, [3.0, 0.0, 0.0]);
        stand(&mut world, moved);
        run(&mut world, 641, 700);
        let burst = &world.spell_areas[0];
        assert!((burst.centre.horizontal_distance(moved) - held_m).abs() < NEAR_M);
    }

    #[test]
    fn a_throw_that_meets_nothing_opens_no_second_spell() {
        let mut world = world_of(hatchet());
        throw(&mut world, &cast_at(None, ThrowAim::default()));
        assert!(run(&mut world, 0, 1_500).is_empty());
        assert!(world.thrown_spells.is_empty());
        assert!(world.spell_areas.is_empty());
    }

    /// a floor at one height
    struct Floor(f32);

    impl Ground for Floor {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(self.0)
        }
    }

    /// Retail: a chain of Yonas opens only on a body (5 of 9), a sticky bomb on the ground too.
    #[test]
    fn a_throw_ends_on_the_ground_and_a_siphon_opens_there_not() {
        for siphon in [false, true] {
            let second = SpellRow { siphon, ..burst() };
            let mut world = world_of(SpellThrow {
                second: Some(second),
                range_m: 5.0,
                ..hatchet()
            });
            let at = mob_at(&world);
            world.ground = std::sync::Arc::new(Floor(at.z));
            throw(&mut world, &cast_at(None, ThrowAim::default()));
            run(&mut world, 0, 700);
            assert!(world.thrown_spells.is_empty(), "it met the ground");
            let opened: Vec<_> = world.spell_areas.iter().map(|area| area.centre).collect();
            assert_eq!(opened.len(), usize::from(!siphon));
            for centre in opened {
                near(centre, off(at, [0.0, 6.5, 0.0]));
            }
        }
    }

    /// Retail (`Savage-f7f920487d004b95`): four orbs 2,131 ms after the first, which flies 2.0 s, at
    /// 45, 135, 225 and 315 degrees.
    #[test]
    fn an_orb_splits_a_moment_after_its_flight() {
        let turns_rad: Vec<f32> = [45_f32, 135.0, 225.0, 315.0].map(f32::to_radians).into();
        let mut world = world_of(SpellThrow {
            split: Some(SpellSplit {
                after_ms: 100,
                turns_rad: turns_rad.clone(),
                spell: PIECE.to_owned(),
            }),
            ..wave()
        });
        let at = mob_at(&world);
        throw(&mut world, &cast_at(None, level()));
        run(&mut world, 0, 1_099);
        assert_eq!(world.thrown_spells.len(), 1, "not yet");
        run(&mut world, 1_100, 1_100 + TICK_MS);
        let pieces: Vec<_> = world.thrown_spells.iter().collect();
        assert_eq!(pieces.len(), 4);
        for (piece, turn_rad) in pieces.iter().zip(&turns_rad) {
            assert_eq!(piece.area.spell.id, PIECE);
            assert!((piece.line.yaw - turn_rad).abs() < 1e-4);
            near(piece.start, off(at, [0.0, 11.5, 1.25]));
        }
    }

    fn level() -> ThrowAim {
        ThrowAim {
            level: true,
            ..ThrowAim::default()
        }
    }

    #[test]
    fn a_throw_goes_with_its_mob_when_its_row_says_so() {
        for ends in [false, true] {
            let mut world = world_of(wave());
            throw(&mut world, &cast_at(None, level()));
            world.thrown_spells[0].area.ends_with_caster = ends;
            kill(&mut world);
            run(&mut world, 0, 100);
            assert_eq!(world.thrown_spells.is_empty(), ends);
        }
    }

    /// Retail: the card of a wave names its spell with no other field (`0101` and its crc), the one
    /// of a hatchet has no spell state.
    #[test]
    fn a_thrown_entity_names_its_spell_only_when_it_goes_through_bodies() {
        const SPELL_AT: u64 = 4;
        for (throw_row, named) in [(wave(), true), (hatchet(), false)] {
            let mut world = world_of(throw_row);
            throw(&mut world, &cast_at(None, level()));
            let number = world.thrown_spells[0].shot.expect("an entity");
            let members = world.stations.members(number).expect("members");
            let spell = members.iter().find(|own| own.component == SPELL_AT);
            assert_eq!(spell.is_some(), named);
            if let Some(member) = spell {
                let mut state = vec![1, 1];
                state.extend(lowercase_crc32(THROWN).to_be_bytes());
                let bytes = member.encode().expect("encodes");
                assert!(bytes.ends_with(&state), "{bytes:02x?}");
            }
            let shot = members.iter().find_map(|own| match own.state {
                MemberState::Projectile(state) => Some(state),
                _ => None,
            });
            let velocity = shot.and_then(|state| state.velocity).expect("a velocity");
            assert!((velocity[1] - 10.0).abs() < 1e-3, "{velocity:?}");
        }
    }

    #[test]
    fn what_a_mob_threw_goes_with_its_reset() {
        let mut world = world_of(wave());
        throw(&mut world, &cast_at(None, level()));
        assert_eq!((world.thrown_spells.len(), world.live_shots.len()), (1, 1));
        world.mobs.end_reset(mob());
        world.cast_mob_spells(NOW + TICK_MS);
        assert!(world.thrown_spells.is_empty());
        assert!(world.live_shots.is_empty(), "nobody sees it any more");
    }

    /// a volume of an orb goes with it: every 0.5 s in 2 m
    #[test]
    fn the_beat_of_an_orb_goes_with_it() {
        let mut row = thrown_row(THROWN, wave());
        row.damage_row = None;
        row.pulses = vec![PulseVolume {
            every_ms: Some(500),
            damage_table: None,
            damage_row: TEST_MOB_ROW.to_owned(),
            base: PulseBase::Caster,
            from_ms: 0,
            until_ms: None,
            hits: PulseTargets::Players,
            needs_sight: false,
            unblockable: false,
            spares_downed: false,
            shape: PulseShape::Solid(ShapeKind::Sphere { radius_m: 2.0 }),
            path: PulsePath::default(),
            entity: None,
        }];
        let ability = self::row(serde_json::json!({ "ability_id": "Test", "on_hit": true }));
        let mut world = fighting_mob(ability, vec![row], Vec::new());
        let at = off(mob_at(&world), [0.0, 9.0, 0.0]);
        stand(&mut world, at);
        let data = std::sync::Arc::clone(&world.combat.data);
        let spell = data.spell_by_id(THROWN).expect("spell");
        let from = mob_at(&world);
        world.throw_mob_spell((mob(), from, 0.0), spell, &cast_at(None, level()), NOW);
        let met = run(&mut world, 0, 1_000);
        // it is 2 m from the player after 0.55 s
        assert_eq!(met.len(), 1, "{met:?}");
        assert!(met[0] > 500, "{met:?}");
    }
}
