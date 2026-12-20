// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the slayer script of each soul trial and raid trial holds that the sim needs for its
//! objective ([`super::expedition_mode`]): the tasks, what ends them, its boss encounters and
//! what puts its players in the boss fight.
//!
//! **Observed** (client): each trial's script class (`QuestGawainData` and 28 more, named
//! `<game mode>Data`; the constructors `FUN_145d9ea10`, `FUN_1411656e0`, ...) pushes its
//! objective's tasks as the expeditions' do, each an index byte and a localization key, and calls
//! the objective maker with the root index (Lost Legacy 8, the Gorgon raid 30). A task's id on
//! the wire is the CRC-32 of its key: every task id of the 30 retail trial ledgers is one of
//! these keys' CRC (scratch `local-data/scratch-work/bug-1579834367860023417/`,
//! `slayerclasses.py` and `trialtasks.json`).
//!
//! **Observed** (ledgers, scratch `trialties` and `trialtie.py` over the same ledgers: each
//! script state step beside the own player's entries into the level script's trigger areas,
//! the encounter manager and stage status changes and the object changes of the 1.5 s before to
//! 0.6 s after it, `tie-all.txt`): a step meets a trigger area entry within 0.6 s (the area
//! ties, [`super::expedition_scripts::AreaTask`]; Dracula 381.494 s, `AreaBoss` +0.065 s) or an
//! encounter's start or success, a stage's success or an object's use within 0.08 s (the event
//! ties; Lost Legacy 150.071 s, the boss encounter's `Intro Phase 0 - Wait` +0.032 s). A step
//! that ends several tasks at once has its tie at its last task. The other steps meet no such
//! event in every run (talks, gates the script opens): they end with the next task that ends
//! (Inferred, as for the expeditions).
//!
//! **Observed**: a boss encounter's success ends the tasks of the trial at once, 0.00 to 0.05 s
//! after its manager's status 3 (every recorded run). In a daily run (the encounters' daily
//! twins) it ends every task but the last, the generic exit (`Soul-Trial---Beyond-the-Gates`
//! 154.166 s: tasks 3 and 4 of 5; 13 trials); in a main story run it ends the tasks up to the
//! boss's own ([`TrialScript::boss_done`]: Garden of the Gorgon 362.453 s, task 2 of 4; To Face
//! the End 502.338 s; Lost Legacy 309.432 s, then the crown's gather ends task 5 at 340.630 s).
//! A raid's last boss ends the tasks up to its own (the Gorgon raid's `broodmother`: 27 of 29,
//! three runs). **Inferred**: a trial with no retail ledger ends this way too, its boss task
//! the last one before its leave and exit tasks.
//!
//! **IsInBossFight** (participant flag bit 13, byte 1 `0x20`; the client's flag list
//! `FUN_1432d1d20` only names it, so the server's script sets it). **Observed** (scratch
//! `combatall` and `bossrun.py`: the own player's combat state and the encounters at each flag
//! change, 26 sets in 13 ledgers): the flag comes when the boss's fight takes the player in. 21
//! sets come in the same message as the player's combat start (To Face the End 17.545 and
//! 373.113 s, the nine earlier combat starts of that run set nothing as the boss did not fight;
//! Daichi Saito 22.636 s; A Mother's Dream 23.731 s), while its boss encounter runs; after a
//! wipe, Break Some Eggs sets it 0.3 to 1.2 s after a combat start with the fodder encounter's
//! mobs, when the player steps into `AreaBoss` and the boss wakes (83.970 s). The Gorgon raid
//! sets it with no combat start of the own player (741.811 s, the next 12.9 s later), so the
//! fight is the boss's, for every participant. It goes at the boss encounter's reset after a
//! wipe (Break Some Eggs 69.240 s, four more; the seraph quests 701.004 s, eight more: the
//! fog wall opens in the same message, 2 to 13 s after the death), and at the boss's success in
//! a daily run (Eternal Frost 115.225 s, 0.034 s after the manager's status 3; six more); a
//! main story run keeps it to the exit (Garden of the Gorgon 432.503 s, To Face the End 522.003
//! s). The Gorgon raid ends it at each chapter boss's success (490.170 s, 0.016 s after) and
//! when its chapter boss stops its fight (752.610 s, set again 754.078 s; 920.801 s, after a
//! `dg_enc_raid_typhon` stage end), its participant flags then show no death (`CannotBeTargeted`
//! off). Lost Legacy, Beyond the Gates, Mahantaram's Court, Tempest Mind, Caer Dun, New Eden,
//! the Soulwarden and the Motherwell never set it (one or two runs each, every one with
//! combat): [`BossFight::NoFlag`]. **Inferred**: the trials with no ledger follow their kind:
//! the season trials (`TrialSeason*`, the sandworm arena) as the four recorded ones, the
//! Monarch's Bluffs raid as the Gorgon raid, the other main story trials set none as most
//! recorded ones (8 of 12). The status effect `Dungeon_IsInBossFight` of the game data is
//! never on a player of these ledgers (scratch `effectlog`): it is not the cause.
//!
//! **The cutscene shield** ([`super::cutscene_shield`]): a cutscene of most trials shields
//! the player, but not one of [`NO_CUTSCENE_SHIELD`] (Observed, scratch `cut-modes.txt` and
//! `cutinv-clean.txt`: no `invulnerability` 1 at any of 14 `QuestDracula`, 3 `QuestIsabella`,
//! 1 `QuestAdiana` and 5 `QuestVarlaam` cutscene starts, while every start of `QuestGawain`,
//! `QuestMedusa`, `QuestMedea`, `QuestWolf`, `QuestMorgaine`, `QuestHeartforge`,
//! `QuestEmpressZhou` and `RaidCutlassKeys00` has it). No client
//! data tells them apart: not the cutscene slices, the level script slices, the
//! `GameModeData` row, the map, the participant flags or the combat state. **Inferred**: the
//! trials with no recorded cutscene shield as most recorded ones (8 of 12), and a daily twin
//! as its quest twin.

