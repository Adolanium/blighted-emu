// SPDX-License-Identifier: AGPL-3.0-or-later
//! The numbers the servers need that no client file and no `Server.pak` file gives: each was
//! measured on retail, and this file is the one place that holds them, with the proof of each.
//!
//! - **Corpse times** ([`corpse_ms`]): the median from a creature's death entry to its slot's
//!   last group, over the deaths of 151 retail sessions; every creature with 2 deaths or more. A
//!   creature whose corpse can be skinned is not here: its body goes after it is skinned
//!   ([`SKINNED_CORPSE_MS`]). Searched without a match (build 25810808): the number fields of the
//!   creature slices, the action lists' `Death` actions, the behaviour trees' `Despawn` orders,
//!   the datasheet columns and the client's strings.
//! - **Mob body radii** ([`MOB_BODY_RADII`]): the walk map's body radius of each mob kind that
//!   retail shows wider than the default 0.25 m. The slices' `m_agentRadius` does not fit: with
//!   its 0.5 m, three of five sets of moving retail mobs keep under 99 % of their places.
//!   Measured by `mapcheck` over 1,223 retail sessions on the terrain of the client's cookie rule,
//!   for kinds with 300 moving places or more (381 kinds, 182 of them wider); the radius of a kind
//!   is the largest whose share of places on the map, and each smaller one's, is 99 % or more.
//! - **Expedition runs** ([`ExpeditionRun`]): the time to beat, the delay after the victory and
//!   the points. The client's own script data holds other values (`pointsPerEnemy` 50, Starstone
//!   20; `enemyMultBonus` 60, Starstone 100; a time to beat of 2400 for all but four), and retail
//!   runs do not follow them. The time to beat is in the first state of every run, the delay is
//!   the shortest of each expedition's runs. Inferred: an expedition with no measured mutated run
//!   scores a normal kill as Tempest's Heart does.

/// How long a skinned corpse stays after its gatherable controller went Depleted (Observed: 5,503
/// to 5,567 ms over the 7 skinned boars of the same ledgers, median 5,530).
pub const SKINNED_CORPSE_MS: u64 = 5_530;

/// How long the body of a creature not in [`CORPSE_MS`] stays (Observed: the median of the
/// table's creatures; most humanoids stay 6 s).
pub const DEFAULT_CORPSE_MS: u64 = 6_065;

