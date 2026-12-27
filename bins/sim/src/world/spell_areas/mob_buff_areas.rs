// SPDX-License-Identifier: AGPL-3.0-or-later
//! The areas of the elite buffs of a mob: the blast and the corruption pool at its death, the cold
//! aura and the rotating beams while it fights. An ability of
//! [`nw_content::passive_abilities::MOB_EVENT_ABILITIES`] casts each
//! ([`SimWorld::run_mob_events`]).
//!
//! They take a player by its body, not by the point at its feet. Observed (retail): the blast of
//! 5 m hit at up to 5.38 m and not at 5.43 m, nor a player 6 m higher; the pool of 4 m held players
//! at up to 4.45 m. The areas of all other spells keep their own rule.
//!
//! Observed (retail): an aura and the object that throws the beams hang on the mob (76 of 76) and
//! go when it dies or loses its target. A beam that stands stays its 20 s.

use nw_messages::DelayedEventState;
use nw_messages::timeline_state::TimelineState;
use nw_sim_core::character::{PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M};

use super::super::gates::{merge_members, timeline_member};
use super::super::passives::PassiveReady;
use super::pulses::Pulses;
use super::*;

const BLAST_SPELLS: [&str; 2] = nw_content::player_abilities::OWN_VOLUME_SPELLS;
const POOL_SPELL: &str = "AI_Corruption_Pool";
const AURA_SPELL: &str = "AI_FrostAura";
const BEAM_SPELL: &str = "AI_RotatingBeam";

/// `SpawnRate` of [`BEAM_SPELL`]. Observed (retail): 10.0 s between two beams, 122 times.
const BEAM_EVERY_MS: u64 = 10_000;
/// `CastRadius` of [`BEAM_SPELL`]: how far from the mob a beam stands at most. Observed (retail):
/// 205 of 209 within 5.5 m, and as many in each metre from 0 to 5 (45, 50, 35, 35, 39).
const BEAM_PLACE_M: f32 = 5.0;
/// From the throw to the beam's own object. Observed (retail): 0.1 s, 71 of 77 times.
const BEAM_THROW_MS: u64 = 100;
/// The beam slice (`Elite_rotatingbeam`, the `SecondaryPrefabPath` of [`BEAM_SPELL`]; Observed on
/// the retail cards).
const BEAM_ASSET: [u8; ASSET_ID_LEN] = 0x0bc1_917f_6198_5854_a9ae_a4bd_44ad_ef2f_u128.to_be_bytes();
/// The numbers of the beam slice's components.
const BEAM_POSITION: u64 = 1;
const BEAM_DESTROY: u64 = 2;
const BEAM_STARTS: [u64; 2] = [3, 4];
const BEAM_TIMELINE: u64 = 6;
/// The slice's timers: its `Damage` and its `Timeline` start at 1.0 s, it goes at 20.0 s.
const BEAM_START_MS: u64 = 1_000;
const BEAM_LASTING_MS: u64 = 20_000;
/// The versions of the timeline's lists before and after its start (Observed on the retail cards).
const TIMELINE_WAITS_VERSION: u64 = 2;
const TIMELINE_RUNS_VERSION: u64 = 4;
/// The turn of the slice's timeline (`spinning_beam`: 360 degrees in 4.0 s). Observed (retail, 59
/// touches in 27 recordings): against the clock.
const BEAM_TURN_RAD_PER_S: f32 = std::f32::consts::TAU / 4.0;
/// Where the arm points before it turns: the slice's box lies along its y. Observed (retail): along
/// world +y whatever the turn of its object.
const BEAM_FIRST_RAD: f32 = std::f32::consts::FRAC_PI_2;
/// The `Beam` volume of the slice, a box of half sizes 0.3, 3.0 and 0.2 m with its middle 3 m out
/// and 1 m up. The width comes from the slice alone: retail play shows it only roughly.
const BEAM_LENGTH_M: f32 = 6.0;
const BEAM_HALF_WIDTH_M: f32 = 0.3;
const BEAM_HEIGHTS_M: [f32; 2] = [0.8, 1.2];
/// The `Base` volume of the slice, a sphere in the middle.
const BASE_RADIUS_M: f32 = 1.0;
const BASE_HEIGHT_M: f32 = 1.0;
/// `m_reapplicationDelaySeconds` of `Base`; the arm has 0 and gives its effect once in each pass.
const BASE_AGAIN_MS: u64 = 3_000;

