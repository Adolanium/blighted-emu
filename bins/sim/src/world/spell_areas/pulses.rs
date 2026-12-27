// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spell an effect of a mob casts (`CastSpell`), when the slice of that spell has a damage
//! volume with a beat ([`PulseVolume`]): the grave digger's siphon. It hangs on the mob, turns
//! with it and goes with the effect. The effects whose spells have no such volume cast nothing
//! here.
//!
//! Observed (retail, 33 siphons in 24 recordings): a player that comes into the wedge is hit at
//! once, again a median 54 ms later and 352 ms after the first; then each 367 ms, the 0.35 s of
//! the slice in whole ticks. The hits stop as it steps out and start anew as it comes back.

use nw_content::player_abilities::PulseVolume;
use nw_content::status_effects::StatusEffectRule;
use nw_sim_core::character::PLAYER_RADIUS_M;
use nw_world::territory_areas::polygon_holds;

use super::mob_buff_areas::{BuffArea, body_line, gap};
use super::*;

/// From the first hit on a player that comes in to the second.
const SECOND_HIT_MS: u64 = 50;

/// What the volume with a beat of an effect's spell holds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pulses {
    /// The effect that casts the spell (CRC-32 of its lowercase id).
    effect: u32,
    inside: Vec<Inside>,
}

/// A player in the volume.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Inside {
    player: u64,
    /// The second hit, while it is still to come.
    second_ms: Option<u64>,
    /// The next hit of the beat.
    next_ms: u64,
}

impl Inside {
    /// Whether a hit is due at `now_ms`; the one after it then waits its time.
    fn hits(&mut self, every_ms: u64, now_ms: u64) -> bool {
        if self.second_ms.is_some_and(|second_ms| now_ms >= second_ms) {
            self.second_ms = None;
            return true;
        }
        let due = now_ms >= self.next_ms;
        if due {
            self.next_ms = now_ms.saturating_add(every_ms);
        }
        due
    }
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

/// Whether the body of a player at `feet` meets `volume` of a mob at `centre` that looks along
/// `yaw`.
fn meets(volume: &PulseVolume, feet: Position, (centre, yaw): (Position, f32)) -> bool {
    let (forward, right) = yaw_axes(yaw);
    let away = [feet.x - centre.x, feet.y - centre.y];
    let on = |axis: [f32; 2]| away[0] * axis[0] + away[1] * axis[1];
    let at = [on(right), on(forward)];
    let corners = &volume.corners;
    let across = if polygon_holds(corners, at[0], at[1]) {
        0.0
    } else {
        corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .map(|(from, to)| side_gap(at, *from, *to))
            .fold(f32::INFINITY, f32::min)
    };
    let rise = gap(body_line(feet), [centre.z, centre.z + volume.height_m]);
    across.hypot(rise) <= PLAYER_RADIUS_M
}

/// How far the farthest corner of `volume` is from the mob.
fn reach_m(volume: &PulseVolume) -> f32 {
    volume
        .corners
        .iter()
        .map(|corner| corner[0].hypot(corner[1]))
        .fold(0.0, f32::max)
}

impl SimWorld {
    /// Opens the spell that `effect` casts as it comes on mob `mob` at `now_ms`; one that is still
    /// open stays as it is.
    pub(in crate::world) fn cast_effect_spell(
        &mut self,
        mob: u64,
        effect: &StatusEffectRule,
        now_ms: u64,
    ) {
        let data = std::sync::Arc::clone(&self.combat.data);
        let Some(spell) = effect
            .cast_spell
            .as_deref()
            .and_then(|spell| data.spell_by_id(spell))
            .filter(|spell| spell.row.pulse.is_some())
        else {
            return;
        };
        let open = |area: &SpellArea| {
            area.source == mob
                && matches!(&area.buff, Some(BuffArea::Pulses(own)) if own.effect == effect.crc)
        };
        if self.spell_areas.iter().any(open) {
            return;
        }
        let Some(at) = self.mobs.get(mob).map(|state| state.position) else {
            return;
        };
        let Some(area) = self.mob_spell_area(mob, spell, None, (at, now_ms)) else {
            return;
        };
        self.open_spell_area(SpellArea {
            buff: Some(BuffArea::Pulses(Pulses {
                effect: effect.crc,
                inside: Vec::new(),
            })),
            // The end of the effect ends it.
            ends_ms: u64::MAX,
            ..area
        });
    }

    /// Whether mob `mob` lives and holds the effect that casts `pulses`.
    pub(super) fn holds_pulses(&self, mob: u64, pulses: &Pulses) -> bool {
        let lives = |mob| {
            self.mobs
                .get(mob)
                .is_some_and(|state| !state.health.is_dead())
        };
        let held = self.mob_effects.get(&mob);
        held.is_some_and(|held| held.holds(pulses.effect)) && lives(mob)
    }

    /// The hits of the volume of `area` at `now_ms` on the players in it, each at its own beat.
    pub(super) fn pulse_pass(&mut self, area: &SpellArea, pulses: &mut Pulses, now_ms: u64) {
        let AreaCaster::Mob { table: Some(table) } = &area.caster else {
            return;
        };
        let Some(volume) = &area.spell.pulse else {
            return;
        };
        let place = (
            area.centre,
            self.mobs.facing(area.source).unwrap_or(area.yaw),
        );
        let met: Vec<u64> = self
            .players_met((area.centre, reach_m(volume)), |feet| {
                meets(volume, feet, place)
            })
            .into_iter()
            .filter_map(|player| Some(self.world.get::<Player>(player)?.number))
            .collect();
        pulses.inside.retain(|own| met.contains(&own.player));
        for player in met {
            let hits = match pulses.inside.iter_mut().find(|own| own.player == player) {
                Some(own) => own.hits(volume.every_ms, now_ms),
                None => {
                    pulses.inside.push(Inside {
                        player,
                        second_ms: Some(now_ms.saturating_add(SECOND_HIT_MS)),
                        next_ms: now_ms.saturating_add(volume.every_ms),
                    });
                    true
                }
            };
            if hits {
                let outcome = self.mob_spell_hit(area, player, (table, &volume.damage_row), now_ms);
                self.spell_area_mob_hits.extend(outcome);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::status_effects::EffectSourceRow;

    use super::super::mob_buff_areas::tests::{kill, mob, mob_at, off, spell, stand};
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
            every_ms: 350,
            damage_row: TEST_MOB_ROW.to_owned(),
            corners: vec![[-0.25, 0.5], [0.25, 0.5], [1.25, 3.0], [-1.25, 3.0]],
            height_m: 3.25,
        }
    }

    /// A mob that fights player 1, heals by its hits and has the siphon's effect on.
    fn digger() -> SimWorld {
        let siphon = SpellRow {
            attach_to_owner: true,
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            pulse: Some(wedge()),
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
        let meets = |yaw: f32, away: [f32; 3]| meets(&wedge(), off(HERE, away), (HERE, yaw));
        assert!(meets(0.0, [0.0, 1.2, 0.0]));
        assert!(meets(0.0, [0.0, 3.40, 0.0]), "its end and the body");
        assert!(!meets(0.0, [0.0, 3.42, 0.0]));
        assert!(!meets(0.0, [1.2, 1.2, 0.0]), "beside it");
        assert!(meets(0.0, [1.2, 2.9, 0.0]), "it is wide at its end");
        assert!(!meets(0.0, [0.0, 1.2, 4.0]), "over it");
        assert!(!meets(std::f32::consts::PI, [0.0, 1.2, 0.0]), "it turned");
        assert!(meets(std::f32::consts::PI, [0.0, -1.2, 0.0]));
    }
}