use super::expedition_scripts::{
    AreaTask, ScriptObjective, gathered, stage_succeeded, started, succeeded, used,
};

/// The end of the slice name of an encounter's daily twin ([`quest_twin`]).
const DAILY_TWIN_END: &str = "_daily";

/// The trials whose cutscenes do not shield the player (module text).
const NO_CUTSCENE_SHIELD: [&str; 4] = [
    "QuestAdiana",
    "QuestDracula",
    "QuestIsabella",
    "QuestVarlaam",
];

/// One trial's script values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TrialScript {
    /// The game mode id.
    pub(super) game_mode: &'static str,
    /// The objective's tasks and what ends them (module text).
    pub(super) objective: ScriptObjective,
    /// The slice names of its last boss's encounter (the quest twins; the seraph quests have
    /// four, one per seraph).
    pub(super) bosses: &'static [&'static str],
    /// The done tasks after the boss's success in a run that is not a daily one (module text).
    pub(super) boss_done: u8,
    /// What puts its players in the boss fight (module text).
    pub(super) boss_fight: BossFight,
}

/// What puts a trial's players in the boss fight, participant flag `IsInBossFight` (module
/// text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BossFight {
    /// The trial sets no flag.
    NoFlag,
    /// A mob of its boss encounters that fights sets the flag of every participant; the boss
    /// encounter's reset ends it, and its success in a daily run.
    Boss,
    /// A mob of these chapter boss encounters (slice names) that fights sets the flag of every
    /// participant; the end of their fight, a reset and a success end it.
    Chapters(&'static [&'static str]),
}

impl TrialScript {
    /// The done tasks after the boss's success: all but the last in a daily run, else
    /// [`Self::boss_done`] (module text).
    pub(super) fn end_done(&self, daily: bool) -> u8 {
        if daily {
            let tasks = self.objective.tasks.len().saturating_sub(1);
            u8::try_from(tasks).unwrap_or(u8::MAX)
        } else {
            self.boss_done
        }
    }

    /// Whether the encounter of slice name `stem` is one of its bosses (either twin).
    pub(super) fn is_boss(&self, stem: &str) -> bool {
        named(self.bosses, stem)
    }

    /// Whether its cutscenes shield the player (module text).
    pub(super) fn shields_cutscenes(&self) -> bool {
        !named(&NO_CUTSCENE_SHIELD, self.game_mode)
    }

    /// Whether the fight of the mobs of the encounter of slice name `stem` (either twin) puts
    /// the players in the boss fight ([`BossFight`]).
    pub(super) fn is_boss_fight(&self, stem: &str) -> bool {
        match self.boss_fight {
            BossFight::NoFlag => false,
            BossFight::Boss => self.is_boss(stem),
            BossFight::Chapters(encounters) => named(encounters, stem),
        }
    }
}

/// Whether `stem` (either twin) is one of the slice names `names`.
fn named(names: &[&str], stem: &str) -> bool {
    let quest = quest_twin(stem);
    names.iter().any(|name| name.eq_ignore_ascii_case(quest))
}

/// The slice name of the quest twin of the encounter `stem` (itself when it is no daily twin):
/// both twins have the same stages (the 29 trials' level scripts, build 25810808), so a tie
/// names the quest twin and holds for both.
pub(super) fn quest_twin(stem: &str) -> &str {
    stem.strip_suffix(DAILY_TWIN_END).unwrap_or(stem)
}

