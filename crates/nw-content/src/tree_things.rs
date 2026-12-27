// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things that a tree of the game makes (`ExecuteSpawn`), that are no creature and that no
//! spell casts: the vent manager of the corrupted naga of Tempest's Heart, its vents and the point
//! its core comes out at. The sim runs one as a spell area of the mob whose tree made it, so each
//! has a spell row here. The ids of the rows are ours: the slices have no spell component, so no
//! client gets them. the sands of Imhotep have a row of the game.
//!
//! Observed (recording 1029, three fights): one manager stands for a whole fight; a vent stands
//! 6.57 s and the point 6.0 s. the doom manager of Horus (962) had one id and one place for the
//! whole fight, and 0.4 to 1.1 s after each end of his outro four dooms came. the sands of Imhotep
//! (658) walked 5 to 14 m in 3 to 15 s. the homing shots of the angry earth naga (972, 1012, 868 and
//! 955, 14 of them) walk too, and the poison trail behind each has the shot as its caster. the sleep
//! clouds of the broodmother come out of her shots (121 cards in 981, 999 and 1018): they walk at
//! 1.76 m/s and stand 20.0 s.

use std::sync::LazyLock;

use crate::generated::SpellData;
use crate::town_props::ASSET_ID_LEN;

/// the side of the manager and of the vents
const FRIENDS: &str = "Friend";

/// a thing that a tree makes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeThing {
    /// the asset of its slice, as the tree names it
    pub asset: [u8; ASSET_ID_LEN],
    /// the id of its row in [`tree_thing_rows`]
    pub spell: &'static str,
    /// its slice
    pub slice: &'static str,
    /// it has a tree of its own
    pub thinks: bool,
    /// its tree walks it
    pub walks: bool,
}

/// the things
pub const TREE_THINGS: [TreeThing; 9] = [
    TreeThing {
        asset: 0x0d77_97ca_d7aa_5e21_b5bc_911d_fca1_a842_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_VentManager",
        slice: "slices/characters/spellslices/naga_corrupted/naga_corrupted_ventmanager.dynamicslice",
        thinks: true,
        walks: false,
    },
    TreeThing {
        asset: 0x7095_254e_7ee4_529d_9ac8_c4ac_ddba_997e_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CorruptionVent",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corruptionvent.dynamicslice",
        thinks: false,
        walks: false,
    },
    TreeThing {
        asset: 0xad67_ea4d_fad4_597d_909c_6b25_f037_ee7a_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CoreSpawnPoint",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corespawnpoint.dynamicslice",
        thinks: false,
        walks: false,
    },
    TreeThing {
        asset: 0xe50d_7112_87f6_5997_a97d_b206_da12_964a_u128.to_be_bytes(),
        spell: "Tree_AnubianGuardian_Horus_DoomManager",
        slice: "slices/characters/spellslices/anubiangoliaths/anubianguardian_horus_doommanager.dynamicslice",
        thinks: true,
        walks: false,
    },
    TreeThing {
        asset: 0xcfca_8d28_eec0_59d8_b398_d8b8_2a21_4c21_u128.to_be_bytes(),
        spell: "Tree_SulfurElemental_Swarm",
        slice: SULFUR_SWARM,
        thinks: true,
        walks: true,
    },
    TreeThing {
        asset: 0x7a79_c9ce_3929_5251_9c7a_d3f9_ddaa_ce97_u128.to_be_bytes(),
        spell: "Tree_Naga_AngryEarth_Homing",
        slice: "slices/characters/simple/naga_angryearth_homing_projectile.dynamicslice",
        thinks: true,
        walks: true,
    },
    TreeThing {
        asset: 0x0411_e358_b751_592b_b6d8_10a6_40c2_e2da_u128.to_be_bytes(),
        spell: "Tree_Naga_AngryEarth_WorldBoss_Homing",
        slice: "slices/characters/worldboss/angryearthnaga/naga_angryearth_worldboss_homing_projectile.dynamicslice",
        thinks: true,
        walks: true,
    },
    TreeThing {
        asset: 0x7aa4_29ef_570f_535f_bca0_e336_1aab_1a05_u128.to_be_bytes(),
        spell: "Tree_Hercyne_Broodmother_SleepCloud",
        slice: "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_sleepcloud.dynamicslice",
        thinks: true,
        walks: true,
    },
    TreeThing {
        asset: 0xc2f1_dfc9_bbce_5448_9763_b08d_693e_5045_u128.to_be_bytes(),
        spell: "AI_Imhotep_Sands_Of_Fury",
        slice: "slices/characters/spellslices/imhotep/ai_imhotep_sands_of_fury.dynamicslice",
        thinks: true,
        walks: true,
    },
];

