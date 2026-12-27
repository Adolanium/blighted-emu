// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things that a tree of the game makes (`ExecuteSpawn`), that are no creature and that no
//! spell casts: the vent manager of the corrupted naga of Tempest's Heart, its vents and the point
//! its core comes out at. The sim runs one as a spell area of the mob whose tree made it, so each
//! has a spell row here. The ids of the rows are ours: the slices have no spell component, so no
//! client gets them.
//!
//! Observed (recording 1029, three fights): one manager stands for a whole fight; a vent stands
//! 6.57 s and the point 6.0 s.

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
}

/// the things
pub const TREE_THINGS: [TreeThing; 3] = [
    TreeThing {
        asset: 0x0d77_97ca_d7aa_5e21_b5bc_911d_fca1_a842_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_VentManager",
        slice: "slices/characters/spellslices/naga_corrupted/naga_corrupted_ventmanager.dynamicslice",
        thinks: true,
    },
    TreeThing {
        asset: 0x7095_254e_7ee4_529d_9ac8_c4ac_ddba_997e_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CorruptionVent",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corruptionvent.dynamicslice",
        thinks: false,
    },
    TreeThing {
        asset: 0xad67_ea4d_fad4_597d_909c_6b25_f037_ee7a_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CoreSpawnPoint",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corespawnpoint.dynamicslice",
        thinks: false,
    },
];

/// the thing of slice asset `asset`
pub fn tree_thing(asset: &[u8; ASSET_ID_LEN]) -> Option<&'static TreeThing> {
    TREE_THINGS.iter().find(|thing| thing.asset == *asset)
}

/// whether `path` is the slice of a thing
pub fn is_tree_thing_slice(path: &str) -> bool {
    TREE_THINGS.iter().any(|thing| thing.slice == path)
}

/// the spell row of each thing, in the order of [`TREE_THINGS`].
///
/// The vent gives `AI_Naga_Corrupted_Active_Vent` to each AI within 50 m while it stands (its
/// `Apply_StatusEffect_To_Naga`), and its damage volume is in its slice. The manager has no time of
/// its own.
pub fn tree_thing_rows() -> &'static [SpellData] {
    static ROWS: LazyLock<Vec<SpellData>> = LazyLock::new(|| {
        let [manager, vent, point] = TREE_THINGS;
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
        ]);
        serde_json::from_value(rows).unwrap_or_default()
    });
    &ROWS
}

/// what a move, a shot, a spell or a tree of a boss brings. a thing runs by the deeds of its own
/// slice ([`crate::slice_signals`]), and so does all that it brings; a creature that a shot brings
/// is a mob like any summon.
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
///   sandworm's emerge (968, 13.5 s into the move). the two homing projectiles stay out: nothing
///   moves them here. a slice that nothing of its own takes away again stays out too;
/// - the creatures that such a clip brings to a numbered place, that retail showed and that no
///   tree, script or table brings, as the wolves of a call.
/// - what more the shots name where they land: the pedestal of the empress's pearl and the fiend
///   of the swamp beast's egg (creatures), the ice blast, Morgaine's pool and the worm pellet.
pub const BROUGHT_THINGS: [&str; 64] = [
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
    "slices/characters/dynasty_empress_solo_pearl_pedestal.dynamicslice",
    "slices/characters/trialboss/avarice/unstable_swamp_fiend_avarice.dynamicslice",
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
    "slices/characters/spellslices/sulfur_elemental_entity_swarm.dynamicslice",
    "slices/characters/spellslices/twin_jesters/twinjesters_ai_destroyinterludeclones.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_blackpowder_area.dynamicslice",
    "slices/characters/worldboss/admiralbrute/admiral_brute_worldboss_cannon_leap.dynamicslice",
    "slices/characters/worldboss/mammoth_firstlight/wb_mammoth_fl_mahantaram_tectonic_stomp_vfx.dynamicslice",
    "slices/encounters/msq/ai_adiana_phaseorbs.dynamicslice",
    "slices/test/vfx/vfx_veg_bend_2m.dynamicslice",
    "slices/test/vfx/vfx_veg_bend_pullin_01.dynamicslice",
    "slices/test/vfx/vfx_veg_push_2m.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_sandworm_fred.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_sandworm_ted.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_tiny_sandworm_001.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_slinger_sandworm.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angry_earth_-_sand_elemental_shaman_sandworm.dynamicslice",
    "slices/arenas/events/sandworm/base_-_angryearth_-_sandelemental_soldier_sandworm.dynamicslice",
    "slices/characters/brother_umberto_caster.dynamicslice",
    "slices/characters/brother_umberto_caster_p3.dynamicslice",
    "slices/characters/brother_umberto_melee.dynamicslice",
    "slices/characters/brother_umberto_melee_p3.dynamicslice",
    "slices/characters/brother_umberto_ranged.dynamicslice",
    "slices/characters/brother_umberto_ranged_p3.dynamicslice",
    "slices/characters/expeditions/isleofnight/jester_encounter/lost_twinjester_autodelivered_surprise.dynamicslice",
    "slices/characters/spellslices/isabella_phase2_corruption_fissure.dynamicslice",
    "slices/characters/swamp_dryad_archer_upyr_minion.dynamicslice",
    "slices/characters/trials/seraphim/trial_quest_seraphim_minion_cleric.dynamicslice",
    "slices/characters/wolf_minion.dynamicslice",
    "slices/characters/worldboss/wingedisabella/winged_isabella_worldboss_corruption_fissure.dynamicslice",
];

/// whether `path` is one of [`BROUGHT_THINGS`]
pub fn is_brought_thing(path: &str) -> bool {
    BROUGHT_THINGS.contains(&path)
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
        assert_eq!(rows.len(), TREE_THINGS.len());
        for (thing, row) in TREE_THINGS.iter().zip(rows) {
            assert_eq!(row.spell_id, thing.spell);
            let prefab = row.spell_prefab_path.as_deref().expect("a prefab");
            assert_eq!(format!("slices/{prefab}.dynamicslice"), thing.slice);
            assert_eq!(tree_thing(&thing.asset), Some(thing));
            assert!(is_tree_thing_slice(thing.slice));
        }
        assert_eq!(tree_thing(&[0; ASSET_ID_LEN]), None);
    }

    /// retail: 968 (the blast of the emerge) and 30 cards of the shaman's aura
    #[test]
    fn what_a_clip_names_and_is_no_creature_is_brought() {
        for path in [
            "slices/arenas/events/sandworm/phase3/sandworm_arenaencounter_emerge_explosion_aoe.dynamicslice",
            "slices/characters/auras/shaman_healing_aura.dynamicslice",
            "slices/characters/dynasty_empress_solo_pearl_pedestal.dynamicslice",
            "slices/characters/wolf_minion.dynamicslice",
        ] {
            assert!(is_brought_thing(path), "{path}");
        }
        let still = "slices/characters/simple/naga_angryearth_homing_projectile.dynamicslice";
        assert!(!is_brought_thing(still));
    }
}