/// The script values of the 29 soul trials and raid trials of build 25810808.
pub(super) const TRIAL_SCRIPTS: [TrialScript; 29] = [
    // The End of New Eden (retail `Soul-Trial---The-End-of-new-Eden`).
    TrialScript {
        game_mode: "QuestAdiana",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@trial_adiana_approach"),
                (2, "@trial_adiana_defeat_boss"),
                (3, "@trial_adiana_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 0,
                area: "AreaBossFight",
            }],
            event_tasks: &[],
        },
        bosses: &["ai_fl_adiana_encounter"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestApophis",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_apophis_task_approach"),
                (2, "@quest_apophis_task_destroy_apophis"),
                (3, "@quest_apophis_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_quest_apophis"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // The Curse of Caer Dun.
    TrialScript {
        game_mode: "QuestCaerDun",
        objective: ScriptObjective {
            root_index: 7,
            tasks: &[
                (1, "@quest_CaerDun_task_approach"),
                (2, "@quest_CaerDun_task_place"),
                (3, "@quest_CaerDun_task_smash"),
                (4, "@quest_CaerDun_task_destroy_boss"),
                (5, "@quest_CaerDun_task_leave"),
                (6, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 2,
                area: "AreaBoss",
            }],
            event_tasks: &[],
        },
        bosses: &["enc_quest_caerdun"],
        boss_done: 4,
        boss_fight: BossFight::NoFlag,
    },
    // To Face the End (two quest runs).
    TrialScript {
        game_mode: "QuestDracula",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_dracula_task_approach"),
                (2, "@quest_dracula_task_boss"),
                (3, "@quest_dracula_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 0,
                area: "AreaBoss",
            }],
            event_tasks: &[],
        },
        bosses: &["enc_trial_quest_dracula"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
    // A Mother's Dream (two runs).
    TrialScript {
        game_mode: "QuestEmpressZhou",
        objective: ScriptObjective {
            root_index: 6,
            tasks: &[
                (1, "@quest_empress_zhou_task_approach"),
                (2, "@quest_empress_zhou_task_defeat_boss"),
                (3, "@quest_empress_zhou_task_exit"),
                (4, "@quest_empress_zhou_task_exit"),
                (5, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[stage_succeeded(0, "enc_msq3_empress", 5)],
        },
        bosses: &["enc_msq3_empress"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
    // Lost Legacy (the main story run).
    TrialScript {
        game_mode: "QuestGawain",
        objective: ScriptObjective {
            root_index: 8,
            tasks: &[
                (1, "@quest_Gawain_task_approach"),
                (2, "@quest_Gawain_task_approach"),
                (3, "@quest_Gawain_task_approach"),
                (4, "@quest_Gawain_task_destroy_boss"),
                (5, "@quest_Gawain_task_collect_crown"),
                (6, "@quest_Gawain_task_leave"),
                (7, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 0,
                area: "AreaBossTeamwipe",
            }],
            event_tasks: &[
                stage_succeeded(2, "ai_mb_sirgawain_encounter_nointro", 8),
                gathered(4, "MB_MSQ2_DefeatGawain_Crown_interact"),
            ],
        },
        bosses: &["ai_mb_sirgawain_encounter_nointro"],
        boss_done: 4,
        boss_fight: BossFight::NoFlag,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestHeartforge",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_Heartforge_task_approach"),
                (2, "@quest_Heartforge_task_destroy_boss"),
                (3, "@quest_Heartforge_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_worldevent_heartforgeguardian"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Tempest Mind (two runs).
    TrialScript {
        game_mode: "QuestIsabella",
        objective: ScriptObjective {
            root_index: 7,
            tasks: &[
                (1, "@quest_isabella_task_approach"),
                (2, "@quest_isabella_task_defeat_boss"),
                (3, "@quest_isabella_task_winged"),
                (4, "@quest_isabella_task_winged"),
                (5, "@quest_isabella_task_exit"),
                (6, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[
                stage_succeeded(0, "enc_quest_isabella_msq2", 6),
                stage_succeeded(1, "enc_quest_isabella_msq2", 2),
                stage_succeeded(2, "enc_quest_isabella_msq2", 3),
            ],
        },
        bosses: &["enc_quest_isabella_msq2"],
        boss_done: 4,
        boss_fight: BossFight::NoFlag,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestLiang",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_Liang_task_approach"),
                (2, "@quest_Liang_task_destroy_boss"),
                (3, "@quest_Liang_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_quest_abominableliangboss"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Mahantaram's Court.
    TrialScript {
        game_mode: "QuestMammoth",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@trial_mammoth_approach"),
                (2, "@trial_mammoth_defeat_boss"),
                (3, "@trial_mammoth_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 0,
                area: "AreaBossFightStart",
            }],
            event_tasks: &[],
        },
        bosses: &["open_world_enc_firstlight_01_mammoth_boss"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestMedea",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_Medea_task_approach"),
                (2, "@quest_Medea_task_boss"),
                (3, "@quest_Medae_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["ai_ww_medea_encounter_console"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Garden of the Gorgon (the main story run).
    TrialScript {
        game_mode: "QuestMedusa",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@trial_medusa_approach"),
                (2, "@trial_medusa_defeat_boss"),
                (3, "@trial_medusa_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[stage_succeeded(0, "ai_fl_medusa_encounter", 6)],
        },
        bosses: &["ai_fl_medusa_encounter"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestMorgaine",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_morgaine_task_approach"),
                (2, "@quest_morgaine_task_boss"),
                (3, "@quest_morgaine_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_morgaine"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // Trespassing in the Motherwell (two runs).
    TrialScript {
        game_mode: "QuestMotherwell",
        objective: ScriptObjective {
            root_index: 7,
            tasks: &[
                (1, "@quest_Motherwell_task_approach"),
                (2, "@quest_Motherwell_task_place"),
                (3, "@quest_Motherwell_task_smash"),
                (4, "@quest_Motherwell_task_destroy_boss"),
                (5, "@quest_Motherwell_task_leave"),
                (6, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 2,
                area: "AreaBoss",
            }],
            event_tasks: &[],
        },
        bosses: &["enc_quest_motherwell"],
        boss_done: 4,
        boss_fight: BossFight::NoFlag,
    },
    // Beyond the Gates (two runs).
    TrialScript {
        game_mode: "QuestNihilo",
        objective: ScriptObjective {
            root_index: 6,
            tasks: &[
                (1, "@quest_Nihilo_task_approach"),
                (2, "@quest_Nihilo_task_investigate"),
                (3, "@quest_Nihilo_task_destroy_boss"),
                (4, "@quest_Nihilo_task_leave"),
                (5, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[
                AreaTask {
                    done: 0,
                    area: "AreaArena",
                },
                AreaTask {
                    done: 1,
                    area: "AreaInvestigate",
                },
            ],
            event_tasks: &[],
        },
        bosses: &["leviathan_encounter_test"],
        boss_done: 3,
        boss_fight: BossFight::NoFlag,
    },
    // The four seraph quests (five runs).
    TrialScript {
        game_mode: "QuestSeraphim",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@Quest_Seraphim_Interact"),
                (2, "@Quest_Seraphim_Approach"),
                (3, "@Quest_Seraphim_Fight"),
                (4, "@Quest_Seraphim_Leave"),
            ],
            area_tasks: &[AreaTask {
                done: 1,
                area: "AreaBossStart",
            }],
            event_tasks: &[
                started(0, "enc_trial_quest_seraphim_boss_blind_seraph"),
                started(0, "enc_trial_quest_seraphim_boss_heartless_seraph"),
                started(0, "enc_trial_quest_seraphim_boss_breathless_seraph"),
                started(0, "enc_trial_quest_seraphim_boss_mute_seraph"),
            ],
        },
        bosses: &[
            "enc_trial_quest_seraphim_boss_blind_seraph",
            "enc_trial_quest_seraphim_boss_heartless_seraph",
            "enc_trial_quest_seraphim_boss_breathless_seraph",
            "enc_trial_quest_seraphim_boss_mute_seraph",
        ],
        boss_done: 3,
        boss_fight: BossFight::Boss,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestVarlaam",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_varlaam_approach"),
                (2, "@quest_varlaam_firstwave"),
                (3, "@quest_varlaam_fight"),
                (4, "@quest_varlaam_leave"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_quest_varlaam_trial"],
        boss_done: 3,
        boss_fight: BossFight::NoFlag,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "QuestWolf",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@quest_wolf_task_approach"),
                (2, "@quest_wolf_task_boss"),
                (3, "@quest_wolf_task_leave"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_quest_sorrowthorn_trial"],
        boss_done: 2,
        boss_fight: BossFight::NoFlag,
    },
    // The Last Soulwarden.
    TrialScript {
        game_mode: "QuestYonas",
        objective: ScriptObjective {
            root_index: 8,
            tasks: &[
                (1, "@quest_Yonas_task_leadup"),
                (2, "@quest_Yonas_task_approach"),
                (3, "@quest_Yonas_task_approach_daily"),
                (4, "@quest_Yonas_task_destroy_boss"),
                (5, "@quest_Yonas_task_stop_bomb_description"),
                (6, "@quest_Yonas_task_leave"),
                (7, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[
                AreaTask {
                    done: 1,
                    area: "AreaLeadup",
                },
                AreaTask {
                    done: 2,
                    area: "AreaBoss",
                },
            ],
            event_tasks: &[stage_succeeded(3, "enc_quest_yonasboss01", 1)],
        },
        bosses: &["enc_quest_yonasboss01"],
        boss_done: 5,
        boss_fight: BossFight::NoFlag,
    },
    // The Gorgon raid (seven ledgers of parts of runs).
    TrialScript {
        game_mode: "RaidCutlassKeys00",
        objective: ScriptObjective {
            root_index: 30,
            tasks: &[
                (1, "@raid_cutlasskeys00_ch01_entry"),
                (2, "@raid_cutlasskeys00_ch01_clearing"),
                (3, "@raid_cutlasskeys00_ch01_ambush_pre"),
                (4, "@raid_cutlasskeys00_ch01_ambush"),
                (5, "@raid_cutlasskeys00_ch01_escape_pre"),
                (6, "@raid_cutlasskeys00_ch01_escape"),
                (7, "@raid_cutlasskeys00_ch01_progress"),
                (8, "@raid_cutlasskeys00_ch01_baths"),
                (9, "@raid_cutlasskeys00_ch01_pillars"),
                (10, "@raid_cutlasskeys00_ch01_boss_pre"),
                (11, "@raid_cutlasskeys00_ch01_boss"),
                (12, "@raid_cutlasskeys00_ch01_exit"),
                (13, "@raid_cutlasskeys00_ch02_entry"),
                (14, "@raid_cutlasskeys00_ch02_corridor"),
                (15, "@raid_cutlasskeys00_ch02_chamber01"),
                (16, "@raid_cutlasskeys00_ch02_chamber02"),
                (17, "@raid_cutlasskeys00_ch02_perseus"),
                (18, "@raid_cutlasskeys00_ch02_labyrinth"),
                (19, "@raid_cutlasskeys00_ch02_boss"),
                (20, "@raid_cutlasskeys00_ch02_exit"),
                (21, "@raid_cutlasskeys00_ch03_entry"),
                (22, "@raid_cutlasskeys00_ch03_sealedgate"),
                (23, "@raid_cutlasskeys00_ch03_infection"),
                (24, "@raid_cutlasskeys00_ch03_infectionexit"),
                (25, "@raid_cutlasskeys00_ch03_reachmedusa"),
                (26, "@raid_cutlasskeys00_ch03_unlockmedusa"),
                (27, "@raid_cutlasskeys00_ch03_boss"),
                (28, "@raid_cutlasskeys00_ch03_victory_celebration"),
                (29, "@raid_cutlasskeys00_raid_complete"),
            ],
            area_tasks: &[],
            event_tasks: &[
                succeeded(1, "raid_enc_cutlasskeys00_ch01_clearing"),
                started(2, "raid_enc_cutlasskeys00_ch01_ambush"),
                started(4, "raid_enc_cutlasskeys00_ch01_cave"),
                succeeded(5, "raid_enc_cutlasskeys00_ch01_cave"),
                started(11, "dg_enc_raid_typhon"),
                succeeded(13, "raid_enc_cutlasskeys00_ch02_bridge"),
                succeeded(18, "dg_enc_raid_typhon"),
                used(25, "raid_cutlasskeys00_splitswitch_a"),
            ],
        },
        bosses: &["raid_enc_cutlasskeys_00_broodmother"],
        boss_done: 27,
        boss_fight: BossFight::Chapters(&[
            "raid_enc_cutlasskeys00_ch01_hercyneechidna",
            "dg_enc_raid_typhon",
            "raid_enc_cutlasskeys_00_broodmother",
        ]),
    },
    // Inferred: no retail ledger; each chapter's boss ends its task as the Gorgon raid's do.
    TrialScript {
        game_mode: "RaidMonarchsBluffs00",
        objective: ScriptObjective {
            root_index: 27,
            tasks: &[
                (1, "@raid_MonarchsBluffs00_ch01_entry"),
                (2, "@raid_MonarchsBluffs00_ch01_shard1"),
                (3, "@raid_MonarchsBluffs00_ch01_taunt"),
                (4, "@raid_MonarchsBluffs00_ch01_ambush"),
                (5, "@raid_MonarchsBluffs00_ch01_find"),
                (6, "@raid_MonarchsBluffs00_ch01_elite"),
                (7, "@raid_MonarchsBluffs00_ch01_shard2"),
                (8, "@raid_MonarchsBluffs00_ch01_entercenter"),
                (9, "@raid_MonarchsBluffs00_ch01_boss1"),
                (10, "@raid_MonarchsBluffs00_ch02_push"),
                (11, "@raid_MonarchsBluffs00_ch02_figurepuzzle"),
                (12, "@raid_MonarchsBluffs00_ch02_solvepuzzle"),
                (13, "@raid_MonarchsBluffs00_ch02_bridge"),
                (14, "@raid_MonarchsBluffs00_ch02_castle"),
                (15, "@raid_MonarchsBluffs00_ch02_elite"),
                (16, "@raid_MonarchsBluffs00_ch02_shard3"),
                (17, "@raid_MonarchsBluffs00_ch02_enterthrone"),
                (18, "@raid_MonarchsBluffs00_ch02_boss2"),
                (19, "@raid_MonarchsBluffs00_ch02_explore"),
                (20, "@raid_MonarchsBluffs00_ch03_chapel"),
                (21, "@raid_MonarchsBluffs00_ch03_elite"),
                (22, "@raid_MonarchsBluffs00_ch03_tower"),
                (23, "@raid_MonarchsBluffs00_ch03_shard4"),
                (24, "@raid_MonarchsBluffs00_ch03_entertower"),
                (25, "@raid_MonarchsBluffs00_ch03_boss3"),
                (26, "@raid_MonarchsBluffs00_ch01_victory"),
            ],
            area_tasks: &[],
            event_tasks: &[
                succeeded(8, "dg_raid_enc_twinjester"),
                succeeded(17, "dg_enc_monarchsbluffs_02_hereissandpg"),
            ],
        },
        bosses: &["dg_enc_monarchsbluffs_03_thorpe"],
        boss_done: 25,
        boss_fight: BossFight::Chapters(&[
            "dg_raid_enc_twinjester",
            "dg_enc_monarchsbluffs_02_hereissandpg",
            "dg_enc_monarchsbluffs_03_thorpe",
        ]),
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "TrialBrimstoneSandworm",
        objective: ScriptObjective {
            root_index: 6,
            tasks: &[
                (1, "@trial_clearscorpions"),
                (2, "@trial_callsandworm"),
                (3, "@trial_bossfight"),
                (4, "@trial_victory"),
                (5, "@trial_exitarena"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_arena_angryearth_sandworm_00"],
        boss_done: 3,
        boss_fight: BossFight::Boss,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "TrialSeason01",
        objective: ScriptObjective {
            root_index: 12,
            tasks: &[
                (1, "@trial_hatchery_approach_01"),
                (2, "@trial_hatchery_defeat_fodder01"),
                (3, "@trial_hatchery_fodder02_grace"),
                (4, "@trial_hatchery_defeat_fodder02"),
                (5, "@trial_hatchery_fodder03_grace"),
                (6, "@trial_hatchery_defeat_fodder03"),
                (7, "@trial_hatchery_minibosss_grace"),
                (8, "@trial_hatchery_defeat_miniboss"),
                (9, "@trial_hatchery_boss_grace"),
                (10, "@trial_hatchery_defeat_boss"),
                (11, "@trial_hatchery_leave"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["season_1_trial_encounter"],
        boss_done: 10,
        boss_fight: BossFight::Boss,
    },
    // Break Some Eggs (two runs).
    TrialScript {
        game_mode: "TrialSeason02Q12",
        objective: ScriptObjective {
            root_index: 10,
            tasks: &[
                (1, "@trial_season_02_q12_task_approach"),
                (2, "@trial_season_02_q12_task_defeat_fodder01"),
                (3, "@trial_season_02_q12_task_fodder02_grace"),
                (4, "@trial_season_02_q12_task_defeat_fodder02"),
                (5, "@trial_season_02_q12_task_boss_grace"),
                (6, "@trial_season_02_q12_task_defeat_boss"),
                (7, "@trial_season_02_q12_task_destroy_eggs"),
                (8, "@trial_season_02_q12_task_leave"),
                (9, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 4,
                area: "AreaBossStart",
            }],
            event_tasks: &[],
        },
        bosses: &["enc_trial_season02_q12_flamekeeper"],
        boss_done: 6,
        boss_fight: BossFight::Boss,
    },
    // Inferred: no retail ledger.
    TrialScript {
        game_mode: "TrialSeason02Q13",
        objective: ScriptObjective {
            root_index: 7,
            tasks: &[
                (1, "@trial_season_02_q13_task_approach"),
                (2, "@trial_season_02_q13_task_defeat_boss"),
                (3, "@trial_season_02_q13_task_leave"),
                (4, "@trial_season_02_q13_task_leave"),
                (5, "@trial_season_02_q13_task_leave"),
                (6, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[],
        },
        bosses: &["enc_quest_season_02_malek"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
    // Inferred: no retail ledger; its tasks are the Winter Rune Forge's, so the guardian's start ends the ones before the boss task as there.
    TrialScript {
        game_mode: "TrialSeason04",
        objective: ScriptObjective {
            root_index: 12,
            tasks: &[
                (1, "@trial_runeforge_approach_01"),
                (2, "@trial_runeforge_defeat_fodder01"),
                (3, "@trial_runeforge_fodder02_grace"),
                (4, "@trial_runeforge_defeat_fodder02"),
                (5, "@trial_runeforge_fodder03_grace"),
                (6, "@trial_runeforge_defeat_fodder03"),
                (7, "@trial_runeforge_minibosss_grace"),
                (8, "@trial_runeforge_defeat_miniboss"),
                (9, "@trial_runeforge_boss_grace"),
                (10, "@trial_runeforge_defeat_boss"),
                (11, "@trial_runeforgeraid_leave"),
            ],
            area_tasks: &[],
            event_tasks: &[started(8, "trial_enc_season_04_ice_guardian")],
        },
        bosses: &["trial_enc_season_04_ice_guardian"],
        boss_done: 10,
        boss_fight: BossFight::Boss,
    },
    // Daichi Saito.
    TrialScript {
        game_mode: "TrialSeason04Q02",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@trial_season_04_q02_task_talk"),
                (2, "@trial_season_04_q02_task_defeat_boss"),
                (3, "@trial_season_04_q02_task_exit"),
                (4, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[AreaTask {
                done: 0,
                area: "AreaBoss",
            }],
            event_tasks: &[],
        },
        bosses: &["enc_quest_season_04_daichi"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
    // The Winter Rune Forge (two runs).
    TrialScript {
        game_mode: "TrialSeason04Q05",
        objective: ScriptObjective {
            root_index: 13,
            tasks: &[
                (1, "@trial_runeforge_approach_01"),
                (2, "@trial_runeforge_defeat_fodder01"),
                (3, "@trial_runeforge_fodder02_grace"),
                (4, "@trial_runeforge_defeat_fodder02"),
                (5, "@trial_runeforge_fodder03_grace"),
                (6, "@trial_runeforge_defeat_fodder03"),
                (7, "@trial_runeforge_minibosss_grace"),
                (8, "@trial_runeforge_defeat_miniboss"),
                (9, "@trial_runeforge_boss_grace"),
                (10, "@trial_runeforge_defeat_boss"),
                (11, "@trial_runeforge_leave"),
                (12, "@dailysolotrials_generic_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[started(8, "trial_enc_season_04_ice_guardian_solo")],
        },
        bosses: &["trial_enc_season_04_ice_guardian_solo"],
        boss_done: 10,
        boss_fight: BossFight::Boss,
    },
    // Eternal Frost (two runs).
    TrialScript {
        game_mode: "TrialSeason04Q06",
        objective: ScriptObjective {
            root_index: 5,
            tasks: &[
                (1, "@trial_season_04_q06_task_approach"),
                (2, "@trial_season_04_q06_task_defeat_boss"),
                (3, "@trial_season_04_q06_task_exit"),
            ],
            area_tasks: &[],
            event_tasks: &[stage_succeeded(0, "enc_quest_season_04_mordred", 5)],
        },
        bosses: &["enc_quest_season_04_mordred"],
        boss_done: 2,
        boss_fight: BossFight::Boss,
    },
];

/// The script values of trial `game_mode` (any case); `None` for a game mode that is no trial
/// of the table.
pub(super) fn trial_script(game_mode: &str) -> Option<&'static TrialScript> {
    TRIAL_SCRIPTS
        .iter()
        .find(|script| script.game_mode.eq_ignore_ascii_case(game_mode))
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;
    use crate::world::expedition_scripts::TaskEvent;

    /// Retail Lost Legacy (138.692 to 340.630 s): the root task 8, the approach task
    /// `@quest_Gawain_task_approach` 1444467673 three times, then the boss and the crown.
    #[test]
    fn the_lost_legacy_tasks_are_the_retail_task_ids() {
        let script = trial_script("questgawain").expect("Lost Legacy");
        assert_eq!(script.objective.root_index, 8);
        let ids: Vec<u32> = script
            .objective
            .tasks
            .iter()
            .map(|(_, key)| lowercase_crc32(key))
            .collect();
        assert_eq!(ids[..3], [1_444_467_673; 3]);
        assert_eq!(
            script.end_done(false),
            4,
            "the main story run ends at the boss"
        );
        assert_eq!(
            script.end_done(true),
            6,
            "a daily run ends all but the exit"
        );
    }

    /// Every trial's tasks rise in index below its root, its ties wait before its boss's end in
    /// rising order, and it names a boss; 38 area and event ties in the 29 trials (35 of retail
    /// runs; the Monarch's Bluffs and Rune Forge raid ties are Inferred).
    #[test]
    fn every_trial_is_ordered_below_its_root_and_its_boss() {
        for script in &TRIAL_SCRIPTS {
            let objective = script.objective;
            let name = script.game_mode;
            assert!(
                objective.tasks.windows(2).all(|pair| pair[0].0 < pair[1].0),
                "{name}"
            );
            assert!(
                objective
                    .tasks
                    .iter()
                    .all(|(index, _)| *index < objective.root_index),
                "{name}"
            );
            assert!(!script.bosses.is_empty(), "{name}");
            assert!(
                usize::from(script.boss_done) < objective.tasks.len(),
                "{name}"
            );
            assert!(
                objective
                    .area_tasks
                    .windows(2)
                    .all(|pair| pair[0].done < pair[1].done),
                "{name}"
            );
            assert!(
                objective
                    .event_tasks
                    .windows(2)
                    .all(|pair| pair[0].done <= pair[1].done),
                "{name}"
            );
            let after_boss = |done: u8| done <= script.end_done(true);
            assert!(
                objective
                    .area_tasks
                    .iter()
                    .all(|task| after_boss(task.done)),
                "{name}"
            );
            assert!(
                objective
                    .event_tasks
                    .iter()
                    .all(|task| after_boss(task.done)),
                "{name}"
            );
        }
        let ties: usize = TRIAL_SCRIPTS
            .iter()
            .map(|script| script.objective.area_tasks.len() + script.objective.event_tasks.len())
            .sum();
        assert_eq!(ties, 38);
    }

    /// The seraph quests: each seraph's encounter start ends the first task (retail 18.943,
    /// 590.773, 737.030 and 824.153 s, one per seraph) and each is a boss.
    #[test]
    fn each_seraph_starts_and_ends_the_seraph_quest() {
        let script = trial_script("QuestSeraphim").expect("seraph quests");
        assert_eq!(script.bosses.len(), 4);
        for boss in script.bosses {
            assert!(script.is_boss(boss));
            assert!(
                script.objective.event_tasks.iter().any(|task| {
                    task.done == 0 && task.event == TaskEvent::EncounterStarted(boss)
                })
            );
        }
    }

    /// A tie names the quest twin and holds for the daily one: Lost Legacy's boss is both
    /// `ai_mb_sirgawain_encounter_nointro` and its `_daily` twin.
    #[test]
    fn a_boss_is_either_twin() {
        let script = trial_script("QuestGawain").expect("Lost Legacy");
        assert!(script.is_boss("ai_mb_sirgawain_encounter_nointro"));
        assert!(script.is_boss("ai_mb_sirgawain_encounter_nointro_daily"));
        assert!(!script.is_boss("ai_mb_sirgawain_encounter"));
        assert_eq!(
            quest_twin("enc_quest_season_04_mordred_daily"),
            "enc_quest_season_04_mordred"
        );
    }

    /// The four trials whose cutscenes give no shield (module text); Lost Legacy's do.
    #[test]
    fn four_trials_give_no_cutscene_shield() {
        let unshielded: Vec<&str> = TRIAL_SCRIPTS
            .iter()
            .filter(|script| !script.shields_cutscenes())
            .map(|script| script.game_mode)
            .collect();
        assert_eq!(unshielded, NO_CUTSCENE_SHIELD);
        assert!(
            trial_script("QuestGawain")
                .expect("Lost Legacy")
                .shields_cutscenes()
        );
    }

    /// The trials that set the boss fight flag (module text): 12 by their boss, the two raids by
    /// their chapter bosses; Lost Legacy sets none; the Gorgon raid's middle boss and either twin
    /// of a season boss count.
    #[test]
    fn the_boss_fight_trials_and_their_encounters() {
        let by_boss = TRIAL_SCRIPTS
            .iter()
            .filter(|script| script.boss_fight == BossFight::Boss)
            .count();
        let by_chapter = TRIAL_SCRIPTS
            .iter()
            .filter(|script| matches!(script.boss_fight, BossFight::Chapters(_)))
            .count();
        assert_eq!((by_boss, by_chapter), (12, 2));
        let gawain = trial_script("QuestGawain").expect("Lost Legacy");
        assert!(!gawain.is_boss_fight("ai_mb_sirgawain_encounter_nointro"));
        let raid = trial_script("RaidCutlassKeys00").expect("Gorgon raid");
        assert!(raid.is_boss_fight("dg_enc_raid_typhon"));
        assert!(!raid.is_boss_fight("raid_enc_cutlasskeys00_ch02_bridge"));
        let frost = trial_script("TrialSeason04Q06").expect("Eternal Frost");
        assert!(frost.is_boss_fight("enc_quest_season_04_mordred_daily"));
    }

    /// Every trial's areas are trigger areas of its level script, and every encounter its ties
    /// and bosses name is an encounter of that level (either twin), the stage of a stage tie
    /// one of its stages.
    #[cfg(feature = "local-data")]
    #[test]
    fn every_trial_name_is_in_its_level_script() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::DungeonScripts;

        use crate::world::expedition_mode::slice_stem;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        for script in &TRIAL_SCRIPTS {
            let name = script.game_mode;
            let level = scripts.game_mode(name).expect(name);
            for area in script.objective.area_tasks.iter().map(|task| task.area) {
                assert!(level.trigger_area(area).is_some(), "{name} {area}");
            }
            let stages_of = |slice: &str| {
                level
                    .encounters
                    .iter()
                    .find(|encounter| quest_twin(slice_stem(&encounter.slice)) == slice)
                    .map(|encounter| encounter.stages.len())
            };
            let chapters = match script.boss_fight {
                BossFight::Chapters(encounters) => encounters,
                BossFight::NoFlag | BossFight::Boss => &[],
            };
            for boss in script.bosses.iter().chain(chapters) {
                assert!(stages_of(boss).is_some(), "{name} {boss}");
            }
            for task in script.objective.event_tasks {
                match task.event {
                    TaskEvent::EncounterStarted(slice) | TaskEvent::EncounterSucceeded(slice) => {
                        assert!(stages_of(slice).is_some(), "{name} {slice}");
                    }
                    TaskEvent::StageSucceeded(slice, stage) => {
                        assert!(
                            stages_of(slice).is_some_and(|count| stage < count),
                            "{name} {slice}"
                        );
                    }
                    TaskEvent::ObjectUsed(_) | TaskEvent::Gathered(_) => {}
                }
            }
        }
    }
}
