// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which player hits make a mob reel, when its reaction limiter starts, and how far a reaction
//! pushes it.
//!
//! Observed (the `Reaction` actions of the 92 creature lists of build 25810808, such as
//! `predator/cage/boar/boar_reaction.actionlist`): the kind of the attack, its power level, the
//! mob's `CreatureType`, its limiter and its grit decide. Retail (23,976 melee hits of a known
//! damage row, 553 ledgers): this rule tells 92% of them right.

use nw_content::combat::{AttackRow, HitKind};
use nw_content::creature_animations::{REACTION_POWER_LEVELS, ReactionGate};
use nw_content::status_effects::RowKey;
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::Position;

use super::SimWorld;

/// The status effect of a promoted elite (the `PromotedElite` case of the lists).
const PROMOTED_ELITE_EFFECT: &str = "AI_Elite_Unbreakable_Grit_Buff";
/// The status effects that keep a mob from the hard falls (`Non_R4Death_Character` of the death
/// tables).
pub(super) const HARD_FALL_IMMUNITIES: [&str; 2] = ["AI_Stun_Immunity", "AI_SlowRoot_Immunity"];
/// The creature types that reel from light attacks.
const SOLO_TYPES: [&str; 4] = ["Solo", "Solo-", "Solo_StarterBeach", "Solo-_StarterBeach"];
/// The types that reel from heavy attacks, not from light ones.
const STRONG_SOLO_TYPES: [&str; 4] = ["Solo+", "Solo+_StarterBeach", "Named_Solo", "Named_Solo+"];
/// The types whose limiter keeps every reaction off.
const MINI_BOSS_TYPES: [&str; 5] = [
    "DungeonMiniBoss",
    "Dungeon+",
    "Elite+",
    "EliteMiniBoss",
    "CatacombsMiniBoss",
];
/// The types that no hit makes reel.
const BOSS_TYPES: [&str; 6] = ["Raid10+", "Raid20+", "Boss", "Boss+", "Boss-", "EliteBoss"];
/// The `Chained_Reaction_Count` that starts the limiter of a solo and of a mini boss type, the
/// starting reaction counted ([`MobHit::breakout`]).
const SOLO_LIMITER_COUNT: f32 = 3.0;
const MINI_BOSS_LIMITER_COUNT: f32 = 1.0;
/// The least power level that reels a creature whose type does not decide.
const LEAST_REELING_LEVEL: u32 = 1;
/// The least power level that reels a mob that lies on the ground (`IsKnockedDown`). Retail: 194
/// of 206 weaker hits on such a mob started no reaction.
pub(super) const KNOCKDOWN_LEVEL: u32 = 4;
/// The frames per second of the push's decay (`FUN_1448a1e70`).
const DECAY_FRAMES_PER_S: f32 = 30.0;
const MS_PER_S: f32 = 1_000.0;

/// How a creature type answers hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CreatureClass {
    Solo,
    StrongSolo,
    MiniBoss,
    Boss,
    /// Every other type.
    Plain,
}

impl CreatureClass {
    /// The class of vitals `CreatureType` `creature_type`; a mob without one is a solo mob
    /// (retail, 2,149 hits on such mobs: right for 84% as solo, for 37% as another type).
    pub(super) fn of(creature_type: Option<&str>) -> Self {
        let Some(name) = creature_type else {
            return Self::Solo;
        };
        [
            (Self::Solo, SOLO_TYPES.as_slice()),
            (Self::StrongSolo, STRONG_SOLO_TYPES.as_slice()),
            (Self::MiniBoss, MINI_BOSS_TYPES.as_slice()),
            (Self::Boss, BOSS_TYPES.as_slice()),
        ]
        .into_iter()
        .find(|(_, names)| names.contains(&name))
        .map_or(Self::Plain, |(class, _)| class)
    }
}

