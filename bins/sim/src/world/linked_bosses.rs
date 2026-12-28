// SPDX-License-Identifier: AGPL-3.0-or-later
//! The expedition boss rules that no behavior tree of ours plays: the boss intros and the linked
//! Goliaths of the Ennead (`DungeonBrimstoneSands00`). Both run on the shared boss rules: the
//! mob invulnerability ([`crate::mobs::Mobs::set_invulnerable`]) and the health floors
//! ([`super::health_floors`], owner [`OWNER`]).
//!
//! **Intros.** An expedition boss takes no hits from its first sight until its encounter's intro
//! is over ([`super::dungeon_script::DungeonRun::boss_intro_over`]): Observed in every retail
//! expedition fight (`invulnerability` 1 at the first card, 0 at the intro's end): the siren
//! 22.5 and 30.1 s (`EXP-Barnacles-and-Black-Powder` 1002.7 s, `Barnacles-7909...` 1298.2 s),
//! `Naga_AncientGuardian` 24.0 to 37.4 s, `Torso_Boss` 48.6 to 64.4 s, `Bog_Monster` 27.1 to
//! 70.4 s, `Naga_AngryEarth` 33.7 to 63.8 s, the gorilla 28.4 to 58.0 s, the mammoth 42.3 to
//! 56.9 s, `Legion_GeneralCrassus` 23.3 to 72.3 s (r2 FINDINGS item 3). An intro whose end event
//! our trees never send ends at the latest [`INTRO_LIMIT_MS`] after the first sight (Inferred:
//! the longest of those turns). A story trial's boss too: `Trial_Quest_Dracula_Boss_Alecksi`
//! took no hits from his first card (14.5 s) to 99.8 s, the end of `Wave 1 - Intro` 100.075 s
//! (`quest_18025-To-Face-the-End-2`); live 2026-11-24 09:08-09:16Z a bot killed him in the
//! trial's setup, before any of his phases.
//!
//! **Intro end events.** The intro stage of some boss encounters waits for an encounter event
//! that the boss's tree sends at the end of its intro animation (`Intro_Complete`), and the
//! stages after it wait for that stage. The sim sends it for the bosses of [`INTRO_ENDS`] whose
//! tree may not ([`IntroEnd::event_after_ms`]), at the retail time after the stage's start.
//!
//! **Health bars.** The bar of these bosses is off until an animation of theirs runs a trigger of
//! their slice on the clients (3135, `EnableNameplate` or `EnableMarker`): the sim runs it for
//! them too ([`IntroEnd::bar_trigger`]), one time in each intro ([`BarTime`]).
//!
//! **Goliaths.** Observed in both retail Ennead runs (`EXP-The-Ennead` 1565.5 to 1825.4 s,
//! `Ennead-c910...` 1150.6 to 1475.7 s): a Goliath at 1 health turns invulnerable and is set
//! back to a share of its max health; it does not die alone. The Brute fights first while Horus
//! takes no hits; [`HORUS_WAKE_MS`] after the Brute's first fall Horus takes hits; when Horus
//! falls the first time both take hits again [`REVIVE_MS`] later; from then on a fallen Goliath
//! stays invulnerable for [`FALLEN_MS`] and comes back, and when both are fallen at once both die
//! [`DEATH_DELAY_MS`] after the second fall.

use std::collections::HashMap;
use std::sync::LazyLock;

use nw_formats::objectstream::lowercase_crc32;

use super::SimWorld;
use crate::mobs::Invulnerable;

/// The owner name of the health floors these rules set ([`super::health_floors`]).
pub(super) const OWNER: &str = "linked_bosses";
/// The longest intro of an expedition boss, from its first sight (Inferred: the longest retail
/// first-sight invulnerability, `Legion_GeneralCrassus` 1272.6 -> 1345.0 s in `EXP-The-Ennead`).
const INTRO_LIMIT_MS: u64 = 72_300;
/// The slice trigger that turns the bar of a boss with a nameplate entity on.
const ENABLE_NAMEPLATE: &str = "EnableNameplate";
/// The slice trigger that turns the marker of a boss on, with its bar.
const ENABLE_MARKER: &str = "EnableMarker";

/// The event that ends an intro.
const INTRO_COMPLETE: &str = "Intro_Complete";
/// The stage of the catacombs bosses that their intro starts with; it ends after 1 s.
const CATACOMBS_INTRO: &str = "Phase 1";

