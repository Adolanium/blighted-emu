// SPDX-License-Identifier: AGPL-3.0-or-later
//! The boss phases that the retail server sets (`Javelin::BossPhaseComponentReplicatedState`
//! `m_bossPhase`) from each encounter boss's phase data: its creature slice's `m_bossPhaseData`
//! ([`nw_world::dungeon_scripts::TargetSlice::boss_phases`]). The phase goes on the boss's card
//! ([`SimWorld::boss_phases`]), its count of ended `Boss_Phase` phases is what an encounter's
//! `BossPhase` objective waits for ([`super::dungeon_script::ScriptHost::boss_phase`]), and the
//! boss's tree reads its phase keys as facts.
//!
//! **Phases.** Phase `n` runs until the end of its own entry `n` comes: the end of the
//! encounter's user wave of its number ([`nw_world::dungeon_scripts::Encounter::user_waves`]), or
//! the boss's health below its percent; then phase `n + 1` runs. The boss's death sets the phase
//! after its last entry. Observed:
//! - `Lost_Monarch` (8 entries: waves 0, 1, 2, health 90 %, wave 4, health 55 %, wave 6,
//!   health 0 %; `12a_msq_24_defeatgawain-Lost-Legacy`): phase 1 at 150.103 s, 2 at 206.119 s,
//!   3 at 209.201 s (the ends of waves 0, 1 and 2), 4 at 218.133 s (his health 89.9 %), 5 at
//!   254.386 s (wave 4), 6 at 266.732 s (below 55 %), 7 at 281.831 s (wave 6), 8 at his death
//!   (306.397 s).
//! - `Werewolf_Asena_MSQ_Pt2` (waves 0, 1, 2, 3, health 25 %, wave 6;
//!   `quest_18018-The-Wolf-s-Den`): phases 1 to 6 with the ends of her waves and her health.
//! - Valoth (`Damned_Cultist_Named_03`, health 95 %, wave 1, health 0 %; his encounter
//!   `WorldEvent_SpawnGroup_Chaplain_Encounter` has no user wave): phase 1 came 22 ms after the
//!   hit that took him from 96.1 % to 93.7 % (`own/Valoth Retail Fight`, unix 1796043242.080 s)
//!   and with the first hit, to 92.1 %, in `12-9_demonstorm2` (1790516556.715 s); his card
//!   showed phase 3 at his death (1796043272.301 s, 1790516579.728 s), no phase 2.
//!
//! **Phase keys.** Each entry counts in its key (`m_blackboardPhaseKey`: `Intro_Phase`,
//! `Boss_Phase` or a key of the boss's own, `Stage2Transition_Phase` and `Stage3Transition_Phase`
//! of `isabella_lair_phase2`, `Phase` of `werewolf_lord`); a key's value is how many phases of
//! that key ended. Observed: the trial's
//! `Phase1 - Fight to 90` waits for boss phase 1 and ended with `Lost_Monarch`'s first
//! `Boss_Phase` phase (218.133 s), `Phase3 - Fight to 55` waits for 3 and ended with his third
//! (266.732 s); Asena's `Phase 2b - Fight` waits for 3 and ended with her third (her phase 5,
//! 1401.973 s); Valoth's `Sub-Phase_00 - Fight Boss to 50` waits for 1 (his first). The base tree
//! of `Lost_Monarch` picks its branch from `$Boss_Phase` 0 to 4.
//!
//! **Intro rules.** The bosses of [`INTRO_RULES`] take no hits in the phases it names and while
//! the stages of their encounter it names run, without the "Immune" display, and stand by while
//! a phase of key [`INTRO_PHASE_KEY`] runs: no tree of ours plays their intro.

use std::collections::{BTreeMap, BTreeSet};

use nw_ai::value::Value;
use nw_formats::objectstream::lowercase_crc32;
use nw_world::level_script::{BossPhaseConfig, BossPhaseEnd};

use super::SimWorld;
use super::dungeon_script::{BOSS_PHASE_KEY, BossPhaseData, DungeonRun};
use crate::mob_ai::RemoteFact;
use crate::mobs::Invulnerable;