/// One player hit on a mob, as its reaction reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobHit {
    /// Where the player stood.
    pub(super) from: Position,
    /// The mob's class.
    pub(super) class: CreatureClass,
    /// The attack's kind and its power level against a creature, for a blocked hit the
    /// `BlockPowerLevel` (retail: 11 of 11 blocked shield bashes and rushes, level 3 and blocked
    /// 2, played `r_B2`).
    pub(super) kind: HitKind,
    pub(super) power_level: u32,
    /// The stun it gives a creature, frames of 1/30 s.
    pub(super) hit_stun: u32,
    /// The mob's block met it.
    pub(super) blocked: bool,
    /// It is a shot: it does not make the limiter longer.
    pub(super) ranged: bool,
    /// The row says that it starts no full-body reaction (`NoReaction`).
    pub(super) no_reaction: bool,
    /// The mob holds `AI_Enable_Stagger`: it staggers, it does not reel.
    pub(super) staggers: bool,
    /// The mob is stunned: neither its grit, a mini boss's limiter nor the ground holds it.
    pub(super) stunned: bool,
    /// The mob holds the grit effect of a promoted elite: it is pushed less.
    pub(super) promoted_elite: bool,
    /// The mob holds one of [`HARD_FALL_IMMUNITIES`].
    pub(super) hard_fall_immune: bool,
    /// What a reaction to it adds to the mob's `Chained_Reaction_Count`
    /// ([`CreatureHit::breakout`](nw_content::combat::CreatureHit::breakout)).
    pub(super) breakout: f32,
    /// Its push along the hit's way against a creature, m, and that push's decay.
    pub(super) push_m: f32,
    pub(super) push_decay: f32,
}

impl MobHit {
    /// Whether it starts a full-body reaction on a mob whose list has `gate`: `limited` while its
    /// reaction limiter runs, `knocked_down` while it lies on the ground, `gritty` while the clip
    /// it plays has its grit on.
    pub(super) fn reels(
        &self,
        gate: ReactionGate,
        limited: bool,
        knocked_down: bool,
        gritty: bool,
    ) -> bool {
        let steady =
            self.staggers || gritty || (knocked_down && self.power_level < KNOCKDOWN_LEVEL);
        if self.no_reaction || (steady && !self.stunned) {
            return false;
        }
        let strong = self.power_level >= LEAST_REELING_LEVEL;
        match gate {
            ReactionGate::Always => true,
            ReactionGate::Never => false,
            ReactionGate::PowerLevel => strong,
            ReactionGate::CreatureType => match (self.kind, self.class) {
                (HitKind::Light, class) => class == CreatureClass::Solo && !limited,
                (HitKind::Heavy, CreatureClass::Solo | CreatureClass::StrongSolo) => !limited,
                (HitKind::Heavy, _) | (_, CreatureClass::Boss) => false,
                (_, CreatureClass::MiniBoss) => strong && (!limited || self.stunned),
                (HitKind::Ability, CreatureClass::Solo) => strong || !limited,
                _ => strong,
            },
        }
    }

    /// Whether the reaction it starts, which brings its chain to `count`, starts the limiter.
    pub(super) fn starts_limiter(&self, count: f32) -> bool {
        match self.class {
            CreatureClass::Solo => count >= SOLO_LIMITER_COUNT,
            CreatureClass::StrongSolo => count >= SOLO_LIMITER_COUNT && self.kind == HitKind::Heavy,
            CreatureClass::MiniBoss => count >= MINI_BOSS_LIMITER_COUNT && !self.stunned,
            CreatureClass::Boss | CreatureClass::Plain => false,
        }
    }

    /// Whether it makes a running limiter longer when it starts no full-body reaction (the
    /// `Reaction_Additive` action of the lists).
    pub(super) fn refreshes_limiter(&self) -> bool {
        !self.ranged && !self.no_reaction && self.class != CreatureClass::MiniBoss
    }

    /// The place of its power level among the levels a creature's reactions are kept for.
    pub(super) fn level_index(&self) -> usize {
        usize::try_from(self.power_level.min(REACTION_POWER_LEVELS - 1)).unwrap_or_default()
    }
}