/// the cloud of the sulfur elemental
const SULFUR_SWARM: &str =
    "slices/characters/spellslices/sulfur_elemental_entity_swarm.dynamicslice";

/// the thing of slice asset `asset`
pub fn tree_thing(asset: &[u8; ASSET_ID_LEN]) -> Option<&'static TreeThing> {
    TREE_THINGS.iter().find(|thing| thing.asset == *asset)
}

/// whether `path` is the slice of a thing
pub fn is_tree_thing_slice(path: &str) -> bool {
    TREE_THINGS.iter().any(|thing| thing.slice == path)
}

/// whether a clip or a tree brings `path` as a thing, and not as a creature
pub fn comes_as_a_thing(path: &str) -> bool {
    is_brought_thing(path) || is_tree_thing_slice(path)
}

/// the spell row of each thing that has none in the game, in the order of [`TREE_THINGS`].
///
/// The vent gives `AI_Naga_Corrupted_Active_Vent` to each AI within 50 m while it stands (its
/// `Apply_StatusEffect_To_Naga`), and its damage volume is in its slice. The managers have no time of
/// their own. the numbers of the swarm are those of its slice, and so is the time of the homing
/// shots (`Destroy_Delay`, 10.0 s) and of the sleep cloud (20.0 s). the cloud has its effects in the
/// areas of its slice.
///
/// # Panics
///
/// When a row above does not fit [`SpellData`]: the rows are part of the program.
pub fn tree_thing_rows() -> &'static [SpellData] {
    static ROWS: LazyLock<Vec<SpellData>> = LazyLock::new(|| {
        let [
            manager,
            vent,
            point,
            dooms,
            swarm,
            homing,
            world_boss_homing,
            sleep_cloud,
            _,
        ] = TREE_THINGS;
        let prefab = |thing: TreeThing| {
            let path = thing.slice.strip_prefix("slices/");
            path.and_then(|path| path.strip_suffix(".dynamicslice"))
        };
        let rows = serde_json::json!([
            {
                "spell_id": manager.spell,
                "spell_prefab_path": prefab(manager),
                "end_on_caster_death": true,
            },
            {
                "spell_id": vent.spell,
                "spell_prefab_path": prefab(vent),
                "end_on_caster_death": true,
                "duration": 6_570,
                "radius": 50.0,
                "target_types": FRIENDS,
                "status_effects": "AI_Naga_Corrupted_Active_Vent",
                "clear_on_exit": "TRUE",
                "clear_on_end": true,
            },
            {
                "spell_id": point.spell,
                "spell_prefab_path": prefab(point),
                "end_on_caster_death": true,
                "duration": 6_000,
            },
            {
                "spell_id": dooms.spell,
                "spell_prefab_path": prefab(dooms),
                "end_on_caster_death": true,
            },
            {
                "spell_id": swarm.spell,
                "spell_prefab_path": prefab(swarm),
                "end_on_caster_death": true,
                "duration": 15_000,
                "radius": 1.0,
                "target_types": "Enemy",
                "status_effects": "AI_SulfurElemental_SulfurSwarm",
                "clear_on_exit": "TRUE",
                "clear_on_end": true,
            },
            {
                "spell_id": homing.spell,
                "spell_prefab_path": prefab(homing),
                "end_on_caster_death": true,
                "duration": 10_000,
            },
            {
                "spell_id": world_boss_homing.spell,
                "spell_prefab_path": prefab(world_boss_homing),
                "end_on_caster_death": true,
                "duration": 10_000,
            },
            {
                "spell_id": sleep_cloud.spell,
                "spell_prefab_path": prefab(sleep_cloud),
                "end_on_caster_death": true,
                "duration": 20_000,
            },
        ]);
        serde_json::from_value(rows).expect("the rows of the tree things fit SpellData")
    });
    &ROWS
}