/// When a boss runs the trigger of its bar.
#[derive(Debug, Clone, Copy)]
enum BarTime {
    /// This long after the start of the intro stage that waits for its event.
    InIntro(u64),
    /// With its [`INTRO_COMPLETE`], whoever sends it.
    WithIntroEnd,
    /// This long after the start of this stage of its encounter, also once the stage ended.
    AfterStage(&'static str, u64),
}

/// What a boss does in its intro that no tree of ours does ([`INTRO_ENDS`]).
#[derive(Debug)]
struct IntroEnd {
    /// Its vitals row.
    vitals: &'static str,
    /// When it sends the event that ends its intro, from the start of the stage that waits for it.
    /// `None`: its tree or its fight script does, or no stage waits.
    event_after_ms: Option<u64>,
    /// The trigger of its slice that shows its health bar.
    bar_trigger: &'static str,
    /// When it runs [`IntroEnd::bar_trigger`].
    bar: BarTime,
}

/// The bosses whose intro end event no tree of ours sends, by vitals row, with the time from the
/// start of the intro stage that waits for it to the event. Observed: the mammoth's `Intro 1 -
/// Play` 2.666 s (`EXP-Savage-Divide` 1113.763 -> 1116.429 s) and 2.668 s (`Savage-f7f9...`
/// 1587.200 -> 1589.868 s); Commander Loth's `Wave_03-Intro` 7.002 s (`Glacial-964a...`
/// 865.187 -> 872.189 s; his invulnerability ended at 871.920 s); Alecksi's `Wave 1 - Intro`
/// 7.052 s (`quest_18025-To-Face-the-End-2` 93.023 -> 100.075 s; Unknown whether his tree sends
/// it: the stage ends at the first one, and a second changes nothing); Medusa's `Setup 1 -
/// Play` 13.749 s (`09a_m12_fightmedusa-Garden-of-the-Gorgon` 238.158 -> 251.907 s; Unknown as
/// Alecksi's); Asena's (`QuestWolf`) `Intro 0.1 - Play` 0.684 s (`quest_18018-The-Wolf-s-Den`
/// 1294.927 -> 1295.611 s, the end of `_Wave 1 - Intro` too; live 2026-11-25 16:03-16:07Z no
/// tree of ours sent it and the trial stayed in its intro after her death); `Lost_Monarch`'s
/// (`QuestGawain`) `Intro Phase 2 - Intro` 3.066 s (`12a_msq_24_defeatgawain-Lost-Legacy`
/// 206.103 -> 209.169 s; his tree `lost_monarch_instance_basebehavior` is not in `Server.pak`,
/// and live 2026-12-19 18:44-18:46Z the trial stayed in this stage).
///
/// Their bar triggers, Observed in the same recordings (the 3135 addresses match the trigger
/// components of the slices): the last one comes with the intro end event each time. The first
/// comes with it for `Lost_Monarch` (`quests-01-soul trial` too) and Asena, and before it for the
/// mammoth (1.135 and 1.151 s), Loth (3.200 and 3.202 s, `EXP-Glacial-Tarn` too), Medusa (1.136 s)
/// and Alecksi (0.235 s). Ours comes at the time of the first.
///
/// The rows after `Lost_Monarch` are Observed the same way (3135 against the stage starts); the
/// recordings of each are in the findings note `2026-12-28-boss-health-bar-trigger.md`. Their trees
/// are missing, play no intro, or end it before the marker of the trigger.
static INTRO_ENDS: [IntroEnd; 35] = [
    IntroEnd {
        vitals: "FL_Mammoth_Boss_DG_FirstLight_01",
        event_after_ms: Some(2_667),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(1_524),
    },
    IntroEnd {
        vitals: "Evil_Knight_Heavy_CommanderLoth_Boss",
        event_after_ms: Some(7_002),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(3_801),
    },
    IntroEnd {
        vitals: "Trial_Quest_Dracula_Boss_Alecksi",
        event_after_ms: Some(7_052),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(6_817),
    },
    IntroEnd {
        vitals: "FL_Medusa",
        event_after_ms: Some(13_749),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(12_613),
    },
    IntroEnd {
        vitals: "Werewolf_Asena_MSQ_Pt2",
        event_after_ms: Some(684),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(684),
    },
    IntroEnd {
        vitals: "Lost_Monarch",
        event_after_ms: Some(3_066),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(3_066),
    },
    IntroEnd {
        vitals: "Dynasty_Empress_Solo",
        event_after_ms: Some(14_033),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(12_898),
    },
    IntroEnd {
        vitals: "Medea_Caster",
        event_after_ms: Some(2_486),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(1_352),
    },
    IntroEnd {
        vitals: "Upyr_Morgaine",
        event_after_ms: Some(8_101),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(7_570),
    },
    IntroEnd {
        vitals: "Trial_Quest_Seraphim_Boss_Blind_Seraph",
        event_after_ms: Some(3_367),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(2_734),
    },
    IntroEnd {
        vitals: "Trial_Quest_Seraphim_Boss_Breathless_Seraph",
        event_after_ms: Some(2_333),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(2_266),
    },
    IntroEnd {
        vitals: "Trial_Quest_Seraphim_Boss_Heartless_Seraph",
        event_after_ms: Some(3_333),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(2_701),
    },
    IntroEnd {
        vitals: "Trial_Quest_Seraphim_Boss_Mute_Seraph",
        event_after_ms: Some(3_367),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(2_734),
    },
    IntroEnd {
        vitals: "Naga_AncientGuardian_IceGuardian_Solo",
        event_after_ms: Some(4_778),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(4_480),
    },
    IntroEnd {
        vitals: "Season_02_Flamekeeper_Boss_Q12",
        event_after_ms: Some(1_250),
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(1_050),
    },
    IntroEnd {
        vitals: "Hercyne_Broodmother",
        event_after_ms: Some(8_880),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(8_515),
    },
    IntroEnd {
        vitals: "Hercyne_Echidna",
        event_after_ms: Some(7_284),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "Hercyne_Typhon",
        event_after_ms: Some(8_200),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::InIntro(6_970),
    },
    IntroEnd {
        vitals: "IoN_Lost_Monarch_Elite",
        event_after_ms: Some(1_684),
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "Isabella_MSQ2",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::InIntro(14_530),
    },
    IntroEnd {
        vitals: "Werewolf_Asena_MSQ_Pt1",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "Dryad_Siren",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "Corrupted_Leviathan",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "Naga_AngryEarth",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::WithIntroEnd,
    },
    IntroEnd {
        vitals: "AnubianGuardian_Horus_Boss",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::AfterStage("03 - Intro - Horus Goliath", 5_517),
    },
    IntroEnd {
        vitals: "Brother_Umberto",
        event_after_ms: None,
        bar_trigger: "Marker",
        bar: BarTime::AfterStage("Intro 0.1 - Play", 5_950),
    },
    IntroEnd {
        vitals: "Trial_Quest_Dracula_Cecilia",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::AfterStage("Wave 3 - Interlude I - Alecksi vs. Cecilia", 19_849),
    },
    IntroEnd {
        vitals: "Sandworm",
        event_after_ms: None,
        bar_trigger: "Nameplate_On",
        bar: BarTime::AfterStage("Stage1_Sandworm", 13_706),
    },
    IntroEnd {
        vitals: "Evil_Knight_Gruntmaster",
        event_after_ms: None,
        bar_trigger: "Enable_Nameplate",
        bar: BarTime::AfterStage("Phase 01 - Main Phase", 2_668),
    },
    IntroEnd {
        vitals: "AngryEarth_Dryad_Siren_Boss_Catacombs",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::AfterStage(CATACOMBS_INTRO, 3_000),
    },
    IntroEnd {
        vitals: "Evil_Knight_Flamekeeper_Boss_Catacombs",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::AfterStage(CATACOMBS_INTRO, 1_068),
    },
    IntroEnd {
        vitals: "IceGolem_Boss_Catacombs",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::AfterStage(CATACOMBS_INTRO, 1_614),
    },
    IntroEnd {
        vitals: "Wildlife_GorillaElemental_Boss_Catacombs",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::AfterStage(CATACOMBS_INTRO, 4_984),
    },
    IntroEnd {
        vitals: "Dryad_Fulgoris_Boss_Catacombs",
        event_after_ms: None,
        bar_trigger: ENABLE_NAMEPLATE,
        bar: BarTime::AfterStage(CATACOMBS_INTRO, 5_548),
    },
    IntroEnd {
        vitals: "WB_Corrupted_ShatterMtn_WingedIsabella",
        event_after_ms: None,
        bar_trigger: ENABLE_MARKER,
        bar: BarTime::AfterStage("Wave_01 - Objective: Kill Boss", 1_349),
    },
];
/// The game modes whose bosses take these rules: the expeditions and the trials (their ids
/// start so).
const BOSS_RULE_MODE_STARTS: [&str; 3] = ["Dungeon", "Quest", "Trial"];
/// The Brute Goliath's vitals row.
const BRUTE: &str = "AnubianGuardian_Brute_Boss";
/// The Horus Goliath's vitals row.
const HORUS: &str = "AnubianGuardian_Horus_Boss";
/// The health a fallen Goliath stops at.
const FALLEN_HEALTH: u32 = 1;
/// A Goliath's first fall sets it back to this share of its max health. Inferred from a range:
/// the Brute 50.0 % (209,986 of 419,970, `Ennead-c910...` 1265.5 s) and 39.3 % (165,091,
/// `EXP-The-Ennead` 1691.5 s); Horus 50.0 % (165,781 of 331,560, 1371.5 s) and 37.5 % (124,386,
/// 1771.1 s).
const FIRST_RESET_SHARE: f64 = 0.5;
/// The Brute's later falls set it back to this share. Inferred from a range: 25.0 % (104,994,
/// `Ennead-c910...` 1398.2 and 1473.8 s) and 18.8 % (78,787, `EXP-The-Ennead` 1818.2 s).
const BRUTE_LATER_RESET_SHARE: f64 = 0.25;
/// Horus's later falls set it back to this share. Inferred from a range: 20.0 % (66,313,
/// `Ennead-c910...` 1471.3 s) and 19.7 % (65,161, `EXP-The-Ennead` 1823.4 s).
const HORUS_LATER_RESET_SHARE: f64 = 0.2;
/// From the Brute's first fall to Horus's first hit taken. Observed: 7.4 s (1691.4 -> 1698.8)
/// and 7.5 s (1265.4 -> 1272.9).
const HORUS_WAKE_MS: u64 = 7_450;
/// From Horus's first fall to both taking hits. Observed: 3.8 s (1771.0 -> 1774.8) and 3.7 s
/// (1371.5 -> 1375.2).
const REVIVE_MS: u64 = 3_750;
/// How long a Goliath that falls in the fight of both stays fallen. Observed: the Brute
/// 1398.1 -> 1415.0 s (16.9 s, `Ennead-c910...`).
const FALLEN_MS: u64 = 16_900;
/// From the second of two fallen Goliaths to their deaths. Observed: 2.1 s (1823.3 -> 1825.4
/// and 1473.6 -> 1475.7).
const DEATH_DELAY_MS: u64 = 2_100;

/// Where the Goliaths' fight is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoliathPhase {
    /// Their intro: neither takes hits.
    Intro,
    /// The Brute fights alone.
    Brute,
    /// The Brute fell; Horus wakes at `wakes_ms`.
    HorusWakes { wakes_ms: u64 },
    /// Horus fights alone.
    Horus,
    /// Horus fell; both take hits at `revives_ms`.
    Revive { revives_ms: u64 },
    /// Both fight.
    Both,
    /// Both fell; both die at `dies_ms`.
    Dying { dies_ms: u64 },
}