impl SimWorld {
    /// The hit of damage row `row` on mob `target` at `now_ms`, from a player at `from`, as the
    /// mob's reaction reads it: `blocked` by the mob's guard or not, a `crit` or not.
    pub(super) fn mob_hit(
        &self,
        (target, from): (u64, Position),
        row: &AttackRow,
        (blocked, crit): (bool, bool),
        now_ms: u64,
    ) -> MobHit {
        let content = &self.content;
        let creature_type = self
            .mobs
            .vitals_of(target)
            .and_then(|vitals| content.kill_rewards.creature_type(vitals));
        let effects = self.mob_effects.get(&target);
        let (push_m, push_decay) = row.creature.push(blocked, crit);
        #[allow(clippy::cast_possible_truncation, reason = "cells of a few units")]
        let (push_m, push_decay, breakout) = (
            push_m as f32,
            push_decay as f32,
            row.creature.breakout as f32,
        );
        MobHit {
            from,
            class: CreatureClass::of(creature_type),
            kind: row.creature.kind,
            power_level: row.creature.power_level(blocked),
            hit_stun: row.creature_hit_stun,
            blocked,
            ranged: content
                .passive_abilities
                .hit(RowKey::of(&row.table, &row.damage_id))
                .is_some_and(|hit| hit.ranged),
            no_reaction: row.creature.no_reaction,
            staggers: self.mobs.holds_stagger(target, now_ms),
            stunned: effects
                .is_some_and(|effects| effects.control(&content.status_effects).stunned),
            promoted_elite: effects
                .is_some_and(|effects| effects.holds(lowercase_crc32(PROMOTED_ELITE_EFFECT))),
            hard_fall_immune: effects.is_some_and(|effects| {
                HARD_FALL_IMMUNITIES
                    .iter()
                    .any(|effect| effects.holds(lowercase_crc32(effect)))
            }),
            breakout,
            push_m,
            push_decay,
        }
    }
}

/// The push of a playing reaction: the mob goes straight away from the player's place.
///
/// Observed (`FUN_1448a1e70`, `ReactionMotion::OnUpdate`): the speed is
/// `-ln(decay) * 30 * distance * decay^(30 t)`, so `distance * (1 - decay^(30 t))` is covered
/// after `t` seconds; a decay that is not between 0 and 1 gives the whole push at once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ReactionPush {
    from: Position,
    metres: f32,
    decay: f32,
    started_ms: u64,
    until_ms: u64,
    covered_m: f32,
}

impl ReactionPush {
    /// The push of `hit`, of which the creature takes `share`, over a reaction from `now_ms` to
    /// `until_ms`; `None` for a hit that does not push.
    pub(super) fn of(hit: &MobHit, share: f32, (now_ms, until_ms): (u64, u64)) -> Option<Self> {
        let metres = hit.push_m * share;
        (metres > 0.0).then_some(Self {
            from: hit.from,
            metres,
            decay: hit.push_decay,
            started_ms: now_ms,
            until_ms,
            covered_m: 0.0,
        })
    }

