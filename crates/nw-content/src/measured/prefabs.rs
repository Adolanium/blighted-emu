// SPDX-License-Identifier: AGPL-3.0-or-later
//! What retail shows of creature slices that the player's install does not say: which slice an
//! `Server.pak` behaviour tree summons, which slices are objects, the sides that an area gives the
//! creatures in it, the boss markers and the slice that shows a vitals row most.
//!
//! Each row names a slice (lower case pak path) of the client's paks; `content-tool mob-prefabs`
//! makes the members of its prefab from that slice and fails when the paks do not hold it. The
//! number beside a row is its retail spawn cards (build 25810808).

/// The slices that the behaviour tree of a creature slice spawns (caster, summoned slice); the
/// summoned mob has the `MinionVitalsId` row of its caster. The trees are in no client file.
///
/// Observed: the three `ExecuteSpawn` nodes of `SummonMinions` in the tree
/// `ancientguardian_mage_combatbehavior` name `skeleton_ancient_mage_minion`, and retail showed
/// that slice with the minion rows of levels 36, 42, 58, 61 and 62 (14, 41, 200, 25 and 8 cards).
/// The same tree of the miniboss mage names another slice, which the install links itself.
pub const TREE_SUMMONS: &[(&str, &str)] = &[
    (
        "slices/characters/ancientguardian_mage.dynamicslice",
        "slices/characters/skeleton_ancient_mage_minion.dynamicslice",
    ),
    (
        "slices/characters/ancientguardian_mage_hard.dynamicslice",
        "slices/characters/skeleton_ancient_mage_minion.dynamicslice",
    ),
];

/// The standing slices that have a damage receiver and are objects all the same; sorted.
///
/// Observed: retail showed each of them and none was ever hurt. They are the ice bridges of a
/// boss, hazards, traps and boss attack objects.
pub const MEASURED_OBJECTS: &[&str] = &[
    // 61
    "slices/arenas/events/sandworm/phase1/sandworm_arenaencounter_acid_spew.dynamicslice",
    // 56
    "slices/arenas/events/sandworm/phase2/sandworm_arenaencounter_devour_areadenial.dynamicslice",
    // 20
    "slices/arenas/events/sandworm/phase2/sandworm_arenaencounter_devour_areadenial_short.dynamicslice",
    // 535
    "slices/catacombs/gameplay/roomgameplay/hazard/ambienthazard/dg_enc_catacombs_hazard_ambient_flamethrower_impact.dynamicslice",
    // 240
    "slices/catacombs/gameplay/roomgameplay/hazard/ambienthazard/dg_enc_catacombs_hazard_falling_debris_random.dynamicslice",
    // 248
    "slices/catacombs/gameplay/roomgameplay/hazard/ambienthazard/dg_enc_catacombs_hazard_poison_pool_exploding_mushroom.dynamicslice",
    // 79
    "slices/characters/cannon_minion_isabella_dynastyshipyard.dynamicslice",
    // 57
    "slices/characters/ice_torso_boss_bridge.dynamicslice",
    // 60
    "slices/characters/ice_torso_boss_bridge_lost.dynamicslice",
    // 59
    "slices/characters/ice_torso_boss_bridge_wildlife.dynamicslice",
    // 264
    "slices/characters/spellslices/acolyte_corruption_mine_spell.dynamicslice",
    // 88
    "slices/characters/spellslices/human/evil_knight_mine.dynamicslice",
    // 59
    "slices/characters/spellslices/ice_torso_boss_bridge_angryearth.dynamicslice",
    // 13
    "slices/characters/spellslices/siren_lightning_spear_planted.dynamicslice",
    // 18
    "slices/characters/trials/dracula/trial_quest_dracula_arcane_shield.dynamicslice",
    // 157
    "slices/items/weapons/ai/ai_swamp_archer_trap.dynamicslice",
    // 42
    "slices/items/weapons/trap_bear.dynamicslice",
    // 263
    "slices/structures/siege/trap/trap_fire.dynamicslice",
    // 14
    "slices/worldevents/brimstonesands/sandwormbreach/projectiles/sandworm_breachevent_acidball_launcher_burst_nogather.dynamicslice",
    // 14
    "slices/worldevents/brimstonesands/sandwormbreach/projectiles/sandworm_breachevent_acidball_launcher_rapidfire_nogather.dynamicslice",
    // 3
    "slices/worldevents/cutlasskeys/encounters/worldevent_gimmick_10a_q1_smokeburst.dynamicslice",
    // 42
    "slices/worldevents/cutlasskeys/ghostshipattack/cannonball/ghostshipattack_cannonball_launcher_rapidfire.dynamicslice",
    // 481
    "slices/worldevents/firstlight/gimmicks/gimmick_secretspore_01.dynamicslice",
];