/// The phase key of a boss's intro phases (`m_blackboardPhaseKey`).
const INTRO_PHASE_KEY: &str = "Intro_Phase";
/// The phase keys a tree reads of a boss with no entry of the key, too: 0.
const PHASE_KEYS: [&str; 2] = [INTRO_PHASE_KEY, BOSS_PHASE_KEY];
/// A health share in percent.
const PERCENT: f64 = 100.0;
/// How a boss of [`INTRO_RULES`] shows that it takes no hits: no "Immune".
const UNTOUCHABLE: Invulnerable = Invulnerable {
    display_immune: false,
};
/// A boss whose intro no tree of ours plays ([`INTRO_RULES`]).
#[derive(Debug)]
pub(super) struct IntroRule {
    /// Its vitals row.
    vitals: &'static str,
    /// The phases in which it takes no hits.
    phases: &'static [u32],
    /// The stages of its encounter in which it takes no hits.
    stages: &'static [&'static str],
}

/// The bosses whose intro no tree of ours plays, and when each takes no hits.
///
/// Observed for `Lost_Monarch` (`12a_msq_24_defeatgawain-Lost-Legacy`): his vitals sent
/// `invulnerability` 1 at his card (139.905 s, phase 0), 0 at 150.135 s (phase 1, his intro
/// cutscene), 1 at 206.119 s (phase 2) and 0 at 209.235 s (phase 3) to his death, never
/// `displayImmuneWhenInvulnerable`; his first hit on the player came at 211.68 s, after his
/// intro phases (0 to 2).
///
/// Observed for `Werewolf_Asena_MSQ_Pt2` (`quest_18018-The-Wolf-s-Den`, scratch
/// `asena-mobinv.txt`, `asena/encstates.txt`): `invulnerability` 1 at her card (1280.144 s,
/// phase 0) to 1327.041 s, 1346.541 to 1371.806 s and 1402.873 to 1452.935 s, never
/// `displayImmuneWhenInvulnerable`: her intro phases 0 and 1 (to 1295.64 s) and the stages
/// `Phase 1a - Channel` (1295.64 to 1329.54 s), `Phase 2a - Channel` (1346.51 to 1374.31 s) and
/// `Phase 3a - Morgaine` (1401.97 to 1452.00 s). Retail ends each channel 2.5 s before its
/// stage, at her `Pounce` (it takes her `Werewolf_Lord_Trial2_Heal` away at 1327.110 s); the
/// stage end is ours. Her short windows in a fight (0.8 s, 1330.475 s) are her moves.
const INTRO_RULES: [IntroRule; 2] = [
    IntroRule {
        vitals: "Lost_Monarch",
        phases: &[0, 2],
        stages: &[],
    },
    IntroRule {
        vitals: "Werewolf_Asena_MSQ_Pt2",
        phases: &[0, 1],
        stages: &[
            "Phase 1a - Channel",
            "Phase 2a - Channel",
            "Phase 3a - Morgaine",
        ],
    },
];

/// The phase of a boss of phase entries `phases` at `share` of its max health (0: dead), whose
/// encounter's user waves ended as `waves_ended` says (by wave number): the number of its entries
/// whose end came, in order; every entry at its death (module text).
fn phase_of(phases: &[BossPhaseConfig], share: f64, waves_ended: &[bool]) -> u32 {
    let ended = if share <= 0.0 {
        phases.len()
    } else {
        phases
            .iter()
            .take_while(|phase| match phase.end {
                BossPhaseEnd::WaveEnded(wave) => usize::try_from(wave)
                    .ok()
                    .and_then(|wave| waves_ended.get(wave))
                    .is_some_and(|ended| *ended),
                BossPhaseEnd::HealthBelow(percent) => share * PERCENT < f64::from(percent),
            })
            .count()
    };
    u32::try_from(ended).unwrap_or(u32::MAX)
}

/// How many phases of key `key` ended before phase `phase` of entries `phases` (module text).
fn ended_of_key(phases: &[BossPhaseConfig], phase: u32, key: &str) -> u32 {
    let ended = phases
        .iter()
        .take(usize::try_from(phase).unwrap_or(usize::MAX))
        .filter(|entry| entry.key == key)
        .count();
    u32::try_from(ended).unwrap_or(u32::MAX)
}