    /// The place it pushes away from and the metres to go now; `None` once the reaction is over.
    pub(super) fn step(&mut self, now_ms: u64) -> Option<(Position, f32)> {
        if now_ms > self.until_ms {
            return None;
        }
        // A reaction of a few seconds.
        #[allow(clippy::cast_precision_loss)]
        let seconds = now_ms.saturating_sub(self.started_ms) as f32 / MS_PER_S;
        let left = if self.decay > 0.0 && self.decay < 1.0 {
            self.decay.powf(DECAY_FRAMES_PER_S * seconds)
        } else {
            0.0
        };
        let covered_m = self.metres * (1.0 - left);
        let step_m = covered_m - self.covered_m;
        self.covered_m = covered_m;
        Some((self.from, step_m))
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use super::{CreatureClass, HitKind, MobHit, Position};

    /// A light hit of power level 2 on a solo creature, without a stun or a push.
    pub(in crate::world) const fn light_hit(from: Position) -> MobHit {
        MobHit {
            from,
            class: CreatureClass::Solo,
            kind: HitKind::Light,
            power_level: 2,
            hit_stun: 0,
            blocked: false,
            ranged: false,
            no_reaction: false,
            staggers: false,
            stunned: false,
            promoted_elite: false,
            hard_fall_immune: false,
            breakout: 1.0,
            push_m: 0.0,
            push_decay: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::CreatureHit;
    use nw_content::generated::Tables;
    use nw_content::kill_rewards::KillRewards;
    use nw_content::table::Table;
    use nw_sim_core::Ground;

    use super::test_support::light_hit;
    use super::*;
    use crate::combat::test_support::{TEST_MOB, test_data_of, test_scripts, test_source};
    use crate::combat::tests::test_mob_ai;
    use crate::config::tests::committed;
    use crate::mobs::mob_entity;
    use crate::world::tests::{
        CELL_M, NOW, connection, join, table as cells, test_spawn, world_with_spawns,
    };

    const SWORD_LIGHT: &str = "1H_Sword_Attack2";
    const MOB_X: f32 = CELL_M / 2.0;
    const PLAYER_GAP_M: f32 = 2.0;
    const TICK_MS: u64 = 33;

    /// A world with player 1 [`PLAYER_GAP_M`] east of one mob of vitals `CreatureType`
    /// `creature_type`, whose sword light has the cells of `1H_Sword_Attack2` (build 25810808).
    fn sword_fight(creature_type: &str) -> SimWorld {
        let row = serde_json::from_value(serde_json::json!({
            "damage_id": SWORD_LIGHT, "attack_type": "Light", "power_level_ai": 1,
            "impact_distance_y": 0.5, "impact_distance_y_ai": 1.25, "impact_decay_rate": 0.8,
            "stun_breakout_increment": 0.0, "stun_breakout_increment_ai": 1.0,
        }))
        .expect("a damage row");
        let mut source = test_source();
        let mut attack = source.attacks[0].clone();
        attack.damage_id = SWORD_LIGHT.to_owned();
        attack.creature = CreatureHit::of_row(&row);
        source
            .attacks
            .retain(|known| known.damage_id != SWORD_LIGHT);
        source.attacks.push(attack);
        let tables = Tables {
            vitals_base_data: vec![Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: serde_json::from_value(serde_json::json!([{
                    "vitals_id": TEST_MOB, "creature_type": creature_type,
                    "can_drop_loot": true, "health_initial": "1", "health_min": 0,
                }]))
                .expect("vitals rows"),
            }],
            ..Tables::default()
        };
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&cells(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + PLAYER_GAP_M);
        world.combat = committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([]),
            test_mob_ai(),
            test_scripts(),
        );
        let mut content = (*world.content).clone();
        content.kill_rewards = KillRewards::from_tables(&tables);
        world.content = Arc::new(content);
        world
    }

    /// Retail: light attacks reeled `Solo` mobs in 57% of 4,496 hits (limiter and grit included)
    /// and `Elite` ones in 1% of 412; the row pushes a creature 1.25 m.
    #[test]
    fn a_sword_light_reels_and_pushes_a_normal_mob_and_not_an_elite_one() {
        let landed = |creature_type: &str| {
            let mut world = sword_fight(creature_type);
            world
                .attack(&connection(1), mob_entity(0), SWORD_LIGHT, NOW)
                .expect("a hit");
            world
                .mob_timelines
                .landed_hit(mob_entity(0))
                .expect("the mob's timeline gets the hit")
        };
        let reels = |hit: &MobHit| hit.reels(ReactionGate::CreatureType, false, false, false);
        let normal = landed("Solo");
        assert_eq!((normal.kind, normal.power_level), (HitKind::Light, 1));
        assert!((normal.push_m, normal.push_decay, normal.breakout) == (1.25, 0.8, 1.0));
        assert!((normal.from.x - (MOB_X + PLAYER_GAP_M)).abs() < 1e-3);
        assert!(reels(&normal), "it reels");
        assert!(
            ReactionPush::of(&normal, 1.0, (0, 1_000)).is_some(),
            "it is pushed"
        );
        assert!(!reels(&landed("Elite")), "an elite mob stands");
    }

    /// A floor that ends at a cliff [`Cliff::EDGE_M`] west of the mob.
    struct Cliff;

    impl Cliff {
        const EDGE_M: f32 = 0.6;
        const DROP_M: f32 = 30.0;
        const TOP_M: f32 = 50.0;
    }

    impl Ground for Cliff {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            let drop_m = if x < MOB_X - Self::EDGE_M {
                Self::DROP_M
            } else {
                0.0
            };
            Some(Self::TOP_M - drop_m)
        }
    }