/// What a buff of a mob opens.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum BuffArea {
    /// Hits once in the volumes of its slice ([`SpellBlast`]).
    Blast,
    /// Its effects hold the players in it, for its `Duration`.
    Pool,
    /// The same around the mob while it fights.
    Aura,
    /// Throws a beam from time to time while the mob fights.
    Beams { next_ms: u64 },
    /// One beam.
    Beam(BeamTouches),
    /// Hits at a beat while the mob holds the effect that casts it.
    Pulses(Pulses),
}

/// The players that a beam's volumes hold now.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct BeamTouches {
    /// In the middle, each with when it gets the effect again.
    base: Vec<(Entity, u64)>,
    arm: Vec<Entity>,
    /// Its volumes are on.
    started: bool,
}

impl BuffArea {
    /// What the spell `id` of a mob opens from `starts_ms`; `None` for a spell of no buff.
    pub(super) fn of(id: &str, starts_ms: u64) -> Option<Self> {
        let is = |spell: &str| spell.eq_ignore_ascii_case(id);
        if BLAST_SPELLS.into_iter().any(is) {
            Some(Self::Blast)
        } else if is(POOL_SPELL) {
            Some(Self::Pool)
        } else if is(AURA_SPELL) {
            Some(Self::Aura)
        } else if is(BEAM_SPELL) {
            Some(Self::Beams { next_ms: starts_ms })
        } else {
            None
        }
    }

    /// It stands while its mob fights.
    pub(super) const fn stands_in_fight(&self) -> bool {
        matches!(self, Self::Aura | Self::Beams { .. })
    }

    /// It hangs on its mob, for a fight or as long as an effect.
    pub(super) const fn hangs_on_mob(&self) -> bool {
        self.stands_in_fight() || matches!(self, Self::Pulses(_))
    }
}

/// How far apart the spans `one` and `other` are; 0 when they meet.
pub(super) fn gap([one_from, one_to]: [f32; 2], [other_from, other_to]: [f32; 2]) -> f32 {
    (other_from - one_to).max(one_from - other_to).max(0.0)
}

/// The heights of the middle line of the capsule of a player with its feet at `feet`.
pub(super) fn body_line(feet: Position) -> [f32; 2] {
    let from = feet.z + PLAYER_RADIUS_M;
    [from, from + PLAYER_CAPSULE_LINE_M]
}

/// Whether the body of a player at `feet` meets the sphere of `radius_m` around `centre`.
fn in_sphere(feet: Position, centre: Position, radius_m: f32) -> bool {
    let rise = gap(body_line(feet), [centre.z, centre.z]);
    feet.horizontal_distance(centre).hypot(rise) <= radius_m + PLAYER_RADIUS_M
}

/// Whether the body of a player at `feet` meets the arm of the beam at `centre`, `after_ms` after
/// its object came.
fn in_arm(feet: Position, centre: Position, after_ms: u64) -> bool {
    // A beam stands some seconds.
    let turns_s = after_ms.saturating_sub(BEAM_START_MS) as f32 / MS_PER_S;
    let (sin, cos) = (BEAM_FIRST_RAD + BEAM_TURN_RAD_PER_S * turns_s).sin_cos();
    let away = [feet.x - centre.x, feet.y - centre.y];
    let along = away[0] * cos + away[1] * sin;
    let across = away[1] * cos - away[0] * sin;
    let heights = BEAM_HEIGHTS_M.map(|height| centre.z + height);
    let gaps = [
        gap([along, along], [0.0, BEAM_LENGTH_M]),
        gap([across, across], [-BEAM_HALF_WIDTH_M, BEAM_HALF_WIDTH_M]),
        gap(body_line(feet), heights),
    ];
    gaps.iter().map(|gap| gap * gap).sum::<f32>() <= PLAYER_RADIUS_M * PLAYER_RADIUS_M
}

/// The state of the delayed event of the beam slice's component `component`: `left_ms` to go, or
/// done.
fn beam_timer(component: u64, left_ms: u64) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::DelayedEvent(DelayedEventState {
            // Some seconds.
            total_delay_s: Some(left_ms as f32 / MS_PER_S),
            completed: Some(left_ms == 0),
        }),
    }
}

/// The states of a beam's object as it comes.
fn beam_members(place: PositionInTheWorldReplicatedState) -> Vec<BundleMember> {
    let mut members = vec![
        BundleMember {
            component: BEAM_POSITION,
            state: MemberState::Position(place),
        },
        beam_timer(BEAM_DESTROY, BEAM_LASTING_MS),
    ];
    members.extend(BEAM_STARTS.map(|component| beam_timer(component, BEAM_START_MS)));
    members.extend(timeline_member(
        BEAM_TIMELINE,
        &TimelineState::unplayed(TIMELINE_WAITS_VERSION),
    ));
    members
}