/// The phase facts of a boss of entries `phases` in phase `phase`: how many phases of each key
/// ended, for the keys of its entries and [`PHASE_KEYS`].
fn phase_facts(phases: &[BossPhaseConfig], phase: u32) -> BTreeMap<&str, u32> {
    PHASE_KEYS
        .into_iter()
        .chain(phases.iter().map(|entry| entry.key.as_str()))
        .map(|key| (key, ended_of_key(phases, phase, key)))
        .collect()
}

/// The intro rule of the boss of vitals row `vitals` (CRC-32 of the lowercase row), when it has
/// one ([`INTRO_RULES`]).
pub(super) fn intro_rule(vitals: u32) -> Option<&'static IntroRule> {
    INTRO_RULES
        .iter()
        .find(|rule| lowercase_crc32(rule.vitals) == vitals)
}

/// What intro rule `rule` gives a living boss of entries `phases` in phase `phase` while the
/// stages `running` of its encounter run: how it takes no hits (`None`: it takes them), and
/// whether it stands by (a phase of key [`INTRO_PHASE_KEY`] runs).
fn intro_orders(
    rule: &IntroRule,
    phases: &[BossPhaseConfig],
    phase: u32,
    running: &[String],
) -> (Option<Invulnerable>, bool) {
    let in_intro = usize::try_from(phase)
        .ok()
        .and_then(|phase| phases.get(phase))
        .is_some_and(|entry| entry.key == INTRO_PHASE_KEY);
    let untouchable = rule.phases.contains(&phase)
        || running
            .iter()
            .any(|stage| rule.stages.contains(&stage.as_str()));
    (untouchable.then_some(UNTOUCHABLE), in_intro)
}

impl SimWorld {
    /// The phases of the encounter bosses of this sim's open world and instance that have phase
    /// data (module text): each takes the phase of its encounter and health now and never goes
    /// back to a lower one; its tree takes its phase keys, and the bosses of [`INTRO_RULES`]
    /// their intro orders.
    pub(super) fn tick_boss_phases(&mut self) {
        let bosses: Vec<BossPhaseData> = self
            .world_events
            .iter()
            .chain(self.dungeon_run.iter())
            .flat_map(DungeonRun::boss_phase_data)
            .collect();
        let mut standing_by = BTreeSet::new();
        for boss in bosses {
            let Some(health) = self.mobs.health(boss.mob) else {
                continue;
            };
            let known = self.boss_phases.get(&boss.mob).copied().unwrap_or_default();
            let phase =
                phase_of(&boss.phases, self.health_share(boss.mob), &boss.waves_ended).max(known);
            if phase > known {
                tracing::info!(mob = boss.mob, phase, "boss phase");
                self.boss_phases.insert(boss.mob, phase);
            }
            self.boss_fight_phases
                .insert(boss.mob, ended_of_key(&boss.phases, phase, BOSS_PHASE_KEY));
            self.set_phase_facts(boss.mob, &boss.phases, phase);
            let Some(rule) = self.mobs.vitals_of(boss.mob).and_then(intro_rule) else {
                continue;
            };
            let (wanted, stands_by) = if health > 0 {
                intro_orders(rule, &boss.phases, phase, &boss.running_stages)
            } else {
                (None, false)
            };
            if self.mobs.invulnerable(boss.mob) != wanted {
                self.mobs.set_invulnerable(boss.mob, wanted);
            }
            if stands_by {
                standing_by.insert(boss.mob);
            }
        }
        self.mobs.set_standing_by(standing_by);
    }