    /// A push of 1.25 m away from the player ends at the edge of a cliff 0.6 m behind the mob,
    /// on the ground.
    #[test]
    fn a_push_stops_at_a_cliff() {
        const LENGTH_MS: u64 = 800;
        let mut world = sword_fight("Solo");
        let mob = mob_entity(0);
        let at = |world: &SimWorld| world.mobs.get(mob).expect("a mob").position;
        let start = at(&world);
        let hit = MobHit {
            push_m: 1.25,
            push_decay: 0.8,
            ..light_hit(Position {
                x: start.x + PLAYER_GAP_M,
                ..start
            })
        };
        let mut push = ReactionPush::of(&hit, 1.0, (0, LENGTH_MS)).expect("a push");
        let mut now_ms = 0;
        while let Some((from, metres)) = push.step(now_ms) {
            world.mobs.knock_back(mob, from, metres, &Cliff);
            now_ms += TICK_MS;
        }
        let end = at(&world);
        assert!(end.x < start.x, "it moved: {end:?}");
        assert!(end.x >= MOB_X - Cliff::EDGE_M, "not over the edge: {end:?}");
        assert!(
            (end.z - Cliff::TOP_M).abs() < 1e-3,
            "on the ground: {end:?}"
        );
    }

    const PLAYER: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    fn hit(creature_type: &str, kind: HitKind, power_level: u32) -> MobHit {
        MobHit {
            class: CreatureClass::of(Some(creature_type)),
            kind,
            power_level,
            ..light_hit(PLAYER)
        }
    }

    fn reels(creature_type: &str, kind: HitKind, power_level: u32) -> bool {
        hit(creature_type, kind, power_level).reels(ReactionGate::CreatureType, false, false, false)
    }

    /// The boar's list (build 25810808). Retail reels of light hits: `Solo+` 0 of 719, `Boss` 0;
    /// of heavy hits: `Dungeon` 1% of 659, `Solo+` 63% of 887.
    #[test]
    fn the_attack_and_the_creature_type_decide_who_reels() {
        assert!(reels("Solo-", HitKind::Light, 1));
        for steady in ["Solo+", "Named_Solo+", "Dungeon", "Elite+", "Boss"] {
            assert!(!reels(steady, HitKind::Light, 2), "{steady}");
        }
        assert!(reels("Solo+", HitKind::Heavy, 3));
        assert!(!reels("Dungeon", HitKind::Heavy, 3));
        assert!(reels("Dungeon", HitKind::Ability, 2));
        assert!(!reels("Dungeon", HitKind::Ability, 0));
        assert!(reels("Solo", HitKind::Ability, 0));
        assert!(!reels("Raid10+", HitKind::Ability, 4));
        assert_eq!(CreatureClass::of(None), CreatureClass::Solo, "a spider");
    }

    /// The corvid's, the prey critter's and the bosses' lists.
    #[test]
    fn a_list_without_a_type_test_answers_by_its_gate() {
        let dungeon = |level| hit("Dungeon", HitKind::Light, level);
        assert!(dungeon(1).reels(ReactionGate::PowerLevel, true, false, false));
        assert!(!dungeon(0).reels(ReactionGate::PowerLevel, false, false, false));
        assert!(dungeon(0).reels(ReactionGate::Always, false, false, false));
        let solo = hit("Solo", HitKind::Heavy, 4);
        assert!(!solo.reels(ReactionGate::Never, false, false, false));
        let quiet = MobHit {
            no_reaction: true,
            ..solo
        };
        assert!(!quiet.reels(ReactionGate::Always, false, false, false));
    }

    #[test]
    fn a_limiter_or_a_knockdown_keeps_a_mob_steady() {
        let reels = |hit: MobHit, limited, down| {
            hit.reels(ReactionGate::CreatureType, limited, down, false)
        };
        assert!(!reels(hit("Solo", HitKind::Light, 2), true, false));
        assert!(
            reels(hit("Solo", HitKind::Ability, 2), true, false),
            "an ability goes through a solo mob's limiter"
        );
        assert!(!reels(hit("Elite+", HitKind::Ability, 2), true, false));
        assert!(!reels(hit("Solo", HitKind::Heavy, 3), false, true));
        assert!(reels(hit("Solo", HitKind::Ability, 4), false, true));
    }