/// Each measured creature slice (lower case, as the creature animation table names it) and how
/// long its body stays, ms; sorted by slice.
pub const CORPSE_MS: &[(&str, u64)] = &[
    (
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_small_sandworm.dynamicslice",
        5626,
    ),
    (
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_slinger_sandworm.dynamicslice",
        5628,
    ),
    (
        "slices/arenas/events/sandworm/base_-_angry_earth_-_sand_elemental_shaman_sandworm.dynamicslice",
        11034,
    ),
    (
        "slices/arenas/events/sandworm/base_-_angryearth_-_sandelemental_heavy_sandworm.dynamicslice",
        2616,
    ),
    (
        "slices/catacombs/gameplay/spawners/pointspawners/enemyvariants/dg_catacombs_extraction_cryptkeeper.dynamicslice",
        6050,
    ),
    (
        "slices/catacombs/gameplay/spawners/pointspawners/enemyvariants/dg_catacombs_extraction_meatbag_green.dynamicslice",
        8050,
    ),
    (
        "slices/catacombs/gameplay/spawners/pointspawners/enemyvariants/dg_catacombs_extraction_mutated_nurse.dynamicslice",
        6067,
    ),
    (
        "slices/catacombs/gameplay/spawners/pointspawners/enemyvariants/dg_catacombs_extraction_soul_hunter.dynamicslice",
        6000,
    ),
    (
        "slices/characters/ancient_gargoyle_fodder.dynamicslice",
        1305,
    ),
    (
        "slices/characters/ancientguardian_javelineer.dynamicslice",
        7033,
    ),
    ("slices/characters/ancientguardian_mage.dynamicslice", 10020),
    (
        "slices/characters/ancientguardian_reaver.dynamicslice",
        7051,
    ),
    (
        "slices/characters/ancientguardian_spearman.dynamicslice",
        7063,
    ),
    (
        "slices/characters/anubianguardian_reaver.dynamicslice",
        7030,
    ),
    (
        "slices/characters/base_-_corrupted_-_corrupted_dynasty_warrior_empress_solo.dynamicslice",
        6017,
    ),
    ("slices/characters/blight_fiend.dynamicslice", 10548),
    (
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_ancientguardianheavy_boss.dynamicslice",
        19983,
    ),
    (
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_1h_sword_minion_agheavy.dynamicslice",
        6050,
    ),
    (
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_archer_minion_agheavy.dynamicslice",
        6034,
    ),
    (
        "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_boss.dynamicslice",
        14529,
    ),
    (
        "slices/characters/catacombsboss/nagacorrupted/catacombs_naga_corrupted_boss.dynamicslice",
        14480,
    ),
    (
        "slices/characters/catacombsnolos/catacombs_lost_feral_ghoul_nolos.dynamicslice",
        7068,
    ),
    (
        "slices/characters/corrupted_dynasty_musketeer.dynamicslice",
        6058,
    ),
    (
        "slices/characters/corrupted_dynasty_musketeer_empress.dynamicslice",
        6048,
    ),
    (
        "slices/characters/corrupted_dynasty_spearman.dynamicslice",
        6083,
    ),
    (
        "slices/characters/corrupted_dynasty_spearman_empress.dynamicslice",
        5984,
    ),
    (
        "slices/characters/corrupted_dynasty_summoner.dynamicslice",
        10003,
    ),
    (
        "slices/characters/corrupted_dynasty_summoner_empress.dynamicslice",
        9949,
    ),
    (
        "slices/characters/corrupted_dynasty_trainee.dynamicslice",
        6019,
    ),
    (
        "slices/characters/corrupted_dynasty_warrior.dynamicslice",
        6050,
    ),
    (
        "slices/characters/corrupted_dynasty_warrior_empress.dynamicslice",
        6052,
    ),
    (
        "slices/characters/corrupted_legion_sagittarii_female.dynamicslice",
        6047,
    ),
    (
        "slices/characters/corrupted_legion_signifer_male.dynamicslice",
        10051,
    ),
    ("slices/characters/corrupted_ogre.dynamicslice", 10017),
    (
        "slices/characters/corrupted_sailor_1h_club.dynamicslice",
        7053,
    ),
    (
        "slices/characters/corrupted_sailor_1h_sword.dynamicslice",
        7082,
    ),
    (
        "slices/characters/corrupted_sailor_1h_sword_shield.dynamicslice",
        6048,
    ),
    (
        "slices/characters/corrupted_sailor_2h_axe.dynamicslice",
        6049,
    ),
    (
        "slices/characters/corrupted_sailor_miner.dynamicslice",
        7018,
    ),
    (
        "slices/characters/corruptedlegion_cyclops.dynamicslice",
        14468,
    ),
    ("slices/characters/corruption_swarmer.dynamicslice", 7050),
    ("slices/characters/corruptionheavy_dt5.dynamicslice", 6035),
    ("slices/characters/damned_2h_spearman_a.dynamicslice", 6050),
    (
        "slices/characters/damned_2h_spearman_female.dynamicslice",
        6035,
    ),
    ("slices/characters/damned_acolyte.dynamicslice", 10053),
    ("slices/characters/damned_axeman.dynamicslice", 6034),
    ("slices/characters/damned_axeman_female.dynamicslice", 6050),
    ("slices/characters/damned_bowman.dynamicslice", 6036),
    ("slices/characters/damned_bowman_female.dynamicslice", 6051),
    (
        "slices/characters/damned_commander_thorpe.dynamicslice",
        4082,
    ),
    ("slices/characters/damned_cultist.dynamicslice", 6047),
    (
        "slices/characters/damned_cultist_isabella_msq2.dynamicslice",
        1035,
    ),
    (
        "slices/characters/damned_cultist_priest_minion.dynamicslice",
        6048,
    ),
    ("slices/characters/damned_great_axeman.dynamicslice", 6065),
    (
        "slices/characters/damned_great_axeman_female.dynamicslice",
        6067,
    ),
    ("slices/characters/damned_grunt.dynamicslice", 6066),
    (
        "slices/characters/damned_pistoleer_female.dynamicslice",
        6031,
    ),
    ("slices/characters/damned_priest.dynamicslice", 10051),
    (
        "slices/characters/damned_rifleman_female.dynamicslice",
        6031,
    ),
    (
        "slices/characters/damned_rifleman_medium.dynamicslice",
        6083,
    ),
    ("slices/characters/damned_swordsman.dynamicslice", 6078),
    (
        "slices/characters/damned_swordsman_female.dynamicslice",
        6047,
    ),
    (
        "slices/characters/damned_villager_axethrower.dynamicslice",
        6032,
    ),
    (
        "slices/characters/damned_villager_axethrower_female.dynamicslice",
        6015,
    ),
    (
        "slices/characters/damned_villager_cleaver.dynamicslice",
        6052,
    ),
    (
        "slices/characters/damned_villager_hammer.dynamicslice",
        6015,
    ),
    ("slices/characters/damned_villager_knife.dynamicslice", 6034),
    (
        "slices/characters/damned_villager_pickaxe.dynamicslice",
        6052,
    ),
    (
        "slices/characters/disabledgatherablevariants/wildlife_rat_plaguerat_nogatherable.dynamicslice",
        8689,
    ),
    ("slices/characters/dryad_archer.dynamicslice", 6030),
    ("slices/characters/dryad_fulgoris.dynamicslice", 12997),
    ("slices/characters/dryad_prowler.dynamicslice", 7037),
    ("slices/characters/dryad_shaman.dynamicslice", 9965),
    ("slices/characters/dryad_soldier.dynamicslice", 10831),
    (
        "slices/characters/dynasty_empress_pearl_pedestal.dynamicslice",
        1101,
    ),
    (
        "slices/characters/dynasty_empress_pearl_pedestal_caster.dynamicslice",
        0,
    ),
    (
        "slices/characters/dynasty_empress_solo_pearl_pedestal.dynamicslice",
        1052,
    ),
    (
        "slices/characters/dynasty_empress_solo_pearl_pedestal_phase2.dynamicslice",
        1033,
    ),
    ("slices/characters/dynasty_maiden.dynamicslice", 10000),
    ("slices/characters/dynastyheavy.dynamicslice", 6013),
    ("slices/characters/elephant_h.dynamicslice", 8034),
    ("slices/characters/evil_knight_bow.dynamicslice", 6014),
    ("slices/characters/evil_knight_caster.dynamicslice", 6050),
    ("slices/characters/evil_knight_commander.dynamicslice", 6036),
    ("slices/characters/evil_knight_great_axe.dynamicslice", 6037),
    ("slices/characters/evil_knight_heavy.dynamicslice", 6066),
    ("slices/characters/evil_knight_lifestaff.dynamicslice", 6036),
    (
        "slices/characters/evil_knight_longsword_fodder.dynamicslice",
        6086,
    ),
    ("slices/characters/evil_knight_mace_tank.dynamicslice", 6064),
    ("slices/characters/evil_knight_spear.dynamicslice", 6032),
    (
        "slices/characters/evil_knight_voidgauntlet.dynamicslice",
        6066,
    ),
    ("slices/characters/evil_knight_warhammer.dynamicslice", 6031),
    ("slices/characters/evil_knight_wolf.dynamicslice", 7162),
    (
        "slices/characters/expeditions/isleofnight/ion_lost_feral_ghoul_puzzle.dynamicslice",
        7035,
    ),
    (
        "slices/characters/expeditions/shattermtn/isabella_basilica_phase1/damned_cultist_isabella_lair_basilica_01.dynamicslice",
        6051,
    ),
    (
        "slices/characters/ftue_corrupted/corrupted_sailor_zone3_club.dynamicslice",
        5067,
    ),
    ("slices/characters/ghost.dynamicslice", 6016),
    ("slices/characters/ghost_plagued.dynamicslice", 5999),
    ("slices/characters/ghost_shackled_boss.dynamicslice", 6031),
    ("slices/characters/gorilla_fire_dungeon.dynamicslice", 15682),
    ("slices/characters/gorilla_h.dynamicslice", 9683),
    ("slices/characters/gorilla_ice.dynamicslice", 15667),
    (
        "slices/characters/gorilla_lightning_dungeon.dynamicslice",
        15684,
    ),
    ("slices/characters/hercyne_boar.dynamicslice", 8046),
    ("slices/characters/hercyne_boar_alpha.dynamicslice", 8066),
    ("slices/characters/hercyne_corvid.dynamicslice", 9998),
    (
        "slices/characters/hercyne_corvid_pounce.dynamicslice",
        10018,
    ),
    ("slices/characters/hercyne_reindeer.dynamicslice", 6082),
    (
        "slices/characters/hercyne_reindeer_alpha.dynamicslice",
        5982,
    ),
    ("slices/characters/hercyne_spider.dynamicslice", 10664),
    (
        "slices/characters/hercyne_spider_typhonminion.dynamicslice",
        10669,
    ),
    (
        "slices/characters/hercyne_wolf_typhonminion.dynamicslice",
        5070,
    ),
    (
        "slices/characters/icedryad_fiend_shivers.dynamicslice",
        4032,
    ),
    ("slices/characters/inquisitor_cleric.dynamicslice", 9998),
    (
        "slices/characters/inquisitor_flamekeeper.dynamicslice",
        8994,
    ),
    ("slices/characters/inquisitor_markswoman.dynamicslice", 5999),
    ("slices/characters/inquisitor_warden.dynamicslice", 7000),
    (
        "slices/characters/invasion/invasion_bomber.dynamicslice",
        6984,
    ),
    (
        "slices/characters/invasion/invasion_bomber_cowlauncher.dynamicslice",
        199,
    ),
    (
        "slices/characters/invasion/invasion_brute.dynamicslice",
        14498,
    ),
    (
        "slices/characters/invasion/invasion_grunt.dynamicslice",
        8014,
    ),
    (
        "slices/characters/invasion/invasion_grunt_cowlauncher.dynamicslice",
        7933,
    ),
    (
        "slices/characters/invasion/invasion_miniboss_commander.dynamicslice",
        21982,
    ),
    (
        "slices/characters/invasion/invasion_miniboss_priest.dynamicslice",
        10098,
    ),
    (
        "slices/characters/invasion/invasion_raider_spear.dynamicslice",
        6047,
    ),
    (
        "slices/characters/invasion/invasion_raider_sword.dynamicslice",
        6031,
    ),
    (
        "slices/characters/invasion/invasion_sniper.dynamicslice",
        6018,
    ),
    ("slices/characters/invasion_spriggan.dynamicslice", 14271),
    (
        "slices/characters/isabella_lair_basilica_phase1.dynamicslice",
        69,
    ),
    ("slices/characters/isabella_msq2.dynamicslice", 2033),
    ("slices/characters/lost_knight_tank.dynamicslice", 6016),
    ("slices/characters/lost_mutated_nurse.dynamicslice", 6032),
    ("slices/characters/lost_pikeman.dynamicslice", 6034),
    (
        "slices/characters/lost_pirate_spectral_1hsword.dynamicslice",
        6066,
    ),
    (
        "slices/characters/lost_pirate_spectral_2hspear.dynamicslice",
        6064,
    ),
    ("slices/characters/lost_undead_naga.dynamicslice", 6031),
    (
        "slices/characters/outpostrush/or_dryad_archer.dynamicslice",
        6001,
    ),
    (
        "slices/characters/priest_lesser_damned_hound.dynamicslice",
        8667,
    ),
    ("slices/characters/risen.dynamicslice", 8032),
    ("slices/characters/risen_brute_minion.dynamicslice", 8020),
    (
        "slices/characters/risen_corruption_entity.dynamicslice",
        7049,
    ),
    (
        "slices/characters/risen_corruption_impaler.dynamicslice",
        7047,
    ),
    ("slices/characters/risen_left_arm.dynamicslice", 8036),
    ("slices/characters/risen_regurgitator.dynamicslice", 8017),
    ("slices/characters/risen_right_arm.dynamicslice", 8032),
    (
        "slices/characters/seasons/season_04/ancient_ice_guardian_trial_boss_solo_daily.dynamicslice",
        23499,
    ),
    ("slices/characters/skeleton_1h_sword.dynamicslice", 6083),
    (
        "slices/characters/skeleton_1h_sword_minion_agheavy.dynamicslice",
        3502,
    ),
    ("slices/characters/skeleton_2h_sword.dynamicslice", 6071),
    (
        "slices/characters/skeleton_ancient_mage_miniboss_minion.dynamicslice",
        5880,
    ),
    (
        "slices/characters/skeleton_ancient_mage_minion.dynamicslice",
        6084,
    ),
    ("slices/characters/skeleton_archer.dynamicslice", 6050),
    ("slices/characters/skeleton_club.dynamicslice", 6062),
    ("slices/characters/skeleton_crawler.dynamicslice", 6065),
    ("slices/characters/skeleton_mage.dynamicslice", 8498),
    ("slices/characters/skeleton_spear.dynamicslice", 6066),
    (
        "slices/characters/spellslices/hercyne_reindeer_briarturret_2.dynamicslice",
        1054,
    ),
    (
        "slices/characters/spellslices/hercyne_reindeer_briarturret_alpha.dynamicslice",
        1068,
    ),
    (
        "slices/characters/spellslices/naga_corrupted/naga_corrupted_corruption_entity_minion.dynamicslice",
        7035,
    ),
    (
        "slices/characters/spellslices/seasons/season_04/ancient_ice_guardian_trial_solo_cturret.dynamicslice",
        5104,
    ),
    (
        "slices/characters/spellslices/seasons/season_04/ancient_ice_guardian_trial_solo_rturret.dynamicslice",
        4999,
    ),
    ("slices/characters/spider.dynamicslice", 10662),
    ("slices/characters/spider_melee.dynamicslice", 10647),
    ("slices/characters/spider_ranged.dynamicslice", 10681),
    ("slices/characters/swamp_dryad_archer.dynamicslice", 6001),
    ("slices/characters/swamp_dryad_beast.dynamicslice", 14517),
    ("slices/characters/swamp_dryad_prowler.dynamicslice", 1784),
    ("slices/characters/swamp_dryad_soldier.dynamicslice", 6037),
    ("slices/characters/swamp_fiend.dynamicslice", 10534),
    ("slices/characters/undead_berserker.dynamicslice", 6020),
    ("slices/characters/undead_bloated_corpse.dynamicslice", 7033),
    ("slices/characters/undead_brute.dynamicslice", 11483),
    ("slices/characters/undead_gravedigger.dynamicslice", 6065),
    ("slices/characters/undead_grenadier.dynamicslice", 15279),
    ("slices/characters/undead_hunter.dynamicslice", 6050),
    ("slices/characters/undead_javelineer.dynamicslice", 5118),
    ("slices/characters/undead_navigator.dynamicslice", 6052),
    ("slices/characters/undead_officer.dynamicslice", 6013),
    ("slices/characters/undead_pirate_brute.dynamicslice", 11195),
    ("slices/characters/undead_pistoleer.dynamicslice", 6047),
    ("slices/characters/undead_sailor_1h_club.dynamicslice", 7034),
    (
        "slices/characters/undead_sailor_1h_sword.dynamicslice",
        7065,
    ),
    (
        "slices/characters/undead_sailor_1h_sword_shield.dynamicslice",
        6075,
    ),
    ("slices/characters/undead_sailor_2h_axe.dynamicslice", 6048),
    ("slices/characters/undead_shaman.dynamicslice", 10049),
    (
        "slices/characters/unstable_swamp_fiend_minion.dynamicslice",
        3265,
    ),
    ("slices/characters/upyr_baroness.dynamicslice", 8000),
    ("slices/characters/upyr_consort.dynamicslice", 8031),
    ("slices/characters/upyr_mindthief.dynamicslice", 8064),
    ("slices/characters/upyr_thrall_aggressor.dynamicslice", 6057),
    ("slices/characters/upyr_thrall_grunt.dynamicslice", 5699),
    ("slices/characters/upyr_thrall_meatbag.dynamicslice", 8034),
    (
        "slices/characters/upyr_thrall_meatbag_green.dynamicslice",
        8033,
    ),
    (
        "slices/characters/upyr_thrall_meatbag_purple.dynamicslice",
        8034,
    ),
    (
        "slices/characters/upyr_thrall_soul_hunter.dynamicslice",
        6084,
    ),
    ("slices/characters/werebear.dynamicslice", 8068),
    ("slices/characters/werebear_crusher.dynamicslice", 8030),
    ("slices/characters/werebear_rabid.dynamicslice", 8053),
    ("slices/characters/wereraven.dynamicslice", 9977),
    ("slices/characters/wereraven_caster.dynamicslice", 10026),
    ("slices/characters/werewolf.dynamicslice", 6034),
    ("slices/characters/werewolf_alpha.dynamicslice", 6016),
    (
        "slices/characters/wex_dungeon_affiliation/ghost_plagued_dg_aff.dynamicslice",
        967,
    ),
    (
        "slices/characters/wex_dungeon_affiliation/risen_left_arm_dg_aff.dynamicslice",
        8048,
    ),
    (
        "slices/characters/wex_levelvariants/variants_17dw/pounce_lion_anubianpanther_memora.dynamicslice",
        330,
    ),
    (
        "slices/characters/wex_levelvariants/variants_17dw/upyr_meatbag_green_aggro.dynamicslice",
        8048,
    ),
    (
        "slices/characters/wex_levelvariants/variants_17dw/upyr_meatbag_red_aggro.dynamicslice",
        8049,
    ),
    ("slices/characters/withered_feculent.dynamicslice", 8032),
    ("slices/characters/withered_grunt.dynamicslice", 6048),
    (
        "slices/dungeon/raid_monarchbluff/encounter1_jester/characters/lost_twinjesters_stdclone_right.dynamicslice",
        2066,
    ),
    (
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/lost_palatinearcher.dynamicslice",
        47452,
    ),
    (
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/lost_palatineswordsman.dynamicslice",
        14516,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_bloodbeast.dynamicslice",
        6032,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_feral_ghoul.dynamicslice",
        7049,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_ghastlyhatchet.dynamicslice",
        6064,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_ghastlysniper_platforming.dynamicslice",
        6065,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_ghastlyvillager_shovel.dynamicslice",
        6051,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_knight_bow.dynamicslice",
        6034,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_monarch_elite_chapter2.dynamicslice",
        6066,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_soulharvester.dynamicslice",
        5315,
    ),
    (
        "slices/dungeon/raid_monarchbluff/ld_characters/ion_lost_undead_cryptkeeper.dynamicslice",
        6084,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillageraxethrowerf_passive.dynamicslice",
        6067,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillageraxethrowerm_passive.dynamicslice",
        6103,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagercleaver_agressive.dynamicslice",
        5983,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagercleaver_passive.dynamicslice",
        6048,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerhammer_agressive.dynamicslice",
        6052,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerhammer_passive.dynamicslice",
        6017,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerknife_aggressive.dynamicslice",
        6081,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerknife_passive.dynamicslice",
        6063,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerpickaxe_aggressive.dynamicslice",
        2896,
    ),
    (
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagerpickaxe_passive.dynamicslice",
        6033,
    ),
    (
        "slices/dungeon/shattermountain/dungeon_shatteredmtn00_corruptedpriest_mine.dynamicslice",
        10003,
    ),
    (
        "slices/dungeon/shattermountain/dungeon_shattermtn_00_rifleman_largeaggro.dynamicslice",
        6062,
    ),
    (
        "slices/dunwood/ai/withered_grunt_inquisitor.dynamicslice",
        6082,
    ),
    (
        "slices/encounters/msq/ai_fl_adiana_shadow_phase2.dynamicslice",
        120,
    ),
];