/// The states that change as a beam starts to turn.
fn beam_start_members() -> Vec<BundleMember> {
    let mut members: Vec<BundleMember> = BEAM_STARTS
        .map(|component| beam_timer(component, 0))
        .to_vec();
    members.extend(timeline_member(
        BEAM_TIMELINE,
        &TimelineState::start(TIMELINE_RUNS_VERSION),
    ));
    members
}

impl SimWorld {
    /// One tick of the open area `area` of a mob's buff; the beams it throws go into `opened`.
    /// Whether it stays open.
    pub(super) fn tick_buff_area(
        &mut self,
        area: &mut SpellArea,
        now_ms: u64,
        opened: &mut Vec<SpellArea>,
    ) -> bool {
        let Some(mut buff) = area.buff.clone() else {
            return false;
        };
        if !area.shown {
            area.shown = true;
            area.entity = if matches!(buff, BuffArea::Beam(_)) {
                self.show_beam(area, now_ms)
            } else {
                area.thing_ends_ms = self.thing_ends_ms(area, now_ms);
                self.spawn_spell_entity(area, now_ms)
                    .map(|spawned| spawned.number)
            };
        }
        let stands = if let BuffArea::Pulses(pulses) = &buff {
            self.holds_pulses(area.source, pulses)
        } else if buff.stands_in_fight() {
            self.mob_passives
                .get(&area.source)
                .is_some_and(PassiveReady::in_fight)
        } else {
            now_ms < area.ends_ms
        };
        if !stands {
            self.end_gifts(area, now_ms);
            self.clear_area(area, &[], &area.players_in);
            if let Some(number) = area.entity {
                self.keep_spell_entity(number, now_ms);
            }
            return false;
        }
        if buff.hangs_on_mob()
            && let Some(at) = self.area_owner_at(area)
        {
            area.centre = at;
            if let Some(number) = area.entity {
                self.mobs.move_object(number, at);
            }
        }
        match &mut buff {
            BuffArea::Blast => self.mob_blast_pass(area, now_ms),
            BuffArea::Pool | BuffArea::Aura => self.buff_effect_pass(area),
            BuffArea::Beams { next_ms } => {
                if now_ms >= *next_ms {
                    *next_ms = next_ms.saturating_add(BEAM_EVERY_MS);
                    opened.push(self.thrown_beam(area, now_ms));
                }
            }
            BuffArea::Beam(touches) => self.beam_pass(area, touches, now_ms),
            // a mob's volumes tell their hits by themselves
            BuffArea::Pulses(_) => {
                self.pulse_pass(area, now_ms);
                self.gift_pass(area, now_ms);
                self.trail_pass(area, now_ms);
            }
        }
        area.buff = Some(buff);
        true
    }

    /// The living players whose body `meets` a volume, all within `reach_m` of `centre`.
    pub(in crate::world) fn players_met(
        &mut self,
        (centre, reach_m): (Position, f32),
        meets: impl Fn(Position) -> bool,
    ) -> Vec<Entity> {
        let mut players = self.players_within(centre, reach_m + PLAYER_RADIUS_M);
        players.retain(|player| {
            self.world
                .get::<Body>(*player)
                .is_some_and(|body| meets(body.motion.position()))
        });
        players
    }

    /// The players in a sphere of `radius_m` around `centre`.
    pub(in crate::world) fn players_in_sphere(
        &mut self,
        centre: Position,
        radius_m: f32,
    ) -> Vec<Entity> {
        self.players_met((centre, radius_m), |feet| in_sphere(feet, centre, radius_m))
    }

    /// The damage volumes of the blast `area` that are on at `now_ms` hit each player in them once,
    /// as a hit of the mob.
    fn mob_blast_pass(&mut self, area: &mut SpellArea, now_ms: u64) {
        let AreaCaster::Mob { table: Some(table) } = area.caster.clone() else {
            return;
        };
        for (index, blast) in area.spell.blasts.clone().iter().enumerate() {
            let from_ms = area.starts_ms.saturating_add(blast.after_ms);
            if now_ms < from_ms || now_ms >= area.blast_until_ms(blast) {
                continue;
            }
            for player in self.players_in_sphere(area.centre, blast.radius_m) {
                let Some(number) = self.world.get::<Player>(player).map(|own| own.number) else {
                    continue;
                };
                if area.blast_hits.contains(&(index, number)) {
                    continue;
                }
                area.blast_hits.push((index, number));
                let row = RowHit {
                    spares_downed: blast.spares_downed,
                    ..RowHit::of(&table, &blast.damage_row)
                };
                let outcome = self.mob_row_hit(area.source, (number, area.centre), row, now_ms);
                self.spell_area_mob_hits.extend(outcome);
            }
        }
    }