/// What one Goliath does at a tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct GoliathOrder {
    /// It takes no hits.
    invulnerable: bool,
    /// Its health goes to this share of its max health.
    reset_share: Option<f64>,
}

/// The fight of one Brute and one Horus.
#[derive(Debug, Clone, PartialEq)]
struct GoliathFight {
    brute: u64,
    horus: u64,
    phase: GoliathPhase,
    /// When each fell in the fight of both and is still fallen: (Brute, Horus).
    fallen_ms: (Option<u64>, Option<u64>),
    /// Who took each down last: (Brute, Horus); the deaths are theirs.
    last_attacker: (Option<u64>, Option<u64>),
}

/// What the fight does at a tick: an order for each and whether both die now.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct GoliathTick {
    brute: GoliathOrder,
    horus: GoliathOrder,
    both_die: bool,
}

impl GoliathFight {
    const fn new(brute: u64, horus: u64) -> Self {
        Self {
            brute,
            horus,
            phase: GoliathPhase::Intro,
            fallen_ms: (None, None),
            last_attacker: (None, None),
        }
    }

    /// One step at `now_ms`: `intro_over` once their encounter's intro ended, and which of
    /// them a hit took down to [`FALLEN_HEALTH`] since the last step (Brute, Horus).
    fn step(&mut self, now_ms: u64, intro_over: bool, fell: (bool, bool)) -> GoliathTick {
        let mut tick = GoliathTick::default();
        match self.phase {
            GoliathPhase::Intro if intro_over => self.phase = GoliathPhase::Brute,
            GoliathPhase::Brute if fell.0 => {
                tick.brute.reset_share = Some(FIRST_RESET_SHARE);
                self.phase = GoliathPhase::HorusWakes {
                    wakes_ms: now_ms + HORUS_WAKE_MS,
                };
            }
            GoliathPhase::HorusWakes { wakes_ms } if now_ms >= wakes_ms => {
                self.phase = GoliathPhase::Horus;
            }
            GoliathPhase::Horus if fell.1 => {
                tick.horus.reset_share = Some(FIRST_RESET_SHARE);
                self.phase = GoliathPhase::Revive {
                    revives_ms: now_ms + REVIVE_MS,
                };
            }
            GoliathPhase::Revive { revives_ms } if now_ms >= revives_ms => {
                self.phase = GoliathPhase::Both;
            }
            GoliathPhase::Both => {
                let expired = |fallen: Option<u64>| {
                    fallen.filter(|since| now_ms < since.saturating_add(FALLEN_MS))
                };
                self.fallen_ms = (expired(self.fallen_ms.0), expired(self.fallen_ms.1));
                if fell.0 {
                    self.fallen_ms.0 = Some(now_ms);
                    tick.brute.reset_share = Some(BRUTE_LATER_RESET_SHARE);
                }
                if fell.1 {
                    self.fallen_ms.1 = Some(now_ms);
                    tick.horus.reset_share = Some(HORUS_LATER_RESET_SHARE);
                }
                if self.fallen_ms.0.is_some() && self.fallen_ms.1.is_some() {
                    self.phase = GoliathPhase::Dying {
                        dies_ms: now_ms + DEATH_DELAY_MS,
                    };
                }
            }
            GoliathPhase::Dying { dies_ms } if now_ms >= dies_ms => tick.both_die = true,
            _ => {}
        }
        let (brute, horus) = match self.phase {
            GoliathPhase::Intro
            | GoliathPhase::HorusWakes { .. }
            | GoliathPhase::Revive { .. }
            | GoliathPhase::Dying { .. } => (true, true),
            GoliathPhase::Brute => (false, true),
            GoliathPhase::Horus => (true, false),
            GoliathPhase::Both => (self.fallen_ms.0.is_some(), self.fallen_ms.1.is_some()),
        };
        tick.brute.invulnerable = brute;
        tick.horus.invulnerable = horus;
        tick
    }
}