/// How long the body of the creature of `slice` stays after its death, ms.
pub fn corpse_ms(slice: &str) -> u64 {
    CORPSE_MS
        .binary_search_by(|(known, _)| known.cmp(&slice))
        .map_or(DEFAULT_CORPSE_MS, |found| CORPSE_MS[found].1)
}

/// The bytes of a creature slice asset.
const ASSET_LEN: usize = 16;

/// Each mob kind (its creature slice asset) with its measured body radius, m; sorted by asset.
/// Beside each: its moving retail places, and the percent of them on the map of 0.25, 0.5, 0.75
/// and 1.0 m.
pub const MOB_BODY_RADII: &[(u128, f32)] = &[
    (0x00fd_04bc_96ec_5cf1_bd5b_a934_2cd6_9bfe, 0.5), // 5891: 99.90 99.56 98.57 97.23
    (0x026e_cb23_d74a_535c_a3ab_427b_bc0d_281a, 0.5), // 9447: 99.75 99.39 98.30 96.53
    (0x0447_45cd_731e_53fc_87ca_a70f_c591_be41, 0.5), // 1766: 99.77 99.26 98.47 96.77
    (0x06b5_b08c_b269_5291_be54_96e6_f792_2666, 0.5), // 8061: 99.86 99.35 97.68 94.69
    (0x07fc_5826_16bd_5ee6_ad8e_8fb5_2730_0565, 0.5), // 4231: 99.72 99.17 98.01 97.12
    (0x08cb_caf4_87bf_56fb_b420_8df6_06a7_8bd9, 1.0), // 5016: 100.00 100.00 99.98 99.96
    (0x0940_4a0f_3794_5a44_a729_a0f0_1bc1_8221, 1.0), // 404: 100.00 100.00 99.75 99.50
    (0x0c10_7795_f363_5e33_a5d2_8407_c21c_d4f7, 0.5), // 2183: 99.91 99.73 98.76 97.21
    (0x0e1a_2543_da8d_59aa_abd9_3949_5cd4_311b, 1.0), // 690: 100.00 100.00 99.71 99.28
    (0x0e8c_3329_987d_56c2_a5cf_92ee_8855_d68a, 0.75), // 724: 99.86 99.59 99.03 97.93
    (0x122d_fc89_ea1e_54c8_aa40_b5ee_0678_584a, 1.0), // 496: 100.00 100.00 100.00 100.00
    (0x1323_0645_9ada_52e4_ba0b_0ec0_3689_2b63, 0.5), // 552: 100.00 99.64 98.37 95.83
    (0x13bd_15f7_2a1b_5aba_98d4_6b98_ea0d_50c2, 1.0), // 489: 100.00 100.00 100.00 99.80
    (0x13fd_bf89_ba00_5228_abc2_9908_bd92_9d57, 0.5), // 1345: 99.85 99.33 98.07 95.61
    (0x1709_9728_e564_55ca_a698_7735_1dda_1579, 0.5), // 956: 99.69 99.37 98.43 97.07
    (0x1cd0_eddc_c163_5516_b611_894f_c3e9_6d6a, 0.5), // 764: 100.00 99.08 96.07 92.02
    (0x1d47_cf37_e23c_5a3c_a1ef_4b2e_4552_c73b, 0.75), // 11005: 99.79 99.56 99.01 97.11
    (0x1d60_7a8e_6962_5e18_a309_ad95_00e8_5138, 0.75), // 7068: 99.90 99.69 99.05 97.68
    (0x1dbc_35be_581f_5307_866f_e423_53e8_25d2, 0.5), // 6669: 99.79 99.01 96.63 93.39
    (0x204e_03f5_5889_57ab_abff_39f4_5f23_7223, 0.5), // 1776: 99.77 99.27 98.37 96.00
    (0x2254_b2cc_ad04_52d9_8802_55c2_2d4b_0d05, 0.75), // 6331: 99.89 99.75 99.18 98.10
    (0x23d1_88c8_10ad_5ad3_a549_63d8_0731_e7e6, 0.5), // 4412: 99.98 99.89 98.84 96.28
    (0x25c4_d4d1_03fa_5333_be46_86e0_57f4_05d5, 0.75), // 2164: 99.95 99.86 99.54 98.71
    (0x25e4_0505_ee65_520d_accf_ec7b_ce62_68c9, 0.5), // 7552: 99.64 99.13 97.79 95.62
    (0x25e4_c8f8_2311_5e1f_953e_c5ec_ab40_1e74, 0.5), // 551: 100.00 99.27 96.91 80.40
    (0x266e_e460_76ab_55da_a332_ba9d_a8e2_5653, 0.5), // 2460: 99.80 99.27 98.21 87.76
    (0x26d7_e4ad_fd8d_5056_9bab_2bca_ec4e_f04f, 0.75), // 348: 100.00 100.00 99.43 97.99
    (0x2745_2377_5b27_59aa_94a6_db2f_d35d_c215, 0.5), // 551: 99.82 99.46 98.73 97.82
    (0x2763_ed71_d015_5f35_9a7b_f867_a16f_c308, 0.5), // 23946: 99.82 99.44 98.03 96.14
    (0x2ad0_c6bf_81d4_5958_9fe2_f2fe_1a24_bc36, 1.0), // 1919: 100.00 100.00 100.00 100.00
    (0x2adf_bcb0_3e23_55ab_8b6c_0030_aece_4140, 0.5), // 4366: 99.82 99.11 96.04 91.91
    (0x2b4c_66da_6c1f_5ae7_b8e9_1924_8932_a66c, 0.5), // 4593: 99.91 99.56 98.37 95.93
    (0x2be6_5d35_8f17_561b_be3c_13a4_c617_2b4f, 0.5), // 1599: 99.87 99.69 98.62 97.81
    (0x2c6a_beef_fd3f_5598_ab6a_7c72_678a_d279, 0.5), // 485: 99.38 99.18 97.32 96.29
    (0x334d_fc9f_ce8e_5c71_a76d_8ed6_12b0_602b, 0.5), // 1291: 99.85 99.38 98.92 97.75
    (0x342c_ce85_696a_500a_bce2_602c_b9b2_0b48, 0.75), // 1139: 100.00 99.47 99.03 97.54
    (0x35ff_b984_091c_5b64_a2a9_b2cd_0294_c3f2, 0.5), // 2626: 99.92 99.62 98.36 96.31
    (0x38d9_95e6_8031_5b06_8d9c_be99_8087_05ec, 1.0), // 365: 100.00 100.00 100.00 99.73
    (0x3a97_0123_240d_5d56_8734_1db8_400a_fa0e, 0.5), // 8020: 99.80 99.43 98.62 97.42
    (0x3b4e_bf81_4de6_5ddc_93a4_162f_71bb_4065, 0.5), // 3377: 99.85 99.05 97.19 94.85
    (0x3ec9_9a3a_ef15_501b_97cc_ada0_95c1_aa01, 0.75), // 1994: 99.85 99.70 99.40 99.00
    (0x3fd2_ab5d_1d2a_566a_948c_9906_a523_c060, 0.5), // 13085: 99.70 99.14 96.94 91.69
    (0x4086_0b13_5922_58d0_ae2b_88c2_2b13_03a0, 1.0), // 1085: 100.00 100.00 99.72 99.54
    (0x483b_4069_7d18_5be0_ac92_ddea_532a_6831, 0.5), // 426: 100.00 100.00 98.83 97.18
    (0x488c_b756_5f8d_555b_b465_513e_2581_8ffe, 0.5), // 3302: 99.82 99.18 97.18 91.55
    (0x4a64_cf90_f4c4_5f14_b54f_a091_4b74_d3e0, 0.75), // 3095: 99.94 99.71 99.22 97.51
    (0x4ca6_044b_1150_512d_a136_21a4_53c1_d04e, 0.5), // 877: 99.54 99.54 98.29 97.38
    (0x4d54_6011_7e43_57a5_8854_1664_5ae5_03f5, 0.5), // 7140: 99.66 99.22 97.76 95.84
    (0x4d8c_5bf3_9349_5d5f_88f4_b028_ef75_a9c8, 1.0), // 653: 100.00 100.00 100.00 99.85
    (0x4e6c_3550_d8ab_546b_95e1_eb96_a2bc_fc51, 0.5), // 4123: 99.73 99.42 98.71 97.96
    (0x4fdd_641d_f88f_5991_97b9_e03e_35f5_6cdf, 0.5), // 825: 99.88 99.03 96.36 93.33
    (0x5032_9fe2_9c76_59a4_8b1b_d5b8_3238_103e, 0.75), // 505: 100.00 99.80 99.01 98.42
    (0x513a_1940_e64c_55d0_8f70_7dd0_4ffd_9773, 0.5), // 4460: 99.89 99.53 98.81 97.22
    (0x523a_06e5_e763_5bdc_a6bf_724c_1c74_1e06, 0.5), // 5071: 99.80 99.61 98.64 97.10
    (0x526a_9ce8_dd4b_5fce_8545_1cc6_6c52_7909, 0.75), // 2217: 99.86 99.59 99.32 98.69
    (0x5336_1c19_6f2b_5cf6_87eb_7b3c_448f_2c60, 0.75), // 599: 99.83 99.50 99.17 98.83
    (0x53b3_62fa_5b15_5351_aed6_11ad_8391_6a4b, 0.5), // 11478: 99.74 99.40 98.42 96.91
    (0x5401_85d7_b9c5_54d7_ab8d_87f2_294c_28e6, 0.75), // 1737: 99.88 99.60 99.37 98.10
    (0x5570_ae79_6a43_535c_b1f3_3c6a_9b89_675a, 0.5), // 10994: 99.71 99.31 98.23 96.66
    (0x55b7_19b2_8c7d_53f9_84ce_7603_837c_8d6a, 0.75), // 7089: 99.75 99.51 99.20 98.32
    (0x57e9_f246_75e4_50d6_8202_604f_b4df_fd2f, 0.75), // 31745: 99.87 99.63 99.16 98.35
    (0x5a74_f883_c993_5017_9081_b212_de1f_d0a8, 0.75), // 1011: 100.00 100.00 99.11 93.57
    (0x5b77_909e_353f_5774_a6e3_0e38_dd8a_43c9, 0.5), // 6924: 99.74 99.15 97.59 93.01
    (0x5ceb_4f86_5140_567f_892f_885d_f1d8_8cd0, 0.5), // 1170: 99.74 99.32 93.25 83.93
    (0x5ec7_b8b2_0a05_5a42_b7eb_9d3e_c86e_31bf, 0.5), // 1262: 99.92 99.37 97.86 96.20
    (0x5f24_f91f_8a5b_5d1e_84bd_e2f4_04d2_bc33, 0.5), // 8015: 99.81 99.53 98.71 97.77
    (0x6042_91f8_5b53_52a5_b15c_cac2_0699_8da1, 0.5), // 2229: 99.91 99.33 98.30 97.44
    (0x60c3_39cf_008e_57d0_822f_a82f_d947_2955, 0.75), // 1091: 100.00 100.00 99.08 97.98
    (0x629f_49fc_af1a_5dad_93a6_79f9_42f1_1e9a, 1.0), // 569: 100.00 100.00 100.00 100.00
    (0x63a5_2758_90cf_58d3_852e_66e4_ed1e_2e60, 0.5), // 1701: 99.71 99.41 98.53 96.36
    (0x645c_26e0_cdbe_577e_aaaf_0799_d88a_9b02, 0.75), // 4025: 99.98 99.63 99.20 93.76
    (0x65ab_1a25_33c2_560a_add9_0e5d_0b1d_f90d, 0.5), // 2655: 99.66 99.28 98.00 94.65
    (0x65f1_324a_4500_5287_a2cc_4222_5150_39ae, 0.5), // 9817: 99.80 99.33 97.87 94.73
    (0x6627_c335_f4e8_54d5_b55f_95ed_1c4b_247d, 0.5), // 1468: 100.00 99.59 98.91 98.02
    (0x6645_4de3_42c7_5f23_bbaf_aeea_4b53_1208, 1.0), // 5195: 99.98 99.94 99.81 99.58
    (0x67b0_5bb4_f09e_5c11_9e1e_a975_1c16_1480, 0.5), // 24701: 99.74 99.44 98.79 97.69
    (0x681c_a670_a9ad_5ebc_ab8c_0782_b46c_32e9, 0.5), // 17545: 99.49 99.09 98.39 97.33
    (0x692a_1f14_6202_5e42_8fe5_68e4_5ed9_c8d6, 0.5), // 7331: 99.92 99.56 98.12 95.57
    (0x6aa7_b283_ba02_5150_b51d_5338_8691_1b9e, 0.5), // 605: 99.83 99.34 98.35 97.52
    (0x6be7_35ba_85cb_5298_8bbb_99cc_3c33_c81e, 1.0), // 321: 100.00 100.00 100.00 100.00
    (0x6e37_2b81_0caf_59ae_97da_da90_1096_aa70, 1.0), // 461: 100.00 100.00 100.00 99.57
    (0x721f_88d0_0c13_54f2_8dd0_d4e2_d87a_ffd4, 0.5), // 4928: 99.96 99.84 97.32 93.67
    (0x7492_337c_8de2_5f46_b082_4f4b_c9e9_abbd, 0.5), // 5453: 99.85 99.49 98.94 98.35
    (0x7493_13ad_e9ee_5fd7_9a57_a013_94f7_1b53, 0.5), // 309: 100.00 99.35 97.73 94.17
    (0x74e4_4531_cfb6_55d8_bb9c_83a3_844f_ccc9, 1.0), // 1566: 99.87 99.81 99.55 99.04
    (0x7541_b79e_f793_5aea_97af_a36a_9afd_70d4, 0.5), // 694: 99.86 99.42 98.56 97.12
    (0x788f_1837_bcd7_58ef_aa07_bd03_6237_4253, 0.5), // 16462: 99.81 99.45 98.64 97.18
    (0x7b62_89c8_64f8_5c12_90e2_4bca_095c_9471, 0.5), // 23234: 99.82 99.51 98.76 97.69
    (0x7d19_a717_f662_5bc9_a82e_4f75_a957_5e84, 0.75), // 10391: 99.87 99.67 99.34 98.55
    (0x7fad_789a_411d_5d2c_8f81_bbea_f029_521e, 0.5), // 10663: 99.69 99.26 98.02 96.02
    (0x80fc_f2d0_6288_52d3_96ea_08d6_050c_eb16, 1.0), // 963: 100.00 99.79 99.69 99.38
    (0x8180_e18f_bf26_52ba_b977_9538_b1ff_6dfc, 0.5), // 7470: 99.71 99.44 98.81 97.52
    (0x83cd_a050_c849_5548_b75d_186b_c27e_2cca, 0.5), // 3686: 99.59 99.10 97.64 95.88
    (0x853a_fe42_601a_5110_a655_b15d_764d_9732, 0.5), // 17712: 99.85 99.57 98.52 96.61
    (0x865b_3626_b83c_54c4_9a78_767d_dd7f_94b7, 0.75), // 7449: 99.81 99.61 99.13 97.91
    (0x86ab_8c1c_ac2a_5756_9b26_1277_52cd_2c15, 0.75), // 5690: 99.82 99.67 99.21 98.58
    (0x87e5_3c5b_3f01_599b_9304_e7da_07a5_1c2a, 1.0), // 476: 100.00 100.00 100.00 99.79
    (0x889a_1f90_6486_5a3c_b8f6_9cf2_a817_0531, 0.5), // 8537: 99.74 99.16 98.42 97.36
    (0x88bf_8b6b_9a36_5994_9bbb_c8e4_55d9_1ab5, 0.5), // 1958: 99.69 99.39 98.26 96.78
    (0x8c36_6c7d_486e_5c8c_81d2_21ee_d1c6_0302, 0.5), // 3648: 99.95 99.64 97.31 94.24
    (0x9295_4f5a_3364_55a2_a602_6900_ef33_0c0f, 0.5), // 349: 99.71 99.43 97.42 95.70
    (0x9363_6847_1f2d_589b_af1f_d118_3bb7_16a9, 0.5), // 9658: 99.78 99.16 97.71 96.21
    (0x9382_c626_96bf_50f0_8697_afce_8112_4840, 0.5), // 2488: 99.88 99.12 96.06 91.44
    (0x93b4_2ce5_5239_5464_8769_9fbb_254d_f54c, 1.0), // 957: 99.90 99.79 99.69 99.16
    (0x95d0_d2fb_15c9_555e_b312_9603_7530_2236, 0.75), // 6134: 99.97 99.74 99.30 98.60
    (0x964d_9071_01f9_5097_8cfc_83bb_c0c1_5e7d, 1.0), // 2193: 100.00 99.91 99.68 99.50
    (0x986c_fae8_aef2_56f3_8b1b_cde3_28f0_9d62, 0.5), // 4772: 99.94 99.50 98.26 95.66
    (0x986e_f20b_9f56_5b7d_a1d5_0438_fe15_148c, 0.5), // 6837: 99.80 99.27 97.43 95.99
    (0x9ab0_425e_7e95_530f_a78a_f5d0_66b2_c2a3, 0.5), // 12227: 99.80 99.28 97.36 93.64
    (0x9b64_5d3d_5804_50bc_a37e_3fe6_f134_05d4, 1.0), // 927: 100.00 100.00 99.89 99.24
    (0x9c47_99db_06de_5e84_bcb3_074b_13d6_5c8f, 0.75), // 3198: 99.81 99.62 99.22 98.37
    (0x9c8f_2139_35a5_5deb_9533_9b72_3456_5811, 0.75), // 517: 100.00 99.81 99.61 98.26
    (0x9cdc_9dfe_a35f_575f_adc0_fca2_f7f0_d29b, 0.5), // 461: 100.00 99.35 98.26 94.79
    (0xa2a8_50c9_049f_58e7_9c24_0e0c_0b9b_8c52, 0.5), // 8390: 99.79 99.27 97.74 93.86
    (0xa4d7_9c5b_dd74_5714_84ec_7aa8_f0cf_d3ea, 0.75), // 545: 100.00 100.00 99.08 98.53
    (0xa735_cd5d_f339_5102_84fb_e431_272c_31b9, 1.0), // 695: 100.00 100.00 100.00 99.28
    (0xa755_4997_bade_5992_b821_af03_c9df_ede3, 0.75), // 13710: 99.94 99.75 99.31 98.16
    (0xa8c7_c532_c30d_5340_8cd8_87a5_b58a_db1d, 0.75), // 3662: 99.78 99.62 99.13 98.20
    (0xa997_6819_c689_5535_9955_da1a_eebd_1102, 0.5), // 1966: 99.85 99.14 97.10 93.90
    (0xab1f_73ab_97cf_5dac_bcfb_31cd_8ee3_a290, 1.0), // 325: 100.00 100.00 99.69 99.08
    (0xab93_c9f7_bbe1_5299_a92a_3ea4_04a9_1280, 0.5), // 4390: 99.98 99.66 96.90 92.35
    (0xac1b_a460_b4d7_53a3_ad65_2ca0_cde8_5624, 0.5), // 43540: 99.83 99.40 98.09 96.03
    (0xae59_ca25_b5a3_5235_b515_67a7_deec_c53d, 0.75), // 302: 99.67 99.67 99.34 98.34
    (0xb140_e8e6_fc39_5e4e_8e76_d9ea_5dc7_cee2, 0.5), // 690: 99.86 99.13 98.12 96.81
    (0xb143_4c48_28d5_5bd9_a25a_ad95_797d_bfbd, 0.75), // 357: 100.00 100.00 99.44 97.76
    (0xb20c_ae01_2f4f_51de_afd8_1d9b_5f82_99a5, 0.5), // 1770: 99.94 99.38 98.59 95.76
    (0xb38b_7231_066d_5b4f_9fe4_f82c_43ee_fb08, 0.5), // 18645: 99.85 99.43 98.66 97.25
    (0xb3f6_6a3b_f20c_572e_9abe_2be9_4b27_2715, 0.5), // 310: 99.35 99.35 98.71 97.42
    (0xb5bd_bf1d_5868_59f9_857e_cb58_a49a_6f5b, 0.75), // 2913: 99.97 99.83 99.52 98.90
    (0xb5e2_f315_264b_532f_9321_f038_bded_1636, 0.75), // 361: 99.72 99.72 99.17 98.34
    (0xb713_a341_3c1c_58d8_bd22_e8a9_de64_186f, 0.5), // 2661: 99.66 99.14 98.16 95.34
    (0xb88f_c485_c38d_5ab2_b9a1_4b02_2ef1_135d, 0.5), // 479: 99.37 99.16 96.87 93.95
    (0xb8ad_52ae_d8d5_5212_81a3_7528_dedf_dc71, 0.5), // 431: 99.77 99.07 97.68 96.52
    (0xb904_84f8_b430_5ad9_bcf2_bb18_fc0c_49a1, 0.5), // 1559: 99.74 99.29 98.33 96.60
    (0xb9b4_53d8_6772_5b8f_b47b_6e83_4909_84a1, 0.5), // 848: 100.00 99.76 98.94 96.70
    (0xb9db_022a_1ec8_5ad7_b6af_ca8e_2eb8_dad6, 0.5), // 31515: 99.82 99.20 98.04 96.04
    (0xba7c_4ea1_0eee_5bfd_96b8_c880_b51b_86ec, 0.5), // 2774: 99.42 99.13 98.31 96.61
    (0xbc50_a93e_08b1_5cb4_9624_3c34_a353_c045, 0.5), // 6961: 99.51 99.11 98.65 97.62
    (0xbc89_bc24_dc9a_50cf_81f8_0993_f308_286f, 0.5), // 1475: 100.00 99.66 97.56 93.76
    (0xbd09_315e_5d43_523c_873d_c5d3_b1ca_a5f6, 0.5), // 576: 100.00 99.65 98.61 95.31
    (0xbe06_a034_90f1_5f40_9efc_0320_8339_fe10, 0.5), // 914: 99.89 99.23 97.70 95.95
    (0xbee7_cf47_2c8a_5522_a989_b1d0_ae2a_2f0b, 0.5), // 3118: 99.94 99.49 98.72 97.43
    (0xbfb2_bdfe_6fdf_5729_9e08_f485_aa65_1ed9, 0.5), // 5177: 99.73 99.23 96.12 89.07
    (0xc1ba_1a88_3b82_5e90_bdba_6843_ff5b_1ded, 1.0), // 1772: 99.89 99.72 99.49 99.21
    (0xc22c_c66d_3299_52d4_9ddf_4179_17c0_1d4c, 0.5), // 1541: 99.94 99.55 98.64 96.24
    (0xc472_3fe6_a81a_55f5_86ef_ee58_30f1_7652, 1.0), // 306: 100.00 99.35 99.02 99.02
    (0xc50e_b4e1_d907_5f23_b8bb_57fe_5288_8a6f, 0.5), // 14871: 99.74 99.30 97.91 95.23
    (0xc6be_82c1_e16b_5c3f_beb9_51c8_d4b5_b4b8, 0.5), // 338: 99.70 99.41 98.22 95.86
    (0xc8fc_315e_0204_5167_a5d1_6116_455d_2a3d, 0.75), // 13951: 99.88 99.65 99.18 98.38
    (0xcd8a_183f_25cb_5546_9270_3825_0de1_4728, 0.5), // 560: 100.00 99.64 96.07 92.50
    (0xce16_9b86_04d9_553c_85ca_3078_db35_2181, 0.75), // 414: 100.00 100.00 99.28 98.79
    (0xd06f_9ffc_033b_54d3_afbc_dd7d_d54f_2cf1, 0.5), // 3844: 99.48 99.01 97.92 96.36
    (0xd07d_5479_838c_5e8b_a43b_1070_988f_32cb, 0.5), // 13794: 99.92 99.34 98.08 95.39
    (0xd24c_25de_77a6_5e60_9b52_28ae_a530_6dd2, 0.5), // 1285: 99.38 99.07 98.21 97.43
    (0xd63b_dffa_99f0_5064_94a3_56b7_8dcb_4ca2, 0.5), // 15713: 99.88 99.17 97.75 94.77
    (0xd778_59e7_d624_5bfe_96f4_1886_b042_5c3c, 0.5), // 957: 100.00 100.00 98.96 97.28
    (0xd7dd_3d6c_cd07_5062_9c27_3cd2_d725_5080, 0.5), // 43935: 99.66 99.17 98.09 96.01
    (0xd863_46a3_99d5_5aa5_94d1_5f6e_5a8d_4a17, 0.5), // 24141: 99.72 99.21 98.07 96.25
    (0xda06_b7a2_7c29_5115_8635_8fc1_aa46_433a, 0.5), // 4357: 99.91 99.59 98.58 97.22
    (0xdd9e_268d_4643_5eb4_8171_a1ec_4f88_8259, 0.5), // 2085: 99.81 99.42 98.80 97.99
    (0xde37_3454_7b6c_548f_92a0_3a7a_b29e_8ca6, 0.5), // 10333: 99.79 99.26 98.30 96.93
    (0xde6a_5f32_f18a_5eca_b61e_23bb_4f3f_88ce, 0.75), // 486: 100.00 100.00 99.59 97.94
    (0xdf56_69de_3e64_52ea_9a9a_ec15_e51d_85ac, 1.0), // 1843: 100.00 100.00 99.95 99.84
    (0xdf87_8db4_9151_5caf_8b37_37ae_67e2_a928, 0.5), // 6232: 99.73 99.17 97.83 94.69
    (0xe06d_1bb7_311f_5acb_9857_cc20_464c_e4df, 0.5), // 34173: 99.68 99.15 97.56 94.87
    (0xe153_a9da_132f_5122_8730_08c6_9fbe_5cf9, 0.5), // 445: 99.55 99.10 96.63 93.93
    (0xe221_e8d3_3c61_5e54_af92_c67b_f7b0_9456, 0.5), // 1055: 99.81 99.34 98.67 98.01
    (0xe240_7084_83ef_51d5_a172_1848_0d96_94f9, 0.5), // 11252: 99.73 99.05 95.56 87.27
    (0xe309_c965_cc29_5bfa_96aa_dbb7_aaa5_d599, 0.5), // 2790: 99.82 99.68 98.46 95.91
    (0xe553_0c72_a7df_5e5b_a866_e258_1f31_b36f, 1.0), // 583: 99.83 99.49 99.31 99.14
    (0xe6f5_0bc6_e9d4_5010_84df_b84a_3db0_f43f, 0.5), // 952: 100.00 99.79 97.69 94.64
    (0xe781_c9ff_82fd_538c_b0e7_bacb_81cf_9975, 0.75), // 995: 100.00 99.80 99.50 98.59
    (0xe798_09dc_1edc_5888_9737_6fdf_a537_4ee0, 0.75), // 3793: 99.89 99.58 99.02 98.37
    (0xe938_644f_d1eb_5cda_8df5_7cbc_67aa_db26, 0.5), // 1682: 99.82 99.64 98.99 97.98
    (0xeb4a_7aed_b627_55af_9479_4eb5_e1f6_f7ef, 0.75), // 3234: 100.00 99.94 99.29 98.55
    (0xed93_41fe_a0f9_5b23_ae21_5481_a5f9_0c07, 0.5), // 548: 100.00 99.64 98.18 92.70
    (0xee2b_e2f2_7155_5b34_8d77_77ad_cebf_491d, 0.5), // 6201: 99.84 99.29 97.98 96.03
    (0xef8b_4068_771c_5b10_9c61_bf31_e848_7f2f, 1.0), // 501: 100.00 100.00 99.80 99.60
    (0xf780_0689_456a_5d5f_9a64_d117_4da0_b803, 0.75), // 6619: 99.91 99.65 99.08 98.16
    (0xfcde_df22_2688_500c_b1f5_24ab_8b0d_3c8e, 1.0), // 672: 100.00 100.00 100.00 100.00
    (0xfdbd_0eb8_73e9_56fc_bfa3_2362_bf27_78ae, 0.5), // 2832: 99.61 99.05 98.06 96.12
    (0xff3e_23b0_ae8c_5f5b_b8dd_0129_511a_e5b6, 0.5), // 112374: 99.86 99.49 98.03 95.46
];