    /// The players in the aura or pool `area` hold its effects; one that left loses them, and gets
    /// them again when it comes back.
    fn buff_effect_pass(&mut self, area: &mut SpellArea) {
        let inside = self.players_in_sphere(area.centre, area.radius_m());
        for player in &inside {
            let held = area.players_in.contains(player);
            self.give_buff_effects(area, *player, held);
        }
        if area.spell.clear_on_exit {
            self.clear_area(area, &[], &left(&area.players_in, &inside));
        }
        area.players_in = inside;
    }

    /// Puts the effects of `area` on `player`; with `keep_held`, one it holds stays as it is.
    fn give_buff_effects(&mut self, area: &SpellArea, player: Entity, keep_held: bool) {
        self.spell_effects_on_player(
            player,
            &area.spell.status_effects,
            SpellGiver::plain(area.source, area.hit_amount),
            keep_held,
        );
    }

    /// A beam of the mob of `area`, thrown at `now_ms`: on the floor at a chance place near it.
    fn thrown_beam(&mut self, area: &SpellArea, now_ms: u64) -> SpellArea {
        let mut fraction = || self.dice.fraction() as f32;
        let (away_m, turn) = (
            fraction() * BEAM_PLACE_M,
            fraction() * std::f32::consts::TAU,
        );
        let (x, y) = (
            area.centre.x + away_m * turn.cos(),
            area.centre.y + away_m * turn.sin(),
        );
        // Observed (retail, 205 beams): on the ground there, up to 1.5 m over the mob's feet.
        let z = self
            .mob_ground
            .floor_at(x, y, area.centre.z)
            .unwrap_or(area.centre.z);
        // Inferred: retail turns the object about as its mob; the arm does not follow it.
        let yaw = self.mobs.facing(area.source).unwrap_or(area.yaw);
        let starts_ms = now_ms.saturating_add(BEAM_THROW_MS);
        SpellArea {
            buff: Some(BuffArea::Beam(BeamTouches::default())),
            ends_ms: starts_ms.saturating_add(BEAM_LASTING_MS),
            ..SpellArea::of(
                area.caster.clone(),
                area.source,
                &area.spell,
                (Position { x, y, z }, yaw),
                starts_ms,
                area.hit_amount,
            )
        }
    }

    /// Places the object of the beam `area`; its slot key. Observed on the retail cards: it names
    /// no spell and no caster.
    fn show_beam(&mut self, area: &SpellArea, now_ms: u64) -> Option<u64> {
        let place = PositionInTheWorldReplicatedState {
            position: Some(WorldPosition::from_metres(
                area.centre.x,
                area.centre.y,
                area.centre.z,
            )?),
            rotation: Some(yaw_rotation(area.yaw)),
            scale: None,
        };
        Some(self.spawn_impact_entity(
            BEAM_ASSET,
            beam_members(place),
            area.centre,
            (BEAM_LASTING_MS, now_ms),
        ))
    }