    /// Sets the phase keys of boss `mob`'s tree ([`phase_facts`]) for phase `phase` of entries
    /// `phases`, each when it changed: a changed fact runs the tree at once.
    fn set_phase_facts(&mut self, mob: u64, phases: &[BossPhaseConfig], phase: u32) {
        for (name, ended) in phase_facts(phases, phase) {
            let Some(key) = self.mobs.ai().data().key(name) else {
                continue;
            };
            let value = Value::Int(i64::from(ended));
            let Some(mind) = self.mobs.tree_mut(mob) else {
                return;
            };
            if mind.brain().fact(key) != Some(value) {
                mind.set_remote_fact(&RemoteFact {
                    mob,
                    key,
                    value,
                    overwrite: true,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::{CombatData, CombatRows, MobType};
    use nw_world::dungeon_scripts::{
        DungeonScripts, Encounter, LevelScript, OPEN_WORLD_LEVEL, ObjectiveSpec, Spawn, Stage,
        StageObjective, Target, TargetMob, TargetSlice,
    };

    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB, test_source};
    use crate::combat::tests::test_combat;
    use crate::world::tests::{
        MANY, MAX_PLAYERS, NOW, SERVER_TIME, admit_at, settings, table, world_with_combat,
    };

    const VALOTH_ID: &str = "Damned_Cultist_Named_03";
    /// Valoth's phase 1 and his phase at his death (module text).
    const VALOTH_PHASE_1: u32 = 1;
    const VALOTH_DEATH_PHASE: u32 = 3;
    /// Valoth's health threshold and his wave (module text).
    const VALOTH_PERCENT: f32 = 95.0;
    const VALOTH_WAVE: u32 = 1;
    /// `Lost_Monarch`'s waves and health thresholds (module text).
    const GAWAIN_WAVES: [u32; 5] = [0, 1, 2, 4, 6];
    const GAWAIN_FIGHT_TO_90: f32 = 90.0;
    const GAWAIN_FIGHT_TO_55: f32 = 55.0;
    const DEATH_PERCENT: f32 = 0.0;
    /// The number of `Lost_Monarch`'s phase entries.
    const GAWAIN_PHASES: u32 = 8;

    fn entry(key: &str, end: BossPhaseEnd) -> BossPhaseConfig {
        BossPhaseConfig {
            key: key.to_owned(),
            end,
        }
    }

    /// Valoth's phase data, as his creature slice holds it.
    fn valoth_phases() -> Vec<BossPhaseConfig> {
        vec![
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(VALOTH_PERCENT)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(VALOTH_WAVE)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(DEATH_PERCENT)),
        ]
    }

    /// `Lost_Monarch`'s phase data, as his creature slice holds it.
    fn gawain_phases() -> Vec<BossPhaseConfig> {
        let [wave_0, wave_1, wave_2, wave_4, wave_6] = GAWAIN_WAVES;
        vec![
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_0)),
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_1)),
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_2)),
            entry(
                BOSS_PHASE_KEY,
                BossPhaseEnd::HealthBelow(GAWAIN_FIGHT_TO_90),
            ),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_4)),
            entry(
                BOSS_PHASE_KEY,
                BossPhaseEnd::HealthBelow(GAWAIN_FIGHT_TO_55),
            ),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_6)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(DEATH_PERCENT)),
        ]
    }

    fn target(vitals_id: &str) -> Target {
        Target {
            name: vitals_id.to_owned(),
            slices: vec![TargetSlice {
                path: format!(
                    "slices/characters/{}.dynamicslice",
                    vitals_id.to_lowercase()
                ),
                percent: 100,
                mob: Some(TargetMob {
                    vitals_id: vitals_id.to_owned(),
                    category_id: String::new(),
                    level: TEST_LEVEL,
                    buckets: None,
                }),
                ..TargetSlice::default()
            }],
        }
    }

    /// A world whose open world encounter spawns Valoth, waits for his boss phase 1 as his
    /// `Sub-Phase_00 - Fight Boss to 50` does, then spawns an add as his portals stage does: the
    /// phase follows his health, the card's phase and the encounter see it.
    #[test]
    fn valoth_s_health_sets_his_phase_and_his_encounter_goes_on_at_phase_one() {
        const PLAYER: u64 = 1;
        const STEP_MS: u64 = 500;
        const VALOTH_TARGET: usize = 0;
        const ADD_TARGET: usize = 1;
        let mut source = test_source();
        source
            .base_types
            .push((VALOTH_ID.to_owned(), MobType::PLAIN));
        let mut combat = test_combat();
        combat.data = Arc::new(crate::combat::test_support::with_runner_tables(
            CombatData::build(source, &CombatRows::default()).expect("rows"),
        ));
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a"])).expect("table");
        world
            .admit(&admit_at(PLAYER, 100.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        let at = world
            .world
            .get::<crate::world::Body>(entity)
            .expect("body")
            .motion
            .position();
        let stage = |name: &str, target: usize, kind: ObjectiveSpec| Stage {
            name: name.to_owned(),
            spawns: vec![Spawn {
                target,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![StageObjective {
                time_limit_s: 0,
                succeed_on_timeout: false,
                failure: false,
                kind,
            }],
            ..Stage::default()
        };
        let mut valoth = target(VALOTH_ID);
        valoth.slices[0].boss_phases = valoth_phases();
        let encounter = Encounter {
            name: "WorldEvent_SpawnGroup_Chaplain_Encounter".to_owned(),
            position: [at.x, at.y, at.z],
            auto_activate: true,
            top_stages: vec![0, 1],
            stages: vec![
                stage(
                    "Sub-Phase_00 - Fight Boss to 50",
                    VALOTH_TARGET,
                    ObjectiveSpec::BossPhase {
                        target: Some(VALOTH_TARGET),
                        phase: VALOTH_PHASE_1,
                    },
                ),
                stage(
                    "Sub-Phase_01 - Spawn Swarmer Portals",
                    ADD_TARGET,
                    ObjectiveSpec::SliceDestroyed {
                        target: Some(VALOTH_TARGET),
                        required: 1,
                    },
                ),
            ],
            targets: vec![valoth, target(TEST_MOB)],
            ..Encounter::default()
        };
        world.settings.world_events = true;
        world.content = Arc::new(crate::player_content::PlayerContent {
            dungeon_scripts: DungeonScripts {
                game_modes: [(
                    OPEN_WORLD_LEVEL.to_owned(),
                    LevelScript {
                        level: OPEN_WORLD_LEVEL.to_owned(),
                        encounters: vec![encounter],
                        ..LevelScript::default()
                    },
                )]
                .into_iter()
                .collect(),
            },
            ..(*world.content).clone()
        });
        let mut now = NOW;
        let mut run_for = |world: &mut SimWorld, steps: u64| {
            for _ in 0..steps {
                now += STEP_MS;
                world.tick(now, SERVER_TIME + now).expect("tick");
            }
            now
        };
        let of_kind = |world: &SimWorld, vitals_id: &str| -> Vec<u64> {
            world
                .world_events
                .iter()
                .flat_map(super::super::dungeon_script::DungeonRun::mobs)
                .filter(|mob| world.mobs.vitals_of(*mob) == Some(lowercase_crc32(vitals_id)))
                .collect()
        };
        run_for(&mut world, 3);
        let valoth = of_kind(&world, VALOTH_ID);
        assert_eq!(valoth.len(), 1, "Valoth stands");
        let valoth = valoth[0];
        let max = world.mobs.get_mut(valoth).expect("Valoth").health.max();
        let take_to = |world: &mut SimWorld, share: f64| {
            let mob = world.mobs.get_mut(valoth).expect("Valoth");
            // A share of a few hundred points.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "points"
            )]
            let wanted = (f64::from(max) * share) as u32;
            let current = mob.health.current();
            mob.health.take(current - wanted);
        };
        take_to(&mut world, 0.96);
        run_for(&mut world, 2);
        assert_eq!(world.boss_phases.get(&valoth), None, "96 %: phase 0");
        assert!(of_kind(&world, TEST_MOB).is_empty(), "no add in phase 0");
        take_to(&mut world, 0.94);
        run_for(&mut world, 3);
        assert_eq!(world.boss_phases.get(&valoth), Some(&VALOTH_PHASE_1));
        assert_eq!(
            of_kind(&world, TEST_MOB).len(),
            1,
            "the phase 1 stage spawned its add"
        );
        take_to(&mut world, 0.0);
        let killed_at = run_for(&mut world, 0);
        world.mobs.died(valoth, killed_at);
        run_for(&mut world, 1);
        assert_eq!(world.boss_phases.get(&valoth), Some(&VALOTH_DEATH_PHASE));
    }

    /// Valoth's retail health in his two fights, of 2340 (module text): his encounter has no
    /// user wave, so his wave entry never ends and his death sets phase 3.
    #[test]
    fn valoth_enters_phase_one_below_ninety_five_percent_and_three_at_his_death() {
        const MAX_HEALTH: f64 = 2340.0;
        let phases = valoth_phases();
        let share = |health: f64| health / MAX_HEALTH;
        let phase = |share| phase_of(&phases, share, &[]);
        assert_eq!(phase(1.0), 0, "a fresh boss");
        assert_eq!(phase(share(2248.7)), 0, "the first hit of the own fight");
        assert_eq!(phase(share(2191.6)), VALOTH_PHASE_1, "its second hit");
        assert_eq!(
            phase(share(2155.4)),
            VALOTH_PHASE_1,
            "the quest fight's first hit"
        );
        assert_eq!(phase(share(43.7)), VALOTH_PHASE_1);
        assert_eq!(phase(0.0), VALOTH_DEATH_PHASE);
        assert_eq!(
            ended_of_key(&phases, VALOTH_PHASE_1, BOSS_PHASE_KEY),
            VALOTH_PHASE_1,
            "his objective's phase 1"
        );
    }

    /// The Lost Legacy boss's eight retail phase changes (module text), each from the end of
    /// its own entry, and the counts that his trial's `BossPhase` objectives and his tree read.
    #[test]
    fn the_lost_legacy_boss_takes_his_retail_phases_from_his_waves_and_health() {
        const WAVES: usize = 9;
        let phases = gawain_phases();
        let ended = |waves: &[u32]| -> Vec<bool> {
            (0..WAVES)
                .map(|wave| waves.iter().any(|ended| *ended as usize == wave))
                .collect()
        };
        let [wave_0, wave_1, wave_2, wave_4, wave_6] = GAWAIN_WAVES;
        let fresh = 1.0;
        let steps: [(f64, Vec<u32>, u32); 9] = [
            (fresh, vec![], 0),
            (fresh, vec![wave_0], 1),
            (fresh, vec![wave_0, wave_1], 2),
            (fresh, vec![wave_0, wave_1, wave_2], 3),
            (0.899, vec![wave_0, wave_1, wave_2], 4),
            (0.899, vec![wave_0, wave_1, wave_2, wave_4], 5),
            (0.54, vec![wave_0, wave_1, wave_2, wave_4], 6),
            (0.54, vec![wave_0, wave_1, wave_2, wave_4, wave_6], 7),
            (
                0.0,
                vec![wave_0, wave_1, wave_2, wave_4, wave_6],
                GAWAIN_PHASES,
            ),
        ];
        for (share, waves, wanted) in steps {
            assert_eq!(
                phase_of(&phases, share, &ended(&waves)),
                wanted,
                "{waves:?} {share}"
            );
        }
        assert_eq!(
            phase_of(&phases, 0.5, &ended(&[wave_0, wave_1])),
            2,
            "a health entry waits for the intro entries before it"
        );
        // `Phase1 - Fight to 90` waits for 1, `Phase3 - Fight to 55` for 3.
        assert_eq!(ended_of_key(&phases, 3, BOSS_PHASE_KEY), 0);
        assert_eq!(ended_of_key(&phases, 4, BOSS_PHASE_KEY), 1);
        assert_eq!(ended_of_key(&phases, 6, BOSS_PHASE_KEY), 3);
        assert_eq!(
            ended_of_key(&phases, 7, BOSS_PHASE_KEY),
            4,
            "his last branch"
        );
        assert_eq!(ended_of_key(&phases, 2, INTRO_PHASE_KEY), 2);
    }

    /// A boss's own phase keys reach its tree: `isabella_lair_phase2` changes her stage at
    /// `Stage2Transition_Phase` 1 (its phase data, a key her tree reads).
    #[test]
    fn a_boss_s_tree_takes_the_phase_keys_of_its_own() {
        const STAGE_KEY: &str = "Stage2Transition_Phase";
        const STAGE_WAVE: u32 = 2;
        const FIGHT_TO_70: f32 = 70.0;
        const FIGHT_TO_40: f32 = 40.0;
        let phases = vec![
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(0)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(FIGHT_TO_70)),
            entry(STAGE_KEY, BossPhaseEnd::WaveEnded(STAGE_WAVE)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(FIGHT_TO_40)),
        ];
        let facts = |phase| phase_facts(&phases, phase).into_iter().collect::<Vec<_>>();
        assert_eq!(
            facts(2),
            [(BOSS_PHASE_KEY, 1), (INTRO_PHASE_KEY, 1), (STAGE_KEY, 0)]
        );
        assert_eq!(
            facts(4),
            [(BOSS_PHASE_KEY, 2), (INTRO_PHASE_KEY, 1), (STAGE_KEY, 1)]
        );
        assert_eq!(
            phase_facts(&[], 0).into_iter().collect::<Vec<_>>(),
            [(BOSS_PHASE_KEY, 0), (INTRO_PHASE_KEY, 0)],
            "a boss with no phase data"
        );
    }

    /// The Lost Legacy boss takes no hits in his phases 0 and 2, shown without "Immune", and
    /// stands by in his intro phases 0 to 2 (module text, [`INTRO_RULES`]).
    #[test]
    fn the_lost_legacy_boss_takes_no_hits_and_stands_by_in_his_intro() {
        let rule = intro_rule(lowercase_crc32("Lost_Monarch")).expect("his rule");
        let phases = gawain_phases();
        for phase in 0..=GAWAIN_PHASES {
            let (shown, stands_by) = intro_orders(rule, &phases, phase, &[]);
            let wanted = matches!(phase, 0 | 2).then_some(UNTOUCHABLE);
            assert_eq!(shown, wanted, "phase {phase}");
            assert_eq!(stands_by, phase <= 2, "phase {phase}");
        }
        assert!(intro_rule(lowercase_crc32(VALOTH_ID)).is_none());
    }

    /// Asena takes no hits in her intro phases 0 and 1 and while her channel stages and the
    /// Morgaine stage run, never shown as "Immune"; she stands by in her intro phases only
    /// (module text, [`INTRO_RULES`]).
    #[test]
    fn asena_takes_no_hits_in_her_intro_her_channels_and_the_morgaine_stage() {
        const INTRO_WAVES: [u32; 2] = [0, 1];
        const FIGHT_WAVES: [u32; 3] = [2, 3, 6];
        const FIGHT_TO_25: f32 = 25.0;
        let [wave_0, wave_1] = INTRO_WAVES;
        let [wave_2, wave_3, wave_6] = FIGHT_WAVES;
        let phases = vec![
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_0)),
            entry(INTRO_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_1)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_2)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_3)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::HealthBelow(FIGHT_TO_25)),
            entry(BOSS_PHASE_KEY, BossPhaseEnd::WaveEnded(wave_6)),
        ];
        let rule = intro_rule(lowercase_crc32("Werewolf_Asena_MSQ_Pt2")).expect("her rule");
        let running = |stage: &str| vec![stage.to_owned()];
        for (phase, stage, untouchable, stands_by) in [
            (0, "Intro 0 - Wait", true, true),
            (1, "Intro 0.1 - Play", true, true),
            (2, "Phase 1a - Channel", true, false),
            (3, "Phase 1b - Fight", false, false),
            (4, "Phase 2a - Channel", true, false),
            (4, "Phase 2b - Fight", false, false),
            (5, "Phase 3a - Morgaine", true, false),
            (6, "Phase 3c - Fight", false, false),
        ] {
            let orders = intro_orders(rule, &phases, phase, &running(stage));
            assert_eq!(
                orders,
                (untouchable.then_some(UNTOUCHABLE), stands_by),
                "{stage}"
            );
            assert!(
                orders.0.is_none_or(|shown| !shown.display_immune),
                "{stage}: no Immune"
            );
        }
    }

    /// The stages of every intro rule are stages of its boss's level script (local data).
    #[cfg(feature = "local-data")]
    #[test]
    fn every_intro_rule_stage_is_a_stage_of_its_boss_s_encounter() {
        use nw_world::dungeon_scripts::DungeonScripts;
        let scripts =
            DungeonScripts::load(&nw_content::layout::repo_layout()).expect("dungeon scripts file");
        for rule in &INTRO_RULES {
            let encounter = scripts
                .game_modes
                .values()
                .flat_map(|level| &level.encounters)
                .find(|encounter| {
                    encounter
                        .targets
                        .iter()
                        .flat_map(|target| &target.slices)
                        .any(|slice| {
                            slice
                                .mob
                                .as_ref()
                                .is_some_and(|mob| mob.vitals_id.eq_ignore_ascii_case(rule.vitals))
                        })
                })
                .expect(rule.vitals);
            for stage in rule.stages {
                assert!(
                    encounter.stages.iter().any(|known| known.name == *stage),
                    "{} {stage}",
                    rule.vitals
                );
            }
        }
    }
}