/// what a move, a shot, a spell or a tree of a boss brings. a thing runs by the deeds of its own
/// slice ([`crate::slice_signals`]), and so does all that it brings. a creature is none of them: it
/// comes as a mob, by its clip or by its shot ([`LANDING_CREATURES`]).
///
/// Observed (retail cards):
/// - the sandworm (968): 32 acid spews, 10 short and 28 long pools of a bite, 5 times 8 spawners of
///   her scorpions and one master of her targets in each last phase.
/// - Commander Loth (889, 909, 939 and 990): 35 weak points of the third kind. the first and the
///   fourth came in no recording; they stand in the same moves.
/// - Fulgoris (548 and 1006): an unstable tissue 0 ms after its shot landed, her active ones, and
///   those of the catacombs.
/// - the restless priest (893, 943 and 950): his mines come out 60 to 68 ms after their spawner and
///   outlive it.
/// - the fire champion: 1,223 pictures of his fireball where it hit, each 2.0 s.
/// - Isabella: 868 mounds where her shattering ball landed, each 1.5 s.
/// - the slices that a `SpawnSlice` clip names and that are no creature, as the blast of the
///   sandworm's emerge (968, 13.5 s into the move). a slice that nothing of its own takes away
///   again stays out. the homing shots of the naga walk, so they are among [`TREE_THINGS`].
/// - what more the shots name where they land: the ice blast, Morgaine's pool and the worm pellet.
/// - the mines of the acolytes, the tombstone of the cryptkeeper, the pylons of Isabella and the
///   spawners of the gorilla have a tree of their own. of 140 mines some went with full health,
///   two at one time: a mine blows up by itself when a player comes near.
/// - what a shot names as what comes of its hit: 413 pools of the barbs of the broodmother (10.0 s),
///   219 fields of Yonas (8.0 s), 215 puddles of the blight fiends (10.0 s), 97 of the explosive
///   arrows (20.0 s). each ends by its slice, also when the archer died up to 16 s before. some go
///   with their shot, its stuck time and 1.0 s after the hit: 154 poison clouds of the arrows
///   (3.0 s), 129 of the crossbow bolts (2.0 s) and 80 splashes of the leviathan (1.25 and 1.7 s).
pub const BROUGHT_THINGS: [&str; 140] = [
    "slices/arenas/events/sandworm/phase1/sandworm_arenaencounter_acid_spew.dynamicslice",
    "slices/arenas/events/sandworm/phase2/sandworm_arenaencounter_devour_areadenial_short.dynamicslice",
    "slices/arenas/events/sandworm/phase2/sandworm_arenaencounter_submerge_chomp.dynamicslice",
    "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_wormpellet_projectile_targets_rapid_master.dynamicslice",
    "slices/arenas/events/sandworm/pointspawner_1wp_angryearth_scorpion_sandworm.dynamicslice",
    "slices/characters/spellslices/ice_torso_boss_weakpoint.dynamicslice",
    "slices/characters/spellslices/seasons/season_04/ice_torso_boss_weakpoint_3.dynamicslice",
    "slices/characters/spellslices/seasons/season_04/ice_torso_boss_weakpoint_4.dynamicslice",
    "slices/characters/spellslices/fulgoris_active_tissue.dynamicslice",
    "slices/characters/spellslices/fulgoris_unstable_tissue.dynamicslice",
    "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_active_tissue.dynamicslice",
    "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_unstable_tissue.dynamicslice",
    "slices/characters/spellslices/corrupted_priest_doom_mine_spawner_1.dynamicslice",
    "slices/characters/spellslices/corrupted_priest_doom_mine_spawner_2.dynamicslice",
    "slices/characters/spellslices/corrupted_priest_doom_mine_spawner_3.dynamicslice",
    "slices/characters/spellslices/corrupted_priest_doom_mine_spawner_4.dynamicslice",
    "slices/characters/spellslices/corrupted_priest_doom_mine_spawner_5.dynamicslice",
    "slices/characters/bt/test_corruption_mound.dynamicslice",
    "slices/characters/spellslices/evilknight_firechampion/evil_knight_fire_champion_fireball_impact.dynamicslice",
    "slices/characters/worldboss/firechampion/evil_knight_fire_champion_worldboss_fireball_impact.dynamicslice",
    "slices/characters/spellslices/seasons/season_04/ice_torso_boss_ice_attack_aoe.dynamicslice",
    "slices/characters/soultrial/morgaine/ai_morgaine_poison_pool.dynamicslice",
    "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_wormpellet.dynamicslice",
    "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_emerge_explosion_aoe.dynamicslice",
    "slices/characters/auras/shaman_healing_aura.dynamicslice",
    "slices/characters/bt/corruptionmound_bear.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_backflowerintro.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_endclear.dynamicslice",
    "slices/characters/spellslices/admiralbrute/admiralbrute_blackpowder_area.dynamicslice",
    "slices/characters/spellslices/ai_medusa_deathclear.dynamicslice",
    "slices/characters/spellslices/ai_swamp_soldier_aoe.dynamicslice",
    "slices/characters/spellslices/anubianguardian_horus_aoeteleport_leavebehind.dynamicslice",
    "slices/characters/spellslices/invasion_priest_shield.dynamicslice",
    "slices/characters/spellslices/mammoth/ai_mammoth_tectonic_stomp_vfx.dynamicslice",
    "slices/characters/spellslices/naga_fire/firenaga_projection_intro.dynamicslice",
    "slices/characters/spellslices/twin_jesters/twinjesters_ai_destroyinterludeclones.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_blackpowder_area.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_cannon_leap.dynamicslice",
    "slices/characters/worldboss/mammoth_firstlight/wb_mammoth_fl_mahantaram_tectonic_stomp_vfx.dynamicslice",
    "slices/encounters/msq/ai_adiana_phaseorbs.dynamicslice",
    "slices/test/vfx/vfx_veg_bend_2m.dynamicslice",
    "slices/test/vfx/vfx_veg_bend_pullin_01.dynamicslice",
    "slices/test/vfx/vfx_veg_push_2m.dynamicslice",
    "slices/characters/auras/mage_arcane_shield.dynamicslice",
    "slices/characters/corruption_mine.dynamicslice",
    "slices/characters/cryptkeeper_tombstone_minion.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_elementalspawner_fire.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_elementalspawner_ice.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_elementalspawner_lightning.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_elementalspawner_nature.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_riftio_fire.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_riftio_ice.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_riftio_lightning.dynamicslice",
    "slices/characters/expeditions/firstlight/gorilla_boss_riftio_nature.dynamicslice",
    "slices/characters/expeditions/firstlight/mammoth_earth_root.dynamicslice",
    "slices/characters/expeditions/isleofnight/jester_encounter/twinjesters_originalprankster.dynamicslice",
    "slices/characters/expeditions/shattermtn/isabella_corruption_storm_pylon.dynamicslice",
    "slices/characters/expeditions/shattermtn/isabella_corruption_storm_pylon_02.dynamicslice",
    "slices/characters/expeditions/shattermtn/isabella_corruption_storm_pylon_03.dynamicslice",
    "slices/characters/icedragon_frozenspawner.dynamicslice",
    "slices/characters/icedragon_frozenspawner_v2.dynamicslice",
    "slices/characters/namedcharacters/medusa_gaze_blocker.dynamicslice",
    "slices/characters/spellslices/anubiangoliaths/ai_horus_boss_divinedoom.dynamicslice",
    "slices/characters/spellslices/anubiangoliaths/horus_teleport_outro.dynamicslice",
    "slices/characters/spellslices/dryad_earthspikespawner_1.dynamicslice",
    "slices/characters/spellslices/dryad_earthspikespawner_2a.dynamicslice",
    "slices/characters/spellslices/dryad_earthspikespawner_3a.dynamicslice",
    "slices/characters/spellslices/dryad_earthspikespawner_4.dynamicslice",
    "slices/characters/spellslices/dryad_earthspikespawner_5.dynamicslice",
    "slices/characters/spellslices/flamekeeper_boss/ai_evil_knight_flamekeeper_raging_flame_entities_var_1.dynamicslice",
    "slices/characters/spellslices/flamekeeper_boss/flamekeeper_raging_flame_entities_var_3.dynamicslice",
    "slices/characters/spellslices/flamekeeper_boss/flamekeeper_raging_flame_entities_var_4.dynamicslice",
    "slices/characters/spellslices/flamekeeper_boss/flamekeeper_raging_flame_entities_var_5.dynamicslice",
    "slices/characters/spellslices/flamekeeper_boss/flamekeeper_raging_flame_entities_var_6.dynamicslice",
    "slices/characters/spellslices/mammoth/open_world_mammoth_earth_root.dynamicslice",
    "slices/characters/spellslices/mammoth/open_world_mammoth_earth_root_02.dynamicslice",
    "slices/characters/spellslices/mammoth/open_world_mammoth_earth_root_03.dynamicslice",
    "slices/characters/spellslices/mammoth/open_world_mammoth_earth_root_04.dynamicslice",
    "slices/characters/spellslices/naga_ancientguardian_pool_despawn.dynamicslice",
    "slices/characters/spellslices/torso_boss_arcane_orb.dynamicslice",
    "slices/characters/spellslices/torso_boss_arcane_slap_shockwave.dynamicslice",
    "slices/characters/sprigganshield.dynamicslice",
    "slices/characters/springstag_spawnblessedwater.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_blackpowder_barreldeathfire.dynamicslice",
    "slices/characters/worldboss/wingedisabella/winged_isabella_worldboss_corruption_storm_pylon.dynamicslice",
    "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/palatine_deathtotem.dynamicslice",
    "slices/dungeon/raid_monarchbluff/encounter3_thorpe/ion_lost_thorpe_souldominion2.dynamicslice",
    "slices/encounters/msq/ai_ww_medea_jewelio.dynamicslice",
    "slices/test/vfx/vfx_veg_bend_5m.dynamicslice",
    "slices/characters/spellslices/wereraven_wave_pushback.dynamicslice",
    "slices/characters/bt/blightfiendvomit_puddle.dynamicslice",
    "slices/characters/catacombsboss/flamekeeper/catacombs_flamekeeper_boss_fireball_explosion.dynamicslice",
    "slices/characters/catacombsboss/nagacorrupted/catacombs_naga_corrupted_explosive_arrow.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_barb_aoe.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_hatch.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_hatch_02.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_hatch_03.dynamicslice",
    "slices/characters/spellslices/ai_adiana_charged_ranged_damage_02.dynamicslice",
    "slices/characters/spellslices/ai_adiana_phase2_eruptionshot.dynamicslice",
    "slices/characters/spellslices/ai_medusa_poison_pool.dynamicslice",
    "slices/characters/spellslices/ai_yonas_ranged_aoe.dynamicslice",
    "slices/characters/spellslices/anubianguardian_archer_immolationdodge_explosions.dynamicslice",
    "slices/characters/spellslices/anubianguardian_horus_snipe_aoe_explosion.dynamicslice",
    "slices/characters/spellslices/anubianguardian_horus_spearshot_impact.dynamicslice",
    "slices/characters/spellslices/anubianscarab/anubian_lotus_scarab_solarblast_impact.dynamicslice",
    "slices/characters/spellslices/corrupted_firstmate_anchor_projectile_impact.dynamicslice",
    "slices/characters/spellslices/corrupted_leviathan/ichor_splash_proj_impact.dynamicslice",
    "slices/characters/spellslices/crassus_signifer_blobpuddle.dynamicslice",
    "slices/characters/spellslices/dryad_tendril_poison_pool.dynamicslice",
    "slices/characters/spellslices/gorilla/gorilla_boss_blackhole_explosion.dynamicslice",
    "slices/characters/spellslices/human/evil_knight_mine.dynamicslice",
    "slices/characters/spellslices/legion_signifer_blobpuddle.dynamicslice",
    "slices/characters/spellslices/mammoth/ai_mammoth_lob_aftermath.dynamicslice",
    "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_explosive_arrow.dynamicslice",
    "slices/characters/spellslices/sandworm/sandworm_acid_ball_acid_pool.dynamicslice",
    "slices/characters/spellslices/scorpion_slinger_venomspray_puddle.dynamicslice",
    "slices/characters/spellslices/scorpion_venomspray_puddle.dynamicslice",
    "slices/characters/spellslices/seasons/season_01_spriggan/season_01_spriggan_event_poison_pool.dynamicslice",
    "slices/characters/spellslices/siren_lightning_spear_planted.dynamicslice",
    "slices/characters/spellslices/sulfur_elemental_entity_vomitpuddle.dynamicslice",
    "slices/characters/spellslices/upyrgrunt_necrophlegm_impact.dynamicslice",
    "slices/characters/spellslices/werewolf_lord_darkness_effect.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_cannon_ball_explosion.dynamicslice",
    "slices/characters/worldboss/lotusscarab/anubian_lotus_scarab_worldboss_solarblast_impact.dynamicslice",
    "slices/items/weapons/admiral_brute_cannon_ball_explosion.dynamicslice",
    "slices/items/weapons/ai/ai_anubianguardian_brute_fist_impact.dynamicslice",
    "slices/items/weapons/ai/ai_icy_arrow_aoe.dynamicslice",
    "slices/items/weapons/ai/explosive_arrow_aoe.dynamicslice",
    "slices/items/weapons/drowned_miner_bomb_explosion_aoe_breakout.dynamicslice",
    "slices/items/weapons/drowned_miner_disease_area.dynamicslice",
    "slices/items/weapons/drowned_miner_molotov_area.dynamicslice",
    "slices/items/weapons/drowned_miner_molotov_area_playeronlytarget.dynamicslice",
    "slices/items/weapons/undead_officer_anchor_impact.dynamicslice",
    "slices/items/weapons/undead_officer_anchor_projectile_slam.dynamicslice",
    "slices/vfx/dust_explosion_01.dynamicslice",
    "slices/characters/bt/poison_cloud.dynamicslice",
    "slices/characters/spellslices/swamp_fiend_self_destruct.dynamicslice",
    "slices/characters/trialboss/avarice/swamp_fiend_self_destruct_v2.dynamicslice",
    "slices/dunephantom_poisoncloud.dynamicslice",
    "slices/items/weapons/ai/ai_swamp_archer_trap.dynamicslice",
];