    /// The players that come into a volume of the beam `area` get its effect; the middle gives it
    /// again each [`BASE_AGAIN_MS`]. One that still holds it keeps it as it is
    /// (`DontReplaceStack`), so it hurts once in its 2 s.
    fn beam_pass(&mut self, area: &SpellArea, touches: &mut BeamTouches, now_ms: u64) {
        let after_ms = now_ms.saturating_sub(area.starts_ms);
        if after_ms < BEAM_START_MS {
            return;
        }
        if !touches.started {
            touches.started = true;
            if let Some(number) = area.entity {
                let changed = beam_start_members();
                self.stations.change_camp(
                    number,
                    |members| merge_members(members, &changed),
                    changed.clone(),
                );
            }
        }
        let centre = area.centre;
        let middle = Position {
            z: centre.z + BASE_HEIGHT_M,
            ..centre
        };
        let in_base = self.players_in_sphere(middle, BASE_RADIUS_M);
        touches.base.retain(|(player, _)| in_base.contains(player));
        for player in in_base {
            let again_ms = now_ms.saturating_add(BASE_AGAIN_MS);
            match touches.base.iter_mut().find(|(own, _)| *own == player) {
                Some((_, next_ms)) if now_ms < *next_ms => continue,
                Some((_, next_ms)) => *next_ms = again_ms,
                None => touches.base.push((player, again_ms)),
            }
            self.give_buff_effects(area, player, true);
        }
        let in_arm = self.players_met((centre, BEAM_LENGTH_M + BEAM_HALF_WIDTH_M), |feet| {
            in_arm(feet, centre, after_ms)
        });
        for player in left(&in_arm, &touches.arm) {
            self.give_buff_effects(area, player, true);
        }
        touches.arm = in_arm;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_content::spell_slices::SpellSlices;

    use super::*;
    use crate::mob_ai::test_support::TEST_MOB_ROW;
    use crate::mobs::mob_entity;
    use crate::world::passives::tests::{effect_row, elite};
    use crate::world::tests::NOW;

    const SLOW: &str = "FrozenGhost_FrostAura";
    const CURSE: &str = "ApplyCurseL4";
    const BEAM_DAMAGE: &str = "AI_RotatingBeam_Damage";
    const LETHAL: u32 = 100_000;
    const FAR_M: f32 = 30.0;
    const ORIGIN: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 50.0,
    };
    const BLAST_AFTER_MS: u64 = 1_700;
    const BLAST_UNTIL_MS: u64 = 1_900;
    const BLAST_LASTING_MS: i64 = 5_000;
    const POOL_LASTING_MS: i64 = 7_000;
    const NO_END_MS: i64 = -1;

    pub(in crate::world::spell_areas) fn mob() -> u64 {
        mob_entity(0)
    }

    /// [`ORIGIN`] moved by (`x`, `y`, `z`).
    pub(in crate::world::spell_areas) fn off(at: Position, [x, y, z]: [f32; 3]) -> Position {
        Position {
            x: at.x + x,
            y: at.y + y,
            z: at.z + z,
        }
    }

    /// The row of spell `id`, as the ability table has it.
    pub(in crate::world::spell_areas) fn spell(
        id: &str,
        radius_m: Option<f32>,
        duration_ms: i64,
        effects: &[&str],
    ) -> SpellRow {
        SpellRow {
            id: id.to_owned(),
            types: Some("Elemental".to_owned()),
            shape: Some("Sphere".to_owned()),
            radius_m,
            cast_distance_m: None,
            duration_ms: Some(duration_ms),
            damage_row: None,
            status_effects: effects.iter().map(|id| (*id).to_owned()).collect(),
            target_types: Some("Enemy".to_owned()),
            mana_cost: None,
            projectile: None,
            clear_on_exit: true,
            clear_on_end: true,
            secondary: None,
            tertiary: None,
            slice_lasting_ms: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            slice_life_ms: None,
            areas_from_ms: None,
            keeps_old_life: false,
            split: None,
            pulses: Vec::new(),
            structures: false,
            spares_downed: false,
            rain: None,
            touch: None,
            thrown: None,
            gifts: Vec::new(),
            trail: None,
            casts: Vec::new(),
        }
    }

    fn explosion(id: &str) -> SpellRow {
        SpellRow {
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            blasts: vec![SpellBlast {
                after_ms: BLAST_AFTER_MS,
                until_ms: Some(BLAST_UNTIL_MS),
                radius_m: 5.0,
                damage_row: TEST_MOB_ROW.to_owned(),
                on_impact: false,
                spares_downed: false,
            }],
            ..spell(id, Some(5.0), BLAST_LASTING_MS, &[])
        }
    }

    fn aura() -> SpellRow {
        SpellRow {
            attach_to_owner: true,
            ..spell(AURA_SPELL, Some(5.0), NO_END_MS, &[SLOW])
        }
    }

    fn frost_world() -> SimWorld {
        elite(
            ("AI_Frost_Aura", "on_target_set"),
            aura(),
            vec![effect_row(SLOW)],
        )
    }

    fn beam_world() -> SimWorld {
        elite(
            ("AI_RotatingBeam", "on_target_set"),
            SpellRow {
                attach_to_owner: true,
                ..spell(BEAM_SPELL, None, NO_END_MS, &[BEAM_DAMAGE])
            },
            vec![effect_row(BEAM_DAMAGE)],
        )
    }

    pub(in crate::world::spell_areas) fn mob_at(world: &SimWorld) -> Position {
        world.mobs.get(mob()).expect("mob").position
    }

    pub(in crate::world::spell_areas) fn kill(world: &mut SimWorld) {
        world.mobs.get_mut(mob()).expect("mob").health.take(LETHAL);
    }