/// Whether the standing slice `slice` (lower case) is one of [`MEASURED_OBJECTS`].
pub fn is_measured_object(slice: &str) -> bool {
    MEASURED_OBJECTS.binary_search(&slice).is_ok()
}

/// The sides that an area gives the creatures in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredSide {
    /// A boss and its helpers: friend of the boss group, enemy of the player group.
    Boss,
    /// A helper of the players: friend of the player group, enemy of the boss group.
    PlayerAlly,
    /// A creature that team 1 of an Outpost Rush summoned; the server writes the pair of the
    /// team over it.
    TeamOne,
}

/// The CRC-32 of the group name `BossGroup`.
const BOSS_GROUP: u32 = 0x6683_099a;
/// The CRC-32 of the group name `PlayerGroup`.
const PLAYER_GROUP: u32 = 0x92ff_64ed;
/// The kind of an own group and of an enemy group.
const OWN: u32 = 3;
const ENEMY: u32 = 4;
/// The kind of the own team of an Outpost Rush.
const OWN_TEAM: u32 = 0;

impl MeasuredSide {
    /// The temporary affiliations of the side: each group id and its kind.
    pub const fn affiliations(self) -> [(u32, u32); 2] {
        match self {
            Self::Boss => [(BOSS_GROUP, OWN), (PLAYER_GROUP, ENEMY)],
            Self::PlayerAlly => [(BOSS_GROUP, ENEMY), (PLAYER_GROUP, OWN)],
            Self::TeamOne => [(0, ENEMY), (1, OWN_TEAM)],
        }
    }
}

/// The side of a creature slice that names none itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SliceSide {
    /// The slice.
    pub slice: &'static str,
    /// The only vitals row of the slice that has it; `None` for every row.
    pub vitals: Option<&'static str>,
    /// The side.
    pub side: MeasuredSide,
}

impl SliceSide {
    const fn new(slice: &'static str, side: MeasuredSide) -> Self {
        Self {
            slice,
            vitals: None,
            side,
        }
    }

    const fn of_row(slice: &'static str, vitals: &'static str, side: MeasuredSide) -> Self {
        Self {
            slice,
            vitals: Some(vitals),
            side,
        }
    }
}