/// The linked boss rules of the sim.
#[derive(Debug, Default)]
pub(super) struct LinkedBosses {
    /// When each boss with an intro was first seen, while its intro runs.
    intros: HashMap<u64, u64>,
    /// The bosses whose intro ended: they take hits by their own rules again.
    intro_ended: Vec<u64>,
    /// The Goliaths' fight, while it runs.
    goliaths: Option<GoliathFight>,
    /// The intro end events the bosses sent since the last take: (boss, event).
    events: Vec<(u64, String)>,
    /// The bosses that ran their bar trigger, each with the start of the intro stage it did it in.
    bars_shown: HashMap<u64, u64>,
}

impl LinkedBosses {
    /// The trigger that shows the bar of boss `boss` of intro `end`, `after_ms` after one of the
    /// stage starts `started`, one time for each start.
    fn bar_trigger_due(
        &mut self,
        boss: u64,
        end: &IntroEnd,
        (started, after_ms): (&[u64], u64),
        now_ms: u64,
    ) -> Option<&'static str> {
        let &started_ms = started
            .iter()
            .find(|started_ms| now_ms >= started_ms.saturating_add(after_ms))?;
        let shown = self.bars_shown.insert(boss, started_ms);
        (shown != Some(started_ms)).then_some(end.bar_trigger)
    }

    /// The encounter events the bosses sent since the last call: (boss, event id).
    pub(super) fn take_events(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.events)
    }
}

/// Whether the bosses of game mode `game_mode` take these rules ([`BOSS_RULE_MODE_STARTS`]).
fn boss_rules_apply(game_mode: &str) -> bool {
    BOSS_RULE_MODE_STARTS
        .iter()
        .any(|start| game_mode.starts_with(start))
}

/// The intro that no tree of ours ends of a boss of vitals row `vitals` (CRC-32 of the lowercase
/// id); `None` for another boss.
fn intro_end(vitals: u32) -> Option<&'static IntroEnd> {
    // asked for every mob of the open world's encounters in each tick
    static BY_ROW: LazyLock<HashMap<u32, &IntroEnd>> = LazyLock::new(|| {
        let by_row = INTRO_ENDS.iter();
        by_row
            .map(|end| (lowercase_crc32(end.vitals), end))
            .collect()
    });
    BY_ROW.get(&vitals).copied()
}

/// The events of `awaited` (each with its stage's start) that a boss of intro `end` sends at
/// `now_ms`: each one once its time passed.
fn intro_events_due(end: &IntroEnd, awaited: Vec<(String, u64)>, now_ms: u64) -> Vec<String> {
    awaited
        .into_iter()
        .filter(|(_, started_ms)| {
            end.event_after_ms
                .is_some_and(|after_ms| now_ms >= started_ms.saturating_add(after_ms))
        })
        .map(|(event, _)| event)
        .collect()
}

/// The bar trigger that a boss of intro `end` runs with encounter event `event`.
fn bar_with_event(end: &IntroEnd, event: &str) -> Option<&'static str> {
    (matches!(end.bar, BarTime::WithIntroEnd) && event == INTRO_COMPLETE).then_some(end.bar_trigger)
}

impl SimWorld {
    /// What the bosses of [`INTRO_ENDS`] do at `now_ms` in the encounters that run here.
    pub(super) fn tick_boss_intros(&mut self, now_ms: u64) {
        let mut intros = Vec::new();
        let mut here = Vec::new();
        for run in [&self.dungeon_run, &self.world_events]
            .into_iter()
            .flatten()
        {
            for boss in run.mobs() {
                let Some(end) = self.mobs.vitals_of(boss).and_then(intro_end) else {
                    continue;
                };
                if !self.mobs.lives(boss) {
                    continue;
                }
                here.push(boss);
                let awaited = run.awaited_intro_events(boss);
                let bar = match end.bar {
                    BarTime::InIntro(after_ms) => {
                        let started = awaited.iter().map(|(_, started_ms)| *started_ms);
                        (started.collect(), after_ms)
                    }
                    BarTime::WithIntroEnd => (Vec::new(), 0),
                    BarTime::AfterStage(stage, after_ms) => {
                        let started = run.stage_started_ms(boss, stage);
                        (started.into_iter().collect(), after_ms)
                    }
                };
                intros.push((boss, end, awaited, bar));
            }
        }
        let linked = &mut self.linked_bosses;
        linked.bars_shown.retain(|boss, _| here.contains(boss));
        for (boss, end, awaited, (started, after_ms)) in intros {
            if let Some(trigger) = linked.bar_trigger_due(boss, end, (&started, after_ms), now_ms) {
                tracing::info!(boss, trigger, "boss health bar shown");
                self.mobs.run_slice_triggers(boss, trigger);
            }
            for event in intro_events_due(end, awaited, now_ms) {
                tracing::info!(boss, event, "boss intro event");
                linked.events.push((boss, event));
            }
        }
    }

    /// The bars that come with the intro ends in `events` ([`BarTime::WithIntroEnd`]).
    pub(super) fn show_bars_of_intro_ends(&mut self, events: &[(u64, String)]) {
        for (boss, event) in events {
            let end = self.mobs.vitals_of(*boss).and_then(intro_end);
            if let Some(trigger) = end.and_then(|end| bar_with_event(end, event)) {
                tracing::info!(boss, trigger, "boss health bar shown");
                self.mobs.run_slice_triggers(*boss, trigger);
            }
        }
    }

    /// The linked boss rules at `now_ms` (module text): the intros of the bosses of the
    /// instance's expedition or trial, and the Goliaths' fight.
    pub(super) fn tick_linked_bosses(&mut self, now_ms: u64) {
        let ruled = self
            .instance_run
            .as_ref()
            .is_some_and(|run| boss_rules_apply(run.game_mode()));
        let Some(run) = self.dungeon_run.as_ref().filter(|_| ruled) else {
            return;
        };
        let bosses: Vec<(u64, bool)> = run
            .mobs()
            .filter_map(|mob| Some((mob, run.boss_intro_over(mob)?)))
            .filter(|(mob, _)| self.mobs.lives(*mob))
            .collect();
        let brute_row = lowercase_crc32(BRUTE);
        let horus_row = lowercase_crc32(HORUS);
        let of_row = |row: u32| {
            bosses
                .iter()
                .find(|(mob, _)| self.mobs.vitals_of(*mob) == Some(row))
                .copied()
        };
        let pair = of_row(brute_row).zip(of_row(horus_row));
        for &(boss, intro_over) in &bosses {
            if pair.is_some_and(|((brute, _), (horus, _))| boss == brute || boss == horus)
                || self.boss_fights.scripted(boss)
                || self
                    .mobs
                    .vitals_of(boss)
                    .and_then(super::boss_phases::intro_rule)
                    .is_some()
            {
                continue;
            }
            self.boss_intro(boss, intro_over, now_ms);
        }
        let living: Vec<u64> = bosses.iter().map(|(mob, _)| *mob).collect();
        self.linked_bosses
            .intros
            .retain(|mob, _| living.contains(mob));
        self.linked_bosses
            .intro_ended
            .retain(|mob| living.contains(mob));
        match pair {
            Some(((brute, brute_intro), (horus, _))) => {
                let over = self.intro_due(brute, brute_intro, now_ms);
                self.goliaths_tick(brute, horus, over, now_ms);
            }
            None => self.end_goliaths(),
        }
    }