    /// Puts player 1 at `at`.
    pub(in crate::world::spell_areas) fn stand(world: &mut SimWorld, at: Position) {
        let limits = world.settings.limits;
        let entity = world.player_by_number(1).expect("player");
        world.world.get_mut::<Body>(entity).expect("body").motion =
            nw_sim_core::Motion::new(at, NOW, &limits);
    }

    fn holds(world: &mut SimWorld, effect: &str) -> bool {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .status_effects
            .holds(lowercase_crc32(effect))
    }

    /// Whether player 1 got the beam's effect; it is off again after.
    fn touched(world: &mut SimWorld) -> bool {
        let touched = holds(world, BEAM_DAMAGE);
        let entity = world.player_by_number(1).expect("player");
        world.clear_spell_effects_on_player(entity, &[BEAM_DAMAGE.to_owned()]);
        touched
    }

    fn beams(world: &SimWorld) -> Vec<&SpellArea> {
        world
            .spell_areas
            .iter()
            .filter(|area| matches!(area.buff, Some(BuffArea::Beam(_))))
            .collect()
    }

    /// Retail blasts hit at 5.24 to 5.38 m and not at 5.43 m, nor a player 6 m higher.
    #[test]
    fn a_sphere_of_a_buff_reaches_the_body_of_a_player_once() {
        let meets = |away: [f32; 3]| in_sphere(off(ORIGIN, away), ORIGIN, 5.0);
        assert!(meets([5.38, 0.0, 0.0]));
        assert!(!meets([5.43, 0.0, 0.0]));
        assert!(!meets([0.0, 0.0, 6.0]));
        assert!(!meets([0.0, 0.0, -7.0]));
    }

    /// Retail (59 touches in 27 recordings): the arm turns 90 degrees a second against the clock;
    /// the slice points it along +y until 1.0 s. Its reach is the slice's 6 m and the body.
    #[test]
    fn a_beam_s_arm_turns_against_the_clock_from_the_north() {
        let meets = |after_ms: u64, away: [f32; 3]| in_arm(off(ORIGIN, away), ORIGIN, after_ms);
        let [north, west, south, east] = [
            [0.0, 5.0, 0.0],
            [-5.0, 0.0, 0.0],
            [0.0, -5.0, 0.0],
            [5.0, 0.0, 0.0],
        ];
        for (after_ms, on) in [(1_000, north), (2_000, west), (3_000, south), (4_000, east)] {
            for away in [north, west, south, east] {
                assert_eq!(meets(after_ms, away), away == on, "{after_ms} {away:?}");
            }
        }
        assert!(meets(1_000, [0.0, 6.40, 0.0]), "its end and the body");
        assert!(!meets(1_000, [0.0, 6.42, 0.0]));
        assert!(meets(1_000, [0.70, 3.0, 0.0]), "its side and the body");
        assert!(!meets(1_000, [0.72, 3.0, 0.0]));
        assert!(meets(1_000, [0.0, 3.0, 1.1]), "the feet as high as the arm");
        assert!(!meets(1_000, [0.0, 3.0, 1.7]), "over the arm");
    }

    /// Retail (111 blasts): one hit 1.68 s after the object, none before; the slice turns its
    /// volume off at 1.9 s.
    #[test]
    fn a_self_destruct_hits_once_in_its_moment_after_the_death() {
        for (ability, blast) in [
            ("AI_SelfDestruct_OnDeath", BLAST_SPELLS[0]),
            ("AI_SelfDestruct_Corruption_OnDeath", BLAST_SPELLS[1]),
        ] {
            let mut world = elite((ability, "on_has_died"), explosion(blast), Vec::new());
            world.tick_status_effects(NOW);
            assert!(world.spell_areas.is_empty(), "{blast}: it lives");
            let at = mob_at(&world);
            stand(&mut world, off(at, [5.0, 0.0, 0.0]));
            kill(&mut world);
            world.tick_status_effects(NOW);
            world.tick_status_effects(NOW);
            assert_eq!(world.spell_areas.len(), 1, "{blast}: one for the death");
            let hits = |world: &mut SimWorld, after_ms: u64| {
                world.tick_spell_areas(NOW + after_ms);
                world.take_spell_area_mob_hits().len()
            };
            assert_eq!(hits(&mut world, 0), 0, "{blast}: as it comes");
            assert_eq!(hits(&mut world, BLAST_AFTER_MS - 1), 0);
            assert_eq!(hits(&mut world, BLAST_AFTER_MS), 1, "{blast}: its hit");
            assert_eq!(hits(&mut world, BLAST_AFTER_MS + 100), 0, "{blast}: once");
            hits(&mut world, BLAST_LASTING_MS.unsigned_abs());
            assert!(world.spell_areas.is_empty(), "{blast}: gone");
        }
    }