/// The measured body radius of the mob kind of creature slice asset `asset`, m; `None` for a
/// kind of the default size.
pub fn mob_body_radius_m(asset: &[u8; ASSET_LEN]) -> Option<f32> {
    let asset = u128::from_be_bytes(*asset);
    MOB_BODY_RADII
        .binary_search_by_key(&asset, |(kind, _)| *kind)
        .ok()
        .map(|found| MOB_BODY_RADII[found].1)
}

/// The measured numbers of an expedition's run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpeditionRun {
    /// `timeToBeat`, seconds.
    pub time_to_beat_s: u64,
    /// The delay of the next task after the end, ms; `None`: no task follows (Amrine, whose four
    /// runs end at its last task but one).
    pub victory_delay_ms: Option<u64>,
    /// The points of a mutated run's normal kill.
    pub kill_points: u64,
    /// The normal kills of a mutated run that score; the last sets the kill bonus.
    pub kills_for_bonus: u64,
    /// The points of a gathered resource node, `pointsPerGatherable`; 0 for a script that counts
    /// none.
    pub gatherable_points: u64,
}

/// The points of a Tempest's Heart normal kill in a mutated run (Observed: +20 at each scoring
/// `f963dc0c` step of runs 20 and 34).
const TEMPEST_KILL_POINTS: u64 = 20;
/// Tempest's Heart's normal kills that score (Observed: the 100th set `6974d92c`, run 20
/// 8181.399 s; the 101st to 117th scored 0).
const TEMPEST_KILLS_FOR_BONUS: u64 = 100;