    /// Boss `boss` takes no hits from its first sight until its intro is over (`intro_over`)
    /// or [`INTRO_LIMIT_MS`] passed, then takes hits for good.
    fn boss_intro(&mut self, boss: u64, intro_over: bool, now_ms: u64) {
        if self.linked_bosses.intro_ended.contains(&boss) {
            return;
        }
        if self.intro_due(boss, intro_over, now_ms) {
            self.linked_bosses.intro_ended.push(boss);
            self.mobs.set_invulnerable(boss, None);
            tracing::info!(boss, intro_over, "boss intro over");
        } else if self.mobs.invulnerable(boss).is_none() {
            self.mobs.set_invulnerable(
                boss,
                Some(Invulnerable {
                    display_immune: true,
                }),
            );
        }
    }

    /// Whether the intro of boss `boss` is over at `now_ms`: its encounter says so
    /// (`intro_over`), or [`INTRO_LIMIT_MS`] passed since its first sight.
    fn intro_due(&mut self, boss: u64, intro_over: bool, now_ms: u64) -> bool {
        let seen_ms = *self.linked_bosses.intros.entry(boss).or_insert(now_ms);
        intro_over || now_ms >= seen_ms.saturating_add(INTRO_LIMIT_MS)
    }

    /// One step of the Goliaths' fight of `brute` and `horus` at `now_ms`.
    fn goliaths_tick(&mut self, brute: u64, horus: u64, intro_over: bool, now_ms: u64) {
        let fresh = self
            .linked_bosses
            .goliaths
            .as_ref()
            .is_none_or(|fight| fight.brute != brute || fight.horus != horus);
        if fresh {
            self.end_goliaths();
            for goliath in [brute, horus] {
                let max = self.mobs.get(goliath).map_or(0, |mob| mob.health.max());
                self.health_floors.set(
                    goliath,
                    f64::from(FALLEN_HEALTH) / f64::from(max.max(1)),
                    OWNER,
                );
            }
            self.linked_bosses.goliaths = Some(GoliathFight::new(brute, horus));
            let places = self.goliath_places(brute, horus);
            tracing::info!(brute, horus, ?places, "goliaths fight starts");
        }
        let reached = self.health_floors.take_reached(OWNER);
        let Some(fight) = self.linked_bosses.goliaths.as_mut() else {
            return;
        };
        let mut fell = (false, false);
        for reach in &reached {
            if reach.mob == brute {
                fell.0 = true;
                fight.last_attacker.0 = Some(reach.attacker);
            } else if reach.mob == horus {
                fell.1 = true;
                fight.last_attacker.1 = Some(reach.attacker);
            }
        }
        let before = fight.phase;
        let tick = fight.step(now_ms, intro_over, fell);
        let (phase, attackers) = (fight.phase, fight.last_attacker);
        if phase != before {
            let places = self.goliath_places(brute, horus);
            tracing::info!(?phase, ?places, "goliaths phase");
        }
        for (goliath, order) in [(brute, tick.brute), (horus, tick.horus)] {
            if let Some(share) = order.reset_share {
                self.reset_health(goliath, share);
            }
            let wanted = order.invulnerable.then_some(Invulnerable {
                display_immune: false,
            });
            if self.mobs.invulnerable(goliath) != wanted {
                self.mobs.set_invulnerable(goliath, wanted);
            }
        }
        if tick.both_die {
            self.end_goliaths();
            for (goliath, attacker) in [(brute, attackers.0), (horus, attackers.1)] {
                let health = self.mobs.health(goliath).unwrap_or_default();
                let attacker = attacker.or(attackers.0).or(attackers.1).unwrap_or_default();
                self.apply_hit(goliath, attacker, health, 0, now_ms);
            }
            tracing::info!(brute, horus, "goliaths die together");
        }
    }

    /// Where the Goliaths `brute` and `horus` stand and whether they think now (a mob that does
    /// not is no swing target and no card), for the fight's log lines.
    fn goliath_places(&self, brute: u64, horus: u64) -> [(Option<[f32; 3]>, bool); 2] {
        [brute, horus].map(|goliath| {
            let at = self
                .mobs
                .get(goliath)
                .map(|mob| [mob.position.x, mob.position.y, mob.position.z]);
            let awake = self.mobs.awake_states().any(|(mob, _, _)| mob == goliath);
            (at, awake)
        })
    }