    #[test]
    fn a_self_destruct_misses_who_is_out_of_it_or_comes_late() {
        for (first_m, then_m) in [(5.5, 5.5), (5.5, 1.0)] {
            let mut world = elite(
                ("AI_SelfDestruct_OnDeath", "on_has_died"),
                explosion(BLAST_SPELLS[0]),
                Vec::new(),
            );
            let at = mob_at(&world);
            stand(&mut world, off(at, [first_m, 0.0, 0.0]));
            kill(&mut world);
            world.tick_status_effects(NOW);
            world.tick_spell_areas(NOW + BLAST_AFTER_MS);
            stand(&mut world, off(at, [then_m, 0.0, 0.0]));
            world.tick_spell_areas(NOW + BLAST_UNTIL_MS);
            assert!(world.take_spell_area_mob_hits().is_empty(), "{then_m} m");
        }
    }

    /// Retail (50 of 51 deaths): a pool of 7 s at the death; the curse holds who stands in it.
    #[test]
    fn a_corruption_pool_curses_while_a_player_stands_in_it() {
        let mut world = elite(
            ("AI_Corruption_Pool", "on_death"),
            spell(POOL_SPELL, Some(4.0), POOL_LASTING_MS, &[CURSE]),
            vec![effect_row(CURSE)],
        );
        let at = mob_at(&world);
        let [inside, outside] = [off(at, [4.35, 0.0, 0.0]), off(at, [4.5, 0.0, 0.0])];
        kill(&mut world);
        world.tick_status_effects(NOW);
        for (after_ms, place, cursed) in [
            (0, outside, false),
            (1_000, inside, true),
            (2_000, outside, false),
            (3_000, inside, true),
            (POOL_LASTING_MS.unsigned_abs(), inside, false),
        ] {
            stand(&mut world, place);
            world.tick_spell_areas(NOW + after_ms);
            assert_eq!(holds(&mut world, CURSE), cursed, "after {after_ms} ms");
        }
        assert!(world.spell_areas.is_empty());
    }

    /// Retail (81 of 84 within 0.1 s): an aura goes with its mob, and with the fight.
    #[test]
    fn a_cold_aura_moves_with_its_mob_and_ends_with_the_fight() {
        for dies in [true, false] {
            let mut world = frost_world();
            let at = mob_at(&world);
            stand(&mut world, off(at, [5.3, 0.0, 0.0]));
            world.tick_status_effects(NOW);
            world.tick_spell_areas(NOW);
            assert!(holds(&mut world, SLOW), "at its edge");
            world.mobs.get_mut(mob()).expect("mob").position = off(at, [FAR_M, 0.0, 0.0]);
            world.tick_spell_areas(NOW + 1);
            assert!(!holds(&mut world, SLOW), "it went with the mob");
            world.mobs.get_mut(mob()).expect("mob").position = at;
            world.tick_spell_areas(NOW + 2);
            assert!(holds(&mut world, SLOW), "it is back");
            if dies {
                kill(&mut world);
            } else {
                world.mobs.forget(1);
            }
            world.tick_status_effects(NOW + 3);
            world.tick_spell_areas(NOW + 3);
            assert!(!holds(&mut world, SLOW), "dies: {dies}");
            assert!(world.spell_areas.is_empty(), "dies: {dies}");
        }
    }

    /// Retail: a new beam each 10.0 s (122 times), at most 5 m from the mob, each for 20.0 s, also
    /// after the mob's death (one stood 14 s longer than its mob).
    #[test]
    fn a_mob_throws_a_beam_each_ten_seconds_and_each_stands_its_time() {
        let mut world = beam_world();
        let at = mob_at(&world);
        stand(&mut world, off(at, [FAR_M, 0.0, 0.0]));
        world.tick_status_effects(NOW);
        for (after_ms, count) in [(0, 1), (9_999, 1), (10_000, 2)] {
            world.tick_spell_areas(NOW + after_ms);
            let beams = beams(&world);
            assert_eq!(beams.len(), count, "after {after_ms} ms");
            for beam in beams {
                assert!(beam.centre.horizontal_distance(at) <= BEAM_PLACE_M);
            }
        }
        kill(&mut world);
        world.tick_status_effects(NOW + 10_001);
        for (after_ms, count) in [(20_099, 2), (20_100, 1), (30_099, 1), (30_100, 0)] {
            world.tick_spell_areas(NOW + after_ms);
            assert_eq!(beams(&world).len(), count, "after {after_ms} ms");
        }
        assert!(world.spell_areas.is_empty(), "no new one after the death");
    }