/// the creatures that a shot brings where it lands: the pedestals of the empress's pearls, the fiend
/// of the swamp beast's egg, the void balls of the mammoths, the powder barrels of the admiral, the
/// avalanchers, the eggs of the broodmother, the bones that bring adds and the missile of Echidna.
///
/// Observed (retail cards):
/// - 4 pedestals came with the start of the empress's second phase and one more with each pearl that
///   landed, 18 in 6 throws.
/// - 163 missiles stood 8.7 s, 84 eggs 12.8 to 14.6 s, 38 barrels 5.2 s, 7 void balls, 8 bones and 25
///   avalanchers. the one of the shivers comes with the death of a dryad (725), not with a shot, and
///   has the tree of the others.
pub const LANDING_CREATURES: [&str; 20] = [
    "slices/characters/dynasty_empress_solo_pearl_pedestal.dynamicslice",
    "slices/characters/trialboss/avarice/unstable_swamp_fiend_avarice.dynamicslice",
    "slices/characters/dynasty_empress_pearl_pedestal.dynamicslice",
    "slices/characters/worldboss/dynastyempress/dynasty_empress_world_pearl_pedestal.dynamicslice",
    "slices/characters/spellslices/mammoth/mammoth_void_ball_normal_dg_firstlight_01.dynamicslice",
    "slices/characters/spellslices/mammoth/mammoth_void_ball_empowered_dg_firstlight_01.dynamicslice",
    "slices/characters/worldboss/mammoth_firstlight/wb_mammoth_fl_mahantaram_focus_void_ball.dynamicslice",
    "slices/characters/worldboss/mammoth_firstlight/wb_mammoth_fl_mahantaram_focus_void_ball_empowered.dynamicslice",
    "slices/characters/spellslices/admiralbrute/admiralbrute_blackpowder_destructable.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_blackpowder_destructable.dynamicslice",
    "slices/characters/avalancher_yeti.dynamicslice",
    "slices/characters/avalancher_frostgrip.dynamicslice",
    "slices/characters/avalancher_shivers.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_egg.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_egg_02.dynamicslice",
    "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_hercyne_egg_03.dynamicslice",
    "slices/characters/spellslices/ancientguardian_heavyboss_bonethrow_spawner.dynamicslice",
    "slices/characters/catacombsboss/ancientguardianheavy/catacombs_ancientguardianheavy_boss_bonethrow_spawner.dynamicslice",
    "slices/characters/catacombsboss/ancientguardianheavy/catacombs_ancientguardianheavy_boss_bonethrow_spawner_noadds.dynamicslice",
    "slices/characters/spellslices/hercyne_echidna/echidna_missile.dynamicslice",
];