    #[test]
    fn the_class_sets_the_count_that_starts_the_limiter() {
        assert!(!hit("Solo", HitKind::Light, 1).starts_limiter(2.25));
        assert!(hit("Solo", HitKind::Light, 1).starts_limiter(3.0));
        assert!(hit("Solo", HitKind::Light, 1).refreshes_limiter());
        assert!(!hit("Elite+", HitKind::Ability, 2).refreshes_limiter());
        let shot = MobHit {
            ranged: true,
            ..hit("Solo", HitKind::Light, 1)
        };
        assert!(!shot.refreshes_limiter(), "a shot does not");
        assert!(!hit("Solo+", HitKind::Ability, 2).starts_limiter(3.0));
        assert!(hit("Solo+", HitKind::Heavy, 3).starts_limiter(3.0));
        assert!(hit("Elite+", HitKind::Ability, 2).starts_limiter(1.0));
        assert!(!hit("Elite+", HitKind::Ability, 2).starts_limiter(0.75));
        assert!(!hit("Dungeon", HitKind::Ability, 2).starts_limiter(f32::MAX));
    }

    /// The `IsStunned` exceptions of the lists. Retail: 1,709 of 1,758 hits in a clip's grit
    /// started no reaction.
    #[test]
    fn grit_holds_a_mob_that_is_not_stunned() {
        const DOWN: bool = true;
        const GRITTY: bool = true;
        let typed =
            |hit: MobHit, down, gritty| hit.reels(ReactionGate::CreatureType, false, down, gritty);
        let heavy = hit("Solo", HitKind::Heavy, 2);
        assert!(!typed(heavy, false, GRITTY), "the grit of its clip");
        let staggering = MobHit {
            staggers: true,
            ..heavy
        };
        assert!(!typed(staggering, false, false), "it staggers");
        let on_stunned = MobHit {
            stunned: true,
            ..staggering
        };
        assert!(typed(on_stunned, DOWN, GRITTY));
        let mini_boss = MobHit {
            stunned: true,
            ..hit("Elite+", HitKind::Ability, 2)
        };
        assert!(mini_boss.reels(ReactionGate::CreatureType, true, false, false));
        assert!(!mini_boss.starts_limiter(1.0));
    }

    /// Retail: `1H_Sword_Attack2_Charged` (`ImpactDistanceY_AI` 1.25) moved 34 reeling mobs
    /// 1.11 m in 0.8 s (median), rows of 1.5 m 2,830 mobs 1.17 m, rows of 0 m 92 mobs 0.00 m.
    #[test]
    fn a_push_covers_its_distance_by_its_decay() {
        const PUSH_M: f32 = 1.25;
        const DECAY: f32 = 0.8;
        const LENGTH_MS: u64 = 800;
        let sword = MobHit {
            push_m: PUSH_M,
            push_decay: DECAY,
            ..light_hit(PLAYER)
        };
        let mut push = ReactionPush::of(&sword, 1.0, (0, LENGTH_MS)).expect("a push");
        let mut gone = 0.0;
        let mut at_100_ms = 0.0;
        for now_ms in (0..=LENGTH_MS).step_by(20) {
            gone += push.step(now_ms).expect("it plays").1;
            if now_ms == 100 {
                at_100_ms = gone;
            }
        }
        let expected = PUSH_M * (1.0 - DECAY.powi(3));
        assert!((at_100_ms - expected).abs() < 1e-3, "{at_100_ms}");
        assert!((gone - PUSH_M).abs() < 0.01, "{gone}");
        assert_eq!(push.step(LENGTH_MS + 1), None, "the reaction is over");
        let half = ReactionPush::of(&sword, 0.5, (0, LENGTH_MS)).expect("half");
        assert!((half.metres - PUSH_M / 2.0).abs() < f32::EPSILON);
        assert_eq!(
            ReactionPush::of(&light_hit(PLAYER), 1.0, (0, LENGTH_MS)),
            None
        );
    }
}