    /// The slice: its volumes start at 1.0 s, and its middle gives the effect again after 3 s
    /// (Observed, retail: touches at 13.01 and 16.0 s, 0.2 to 0.3 m from the middle).
    #[test]
    fn a_beam_hurts_from_its_start_and_its_middle_again_after_three_seconds() {
        let mut world = beam_world();
        world.tick_status_effects(NOW);
        world.tick_spell_areas(NOW);
        let middle = beams(&world)[0].centre;
        stand(&mut world, middle);
        let start = NOW + BEAM_THROW_MS;
        for (after_ms, hurt) in [
            (0, false),
            (999, false),
            (1_000, true),
            (3_999, false),
            (4_000, true),
        ] {
            world.tick_spell_areas(start + after_ms);
            assert_eq!(touched(&mut world), hurt, "after {after_ms} ms");
        }
        stand(&mut world, off(middle, [-5.0, 0.0, 0.0]));
        for (after_ms, hurt) in [
            (5_000, false),
            (6_000, true),
            (6_033, false),
            (7_000, false),
        ] {
            world.tick_spell_areas(start + after_ms);
            assert_eq!(touched(&mut world), hurt, "after {after_ms} ms");
        }
    }

    /// The retail card of a beam: the same bytes for its timers and its timeline, before and after
    /// it starts to turn.
    #[test]
    fn a_beam_s_object_sends_the_retail_states() {
        let bytes = |members: Vec<BundleMember>| -> Vec<String> {
            members
                .iter()
                .filter(|member| member.component != BEAM_POSITION)
                .map(|member| hex::encode(member.encode().expect("bytes")))
                .collect()
        };
        assert_eq!(
            bytes(beam_members(PositionInTheWorldReplicatedState::default())),
            [
                "02833101034d0000",
                "03833101033c0000",
                "04833101033c0000",
                "06af19010300010201000001020100000000",
            ]
        );
        assert_eq!(
            bytes(beam_start_members()),
            [
                "0383310103000001",
                "0483310103000001",
                "06af19010300010401010001040100000000",
            ]
        );
    }

    /// Retail (76 of 76): the state of an aura names its mob as what it hangs on; a pool hangs on
    /// nothing.
    #[test]
    fn only_what_stands_in_the_fight_hangs_on_its_mob() {
        let slices = |spell: &str| {
            let row = serde_json::json!({"spells": [{
                "spell": lowercase_crc32(spell), "asset": "552ab0d903bd59d38dfb285e58c84c4b",
                "spell_component": 1, "ownership_component": null, "position_component": null,
                "members": [], "unfilled": [],
            }]});
            SpellSlices::parse(&row.to_string()).expect("slices")
        };
        let attachment = |mut world: SimWorld, spell: &str| {
            std::sync::Arc::make_mut(&mut world.content).spell_slices = slices(spell);
            world.tick_status_effects(NOW);
            world.tick_spell_areas(NOW);
            let number = world.spell_areas[0].entity.expect("its object");
            let members = world.stations.members(number).expect("members");
            members
                .iter()
                .find_map(|member| match &member.state {
                    MemberState::Spell(state) => Some(state.attachment),
                    _ => None,
                })
                .expect("spell state")
        };
        assert_eq!(
            attachment(frost_world(), AURA_SPELL),
            Some(caster_ref(mob()))
        );
        let mut pool = elite(
            ("AI_Corruption_Pool", "on_death"),
            spell(POOL_SPELL, Some(4.0), POOL_LASTING_MS, &[CURSE]),
            vec![effect_row(CURSE)],
        );
        kill(&mut pool);
        assert_eq!(attachment(pool, POOL_SPELL), Some(NO_ATTACHMENT));
    }

    /// The areas of every other spell of a mob keep their own rule: no body added to their reach.
    #[test]
    fn another_spell_of_a_mob_is_no_buff_area() {
        let area =
            |spell: &SpellRow| SpellArea::of_mob(mob(), None, spell, (ORIGIN, 0.0), NOW, 1.0);
        let plain = area(&spell("Dryad_Bomb", Some(5.0), 1_000, &[]));
        assert_eq!(plain.buff, None);
        assert_eq!(plain.ends_ms, NOW + 1_000);
        assert_eq!(area(&aura()).ends_ms, u64::MAX);
    }
}