/// the creatures of an area spawner clip that our own code already brings, so their clips bring
/// none: the shadows of the adiana trial (on the timer of its script)
pub const SPAWNED_BY_CODE: [&str; 2] = [
    "slices/encounters/msq/ai_fl_adiana_shadow.dynamicslice",
    "slices/encounters/msq/ai_fl_adiana_shadow_phase2.dynamicslice",
];

/// whether `path` is one of [`BROUGHT_THINGS`]
pub fn is_brought_thing(path: &str) -> bool {
    BROUGHT_THINGS.contains(&path)
}

/// whether a shot can bring `path` where it lands: a thing or one of [`LANDING_CREATURES`]
pub fn comes_of_a_shot(path: &str) -> bool {
    comes_as_a_thing(path) || LANDING_CREATURES.contains(&path)
}

/// a tagged place that a tree of the game looks for and that no slice of the client holds
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedMark {
    /// the folder of its level
    pub level: &'static str,
    /// its networked tag
    pub tag: &'static str,
    /// where it is, m
    pub at: [f32; 3],
}

/// the places.
///
/// Observed:
/// - the manager of the corrupted naga comes out at `VentManager`, and its card stood at this very
///   place in each of the three fights of recording 1029
/// - the bog monster runs to `ArenaPosition` and grows his roots there. in recordings 868, 955 and
///   972 he ended five runs from all sides round this place, and no slice of the game names a thing
///   with the tag; the height is that of his encounter
pub const PLACED_MARKS: [PlacedMark; 2] = [
    PlacedMark {
        level: "nw_dungeon_shattermtn_00",
        tag: "VentManager",
        at: [668.0373, 689.387_27, 143.467],
    },
    PlacedMark {
        level: "nw_dungeon_edengrove_00",
        tag: "ArenaPosition",
        at: [804.95, 1_300.29, 173.17],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    /// retail (868 at 1792948893396, 955 at 1793384632856, 1793384748349 and 1793384799414, 972 at
    /// 1782066915909): where the bog monster stood as his roots came; his run ends within 0.2 m
    #[test]
    fn the_bog_monster_ends_his_runs_at_his_mark() {
        const ENDS: [[f32; 2]; 5] = [
            [804.99, 1_300.45],
            [805.04, 1_300.15],
            [804.87, 1_300.38],
            [804.95, 1_300.44],
            [804.90, 1_300.40],
        ];
        const ARRIVES_M: f32 = 0.2;
        let mut marks = PLACED_MARKS.iter();
        let mark = marks.find(|mark| mark.tag == "ArenaPosition");
        let [x, y, _] = mark.expect("his mark").at;
        for [end_x, end_y] in ENDS {
            let off_m = (end_x - x).hypot(end_y - y);
            assert!(off_m <= ARRIVES_M, "{off_m}");
        }
    }

    #[test]
    fn each_thing_has_its_row() {
        let rows = tree_thing_rows();
        let (ours, of_game) = TREE_THINGS.split_at(rows.len());
        assert!(
            of_game
                .iter()
                .all(|thing| thing.spell == "AI_Imhotep_Sands_Of_Fury")
        );
        for (thing, row) in ours.iter().zip(rows) {
            assert_eq!(row.spell_id, thing.spell);
            let prefab = row.spell_prefab_path.as_deref().expect("a prefab");
            assert_eq!(format!("slices/{prefab}.dynamicslice"), thing.slice);
            assert_eq!(tree_thing(&thing.asset), Some(thing));
            assert!(comes_as_a_thing(thing.slice) && !is_brought_thing(thing.slice));
        }
        assert_eq!(tree_thing(&[0; ASSET_ID_LEN]), None);
    }

    /// retail: 968 (the blast of the emerge) and 30 cards of the shaman's aura
    #[test]
    fn what_a_clip_names_and_is_no_creature_is_brought() {
        for path in [
            "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_emerge_explosion_aoe.dynamicslice",
            "slices/characters/auras/shaman_healing_aura.dynamicslice",
        ] {
            assert!(is_brought_thing(path), "{path}");
            assert!(comes_of_a_shot(path), "{path}");
        }
        let still = "slices/characters/simple/naga_angryearth_homing_projectile.dynamicslice";
        assert!(!is_brought_thing(still));
        // a creature is a mob, not a thing
        for creature in LANDING_CREATURES {
            assert!(!is_brought_thing(creature), "{creature}");
            assert!(comes_of_a_shot(creature), "{creature}");
        }
    }
}