/// The creature slices whose side comes from the area they stand in, sorted by slice.
///
/// Observed: the first card of each has the side, and its slice names none. The boss areas of the
/// level scripts hold the volumes that give it (`AreaTemporaryAffiliationComponent`). A slice with
/// a vitals row here also spawns outside such an area, with other rows and without a side.
pub const MEASURED_SIDES: &[SliceSide] = &[
    // 21
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_intro_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_sandworm_fred.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_sandworm_ted.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 69
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_small_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_impaler_tiny_sandworm_001.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 34
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_desert_scorpion_slinger_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 26
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angry_earth_-_sand_elemental_shaman_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 21
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angryearth_-_sandelemental_heavy_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/arenas/events/sandworm/base_-_angryearth_-_sandelemental_soldier_sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 16
    SliceSide::new(
        "slices/characters/ancientguardian_heavy_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_1h_sword_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_archer_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_club_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_crawler_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/catacombsboss/ancientguardianheavy/catacombs_skeleton_mage_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 40
    SliceSide::new(
        "slices/characters/catacombsboss/dryadsiren/catacombs_dryad_siren_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 43
    SliceSide::new(
        "slices/characters/catacombsboss/dryadsiren/catacombs_dryad_siren_boss_tornado.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 20
    SliceSide::new(
        "slices/characters/catacombsboss/flamekeeper/catacombs_flamekeeper_boss_kindling_lizard.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_swarm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 12
    SliceSide::new(
        "slices/characters/catacombsboss/fulgoris/catacombs_fulgoris_unstablefiend.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss_elemental_fire.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss_elemental_ice.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss_elemental_lightning.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss_elemental_nature.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/catacombsboss/soulharvester/catacombs_soulharvester_boss_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 20
    SliceSide::new(
        "slices/characters/catacombsnolos/catacombs_lost_feral_ghoul_nolos.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/characters/corrupted_dynasty_warrior_empress.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 15
    SliceSide::new(
        "slices/characters/corrupted_tiger_boss_joven.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 23
    SliceSide::new(
        "slices/characters/damned_cultist_priest_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 12
    SliceSide::new(
        "slices/characters/damned_grunt_dynastyshipyard_isabella_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 12
    SliceSide::new(
        "slices/characters/damned_rifleman_dynastyshipyard_isabella_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/dryad_siren.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 23
    SliceSide::new(
        "slices/characters/dynasty_empress_pearl_pedestal.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 45
    SliceSide::new(
        "slices/characters/dynasty_empress_pearl_pedestal_caster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 18
    SliceSide::new(
        "slices/characters/dynasty_empress_solo_pearl_pedestal.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 18
    SliceSide::new(
        "slices/characters/dynasty_empress_solo_pearl_pedestal_phase2.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 20
    SliceSide::new(
        "slices/characters/evil_knight_flamegrunt.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/evil_knight_flamegrunt_reforged.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/evil_knight_flamekeeper_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 52
    SliceSide::new(
        "slices/characters/evil_knight_heavy_commanderloth_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 18
    SliceSide::new(
        "slices/characters/expeditions/brimstonesands/corrupted_legion_legionnaire_noshield_male_crassus_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/expeditions/brimstonesands/corrupted_legion_legionnaire_standard_male_crassus_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/brimstonesands/corruptedlegion_cyclops_crassus_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_berserker_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_bomber_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_grenadier_molotov_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_navigator_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 9
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_sailor_1h_club_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_sailor_1h_sword_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/cutlasskeys/undead_shaman_admiral.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/firstlight/gorilla_boss_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 15
    SliceSide::new(
        "slices/characters/expeditions/firstlight/gorilla_boss_elemental_fire.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/firstlight/gorilla_boss_elemental_ice2.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/characters/expeditions/firstlight/gorilla_boss_elemental_lightning2.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 9
    SliceSide::new(
        "slices/characters/expeditions/firstlight/gorilla_boss_elemental_nature2.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_boar_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 56
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 55
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_flower.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 158
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_flower_ceiling.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 61
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother_ooze.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_corvid_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 13
    SliceSide::of_row(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_elephant_broodmother.dynamicslice",
        "Hercyne_Elephant_Broodmother",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_gorilla_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 17
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_rat_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_reindeer_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_wolf_broodmother.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_heiress_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_palatineguard_archer_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_palatineguard_halberd_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_palatineguard_shield_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_palatineguard_sword_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_shadow_clones/lost_twin_jesters_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/ion_lost_thorpe_relic_start.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 31
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_bloodbeast_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_brute_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 199
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_feral_ghoul_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 16
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_ghastlyhatchet_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_ghastlyvillager_shovel_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 19
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_undead_cryptkeeper_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/ion_lost_undead_naga_encounter.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 81
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/jester_encounter/lost_twinjester_autodelivered_surprise.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_1halberd.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_2jester.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_3dahut.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_4shield.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_5archer.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_bosssoul_6swordsman.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_thorpe.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_thorpe_minionmanager.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 23
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_thorpe_relic.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 56
    SliceSide::new(
        "slices/characters/expeditions/isleofnight/lost_thorpe_relic_spearbearerexists.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 77
    SliceSide::new(
        "slices/characters/expeditions/shattermtn/isabella_basilica_phase1/damned_cultist_isabella_lair_basilica_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 14
    SliceSide::new(
        "slices/characters/expeditions/shattermtn/isabella_lair_phase2_meteorcaster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 26
    SliceSide::new(
        "slices/characters/hercyne_corvid_alpha_pounce.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 22
    SliceSide::new(
        "slices/characters/hercyne_corvid_typhonminion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 56
    SliceSide::new(
        "slices/characters/hercyne_echidna.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 80
    SliceSide::new(
        "slices/characters/hercyne_spider_typhonminion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 38
    SliceSide::new(
        "slices/characters/hercyne_typhon.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 27
    SliceSide::new(
        "slices/characters/hercyne_wolf_typhonminion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 42
    SliceSide::new(
        "slices/characters/ice_torso_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 17
    SliceSide::new(
        "slices/characters/icegolem.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 13
    SliceSide::new(
        "slices/characters/isabella_lair_basilica_phase0.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 20
    SliceSide::new(
        "slices/characters/isabella_lair_basilica_phase1.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/naga_corrupted.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 25
    SliceSide::new(
        "slices/characters/naga_fire.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 47
    SliceSide::new(
        "slices/characters/outpostrush/or_bear.dynamicslice",
        MeasuredSide::TeamOne,
    ),
    // 26
    SliceSide::new(
        "slices/characters/outpostrush/or_corrupted_brute.dynamicslice",
        MeasuredSide::TeamOne,
    ),
    // 2
    SliceSide::new(
        "slices/characters/outpostrush/or_ghost.dynamicslice",
        MeasuredSide::TeamOne,
    ),
    // 39
    SliceSide::of_row(
        "slices/characters/priest_lesser_damned_hound.dynamicslice",
        "Priest_Lesser_DamnedHound_RestlessShores",
        MeasuredSide::Boss,
    ),
    // 12
    SliceSide::new(
        "slices/characters/risen_brute_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/sand_elemental_questboss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/sand_elemental_shaman_questbossminion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/sand_elemental_soldier_questbossminion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/sandworm.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 16
    SliceSide::new(
        "slices/characters/season_04_mordred_ai.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 21
    SliceSide::new(
        "slices/characters/seasons/season_02/season_02_flamekeeper_boss_q12.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_-_soloplus_-_dunewalker_lifegiver_lifestaff.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_group_dunewalker_wanderer_longsword.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_group_dunewalker_warmonger_warhammer.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_group_dunewalker_waterseeker_icestaff.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_lifegiver_lifestaff.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_wanderer_longsword.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_wanderer_rapier.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_warmonger_greataxe.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_warmonger_warhammer.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_named_dunewalker_waterseeker_icestaff.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_soloplus_dunewalker_wanderer_longsword.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_soloplus_dunewalker_wanderer_rapier.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 15
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_soloplus_dunewalker_warmonger_warhammer.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/seasons/season_02/trial_soloplus_dunewalker_waterseeker_icestaff.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 69
    SliceSide::new(
        "slices/characters/seasons/season_04/ice_torso_boss_minion/ice_torso_boss_caster_nonshield.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 29
    SliceSide::new(
        "slices/characters/skeleton_1h_sword_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/skeleton_club_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 14
    SliceSide::new(
        "slices/characters/skeleton_crawler_minion_agheavy.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 19
    SliceSide::new(
        "slices/characters/soultrial/morgaine/morgaine_thrall.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 22
    SliceSide::new(
        "slices/characters/soultrial/morgaine/upyr_morgaine.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 39
    SliceSide::new(
        "slices/characters/spellslices/admiralbrute/admiralbrute_blackpowder_destructable.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 31
    SliceSide::new(
        "slices/characters/spellslices/ai_inquisitor_seraphim_torrent_meteorspawner.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 316
    SliceSide::new(
        "slices/characters/spellslices/evilknight_firechampion/evil_knight_fire_champion_magmaball.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 14
    SliceSide::new(
        "slices/characters/spellslices/flamekeeper_boss/ai_evil_knight_flamekeeper_flame_entity_manager.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 50
    SliceSide::new(
        "slices/characters/spellslices/flamekeeper_boss/kindling_lizard.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 84
    SliceSide::new(
        "slices/characters/spellslices/hercyne_echidna/echidna_missile_reaction.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 338
    SliceSide::new(
        "slices/characters/spellslices/isabella_phase2_corruption_fissure.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_earthroot_arcane_plus_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_earthroot_fire_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_earthroot_lightning_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_earthroot_void_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_earthroot_void_plus_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_void_ball_empowered_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 9
    SliceSide::new(
        "slices/characters/spellslices/mammoth/mammoth_void_ball_normal_dg_firstlight_01.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1174
    SliceSide::new(
        "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corruptionvent.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 137
    SliceSide::new(
        "slices/characters/spellslices/naga_corrupted/naga_corrupted_corruption_entity_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 89
    SliceSide::new(
        "slices/characters/spellslices/naga_fire/firenaga_projection_minion_slampersonal.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/spellslices/seasons/season_04/ancient_ice_guardian_trial_solo_cturret.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/spellslices/seasons/season_04/ancient_ice_guardian_trial_solo_rturret.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 48
    SliceSide::new(
        "slices/characters/spellslices/typhon/typhon_thorndoor_middle_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 172
    SliceSide::new(
        "slices/characters/spellslices/typhon/typhon_thorndoor_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/swamp_dryad_archer_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 14
    SliceSide::new(
        "slices/characters/swamp_dryad_prowler_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/swamp_dryad_shaman_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 4
    SliceSide::new(
        "slices/characters/swamp_dryad_soldier_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/swamp_fiend_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/thorpe_minion_ogre.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 21
    SliceSide::new(
        "slices/characters/torso_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/trials/dracula/trial_quest_dracula_boss_cecilia_shadow.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/characters/trials/dracula/trial_quest_dracula_cecilia.dynamicslice",
        MeasuredSide::PlayerAlly,
    ),
    // 12
    SliceSide::new(
        "slices/characters/trials/dracula/trial_quest_dracula_lillith.dynamicslice",
        MeasuredSide::PlayerAlly,
    ),
    // 16
    SliceSide::new(
        "slices/characters/trials/dracula/trial_quest_dracula_starfall_arena_meteor_caster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_boss_breathless_seraph.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 1
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_boss_heartless_seraph.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 9
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_boss_mute_seraph.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 18
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_enkindle_fire_whirl.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 3
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_heartless_meteor_caster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 18
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_minion_cleric.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_minion_entity_swarmer.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/characters/trials/seraphim/trial_quest_seraphim_minion_flamekeeper.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/characters/undead_admiral_brute_boss.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/characters/unstable_swamp_fiend_bogmonster.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/werebear_crusher_minion_asena.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/characters/werebear_minion_asena.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/characters/wereraven_caster_minion_asena.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/characters/wereraven_minion_asena.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 23
    SliceSide::new(
        "slices/characters/werewolf_alpha_asena_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/characters/werewolf_lord_pt2.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 145
    SliceSide::new(
        "slices/characters/werewolf_minion_asena.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/dungeon/cutlasskeys/dungeon_cutlasskeys00_arenaspectator_1hsword.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 2
    SliceSide::new(
        "slices/dungeon/cutlasskeys/dungeon_cutlasskeys00_referee.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 10
    SliceSide::new(
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/ai_palatines_and_heiress_manager.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 8
    SliceSide::new(
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/lost_heiress.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 7
    SliceSide::new(
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/lost_palatineshield.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 11
    SliceSide::new(
        "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/lost_palatineswordsman.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 113
    SliceSide::new(
        "slices/dungeon/shattermountain/dungeon_shattermtn00_spellcorruptedtethertarget.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 6
    SliceSide::new(
        "slices/encounters/msq/ai_medea_withered_swarmancer_minion.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 19
    SliceSide::new(
        "slices/encounters/msq/ai_ww_medea_caster_console.dynamicslice",
        MeasuredSide::Boss,
    ),
    // 5
    SliceSide::new(
        "slices/encounters/msq/werewolf_lord.dynamicslice",
        MeasuredSide::Boss,
    ),
];

/// The side of the creature slice `slice` (lower case) as vitals row `vitals`; `None` for one not
/// measured.
pub fn measured_side(slice: &str, vitals: &str) -> Option<MeasuredSide> {
    let at = MEASURED_SIDES
        .binary_search_by_key(&slice, |row| row.slice)
        .ok()?;
    let row = &MEASURED_SIDES[at];
    row.vitals
        .is_none_or(|only| only.eq_ignore_ascii_case(vitals))
        .then_some(row.side)
}

/// The slices of spells and of the things of trees that carry the side of the boss that makes them
/// ([`MeasuredSide::Boss`]); sorted. Observed: the temporary affiliation on the cards of each; their slices name no group.
pub const MEASURED_SPELL_SIDES: &[&str] = &[
    "slices/characters/spellslices/ai_inquisitor_seraphim_torrent_meteorspawner.dynamicslice",
    "slices/characters/spellslices/anubiangoliaths/ai_horus_goliath_sun_disk.dynamicslice",
    "slices/characters/spellslices/bog_monster_swarm.dynamicslice",
    "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corruptionvent.dynamicslice",
    "slices/characters/spellslices/naga_corrupted/naga_corrupted_ventmanager.dynamicslice",
];

/// The boss slices whose first card says whether their marker (name and health bar) shows; sorted
/// by slice. Observed: the state of the component of each card; no field of the slice gives it.
pub const MEASURED_MARKERS: &[(&str, bool)] = &[
    // 16
    (
        "slices/characters/ancientguardian_heavy_boss.dynamicslice",
        false,
    ),
    // 9
    (
        "slices/characters/anubian_lotus_scarab_boss.dynamicslice",
        false,
    ),
    // 40
    (
        "slices/characters/catacombsboss/dryadsiren/catacombs_dryad_siren_boss.dynamicslice",
        true,
    ),
    // 7
    (
        "slices/characters/catacombsboss/gorillaelemental/catacombs_gorillaelemental_boss.dynamicslice",
        false,
    ),
    // 9
    (
        "slices/characters/catacombsboss/icegolem/catacombs_icegolem_boss.dynamicslice",
        false,
    ),
    // 12
    (
        "slices/characters/corrupted_captain_thorpe_restlessshoresboss.dynamicslice",
        false,
    ),
    // 9
    (
        "slices/characters/corrupted_legion_general_crassus_boss.dynamicslice",
        false,
    ),
    // 13
    ("slices/characters/damned_priest_boss.dynamicslice", false),
    // 40
    ("slices/characters/dynasty_empress.dynamicslice", false),
    // 52
    (
        "slices/characters/evil_knight_heavy_commanderloth_boss.dynamicslice",
        true,
    ),
    // 6
    (
        "slices/characters/expeditions/firstlight/gorilla_boss_dg_firstlight_01.dynamicslice",
        true,
    ),
    // 56
    (
        "slices/characters/expeditions/hercyneraid/broodmother/hercyne_broodmother.dynamicslice",
        true,
    ),
    // 17
    ("slices/characters/icegolem.dynamicslice", false),
    // 13
    (
        "slices/characters/isabella_lair_basilica_phase0.dynamicslice",
        true,
    ),
    // 20
    (
        "slices/characters/isabella_lair_basilica_phase1.dynamicslice",
        true,
    ),
    // 25
    ("slices/characters/naga_fire.dynamicslice", true),
    // 21
    ("slices/characters/torso_boss.dynamicslice", true),
    // 17
    (
        "slices/characters/trials/dracula/trial_quest_dracula_boss_alecksi.dynamicslice",
        false,
    ),
    // 10
    (
        "slices/characters/trials/dracula/trial_quest_dracula_cecilia.dynamicslice",
        true,
    ),
    // 2
    (
        "slices/characters/undead_admiral_brute_boss.dynamicslice",
        false,
    ),
    // 11
    ("slices/characters/undead_brute_boss.dynamicslice", false),
    // 11
    (
        "slices/dungeon/shattermountain/dungeon_shatteredmtn00_corruptedspriggan.dynamicslice",
        true,
    ),
];

/// Whether the marker of the boss slice `slice` (lower case) shows at its spawn; `None` for one
/// not measured.
pub fn measured_marker(slice: &str) -> Option<bool> {
    MEASURED_MARKERS
        .binary_search_by_key(&slice, |(known, _)| known)
        .ok()
        .map(|at| MEASURED_MARKERS[at].1)
}

/// The slice that shows a vitals row most, for the rows whose slices the install ranks another
/// way; sorted by the lower-case row.
///
/// Observed: retail showed the row with this slice, and with the slice of the install's rank less
/// than a quarter as often (most of them never). `Naga_Fire` names the boss itself: its attack
/// projections have the row too.
pub const MEASURED_LOOKS: &[(&str, &str)] = &[
    // 131, the other 25
    (
        "AnubianGuardian_Reaver_DG_BrimstoneSands_00",
        "slices/dungeon/brimstonesands/dg_brimstonesands_anubianguardian_reaver.dynamicslice",
    ),
    // 26, the other 6
    (
        "AnubianGuardian_Spearman",
        "slices/characters/anubianguardian_spearman.dynamicslice",
    ),
    // 7, the other 0
    (
        "Bear_Grizzly_16",
        "slices/characters/wex_levelvariants_named/bear_grizzly_named_00.dynamicslice",
    ),
    // 69, the other 0
    (
        "Caster_Torso_Boss_Ice_Minion",
        "slices/characters/seasons/season_04/ice_torso_boss_minion/ice_torso_boss_caster_nonshield.dynamicslice",
    ),
    // 33, the other 8
    (
        "CK_Drowned_Sailor_1H_Sword_10WS06_Tide",
        "slices/characters/undead_grenadier.dynamicslice",
    ),
    // 4, the other 0
    (
        "CorruptedLegion_Cyclops_DG_BrimstoneSands_Crassus_Minion",
        "slices/characters/expeditions/brimstonesands/corruptedlegion_cyclops_crassus_minion.dynamicslice",
    ),
    // 29, the other 0
    (
        "Damned_2H_Spearman_M-F_Named_DG_Restless_00",
        "slices/characters/damned_2h_spearman_a.dynamicslice",
    ),
    // 23, the other 0
    (
        "Damned_Acolyte_03GC03_ELITE",
        "slices/characters/damned_acolyte.dynamicslice",
    ),
    // 27, the other 0
    (
        "Damned_Acolyte_Named_08QP07",
        "slices/characters/damned_acolyte.dynamicslice",
    ),
    // 11, the other 2
    (
        "Damned_Bowman_49",
        "slices/characters/damned_bowman_female.dynamicslice",
    ),
    // 29, the other 7
    (
        "Damned_Bowman_DG_ShatterMtn_00",
        "slices/characters/damned_bowman_female.dynamicslice",
    ),
    // 24, the other 3
    (
        "Damned_Villager_Cleaver_DG_Restless_00_Spawn",
        "slices/dungeon/shattermountain/corruptedvillagers/dungeon_shattermtn00_damnedvillagercleaver_agressive.dynamicslice",
    ),
    // 7, the other 0
    (
        "Darkness_Monolith_Shell_DT4",
        "slices/darkness/events/general/core/darkness_core_shell_minor_monolith_dt4.dynamicslice",
    ),
    // 23, the other 0
    (
        "Decayed_Withered",
        "slices/characters/risen_right_arm.dynamicslice",
    ),
    // 18, the other 3
    (
        "DefendAlly_PowderKeg",
        "slices/dungeon_eventmanager/encounters/dg_enc_ebonscale_00_dock_defend.dynamicslice",
    ),
    // 14, the other 3
    (
        "Dunewalker_Warmonger_Warhammer_Named",
        "slices/characters/seasons/season_02/dunewalker_warmonger_warhammer_n2.dynamicslice",
    ),
    // 19, the other 3
    (
        "Dunewalker_Waterseeker_IceStaff_Named",
        "slices/characters/seasons/season_02/dunewalker_waterseeker_icestaff_n3.dynamicslice",
    ),
    // 14, the other 0
    (
        "Elk_Elemental",
        "slices/characters/elk_elemental.dynamicslice",
    ),
    // 59, the other 0
    (
        "Evil_Knight_Bow_IceVariant",
        "slices/characters/evil_knight_bow_icevariant.dynamicslice",
    ),
    // 4, the other 0
    (
        "Evil_Knight_Greataxe_IceVariant",
        "slices/characters/evil_knight_great_axe_soulvariant.dynamicslice",
    ),
    // 8, the other 0
    (
        "Evil_Knight_LifeStaff",
        "slices/characters/evil_knight_lifestaff.dynamicslice",
    ),
    // 12, the other 2
    (
        "FL_Dryad_Soldier_09A_S17_WaveEvent",
        "slices/worldevents/firstlight/encounters/invasion_09a_s17_dryad_soldier.dynamicslice",
    ),
    // 6, the other 0
    (
        "FL_Hercyne_Reindeer_Named_09FL02",
        "slices/firstlight/redoubt/base_-_angry_earth_-_hercyne_reindeer_alpha_09fl02.dynamicslice",
    ),
    // 14, the other 0
    (
        "Ghost_Shipwrecked",
        "slices/characters/ghost_shipwrecked.dynamicslice",
    ),
    // 1258, the other 0
    (
        "Gimmick_Normal",
        "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_damageable_small.dynamicslice",
    ),
    // 56, the other 6
    (
        "IoN_Lost_Thorpe_Relic",
        "slices/characters/expeditions/isleofnight/lost_thorpe_relic_spearbearerexists.dynamicslice",
    ),
    // 313, the other 0
    (
        "Lost_FeralGhoul",
        "slices/characters/lost_feral_ghoul.dynamicslice",
    ),
    // 10, the other 1
    (
        "Mammoth_Boss_MSQ_FirstLight",
        "slices/characters/mammoth_world_boss.dynamicslice",
    ),
    // 50, the other 0
    (
        "MegaFlora_RazorLotus",
        "slices/characters/megaflora_razorlotus.dynamicslice",
    ),
    // 373, the other 0
    (
        "Naga_Boulder",
        "slices/characters/spellslices/seasons/season_04/ice_torso_boss_shatter_explosive.dynamicslice",
    ),
    // 25, the other 0
    ("Naga_Fire", "slices/characters/naga_fire.dynamicslice"),
    // 862, the other 0
    (
        "OR_SiegeWeaponSmall",
        "slices/outpostrush/structures/or_turretrepeater.dynamicslice",
    ),
    // 110, the other 20
    (
        "Risen_L-R_Arm_15",
        "slices/characters/risen_right_arm.dynamicslice",
    ),
    // 5, the other 1
    (
        "Risen_L-R_Arm_28",
        "slices/characters/risen_right_arm.dynamicslice",
    ),
    // 42, the other 4
    (
        "RW_Siege_Pool_BlightedWall_60",
        "slices/worldevents/elite_stronghold_siege/eternalpool/rw_eternalpool_fortified_bramblewall.dynamicslice",
    ),
    // 822, the other 6
    (
        "RW_Siege_Pool_Unstable_Swamp_Fiend_70",
        "slices/worldevents/elite_stronghold_siege/eternalpool/rw_eternalpool_ai_unstablefiend.dynamicslice",
    ),
    // 16, the other 0
    (
        "Sand_Elemental_Shaman_Named_00",
        "slices/characters/sand_elemental_shaman.dynamicslice",
    ),
    // 256, the other 36
    (
        "SiegeWeaponLarge",
        "slices/structures/siege/siege_fortgate_m_t3.dynamicslice",
    ),
    // 1811, the other 0
    (
        "SiegeWeaponSmall",
        "slices/structures/siege/siege_fortarmory.dynamicslice",
    ),
    // 156, the other 38
    (
        "Skeleton_1H_Sword_21",
        "slices/characters/wex_levelvariants/skeleton_1h_sword_11.dynamicslice",
    ),
    // 1122, the other 7
    (
        "SpiderGimmick_WebTrap",
        "slices/dunwood/gimmicks/spider_webtrap/spidergimmick_webtrap_damageable.dynamicslice",
    ),
    // 9, the other 0
    (
        "Spriggan_Heal_Shield",
        "slices/characters/auras/mage_arcane_shield.dynamicslice",
    ),
    // 60, the other 0
    (
        "Structure",
        "slices/structures/deployables/deployable_powderkeg.dynamicslice",
    ),
    // 8, the other 0
    (
        "Swamp_Dryad_Beast_Named_ELITE_05WC10",
        "slices/characters/swamp_dryad_beast_boss.dynamicslice",
    ),
    // 58, the other 0
    (
        "Torso_Boss_Ice_WeakPoint",
        "slices/characters/spellslices/seasons/season_04/ice_torso_boss_weakpoint_3.dynamicslice",
    ),
    // 565, the other 0
    (
        "Trap_Bear",
        "slices/items/weapons/trap_bear_dmg.dynamicslice",
    ),
    // 4, the other 0
    (
        "Upyr_Thrall_Meatbag_Green",
        "slices/characters/upyr_thrall_meatbag_green.dynamicslice",
    ),
    // 73, the other 0
    (
        "WB_TreeSoftwoodMedium",
        "slices/worldevents/universal/gimmicks/destructablebarrier/gimmick_destructible_fungusb.dynamicslice",
    ),
    // 23, the other 1
    (
        "Werebear_Crusher_70",
        "slices/characters/werebear_rabid.dynamicslice",
    ),
    // 863, the other 205
    (
        "Wolf_Timber_8",
        "slices/characters/wex_levelvariants/wolf_timber_9.dynamicslice",
    ),
];

/// Whether the slice `slice` (lower case) is the measured look of vitals row `vitals`.
pub fn is_measured_look(vitals: &str, slice: &str) -> bool {
    MEASURED_LOOKS
        .binary_search_by_key(&vitals.to_lowercase(), |(row, _)| row.to_lowercase())
        .is_ok_and(|at| MEASURED_LOOKS[at].1 == slice)
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;

    #[test]
    fn the_measured_slices_are_in_order() {
        assert!(MEASURED_OBJECTS.is_sorted());
        assert!(MEASURED_SIDES.is_sorted_by_key(|row| row.slice));
        assert!(MEASURED_SPELL_SIDES.is_sorted());
        assert!(MEASURED_MARKERS.is_sorted_by_key(|(slice, _)| slice));
        assert!(MEASURED_LOOKS.is_sorted_by_key(|(row, _)| row.to_lowercase()));
        assert!(
            MEASURED_OBJECTS
                .iter()
                .all(|slice| is_measured_object(slice))
        );
        for (slice, shows) in MEASURED_MARKERS {
            assert_eq!(measured_marker(slice), Some(*shows));
        }
        for (row, slice) in MEASURED_LOOKS {
            assert!(is_measured_look(row, slice), "{row}");
        }
    }

    #[test]
    fn a_side_is_of_its_slice_and_of_its_one_row() {
        assert_eq!(lowercase_crc32("BossGroup"), BOSS_GROUP);
        assert_eq!(lowercase_crc32("PlayerGroup"), PLAYER_GROUP);
        for row in MEASURED_SIDES {
            let vitals = row.vitals.unwrap_or("Any_Row");
            assert_eq!(measured_side(row.slice, vitals), Some(row.side), "{row:?}");
            assert_eq!(
                measured_side(row.slice, "Another_Row").is_some(),
                row.vitals.is_none()
            );
        }
    }
}