    /// Mob `mob`'s health goes to `share` of its max health.
    pub(super) fn reset_health(&mut self, mob: u64, share: f64) {
        let Some(health) = self.mobs.get_mut(mob).map(|mob| &mut mob.health) else {
            return;
        };
        // A share of a health of millions at most.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a share of the max health"
        )]
        let wanted = (f64::from(health.max()) * share).round() as u32;
        health.heal(wanted.saturating_sub(health.current()));
    }

    /// The Goliaths' fight ends: their floors and invulnerability go.
    fn end_goliaths(&mut self) {
        let Some(fight) = self.linked_bosses.goliaths.take() else {
            return;
        };
        for goliath in [fight.brute, fight.horus] {
            self.health_floors.clear(goliath);
            self.mobs.set_invulnerable(goliath, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRUTE_MOB: u64 = 1;
    const HORUS_MOB: u64 = 2;
    const T0: u64 = 1_000_000;

    /// The start of an intro stage.
    const STARTED: u64 = 5_000;

    fn end_of(vitals: &str) -> &'static IntroEnd {
        intro_end(lowercase_crc32(vitals)).expect(vitals)
    }

    fn awaited(started_ms: u64) -> Vec<(String, u64)> {
        vec![("Intro_Complete".to_owned(), started_ms)]
    }

    /// The retail mammoth (`EXP-Savage-Divide` 1113.763 -> 1116.429 s): its `Intro_Complete`
    /// comes 2.667 s after the stage that waits for it started; another boss sends none.
    #[test]
    fn a_boss_whose_tree_plays_no_intro_sends_its_intro_end_at_the_retail_time() {
        // The Lost Legacy boss: `Intro Phase 2 - Intro` 206.103 -> 209.169 s (retail).
        const GAWAIN_INTRO_MS: u64 = 3_066;
        const MAMMOTH_INTRO_MS: u64 = 2_667;
        for (vitals, after_ms) in [
            ("FL_Mammoth_Boss_DG_FirstLight_01", MAMMOTH_INTRO_MS),
            ("Lost_Monarch", GAWAIN_INTRO_MS),
        ] {
            let end = end_of(vitals);
            let at = STARTED + after_ms;
            assert!(intro_events_due(end, awaited(STARTED), at - 1).is_empty());
            assert_eq!(
                intro_events_due(end, awaited(STARTED), at),
                ["Intro_Complete"]
            );
        }
        assert!(
            intro_end(lowercase_crc32(BRUTE)).is_none(),
            "the Brute's own rules"
        );
    }

    /// Retail Lost Legacy, two recordings: the 3135 that shows the boss's bar comes 3.066 s after
    /// `Intro Phase 2 - Intro` started. Ours comes one time, and again in the next try.
    #[test]
    fn a_boss_shows_its_health_bar_one_time_in_each_intro() {
        const BOSS: u64 = 7;
        const BAR_MS: u64 = 3_066;
        const NEXT_TRY: u64 = 90_000;
        let end = end_of("Lost_Monarch");
        let mut linked = LinkedBosses::default();
        let mut due = |started: u64, now_ms: u64| {
            linked.bar_trigger_due(BOSS, end, (&[started], BAR_MS), now_ms)
        };
        assert_eq!(due(STARTED, STARTED + BAR_MS - 1), None);
        assert_eq!(due(STARTED, STARTED + BAR_MS), Some(ENABLE_NAMEPLATE));
        assert_eq!(due(STARTED, STARTED + BAR_MS + 1), None, "one time");
        assert_eq!(due(NEXT_TRY, NEXT_TRY + BAR_MS), Some(ENABLE_NAMEPLATE));
        assert_eq!(
            linked.bar_trigger_due(BOSS, end, (&[], BAR_MS), NEXT_TRY),
            None
        );
    }

    /// A stage ends with its event, so a later bar would never come.
    #[test]
    fn no_bar_comes_after_the_event_that_ends_its_intro() {
        for end in &INTRO_ENDS {
            if let (BarTime::InIntro(bar_ms), Some(event_ms)) = (end.bar, end.event_after_ms) {
                assert!(bar_ms <= event_ms, "{}", end.vitals);
            }
        }
    }

    /// Retail `The Siren` expedition: her bar comes with the end of her intro. Another event, or a
    /// boss with a time of its own, shows none.
    #[test]
    fn a_bar_comes_with_the_intro_end_only() {
        let siren = end_of("Dryad_Siren");
        assert_eq!(
            bar_with_event(siren, INTRO_COMPLETE),
            Some(ENABLE_NAMEPLATE)
        );
        assert_eq!(bar_with_event(siren, "Start_Phase_2_Tornado"), None);
        assert_eq!(bar_with_event(end_of("Lost_Monarch"), INTRO_COMPLETE), None);
        assert!(
            intro_events_due(siren, awaited(STARTED), u64::MAX).is_empty(),
            "her tree sends it"
        );
    }

    /// Each boss's slice has its bar trigger in the content data, at the address of the retail
    /// 3135 (child, component).
    #[cfg(feature = "local-data")]
    #[test]
    fn the_slice_of_each_boss_has_its_bar_trigger() {
        const SLICES: [(&str, &str, u64, u64); 39] = [
            (
                "FL_Mammoth_Boss_DG_FirstLight_01",
                "slices/characters/mammoth_boss_dg_firstlight_01.dynamicslice",
                0x0203_c937_6ed2,
                0x61c0_d74f_40f0_73e7,
            ),
            (
                "Evil_Knight_Heavy_CommanderLoth_Boss",
                "slices/characters/evil_knight_heavy_commanderloth_boss.dynamicslice",
                0x061b_6437_86ae,
                0xebbb_e416_ab4f_ae4d,
            ),
            (
                "Trial_Quest_Dracula_Boss_Alecksi",
                "slices/characters/trials/dracula/trial_quest_dracula_boss_alecksi.dynamicslice",
                0x01a1_1c79_5f07,
                0x3bac_bdbd_3811_31d7,
            ),
            (
                "FL_Medusa",
                "slices/characters/namedcharacters/ai_fl_medusa.dynamicslice",
                0x000a_0000_0000,
                0x7be5_2466_d7cc_d2a2,
            ),
            (
                "FL_Medusa",
                "slices/characters/namedcharacters/ai_fl_medusa_daily.dynamicslice",
                0x000a_0000_0000,
                0x7be5_2466_d7cc_d2a2,
            ),
            (
                "Werewolf_Asena_MSQ_Pt2",
                "slices/characters/werewolf_lord_pt2.dynamicslice",
                0x0074_0000_0000,
                0x26ae_ba74_d302_ec16,
            ),
            (
                "Lost_Monarch",
                "slices/characters/lost_monarch_instance.dynamicslice",
                0x0019_0000_0000,
                0xc1eb_640d_26db_ac29,
            ),
            (
                "Lost_Monarch",
                "slices/characters/lost_monarch_instance_daily.dynamicslice",
                0x0019_0000_0000,
                0xc1eb_640d_26db_ac29,
            ),
            (
                "Dynasty_Empress_Solo",
                "slices/characters/dynasty_empress_solo.dynamicslice",
                0x000d_0000_0000,
                0x13e7_fa96_b345_b3a6,
            ),
            (
                "Medea_Caster",
                "slices/encounters/msq/ai_ww_medea_caster_console.dynamicslice",
                0x0019_c8c2_9385,
                0xdeac_2695_070f_653d,
            ),
            (
                "Upyr_Morgaine",
                "slices/characters/soultrial/morgaine/upyr_morgaine.dynamicslice",
                0x0000_0000_0000,
                0xbeef_a6dc_e92c_c660,
            ),
            (
                "Trial_Quest_Seraphim_Boss_Blind_Seraph",
                "slices/characters/trials/seraphim/trial_quest_seraphim_boss_blind_seraph.dynamicslice",
                0x0025_6950_ea27,
                0xee39_227a_c920_03f9,
            ),
            (
                "Trial_Quest_Seraphim_Boss_Breathless_Seraph",
                "slices/characters/trials/seraphim/trial_quest_seraphim_boss_breathless_seraph.dynamicslice",
                0x0025_6950_ea27,
                0xee39_227a_c920_03f9,
            ),
            (
                "Trial_Quest_Seraphim_Boss_Heartless_Seraph",
                "slices/characters/trials/seraphim/trial_quest_seraphim_boss_heartless_seraph.dynamicslice",
                0x0025_6950_ea27,
                0xee39_227a_c920_03f9,
            ),
            (
                "Trial_Quest_Seraphim_Boss_Mute_Seraph",
                "slices/characters/trials/seraphim/trial_quest_seraphim_boss_mute_seraph.dynamicslice",
                0x0025_6950_ea27,
                0xee39_227a_c920_03f9,
            ),
            (
                "Naga_AncientGuardian_IceGuardian_Solo",
                "slices/characters/seasons/season_04/ancient_ice_guardian_trial_boss_solo.dynamicslice",
                0x000b_0000_0000,
                0xee39_227a_c920_03f9,
            ),
            (
                "Naga_AncientGuardian_IceGuardian_Solo",
                "slices/characters/seasons/season_04/ancient_ice_guardian_trial_boss_solo_daily.dynamicslice",
                0x000b_0000_0000,
                0xee39_227a_c920_03f9,
            ),
            (
                "Season_02_Flamekeeper_Boss_Q12",
                "slices/characters/seasons/season_02/season_02_flamekeeper_boss_q12.dynamicslice",
                0x033a_9cf5_50fd,
                0x0ec2_d83c_faa1_3482,
            ),
            (
                "Hercyne_Broodmother",
                "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother.dynamicslice",
                0x0039_0000_0000,
                0x7be5_2466_d7cc_d2a2,
            ),
            (
                "Hercyne_Echidna",
                "slices/characters/hercyne_echidna.dynamicslice",
                0x0021_bfb5_9d6b,
                0x140a_3751_233e_0e01,
            ),
            (
                "Hercyne_Typhon",
                "slices/characters/hercyne_typhon.dynamicslice",
                0x0069_e0b6_4389,
                0x22a3_9e6c_ad58_c8ac,
            ),
            (
                "IoN_Lost_Monarch_Elite",
                "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_monarch_elite_chapter2.dynamicslice",
                0x0201_ab38_5501,
                0xc1eb_640d_26db_ac29,
            ),
            (
                "IoN_Lost_Monarch_Elite",
                "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_monarch_elite_chapter2.dynamicslice",
                0x6b1e_ba72_6523_9432,
                0x56e7_981c_349e_aa72,
            ),
            (
                "Isabella_MSQ2",
                "slices/characters/isabella_msq2.dynamicslice",
                0x0000_0000_0000,
                0x181f_aa29_4247_db47,
            ),
            (
                "Werewolf_Asena_MSQ_Pt1",
                "slices/encounters/msq/werewolf_lord.dynamicslice",
                0x003e_6db6_6243,
                0x26ae_ba74_d302_ec16,
            ),
            (
                "Dryad_Siren",
                "slices/characters/dryad_siren.dynamicslice",
                0x003e_0000_0000,
                0x4acc_4b37_9bf2_2072,
            ),
            (
                "Corrupted_Leviathan",
                "slices/characters/corrupted_leviathan.dynamicslice",
                0x0003_0000_0000,
                0x059a_9bcf_46c6_e616,
            ),
            (
                "Naga_AngryEarth",
                "slices/characters/naga_angry_earth.dynamicslice",
                0x5d3d_8ac9_f7f0_cba1,
                0x059a_9bcf_46c6_e616,
            ),
            (
                "AnubianGuardian_Horus_Boss",
                "slices/characters/anubianguardian_horus_boss.dynamicslice",
                0x2c9b_d82a_cef0_fc47,
                0x051f_1468_c8fe_3853,
            ),
            (
                "Brother_Umberto",
                "slices/characters/brother_umberto.dynamicslice",
                0x0000_0000_0000,
                0x0050_a658_8878_08b8,
            ),
            (
                "Trial_Quest_Dracula_Cecilia",
                "slices/characters/trials/dracula/trial_quest_dracula_cecilia.dynamicslice",
                0x0000_0000_0000,
                0x3406_c8fe_d93f_78d6,
            ),
            (
                "Sandworm",
                "slices/characters/sandworm.dynamicslice",
                0x0000_0000_0000,
                0xdc9f_1b27_cd26_cbc2,
            ),
            (
                "Evil_Knight_Gruntmaster",
                "slices/characters/evil_knight_gruntmaster_boss.dynamicslice",
                0x026e_1a31_7685,
                0x21e7_c6fd_d03a_bb54,
            ),
            (
                "AngryEarth_Dryad_Siren_Boss_Catacombs",
                "slices/characters/catacombsboss/dryadsiren/catacombs_dryad_siren_boss.dynamicslice",
                0x001b_0000_0000,
                0x4acc_4b37_9bf2_2072,
            ),
            (
                "Evil_Knight_Flamekeeper_Boss_Catacombs",
                "slices/characters/catacombsboss/flamekeeper/catacombs_flamekeeper_boss.dynamicslice",
                0x0007_0000_0000,
                0x0ec2_d83c_faa1_3482,
            ),
            (
                "IceGolem_Boss_Catacombs",
                "slices/characters/catacombsboss/icegolem/catacombs_icegolem_boss.dynamicslice",
                0x0000_0000_0000,
                0x6a29_2260_0b3e_8435,
            ),
            (
                "Wildlife_GorillaElemental_Boss_Catacombs",
                "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss.dynamicslice",
                0x003c_0000_0000,
                0xebbb_e416_ab4f_ae4d,
            ),
            (
                "Dryad_Fulgoris_Boss_Catacombs",
                "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_boss.dynamicslice",
                0x01eb_ea50_96fe,
                0xa395_eca6_9002_52b1,
            ),
            (
                "WB_Corrupted_ShatterMtn_WingedIsabella",
                "slices/worldevents/dunwood/gimmicks/arcanatarot/tarottower_bossfight/worldevent_ai_corruption_isabella_10223.dynamicslice",
                0x0063_e637_c242,
                0xb4a7_1754_3e1a_d195,
            ),
        ];
        let data = nw_ai::data::AiData::load(&nw_content::layout::repo_layout())
            .expect("run `content-tool ai-data` first");
        for (vitals, slice, child, component) in SLICES {
            let arch = data.archetype(slice).expect(slice);
            let trigger = end_of(vitals).bar_trigger;
            let mut found = arch.triggers_named(trigger, |id| data.name(id));
            assert!(
                found.any(|found| (found.child, found.component) == (child, component)),
                "{slice}"
            );
        }
        for end in &INTRO_ENDS {
            assert!(
                SLICES.iter().any(|(vitals, ..)| *vitals == end.vitals),
                "{} has no address",
                end.vitals
            );
        }
    }

    /// The expeditions and the story trials (`QuestDracula`, retail Alecksi) take the boss
    /// rules; an arena or the open world does not.
    #[test]
    fn the_boss_rules_cover_the_expeditions_and_the_trials() {
        for mode in ["DungeonFirstLight01", "QuestDracula", "TrialSeason04Q02"] {
            assert!(boss_rules_apply(mode), "{mode}");
        }
        for mode in ["Arena3v3", "OutpostRush", ""] {
            assert!(!boss_rules_apply(mode), "{mode}");
        }
    }

    /// Echidna's intro ends and shows her bar, and the winged Isabella of the open world shows hers
    /// after her stage starts, each one time, in the times of the retail recordings.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_boss_of_a_running_encounter_shows_its_bar_one_time() {
        use nw_world::dungeon_scripts::{LevelScript, ObjectiveSpec, Spawn, Stage, StageObjective};

        use crate::combat::test_support::{TEST_LEVEL, test_source};
        use crate::mob_ai::{AiRates, MobAi};
        use crate::world::dungeon_script::{DungeonRun, OpenWorldRules};
        use crate::world::spell_areas::tests::world_with_ai;
        use crate::world::tests::{NOW, SERVER_TIME, admit_at, table, test_spawn};
        const TICK_MS: u64 = 33;
        const RUN_MS: u64 = 12_000;
        const PLAYER: u64 = 7;
        const AT: [f32; 3] = [0.0, 10.0, 50.0];
        for (vitals, stage, asset, bar_ms) in [
            (
                "Hercyne_Echidna",
                "Intro 1 Intro Anim",
                0x931a_127b_2a75_504f_89d6_1638_6728_bb44_u128,
                7_284,
            ),
            (
                "WB_Corrupted_ShatterMtn_WingedIsabella",
                "Wave_01 - Objective: Kill Boss",
                0x69c1_f78f_3789_5a19_96b9_2143_2677_6452_u128,
                1_349,
            ),
        ] {
            let data = nw_ai::data::AiData::load(&nw_content::layout::repo_layout())
                .expect("run `content-tool ai-data` first");
            let looks = [(lowercase_crc32(vitals), asset.to_be_bytes())]
                .into_iter()
                .collect();
            let ai = std::sync::Arc::new(MobAi::new(data, AiRates::default(), looks));
            let mut source = test_source();
            let plain = source.base_types[0].1.clone();
            source.base_types.push((vitals.to_owned(), plain));
            let mut world = world_with_ai(source, test_spawn(AT[0]), ai);
            world.set_table(&table(&["sim-a"])).expect("one sim");
            let mut encounter = crate::world::run_plan::tests::boss_encounter();
            let boss = &mut encounter.targets[1].slices[0];
            boss.percent = 100;
            let mob = boss.mob.as_mut().expect("the boss");
            vitals.clone_into(&mut mob.vitals_id);
            mob.level = TEST_LEVEL;
            encounter.auto_activate = true;
            encounter.position = AT;
            encounter.stages = vec![Stage {
                name: stage.to_owned(),
                spawns: vec![Spawn {
                    target: 1,
                    count: 1,
                    locations: vec![AT],
                    ..Spawn::default()
                }],
                objectives: vec![StageObjective {
                    time_limit_s: 0,
                    succeed_on_timeout: false,
                    failure: false,
                    kind: ObjectiveSpec::EncounterEvent {
                        event: INTRO_COMPLETE.to_owned(),
                    },
                }],
                ..Stage::default()
            }];
            world.settings.world_events = true;
            world.world_events = Some(DungeonRun::of_open_world(
                LevelScript {
                    encounters: vec![encounter],
                    ..LevelScript::default()
                },
                OpenWorldRules {
                    near_m: 100.0,
                    respawn_ms: 600_000,
                },
                &|_| false,
            ));
            world
                .admit(&admit_at(PLAYER, AT[0], true), NOW, SERVER_TIME)
                .expect("admit");
            let (mut started_ms, mut shown) = (None, Vec::new());
            for now_ms in (NOW..NOW + RUN_MS).step_by(TICK_MS as usize) {
                world.last_now_ms = now_ms;
                world.tick_boss_intros(now_ms);
                world.tick_dungeon_script(now_ms);
                let run = world.world_events.as_ref().expect("the encounter");
                if let Some(boss) = run.mobs().next() {
                    started_ms = started_ms.or_else(|| run.stage_started_ms(boss, stage));
                }
                let ran = world.mobs.take_triggers();
                shown.extend(ran.into_iter().map(|(_, trigger)| (now_ms, trigger)));
            }
            let started_ms = started_ms.expect("its stage starts");
            let [(at_ms, _)] = shown[..] else {
                panic!("{vitals}: {shown:?}");
            };
            let after_ms = at_ms - started_ms;
            assert!(
                (bar_ms..=bar_ms + 2 * TICK_MS).contains(&after_ms),
                "{vitals}: {after_ms} ms"
            );
        }
    }

    fn invulnerable(tick: &GoliathTick) -> (bool, bool) {
        (tick.brute.invulnerable, tick.horus.invulnerable)
    }

    /// The retail Ennead order (`Ennead-c910...` 1150.6 to 1475.7 s): intro, the Brute alone,
    /// Horus alone, both, and both die together only once both are fallen at once.
    #[test]
    fn the_goliaths_fall_and_come_back_until_both_are_fallen_at_once() {
        let mut fight = GoliathFight::new(BRUTE_MOB, HORUS_MOB);
        let none = (false, false);
        assert_eq!(
            invulnerable(&fight.step(T0, false, none)),
            (true, true),
            "intro"
        );
        assert_eq!(invulnerable(&fight.step(T0 + 1, true, none)), (false, true));
        let fell = fight.step(T0 + 2, true, (true, false));
        assert_eq!(fell.brute.reset_share, Some(FIRST_RESET_SHARE));
        assert_eq!(invulnerable(&fell), (true, true), "Horus still sleeps");
        let woke = fight.step(T0 + 2 + HORUS_WAKE_MS, true, none);
        assert_eq!(invulnerable(&woke), (true, false), "Horus alone");
        let fell = fight.step(T0 + 3 + HORUS_WAKE_MS, true, (false, true));
        assert_eq!(fell.horus.reset_share, Some(FIRST_RESET_SHARE));
        assert_eq!(invulnerable(&fell), (true, true));
        let both_at = T0 + 3 + HORUS_WAKE_MS + REVIVE_MS;
        assert_eq!(
            invulnerable(&fight.step(both_at, true, none)),
            (false, false)
        );
        let brute_fell = fight.step(both_at + 1, true, (true, false));
        assert_eq!(brute_fell.brute.reset_share, Some(BRUTE_LATER_RESET_SHARE));
        assert_eq!(
            invulnerable(&brute_fell),
            (true, false),
            "the Brute alone fell"
        );
        let back = fight.step(both_at + 1 + FALLEN_MS, true, none);
        assert_eq!(invulnerable(&back), (false, false), "the Brute came back");
        let again = both_at + 2 + FALLEN_MS;
        fight.step(again, true, (true, false));
        let second = fight.step(again + 1, true, (false, true));
        assert_eq!(second.horus.reset_share, Some(HORUS_LATER_RESET_SHARE));
        assert!(!second.both_die, "they die a moment later");
        assert_eq!(invulnerable(&second), (true, true));
        let died = fight.step(again + 1 + DEATH_DELAY_MS, true, none);
        assert!(died.both_die);
    }
}