/// Amrine Excavation.
pub const AMRINE_EXCAVATION_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 1_200,
    victory_delay_ms: None,
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: no value change in 4 runs (the script keeps no score).
    gatherable_points: 0,
};

/// The Starstone Barrows.
pub const STARSTONE_BARROWS_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_400,
    victory_delay_ms: Some(1_020),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: no rise in runs 3 and 30 (19 and 36 node gathers).
    gatherable_points: 0,
};

/// The Depths.
pub const DEPTHS_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_400,
    victory_delay_ms: Some(4_950),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +400 a gather (runs 4, 31, 45).
    gatherable_points: 400,
};

/// Dynasty Shipyard.
pub const DYNASTY_SHIPYARD_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_400,
    victory_delay_ms: Some(7_020),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +350 a gather (runs 6, 39).
    gatherable_points: 350,
};

/// Garden of Genesis.
pub const GARDEN_OF_GENESIS_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 1_800,
    victory_delay_ms: Some(5_020),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +400 a gather (runs 7, 32, 41).
    gatherable_points: 400,
};

/// Lazarus Instrumentality.
pub const LAZARUS_INSTRUMENTALITY_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_100,
    victory_delay_ms: Some(9_000),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +400 a gather (runs 8, 33, 42).
    gatherable_points: 400,
};

/// Barnacles and Black Powder.
pub const BARNACLES_AND_BLACK_POWDER_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_700,
    victory_delay_ms: Some(9_510),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +350 a gather (run 13).
    gatherable_points: 350,
};

/// Empyrean Forge.
pub const EMPYREAN_FORGE_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_400,
    victory_delay_ms: Some(5_030),
    // Observed: +24 a kill, the 85th kill's bonus, the 86th to 97th 0 (run 16).
    kill_points: 24,
    kills_for_bonus: 85,
    // Observed: +400 a gather (runs 17, 26).
    gatherable_points: 400,
};

/// Tempest's Heart.
pub const TEMPESTS_HEART_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 3_600,
    victory_delay_ms: Some(1_030),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +225 a gather (runs 12, 34, 37).
    gatherable_points: 225,
};

/// The Ennead.
pub const ENNEAD_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 3_300,
    victory_delay_ms: Some(4_970),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +400 a gather (run 27).
    gatherable_points: 400,
};

/// Savage Divide.
pub const SAVAGE_DIVIDE_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_700,
    victory_delay_ms: Some(1_540),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +350 a gather (runs 18, 36).
    gatherable_points: 350,
};

/// Glacial Tarn.
pub const GLACIAL_TARN_RUN: ExpeditionRun = ExpeditionRun {
    time_to_beat_s: 2_400,
    victory_delay_ms: Some(1_530),
    kill_points: TEMPEST_KILL_POINTS,
    kills_for_bonus: TEMPEST_KILLS_FOR_BONUS,
    // Observed: +400 a gather (run 19).
    gatherable_points: 400,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_creature_s_body_stays_its_measured_time_else_the_default() {
        assert!(
            CORPSE_MS.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "sorted"
        );
        assert_eq!(
            corpse_ms("slices/characters/corrupted_sailor_1h_club.dynamicslice"),
            7053
        );
        assert_eq!(
            corpse_ms("slices/characters/corrupted_sailor_2h_axe.dynamicslice"),
            6049
        );
        assert_eq!(
            corpse_ms("slices/characters/unknown.dynamicslice"),
            DEFAULT_CORPSE_MS
        );
    }

    #[test]
    fn a_wide_mob_kind_has_its_measured_radius_and_no_other_kind_has_one() {
        assert!(
            MOB_BODY_RADII.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "sorted"
        );
        let (kind, radius) = MOB_BODY_RADII[0];
        assert_eq!(mob_body_radius_m(&kind.to_be_bytes()), Some(radius));
        assert_eq!(mob_body_radius_m(&[0; ASSET_LEN]), None);
    }
}
