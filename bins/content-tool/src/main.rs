// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool`: builds generated table code, the content bundle and the world files from a
//! New World install, builds the content folder (`content build`), and checks capture ledgers.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use content_tool::ability_instances::build_ability_instances;
use content_tool::ai_data::{
    AiDataReport, DEFAULT_SERVER_PAK, SERVER_PAK_BUILD_DATE, SERVER_PAK_ENV, SERVER_PAK_STEAM_APP,
    SERVER_PAK_STEAM_DEPOT, SERVER_PAK_STEAM_MANIFEST, build_ai_data,
};
use content_tool::ai_trace::{
    AiTrace, DEFAULT_TRACE_PATH, read_creatures, trace_ledger, write_trace,
};
use content_tool::alias_spawners::build_alias_spawners;
use content_tool::build::run_build;
use content_tool::camp_slices::build_camp_slices;
use content_tool::capture::CaptureReport;
use content_tool::catacomb_tiles::build_catacomb_tiles;
use content_tool::catacombs::{
    CatacombCheck, DEFAULT_GAME_MODE as DEFAULT_CATACOMB_MODE,
    DEFAULT_RUNS as DEFAULT_CATACOMB_RUNS, check as catacomb_check, map_rows as catacomb_map_rows,
};
use content_tool::claim_plots::build_claim_plots;
use content_tool::codegen::run_codegen;
use content_tool::collision::{CollisionError, CollisionReport, PakIndex, build_level_collision};
use content_tool::combat::{CombatCheck, DEFAULT_LEVEL, DEFAULT_NWDB_DIR, check, read_nwdb};
use content_tool::content::{
    BuildLine, BuildOptions, BuildOutcome, MADE_BY, MigratePlan, MoveKind, build_content,
    content_status, made_from, migrate, plan_migration,
};
use content_tool::creature_animations::{CreatureAnimationsReport, build_rows};
use content_tool::dungeon_entrances::build_dungeon_entrances;
use content_tool::dungeon_gates::{DungeonGatesReport, build_dungeon_gates};
use content_tool::dungeon_scripts::{DungeonScriptsReport, build_dungeon_scripts};
use content_tool::effect_areas::{EffectAreasReport, build_effect_areas};
use content_tool::encounter_slices::build_encounter_slices;
use content_tool::error::ToolError;
use content_tool::fight_report::FightGap;
use content_tool::hit_volumes::write_hit_volumes;
use content_tool::install_build::GameInstall;
use content_tool::interaction_animations::build_interaction_animations;
use content_tool::invasion_forts::build_invasion_forts;
use content_tool::item_icons::{ItemIconsReport, run_item_icons};
use content_tool::judge::judge;
use content_tool::leaderboards::write_leaderboard_table;
use content_tool::level_doors::{LevelDoorsReport, build_level_doors};
use content_tool::loot_locks::{LootLocksReport, build_loot_locks};
use content_tool::map_cut::line_objects::{AtLine, LineObjects};
use content_tool::map_cut::{DEFAULT_BLOCKS, MapCutReport, check_map_cut, write_map_cut};
use content_tool::map_tiles::{MapTilesReport, YIndex, run_map_tiles};
use content_tool::mob_prefabs::{MobPrefabsReport, build_mob_prefabs};
use content_tool::music_charts::build_music_charts;
use content_tool::outpost_structures::build_outpost_structures;
use content_tool::player_abilities::{PlayerAbilitiesReport, build_abilities};
use content_tool::player_attacks::{BundleRows, PlayerAttacksReport, build_stances, read_sources};
use content_tool::player_builds::{DEFAULT_REMOTE_GAMEPLAY, write_player_builds};
use content_tool::player_script::levels::{
    LevelScriptsReport, build_level_scripts, level_script_names,
};
use content_tool::player_script::{
    PlayerScriptError, PlayerScriptReport, build_player_script, run_script, write_listing,
    write_run,
};
use content_tool::player_slayer::{PlayerSlayerReport, build_slayer};
use content_tool::quest_guide::{QuestGuideReport, write_quest_guides};
use content_tool::quest_volumes::{QuestVolumesReport, build_quest_volumes};
use content_tool::quick_courses::build_quick_courses;
use content_tool::random_encounters::build_random_encounters;
use content_tool::roads::{RoadsReport, build_level_roads};
use content_tool::seasonal_spawns::build_seasonal_spawns;
use content_tool::shot_entities::build_shot_entities;
use content_tool::slayer_recipes::{SlayerRecipesReport, build_recipes, recipes_text};
use content_tool::source::GameSource;
use content_tool::spawner_buckets::build_spawner_buckets;
use content_tool::spell_slices::build_spell_slices;
use content_tool::station_buildings::build_station_buildings;
use content_tool::store::write_store_table;
use content_tool::structure_boxes::build_structure_boxes;
use content_tool::table_check::{Severity, check_tables};
use content_tool::territory_areas::{TerritoryAreasReport, build_territory_areas};
use content_tool::territory_names::write_territory_names;
use content_tool::territory_plots::write_territory_plots;
use content_tool::tile_ways::write_tile_ways;
use content_tool::town_stations::build_town_stations;
use content_tool::tutorial_entities::{TutorialEntitiesReport, build_tutorial_entities};
use content_tool::war_forts::build_war_forts;
use content_tool::water::build_level_water;
use content_tool::way_map::{WayMapReport, write_way_map};
use content_tool::world::{LevelReport, UnmatchedIds, run_world, world_totals};
use nw_capture::{CLIENT_TO_SERVER, CaptureError, SERVER_TO_CLIENT, TypeNames};
use nw_content::ContentBundle;
use nw_content::client_build::load_client_pin;
use nw_content::combat::{CombatData, CombatRows};
use nw_content::creature_animations::write_rows;
use nw_content::item_catalog::ItemCatalog;
use nw_content::layout::{
    ABILITY_INSTANCES, AI_DATA, ALIAS_SPAWNERS, CAMP_SLICES, CATACOMB_LEVEL, CATACOMB_TILES,
    CLAIM_PLOTS, COLLISION, COLLISION_LEVELS, CONTENT_DIR_ENV, CREATURE_ANIMATIONS, CREATURE_POSES,
    ContentLayout, DEFAULT_CONTENT_DIR, DUNGEON_ENTRANCES, DUNGEON_GATES, DUNGEON_SCRIPTS,
    EFFECT_AREAS, ENCOUNTER_OBJECTS, ENCOUNTER_ROOTS, FTUE_ENTITIES, FileRef, HIT_VOLUMES,
    INTERACTION_ANIMATIONS, INVASION_FORTS, LEADERBOARDS, LEVEL_DOORS, LEVEL_DOORS_LEVELS,
    LEVEL_SCRIPTS, LOOT_LOCKS, LOOT_LOCKS_LEVELS, LevelFile, MAP_CUT, MOB_PREFABS, MUSIC_CHARTS,
    OPEN_WORLD_LEVEL, OUTPOST_STRUCTURES, PLAYER_ABILITIES, PLAYER_ATTACKS, PLAYER_BUILDS,
    PLAYER_SCRIPT, PLAYER_SLAYER, QUEST_GUIDE, QUEST_VOLUMES, QUEST_VOLUMES_LEVELS, QUICK_COURSES,
    RANDOM_ENCOUNTERS, RETAIL_BUNDLE, RETAIL_WORLD, ROADS, ROADS_LEVELS, SEASONAL_SPAWNS,
    SHOT_ENTITIES, SLAYER_RECIPES, SPAWNER_BUCKETS, SPELL_SLICES, STATION_BUILDINGS, STEPS, STORE,
    STRUCTURE_BOXES, Step, StepLevels, StepSpec, TERRITORY_AREAS, TERRITORY_NAMES, TERRITORY_PLOTS,
    TOWN_PROPS, TOWN_STATIONS, TUTORIAL_LEVEL, WAR_FORTS, WATER, WATER_LEVELS, WAY_MAP,
    write_atomic,
};
use nw_content::level_scripts::LevelScripts;
use nw_content::manifest::{record, record_made_from};
use nw_content::mob_prefabs::MobPrefabs;
use nw_content::player_abilities::PlayerAbilities;
use nw_content::player_attacks::write_stances;
use nw_content::player_script::PlayerScript;
use nw_content::player_slayer::{PlayerSlayer, PlayerSlayerError};
use nw_content::spell_slices::SpellSlices;
use nw_design::{DesignMode, DesignPaths, DesignReport, run_design};
use nw_sim_core::slayer_script::components::ComponentTables;
use nw_sim_core::slayer_script::runner::calls::ScriptRun;
use nw_world::WorldFile;
use nw_world::metadata::SkipCounts;
use nw_world::records::RecordCounts;

const DEFAULT_CLIENT_BUILD_CONFIG: &str = "config/client-build.toml";
/// The levels whose effect areas `effect-areas` reads by default: every level of the client
/// whose chunks place some.
const DEFAULT_EFFECT_AREA_LEVELS: [&str; 31] = [
    OPEN_WORLD_LEVEL,
    CATACOMB_LEVEL,
    "nw_dungeon_brimstonesands_00",
    TUTORIAL_LEVEL,
    "nw_battleroyale_01",
    "nw_battleroyale_02",
    "nw_dungeon_cutlasskeys_00",
    "nw_dungeon_edengrove_00",
    "nw_dungeon_restlessshores_01",
    "nw_dungeon_shattermtn_00",
    "nw_opr_004_trench",
    "nw_opr_005_vertical",
    "nw_dungeon_everfall_00",
    "nw_dungeon_firstlight_01",
    "nw_dungeon_greatcleave_00",
    "nw_dungeon_greatcleave_01",
    "nw_dungeon_reekwater_00",
    "nw_dungeon_windsward_00",
    "nw_raid_cutlasskeys_00",
    "nw_raid_monarchbluff_00",
    "nw_trial_season_02",
    "nw_trial_season_02_q13",
    "nw_trial_season_04",
    "nw_trial_season_04_deviceroom",
    "nw_trial_dw_dracula",
    "nw_ori_fl_questadiana",
    "nw_ori_sm_questisabella",
    "nw_arena01",
    "nw_arena02",
    "nw_arena_3v3_04",
    "nw_ctf_003_long",
];
/// The team's design files (admin studio spec section 5).
const DEFAULT_DESIGN_DIR: &str = "content";
const DEFAULT_GENERATED_DIR: &str = "crates/nw-content/src/generated";
/// Client type table in the install folder.
const TYPE_INDEX_FILE: &str = "typeindex.json";
/// Message types printed per direction by `capture-check`.
const TOP_TYPES: usize = 30;
/// Decode failures printed by `capture-check`.
const SHOWN_FAILURES: usize = 20;
/// What `content status` shows when the manifest has no time for a file.
const NO_TIME: &str = "-";

#[derive(Parser)]
#[command(
    name = "content-tool",
    about = "Builds content data from a New World client install."
)]
struct Cli {
    /// New World install folder (the folder that holds `assets/` and `Bin64/`).
    #[arg(long, env = "NW_GAME_DIR")]
    game_dir: Option<PathBuf>,
    /// File with the pinned client build.
    #[arg(long, default_value = DEFAULT_CLIENT_BUILD_CONFIG)]
    client_build_config: PathBuf,
    /// The content folder: the files of the pinned build go into `<content-dir>/<build>/`
    /// (README, "Content data").
    #[arg(long, env = CONTENT_DIR_ENV, default_value = DEFAULT_CONTENT_DIR)]
    content_dir: PathBuf,
    /// The team's design files, merged over the retail files by `design` and `content build`.
    #[arg(long, default_value = DEFAULT_DESIGN_DIR)]
    design_dir: PathBuf,
    /// The Server.pak file the AI data is made from (`ai-data`, `content build`).
    #[arg(long, env = SERVER_PAK_ENV, default_value = DEFAULT_SERVER_PAK)]
    server_pak: PathBuf,
    /// The gameplay remote config the server sends every client: its disabled item classes
    /// leave items out of the player build table (`player-builds`, `content build`).
    #[arg(long, default_value = DEFAULT_REMOTE_GAMEPLAY)]
    remote_gameplay: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Writes the generated table structs.
    Codegen {
        /// Output folder.
        #[arg(long, default_value = DEFAULT_GENERATED_DIR)]
        out_dir: PathBuf,
    },
    /// Builds, checks and migrates the whole content folder.
    Content {
        /// What to do.
        #[command(subcommand)]
        action: ContentAction,
    },
    /// Writes the retail content bundle (`retail/bundle.bin`) and checks it by reloading it.
    Build,
    /// Writes one retail world file per level (`retail/levels/<level>/world.bin`) and checks each
    /// by reloading it.
    World,
    /// Writes the collision file of each level (its solid shapes from the game paks) and checks
    /// it by reloading it.
    Collision {
        /// Levels to build.
        #[arg(default_values = COLLISION_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the road file of each level (the road cells of its tract maps from the game paks)
    /// and checks it by reloading it.
    Roads {
        /// Levels to build.
        #[arg(default_values = ROADS_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the water file of each level (the water surfaces of its region water trees from
    /// the game paks) and checks it by reloading it.
    Water {
        /// Levels to build.
        #[arg(default_values = WATER_LEVELS)]
        levels: Vec<String>,
    },
    /// Merges the design files over the retail files and writes the bundle and world files the
    /// servers read. Needs no game install.
    Design {
        /// Runs every check and writes nothing.
        #[arg(long)]
        check: bool,
    },
    /// Decodes capture ledgers with the carrier and message codecs; prints counts only.
    CaptureCheck {
        /// `ledger.bin` files (unpacked into `local-data/`).
        #[arg(required = true)]
        ledgers: Vec<PathBuf>,
        /// Aeternum-World `Catalog/uuid_to_class.json`, to print class names next to type indexes.
        #[arg(long)]
        names: Option<PathBuf>,
    },
    /// Writes the world map tiles of a level as PNG files with a `tiles.json` index into the
    /// map folder of the content folder (`<content-dir>/map/<level>/`).
    MapTiles {
        /// Level whose map tiles are written.
        #[arg(long, default_value = DEFAULT_LEVEL)]
        level: String,
        /// Which edge tile row 0 is (README, "Admin tools").
        #[arg(long, value_enum, default_value_t = YIndex::SouthUp)]
        y_index: YIndex,
        /// Only count the pixel formats of the tiles; write nothing.
        #[arg(long)]
        formats_only: bool,
    },
    /// Writes the icon of every item the admin gear page lists as a PNG file into the item icon
    /// folder of the content folder (`<content-dir>/item-icons/`).
    ItemIcons,
    /// Checks that every vitals spawn finds its combat rows, and our mob health against nwdb.info.
    CombatCheck {
        /// Level whose world file is checked.
        #[arg(long, default_value = DEFAULT_LEVEL)]
        level: String,
        /// Folder of nwdb.info creature records.
        #[arg(long, default_value = DEFAULT_NWDB_DIR)]
        nwdb_dir: PathBuf,
    },
    /// Prints the level entity traffic of a capture ledger (cards, places, deaths, states of
    /// entities that are no mob, objectives, messages) as TSV lines, to put a retail dungeon run
    /// beside the server's dungeon script. Reads no content file.
    DungeonTrace {
        /// The `ledger.bin` file.
        ledger: PathBuf,
    },
    /// Builds the creature animation table from the game paks, for the creatures of the mob
    /// prefab table.
    CreatureAnimations,
    /// Builds the AI data file (every Server.pak behavior tree, the AI of every creature slice
    /// and the CAGE task resolution of their grids) from Server.pak and the game paks, for the
    /// creatures of the creature animation table.
    AiData,
    /// Writes what the retail mobs of a capture ledger did (ALC states, FullBody animations),
    /// the own player's positions, the hits on the player and the gatherables' states, as JSON (run it under a memory
    /// limit, for example `ulimit -v 4000000`).
    AiTrace {
        /// The `ledger.bin` file.
        ledger: PathBuf,
        /// Output file.
        #[arg(long, default_value = DEFAULT_TRACE_PATH)]
        out: PathBuf,
    },
    /// Builds the player attack table (each weapon stance's basic attacks, dodge and item uses)
    /// from the game paks and the merged content bundle.
    PlayerAttacks,
    /// Builds the player ability table (the input names, and the hits, spells, cooldowns
    /// and weapon accuracy of the fragments) from the game paks and the merged content bundle.
    PlayerAbilities,
    /// Reads the recipes of the player's Slayer sequences (bases, clips, tags, names) out of the
    /// game program `Bin64/NewWorld.exe`, with the clip names and entries of the game paks.
    SlayerRecipes,
    /// Builds the player's Slayer sequence table (which sequence number the client plays for a
    /// fragment and a tag state) from the game paks and the sequence recipes.
    PlayerSlayer,
    /// Reads the player Slayer script's compiled functions out of the game program
    /// `Bin64/NewWorld.exe`, as programs the server runs.
    PlayerScript,
    /// Reads the compiled Slayer scripts of the instance levels out of the game program, as
    /// programs the server runs.
    LevelScripts,
    /// Writes the player script table as JSON lists, every value in full.
    PlayerScriptListing {
        /// The JSON file to write.
        out: PathBuf,
    },
    /// Runs the player script table through and writes a list of what it asks of the server and
    /// which states and sequences really come to each function; prints what has no answer.
    PlayerScriptRun {
        /// The list to write.
        out: PathBuf,
    },
    /// Makes the layouts of many runs of a generated game mode (the catacombs) and checks their
    /// tile slices against the paks; prints the counts and the first run's map.
    CatacombCheck {
        /// The game mode.
        #[arg(long, default_value = DEFAULT_CATACOMB_MODE)]
        game_mode: String,
        /// Runs to make (seeds 0 and up).
        #[arg(long, default_value_t = DEFAULT_CATACOMB_RUNS)]
        runs: u64,
    },
    /// Writes the dungeon script file: the encounters and loot containers of every instance
    /// level's script slice, from the game paks and the merged content bundle.
    DungeonScripts,
    /// Writes the encounter root and object files: the first states of the entity of each
    /// encounter slice and of each object an encounter, a catacomb tile or a seasonal group
    /// spawns, from the game paks (reads the dungeon scripts, the catacomb tiles, the seasonal
    /// spawns and the merged bundle).
    EncounterSlices,
    /// Writes the dungeon entrance file: the entrance state component and the first states of each
    /// instance entrance slice, from the game paks.
    DungeonEntrances,
    /// Writes the tutorial's entity table: the entities and creatures of the level, and what makes
    /// each one come, change and go, from the game paks and the merged content bundle.
    FtueEntities,
    /// Writes the gates file: the gates, doors, switches and arena blockers of every instance
    /// level's script slice, and the replicated entities of its encounter slices, from the game
    /// paks and the merged content bundle.
    DungeonGates,
    /// Writes the effect areas file: the status effect areas of the levels' placed slices and
    /// of the spell slices whose effects change an affliction meter, from the game paks and the
    /// merged content bundle.
    EffectAreas {
        /// Levels whose status effect areas are read.
        #[arg(default_values = DEFAULT_EFFECT_AREA_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the doors file of each level: every capital of the level whose slice has a door,
    /// with the replicated components retail sends at its spawn, from the level's merged world
    /// file and the game paks.
    LevelDoors {
        /// Levels to build.
        #[arg(default_values = LEVEL_DOORS_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the loot locks file of each level: the lids that the server spawns on the glyph
    /// chests, tombs, tarot chests and buried treasures, from the level's world file, the
    /// variation tables and the game paks. Reads the world and bundle files.
    LootLocks {
        /// Levels to build.
        #[arg(default_values = LOOT_LOCKS_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the quest volume file of each level: every entity with a quest trigger tag that
    /// the level places as it loads, with its detection shape in the world, from the game paks.
    QuestVolumes {
        /// Levels to build.
        #[arg(default_values = QUEST_VOLUMES_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the territory area file of the open world: the polygon on the ground and the
    /// centre of every zone, area and point of interest, from the game paks.
    TerritoryAreas,
    /// Writes the settlement station file (each craft's place, its slice at each tier and the
    /// trading posts) and the prop file (house plots, lights and armories of every level), from
    /// the game paks.
    TownStations,
    /// Writes the music chart file: the notes of every music sheet, from the game paks.
    MusicCharts,
    /// Writes the camp slice file: the spawn group components, asset id and respawn point of
    /// every camp slice, from the game paks.
    CampSlices,
    /// Writes the station building file: the building slice, asset id and offset that every
    /// settlement station slice spawns, from the game paks.
    StationBuildings,
    /// Writes the interaction animation file: the `InteractionAnimationID` of each slice that
    /// the open world's spawners and capitals name, from the game paks and the open world file.
    InteractionAnimations,
    /// Writes the alias spawner file: the vitals row and the alias entries (slice, asset,
    /// `Percent`) of each open world point spawner capital that spawns one of several slices of
    /// an alias, from the game paks and the open world file.
    AliasSpawners,
    /// Writes the random encounter file: every scene each open world random encounter master
    /// may spawn at each of its locations, with the world place and vitals row of each mob of
    /// the scene there, from the game paks.
    RandomEncounters,
    /// Writes the seasonal spawn group file: the area spawner, the spawned slice and the world
    /// place of each location of every seasonal spawn group capital of the open world (the
    /// Winter Convergence lost presents) and of every gimmick spawn group capital (the explosive
    /// barrels, with the slice a broken barrel spawns), from the game paks.
    SeasonalSpawns,
    /// Writes the structure hit box file: the `DamageableStructure` box of every structure that
    /// a spawn group of the open world spawns (the Demon Storm veil), placed in the world, with
    /// its vitals row and its spawner's respawn time, from the game paks.
    StructureBoxes,
    /// Builds the mob prefab table: for each vitals row and creature slice that shows it, the
    /// asset, the components and the first states of its spawn card.
    MobPrefabs,
    /// Builds the spawner bucket table: the buff buckets that point spawner slices give their mobs
    SpawnerBuckets,
    /// Writes the spell slice file: the slice each spell shows, with the component numbers and the
    /// first states of its entity, from the game paks and the merged content bundle.
    SpellSlices,
    /// Writes the shot entity file: the projectile slice, attack and speed of each damage row that
    /// a player's shot hits with, from the game paks and the merged content bundle.
    ShotEntities,
    /// Writes the war fort table (`wars/war-forts.json`): each fort with its points, structures
    /// and arrivals, and what each siege slice does, from the game paks and the merged content
    /// bundle.
    WarForts,
    /// Makes the invasion fort table: the encounter, the waves, the claim and the objectives of
    /// each fort, from the game paks and the content bundle.
    InvasionForts,
    /// Makes the Outpost Rush structure table: the structure spawners of each map and the first
    /// members of each structure slice, from the game paks and the content bundle.
    OutpostStructures,
    /// Writes the catacombs tile file: the gameplay and art slice, the slots and the encounters
    /// of every tile variation of the catacombs generation rules, and the power-up slices, from
    /// the game paks (reads the mob prefab table), and the catacombs level's collision file.
    CatacombTiles,
    /// Writes the claim plot file: the spawn group components of every territory's land claim
    /// slice, from the game paks.
    ClaimPlots,
    /// Writes the ability instance file: the instance type of every slice with an ability
    /// instance component and the player's instance limits, from the game paks.
    AbilityInstances,
    /// Writes the quick course path file: the nodes of every mount race, rally, tour and time
    /// trial, from the game paks.
    QuickCourses,
    /// Writes the store table (`services/store.json`): the store mounts and the entitlements
    /// every account holds, from the merged content bundle, for `edge-http`'s store. Needs no
    /// game install.
    Store,
    /// Writes the leaderboard table (`services/leaderboards.json`): every board of a world with
    /// its English name and group, from the merged content bundle, for `status-reporter`. Needs
    /// no game install.
    Leaderboards,
    /// Writes the territory names (`services/territory-names.json`): the name key of every
    /// territory, from the merged content bundle, for the social service. Needs no game install.
    TerritoryNames,
    /// Writes the cut of the open world into blocks (`services/map-cut.json`), for the world
    /// director, from the open world's world, road, quest volume and territory area files, and
    /// prints the borders, what each one passes and how near it comes to a settlement. Needs no
    /// game install.
    MapCut {
        /// The number of blocks.
        #[arg(long, default_value_t = DEFAULT_BLOCKS)]
        blocks: usize,
        /// Checks the cut that is there and prints its report; writes nothing.
        #[arg(long)]
        check: bool,
    },
    /// Writes the hit volumes of the creatures (`combat/hit-volumes.json`), from the install: what
    /// a client names when a spread shot hits. Read by the light client bot.
    HitVolumes,
    /// Writes the territories of the open world with the level objects a client names for them
    /// (`open-world/territory-plots.json`), from the install. Read by the light client bot.
    TerritoryPlots,
    /// Writes the player build table (`combat/player-builds.json`): each weapon mastery's tree
    /// nodes and crafted weapons, the crafted shields and armor, from the merged content bundle,
    /// for the light client bot. Needs no game install.
    PlayerBuilds,
    /// Writes the way map of each level (`levels/<level>/way-map.bin`): where a player can stand
    /// and step, from the level's world, collision, water and road files. Read by the light client
    /// bot.
    WayMap {
        /// Levels to build.
        #[arg(default_values = COLLISION_LEVELS)]
        levels: Vec<String>,
    },
    /// Writes the way map file of the catacombs level (`levels/nw_catacomb_00/way-map.bin`): the
    /// ways in every tile a run is made of, from the tile file and the level's collision file.
    /// Read by the light client bot.
    TileWays,
    /// Writes the quest guide of each level (`levels/<level>/quest-guide.json`): each objective's
    /// kind, givers, turn-in and tasks with their places in the level, from the merged bundle,
    /// the level's world and quest volume files and the game paks. Read by the light client bot.
    QuestGuide {
        /// Levels to build.
        #[arg(default_values = COLLISION_LEVELS)]
        levels: Vec<String>,
    },
    /// Checks every JSON table of the content folder: JSON, loaders, unique ids, links,
    /// positions and manifest sizes. Prints a report and fails when it found an error. Writes
    /// nothing.
    CheckTables,
    /// Compares the tables of the content folder with those of another one, field by field, and
    /// writes nothing (for a study of the game's own data).
    #[command(hide = true)]
    Judge {
        /// The other content folder.
        #[arg(long)]
        recorded: PathBuf,
        /// The registry name of the only table to compare.
        #[arg(long)]
        table: Option<String>,
    },
}

impl Command {
    /// False for the commands that read no content file (the map tiles go beside the build
    /// folders).
    const fn reads_content(&self) -> bool {
        !matches!(
            self,
            Self::Codegen { .. }
                | Self::CaptureCheck { .. }
                | Self::MapTiles { .. }
                | Self::CheckTables { .. }
                | Self::DungeonTrace { .. }
        )
    }
}

#[derive(Subcommand)]
enum ContentAction {
    /// Builds every content file in registry order. A file that exists, is in the manifest and
    /// is newer than its inputs is kept.
    Build {
        /// Builds every file again.
        #[arg(long)]
        rebuild: bool,
    },
    /// Prints every content file with its topic, source, state (ok, old, missing) and when it
    /// was made.
    Status,
    /// Moves an old flat content folder (`<table>-<build>.json`, `retail/`) into the layout:
    /// renames only, a merged file equal to its retail file becomes a hard link to it.
    Migrate {
        /// Prints the moves only.
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            let mut cause = std::error::Error::source(&error);
            while let Some(inner) = cause {
                eprintln!("  caused by: {inner}");
                cause = inner.source();
            }
            ExitCode::FAILURE
        }
    }
}

fn print_roads(report: &RoadsReport) {
    println!(
        "roads {}: {} tract maps, {} regions with roads, {} road cells -> {}",
        report.level,
        report.tractmaps,
        report.road_regions,
        report.road_cells,
        report.path.display()
    );
}

fn print_collision(report: &CollisionReport, took: std::time::Duration) {
    println!(
        "collision {}: {} placements ({} variant capitals, {} of an unknown variant, {} from region slice data of which {} without collision), {} slices, {} solid entities as the level loads (no shape named {}, query shape kind not read {}, inactive {}, mesh without physics geometry {}, mesh with physics geometry but no .rnr {}, asset missing {}), {} physics assets ({} shapes of kinds not read), {} shapes, {} bodies, {} deferred slices with {} bodies, {} placed triangles, {} file bytes, {} index bytes, {:.1} s -> {}",
        report.level,
        report.placements,
        report.variant_placements,
        report.unknown_variants,
        report.slice_data_variants,
        report.slice_data_without_collision,
        report.slices,
        report.solid_entities,
        report.shapeless_entities,
        report.unread_entities,
        report.inactive_entities,
        report.meshes_without_physics,
        report.meshes_with_physics_without_rnr,
        report.missing_assets,
        report.assets,
        report.unsupported_shapes,
        report.geometries,
        report.bodies,
        report.deferred_slices,
        report.deferred_bodies,
        report.placed_triangles,
        report.file_bytes,
        report.index_bytes,
        took.as_secs_f64(),
        report.path.display()
    );
    println!(
        "collision {}: {} distribution rows ({} not placed), {} engine triggers, {} mob-only bodies, {} player-only bodies, {} navigation marks ({} marks not read)",
        report.level,
        report.distribution_rows,
        report.distribution_unplaced,
        report.triggers,
        report.ai_bodies,
        report.player_only,
        report.nav_marks,
        report.unread_marks
    );
}

fn print_design(report: &DesignReport, layout: &ContentLayout) {
    let target = if report.written {
        layout.build_dir().display().to_string()
    } else {
        "nothing written".to_owned()
    };
    println!(
        "design: {} files, {} levels, {} errors -> {target}",
        report.files,
        report.levels,
        report.errors.len()
    );
    for error in &report.errors {
        println!("  {error}");
    }
}

/// What the content steps read besides the content folder.
#[derive(Clone, Copy)]
struct StepContext<'a> {
    /// The content folder.
    layout: &'a ContentLayout,
    /// The game install.
    install: &'a GameInstall,
    /// The design files.
    design_dir: &'a Path,
    /// The Server.pak file.
    server_pak: &'a Path,
    /// The gameplay remote config.
    remote_gameplay: &'a Path,
    /// The blocks of the map cut.
    map_blocks: usize,
}

/// The registry entry of `step`.
fn spec_of(step: Step) -> &'static StepSpec {
    STEPS
        .iter()
        .find(|spec| spec.step == step)
        .expect("every step is in the registry")
}

/// The levels `content build` runs `spec` at: its named levels, the levels `effect-areas`
/// reads, else none (the world steps take every level of the install).
fn build_levels(spec: &StepSpec) -> Vec<String> {
    let levels: &[&str] = match (spec.step, spec.levels) {
        (_, StepLevels::Named(levels)) => levels,
        (Step::EffectAreas, _) => &DEFAULT_EFFECT_AREA_LEVELS,
        _ => &[],
    };
    levels.iter().map(|&level| level.to_owned()).collect()
}

/// Runs `step` at `levels` and records the files it wrote in the manifest, with the other files
/// they were made from.
fn run_recorded(context: &StepContext<'_>, step: Step, levels: &[String]) -> Result<(), ToolError> {
    let written = run_step(context, step, levels)?;
    let others = made_from(spec_of(step), context.design_dir, context.server_pak);
    if others.is_empty() {
        record(context.layout, &written, MADE_BY)?;
    } else {
        record_made_from(context.layout, &written, MADE_BY, &others)?;
    }
    Ok(())
}

/// Runs one step of the registry at `levels` (the levels of its level files, or the levels
/// `effect-areas` reads); prints its report and returns the files it wrote.
fn run_step(
    context: &StepContext<'_>,
    step: Step,
    levels: &[String],
) -> Result<Vec<FileRef>, ToolError> {
    let layout = context.layout;
    let paks = || {
        PakIndex::open(context.install.dir()?)
            .map_err(CollisionError::from)
            .map_err(ToolError::from)
    };
    let source = || {
        context
            .install
            .dir()
            .and_then(|dir| GameSource::open(dir).map_err(ToolError::from))
    };
    let at_levels = |file: LevelFile| -> Vec<FileRef> {
        levels
            .iter()
            .map(|level| FileRef::level(file, level))
            .collect()
    };
    Ok(match step {
        Step::RetailBundle => {
            let summary = run_build(&source()?, layout)?;
            println!(
                "build: {} datasheets, {} rows, {} text files, {} text entries, {} duplicate text keys, {} keyless text entries -> {}",
                summary.datasheet_files,
                summary.rows,
                summary.text_files,
                summary.text_entries,
                summary.duplicate_text_keys,
                summary.keyless_text_entries,
                summary.path.display()
            );
            vec![FileRef::build(RETAIL_BUNDLE)]
        }
        Step::RetailWorld => {
            let reports = run_world(&source()?, layout)?;
            print_world(&reports);
            reports
                .iter()
                .map(|report| FileRef::level(RETAIL_WORLD, &report.level))
                .collect()
        }
        Step::Design => {
            run_design_step(layout, context.design_dir, DesignMode::Write)?;
            // `run_design` records the merged files itself.
            Vec::new()
        }
        Step::Water => {
            let index = paks()?;
            for level in levels {
                let report = build_level_water(&index, level, layout)?;
                println!(
                    "water {}: {} regions, {} nodes -> {}",
                    report.level,
                    report.regions,
                    report.nodes,
                    report.path.display()
                );
            }
            at_levels(WATER)
        }
        Step::Collision => {
            let index = paks()?;
            for level in levels {
                let started = std::time::Instant::now();
                let report = build_level_collision(&index, level, layout)?;
                print_collision(&report, started.elapsed());
            }
            at_levels(COLLISION)
        }
        Step::Roads => {
            let index = paks()?;
            for level in levels {
                print_roads(&build_level_roads(&index, level, layout)?);
            }
            at_levels(ROADS)
        }
        Step::LevelDoors => {
            let index = paks()?;
            for level in levels {
                let world = WorldFile::load(layout, level)?;
                print_level_doors(&build_level_doors(&index, &world, level, layout)?);
            }
            at_levels(LEVEL_DOORS)
        }
        Step::LootLocks => {
            let index = paks()?;
            let tables = ContentBundle::load(layout)?.tables;
            for level in levels {
                let world = WorldFile::load(layout, level)?;
                print_loot_locks(&build_loot_locks(&index, &tables, &world, level, layout)?);
            }
            at_levels(LOOT_LOCKS)
        }
        Step::QuestVolumes => {
            let index = paks()?;
            for level in levels {
                print_quest_volumes(&build_quest_volumes(&index, level, layout)?);
            }
            at_levels(QUEST_VOLUMES)
        }
        Step::TerritoryAreas => {
            print_territory_areas(&build_territory_areas(&paks()?, layout)?);
            at_levels(TERRITORY_AREAS)
        }
        Step::PlayerAttacks => {
            let out = layout.file(PLAYER_ATTACKS);
            let tables = ContentBundle::load(layout)?.tables;
            let rows = BundleRows::of(&tables);
            let (stances, report) =
                build_stances(&read_sources(&source()?, &rows)?, &rows, &tables);
            write_stances(&out, &stances)?;
            print_player_attacks(&report, &out);
            vec![FileRef::build(PLAYER_ATTACKS)]
        }
        Step::PlayerAbilities => {
            let out = layout.file(PLAYER_ABILITIES);
            let tables = ContentBundle::load(layout)?.tables;
            let rows = BundleRows::of(&tables);
            let (table, report) =
                build_abilities(&read_sources(&source()?, &rows)?, &rows, &tables);
            table.write(&out)?;
            print_player_abilities(&report, &out);
            vec![FileRef::build(PLAYER_ABILITIES)]
        }
        Step::SlayerRecipes => {
            let out = layout.file(SLAYER_RECIPES);
            let (rows, report) = build_recipes(context.install.dir()?, &source()?)?;
            let text = recipes_text(&rows).map_err(PlayerSlayerError::from)?;
            write_atomic(&out, &text).map_err(|source| PlayerSlayerError::Io {
                path: out.clone(),
                source,
            })?;
            print_slayer_recipes(&report, &out);
            vec![FileRef::build(SLAYER_RECIPES)]
        }
        Step::PlayerSlayer => {
            let out = layout.file(PLAYER_SLAYER);
            let recipes_path = layout.file(SLAYER_RECIPES);
            let recipes =
                std::fs::read_to_string(&recipes_path).map_err(|source| PlayerSlayerError::Io {
                    path: recipes_path,
                    source,
                })?;
            let rows = BundleRows::of(&ContentBundle::load(layout)?.tables);
            let (table, report) = build_slayer(&read_sources(&source()?, &rows)?, &recipes)
                .map_err(PlayerSlayerError::from)?;
            PlayerSlayer::write(&table, &out)?;
            print_player_slayer(&report, &out);
            vec![FileRef::build(PLAYER_SLAYER)]
        }
        Step::PlayerScript => {
            let out = layout.file(PLAYER_SCRIPT);
            let (mut table, report) = build_player_script(context.install.dir()?)?;
            table.host_calls = run_installed_script(&table, layout)?
                .answered()
                .map_err(PlayerScriptError::from)?;
            table.write(layout.client_build(), &out)?;
            print_player_script(&report, &out);
            vec![FileRef::build(PLAYER_SCRIPT)]
        }
        Step::LevelScripts => {
            let out = layout.file(LEVEL_SCRIPTS);
            let tables = ContentBundle::load(layout)?.tables;
            let names = level_script_names(&paks()?, &tables)?;
            let (table, report) = build_level_scripts(context.install.dir()?, &names)?;
            table.write(layout.client_build(), &out)?;
            print_level_scripts(&table, &report, &out);
            vec![FileRef::build(LEVEL_SCRIPTS)]
        }
        Step::DungeonGates => {
            let tables = ContentBundle::load(layout)?.tables;
            print_dungeon_gates(&build_dungeon_gates(&paks()?, &tables, layout)?);
            vec![FileRef::build(DUNGEON_GATES)]
        }
        Step::AbilityInstances => {
            let report = build_ability_instances(&source()?, layout)?;
            println!(
                "{}: {} typed slices of {} slices, {} limits",
                report.path.display(),
                report.typed,
                report.slices,
                report.limits
            );
            vec![FileRef::build(ABILITY_INSTANCES)]
        }
        Step::ClaimPlots => {
            let report = build_claim_plots(&source()?, layout)?;
            println!(
                "{}: {} claim plots of {} claim plot folder slices",
                report.path.display(),
                report.plots,
                report.slices
            );
            vec![FileRef::build(CLAIM_PLOTS)]
        }
        Step::MusicCharts => {
            let report = build_music_charts(&source()?, layout)?;
            println!(
                "{}: {} charts, {} notes",
                report.path.display(),
                report.charts,
                report.notes
            );
            vec![FileRef::build(MUSIC_CHARTS)]
        }
        Step::CampSlices => {
            let report = build_camp_slices(&source()?, layout)?;
            println!(
                "{}: {} camps ({} PvP) of {} camp folder slices",
                report.path.display(),
                report.camps,
                report.pvp_camps,
                report.slices
            );
            vec![FileRef::build(CAMP_SLICES)]
        }
        Step::TownStations => {
            let report = build_town_stations(&paks()?, layout)?;
            println!(
                "{}: {} station places, {} station slices, {} trading posts",
                report.stations_path.display(),
                report.slots,
                report.slices,
                report.trading_posts
            );
            println!(
                "{}: {:?}, {} house plots with doors",
                report.props_path.display(),
                report.props,
                report.plots
            );
            vec![FileRef::build(TOWN_STATIONS), FileRef::build(TOWN_PROPS)]
        }
        Step::StationBuildings => {
            let report = build_station_buildings(&source()?, layout)?;
            println!(
                "{}: {} buildings of {} station folder slices",
                report.path.display(),
                report.buildings,
                report.slices
            );
            vec![FileRef::build(STATION_BUILDINGS)]
        }
        Step::InteractionAnimations => {
            let report = build_interaction_animations(&source()?, layout)?;
            println!(
                "{}: {} slice names of {} slices with an interaction animation ({} slices with \
                 more than one left out: {:?})",
                report.path.display(),
                report.names,
                report.slices,
                report.ambiguous.len(),
                report.ambiguous
            );
            vec![FileRef::build(INTERACTION_ANIMATIONS)]
        }
        Step::AliasSpawners => {
            let report = build_alias_spawners(&source()?, layout)?;
            println!(
                "{}: {} alias spawners with {} entries, {} spawners of a named row, {} groups \
                 around a creature ({} aliases missing: {:?})",
                report.path.display(),
                report.spawners,
                report.entries,
                report.row_spawners,
                report.groups,
                report.missing_aliases.len(),
                report.missing_aliases
            );
            vec![FileRef::build(ALIAS_SPAWNERS)]
        }
        Step::RandomEncounters => {
            let report = build_random_encounters(&paks()?, layout)?;
            println!(
                "{}: {} random encounters with {} choices of {} mobs, of {} capitals ({} skipped); \
                 {} held spawners with {} mobs, of {} other capitals ({} \
                 unread), missing {:?}",
                report.path.display(),
                report.encounters,
                report.choices,
                report.mobs,
                report.capitals,
                report.skipped,
                report.held,
                report.held_mobs,
                report.scanned_capitals,
                report.unread_capitals,
                report.missing_slices
            );
            vec![FileRef::build(RANDOM_ENCOUNTERS)]
        }
        Step::SeasonalSpawns => {
            let report = build_seasonal_spawns(&paks()?, layout)?;
            println!(
                "{}: {} seasonal groups, {} gimmick groups ({} with an explosion), {} free-for-all \
                 chest groups, {} locations of {} capitals ({} skipped, missing {:?})",
                report.path.display(),
                report.groups,
                report.gimmicks,
                report.explosions,
                report.ffa_chests,
                report.locations,
                report.capitals,
                report.skipped,
                report.missing_slices
            );
            vec![FileRef::build(SEASONAL_SPAWNS)]
        }
        Step::StructureBoxes => {
            let report = build_structure_boxes(&paks()?, layout)?;
            println!(
                "{}: {} boxes of {} spawn group capitals ({} leaning left out, missing {:?})",
                report.path.display(),
                report.boxes,
                report.groups,
                report.leaning,
                report.missing_slices
            );
            vec![FileRef::build(STRUCTURE_BOXES)]
        }
        Step::MobPrefabs => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_mob_prefabs(&source()?, &paks()?, &tables, layout)?;
            print_mob_prefabs(&report);
            vec![FileRef::build(MOB_PREFABS)]
        }
        Step::SpawnerBuckets => {
            let report = build_spawner_buckets(&source()?, layout)?;
            println!(
                "{}: {} spawners with buff buckets, {} in place of the row's own ({} slices without \
                 an asset: {:?})",
                report.path.display(),
                report.spawners,
                report.replacing,
                report.uncatalogued.len(),
                report.uncatalogued
            );
            vec![FileRef::build(SPAWNER_BUCKETS)]
        }
        Step::SpellSlices => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_spell_slices(&paks()?, &tables, layout)?;
            println!(
                "{}: {} rows of {} slices (shots that no spell throws {:?}, missing {:?})",
                report.path.display(),
                report.rows,
                report.slices,
                report.not_thrown,
                report.missing
            );
            vec![FileRef::build(SPELL_SLICES)]
        }
        Step::ShotEntities => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_shot_entities(&source()?, &paks()?, &tables, layout)?;
            println!(
                "{}: {} shots, shared damage rows {:?}, skipped slices {:?}",
                report.path.display(),
                report.shots,
                report.shared,
                report.skipped
            );
            vec![FileRef::build(SHOT_ENTITIES)]
        }
        Step::WarForts => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_war_forts(&paks()?, &tables, layout)?;
            println!(
                "{}: forts of the territories {:?} with {} structures, {} structure kinds, {} \
                 turret kinds, {} level droppers",
                report.path.display(),
                report.territories,
                report.structures,
                report.structure_kinds,
                report.turret_kinds,
                report.level_droppers
            );
            vec![FileRef::build(WAR_FORTS)]
        }
        Step::InvasionForts => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_invasion_forts(&paks()?, &tables, layout)?;
            println!(
                "{}: {} forts, {} spawns, {} wave groups, {} objective slices",
                report.path.display(),
                report.territories.len(),
                report.spawns,
                report.groups,
                report.objectives
            );
            vec![FileRef::build(INVASION_FORTS)]
        }
        Step::OutpostStructures => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_outpost_structures(&paks()?, &tables, layout)?;
            println!(
                "{}: {} slices, spawners {:?}",
                report.path.display(),
                report.kinds,
                report.spawners
            );
            vec![FileRef::build(OUTPOST_STRUCTURES)]
        }
        Step::QuickCourses => {
            let report = build_quick_courses(&source()?, layout)?;
            println!(
                "{}: {} courses of {} course folder slices",
                report.path.display(),
                report.courses,
                report.slices
            );
            vec![FileRef::build(QUICK_COURSES)]
        }
        Step::Store => {
            let report = write_store_table(layout)?;
            println!(
                "{}: {} store mounts, {} token packs, {} entitlements every account holds",
                report.path.display(),
                report.mounts,
                report.tokens,
                report.held_by_all
            );
            vec![FileRef::build(STORE)]
        }
        Step::Leaderboards => {
            let report = write_leaderboard_table(layout)?;
            println!("{}: {} leaderboards", report.path.display(), report.boards);
            vec![FileRef::build(LEADERBOARDS)]
        }
        Step::TerritoryNames => {
            let report = write_territory_names(layout)?;
            println!(
                "{}: {} territories",
                report.path.display(),
                report.territories
            );
            vec![FileRef::build(TERRITORY_NAMES)]
        }
        Step::MapCut => {
            print_map_cut(&write_map_cut(layout, context.map_blocks)?);
            vec![FileRef::build(MAP_CUT)]
        }
        Step::HitVolumes => {
            let report = write_hit_volumes(layout, &source()?)?;
            println!(
                "{}: {} creature slices, {} hit volumes",
                report.path.display(),
                report.slices,
                report.volumes
            );
            vec![FileRef::build(HIT_VOLUMES)]
        }
        Step::TerritoryPlots => {
            let report = write_territory_plots(layout, &source()?)?;
            println!(
                "{}: {} territories, {} plots, {} plots without a territory",
                report.path.display(),
                report.territories,
                report.plots,
                report.without_territory
            );
            vec![FileRef::build(TERRITORY_PLOTS)]
        }
        Step::PlayerBuilds => {
            let report = write_player_builds(layout, context.remote_gameplay)?;
            println!(
                "{}: {} weapon masteries, {} tree nodes, {} shields, {} armor items",
                report.path.display(),
                report.weapons,
                report.nodes,
                report.shields,
                report.armor
            );
            vec![FileRef::build(PLAYER_BUILDS)]
        }
        Step::QuestGuide => {
            for report in write_quest_guides(layout, &source()?, &paks()?, levels)? {
                print_quest_guide(&report);
            }
            at_levels(QUEST_GUIDE)
        }
        Step::WayMap => {
            for level in levels {
                print_way_map(&write_way_map(layout, level)?);
            }
            at_levels(WAY_MAP)
        }
        Step::TileWays => {
            print_way_map(&write_tile_ways(layout)?);
            at_levels(WAY_MAP)
        }
        Step::CreatureAnimations => {
            let out = layout.file(CREATURE_ANIMATIONS);
            let tables = ContentBundle::load(layout)?.tables;
            let prefabs = MobPrefabs::load(layout)
                .map_err(content_tool::creature_animations::CreatureAnimationsError::from)?;
            let spells = SpellSlices::load(layout)
                .map_err(content_tool::creature_animations::CreatureAnimationsError::from)?;
            let dir = context.install.dir()?;
            let slices = (&prefabs, &spells);
            let (rows, poses, report) = build_rows(&GameSource::open(dir)?, dir, slices, &tables)?;
            write_rows(&out, &rows)
                .map_err(content_tool::creature_animations::CreatureAnimationsError::from)?;
            poses
                .write(&layout.file(CREATURE_POSES))
                .map_err(nw_content::creature_animations::CreatureAnimationsError::from)
                .map_err(content_tool::creature_animations::CreatureAnimationsError::from)?;
            print_creature_animations(&report, &out);
            println!(
                "  poses: {} creatures, {} clips, {} values",
                poses.index.creatures.len(),
                poses.index.tracks.len(),
                poses.values.len()
            );
            vec![
                FileRef::build(CREATURE_ANIMATIONS),
                FileRef::build(CREATURE_POSES),
            ]
        }
        Step::CatacombTiles => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_catacomb_tiles(&paks()?, &tables, layout)?;
            println!(
                "{}: {} tile variations, {} art tiles, {} plain slots, {} encounters, {} power-ups",
                report.path.display(),
                report.variations,
                report.art_tiles,
                report.props,
                report.encounters,
                report.power_ups
            );
            println!(
                "{}: {} art tiles with solids, {} shapes",
                report.collision_path.display(),
                report.solid_art_tiles,
                report.solid_bodies
            );
            vec![
                FileRef::build(CATACOMB_TILES),
                FileRef::level(COLLISION, CATACOMB_LEVEL),
            ]
        }
        Step::DungeonScripts => {
            let tables = ContentBundle::load(layout)?.tables;
            print_dungeon_scripts(&build_dungeon_scripts(&paks()?, &tables, layout)?);
            vec![FileRef::build(DUNGEON_SCRIPTS)]
        }
        Step::EncounterSlices => {
            let tables = ContentBundle::load(layout)?.tables;
            let report = build_encounter_slices(&paks()?, &tables, layout)?;
            println!(
                "{:?}: {:?} rows, {} creatures with signals, missing {:?}",
                report.paths, report.rows, report.creatures, report.missing
            );
            vec![
                FileRef::build(ENCOUNTER_ROOTS),
                FileRef::build(ENCOUNTER_OBJECTS),
            ]
        }
        Step::DungeonEntrances => {
            let report = build_dungeon_entrances(&paks()?, layout)?;
            println!("{}: {} slices", report.path.display(), report.slices);
            vec![FileRef::build(DUNGEON_ENTRANCES)]
        }
        Step::FtueEntities => {
            let tables = ContentBundle::load(layout)?.tables;
            print_tutorial_entities(&build_tutorial_entities(&paks()?, &tables, layout)?);
            vec![FileRef::build(FTUE_ENTITIES)]
        }
        Step::EffectAreas => {
            let tables = ContentBundle::load(layout)?.tables;
            print_effect_areas(&build_effect_areas(&paks()?, &tables, levels, layout)?);
            vec![FileRef::build(EFFECT_AREAS)]
        }
        Step::AiData => {
            let creatures = read_creatures(&layout.file(CREATURE_ANIMATIONS))?;
            let dir = context.install.dir()?;
            let tables = ContentBundle::load(layout)?.tables;
            let (data, report) = build_ai_data(
                &GameSource::open(dir)?,
                dir,
                context.server_pak,
                &creatures,
                (&tables, &PlayerAbilities::load(layout)?),
            )?;
            let path = data.save(layout)?;
            let reloaded = nw_ai::AiData::load(layout)?;
            if reloaded != data {
                return Err(ToolError::CountMismatch {
                    what: "AI data nodes",
                    expected: data.nodes.len(),
                    found: reloaded.nodes.len(),
                });
            }
            print_ai_data(&report, &path);
            vec![FileRef::build(AI_DATA)]
        }
    })
}

/// Runs the design step on `layout` in `mode`; an error when a design file has a problem.
fn run_design_step(
    layout: &ContentLayout,
    design_dir: &Path,
    mode: DesignMode,
) -> Result<(), ToolError> {
    let paths = DesignPaths {
        design_dir: design_dir.to_path_buf(),
        layout: layout.clone(),
    };
    let report = run_design(&paths, mode, MADE_BY)?;
    print_design(&report, layout);
    if report.errors.is_empty() {
        Ok(())
    } else {
        Err(ToolError::DesignErrors {
            count: report.errors.len(),
        })
    }
}

fn run(cli: Cli) -> Result<(), ToolError> {
    let pin = load_client_pin(&cli.client_build_config)?;
    let client_build = pin.steam_build_id.clone();
    let install = GameInstall::new(cli.game_dir, pin);
    // A command that reads no content file does not read the manifest either, so a bad one
    // stops only the commands that need it. `check-tables` reads the manifest itself and reports
    // a bad one.
    let layout = if cli.command.reads_content() {
        ContentLayout::open(&cli.content_dir, &client_build)?
    } else {
        ContentLayout::new(&cli.content_dir, &client_build)
    };
    let map_blocks = match &cli.command {
        Command::MapCut { blocks, .. } => *blocks,
        _ => DEFAULT_BLOCKS,
    };
    let context = StepContext {
        layout: &layout,
        install: &install,
        design_dir: &cli.design_dir,
        server_pak: &cli.server_pak,
        remote_gameplay: &cli.remote_gameplay,
        map_blocks,
    };
    let at_levels = |step: Step, levels: &[String]| run_recorded(&context, step, levels);
    let with_build_levels = |step: Step| at_levels(step, &build_levels(spec_of(step)));
    match cli.command {
        Command::Codegen { out_dir } => {
            let source = GameSource::open(install.dir()?)?;
            let summary = run_codegen(&source, &client_build, &out_dir)?;
            println!(
                "codegen: {} datasheets, {} table types, {} files written, {} stale files removed",
                summary.datasheet_files,
                summary.table_types,
                summary.files_written,
                summary.stale_files_removed
            );
        }
        Command::Content { action } => run_content(action, &context)?,
        Command::Build => with_build_levels(Step::RetailBundle)?,
        Command::World => with_build_levels(Step::RetailWorld)?,
        Command::Collision { levels } => at_levels(Step::Collision, &levels)?,
        Command::Roads { levels } => at_levels(Step::Roads, &levels)?,
        Command::Water { levels } => at_levels(Step::Water, &levels)?,
        Command::LevelDoors { levels } => at_levels(Step::LevelDoors, &levels)?,
        Command::LootLocks { levels } => at_levels(Step::LootLocks, &levels)?,
        Command::QuestVolumes { levels } => at_levels(Step::QuestVolumes, &levels)?,
        Command::TerritoryAreas => with_build_levels(Step::TerritoryAreas)?,
        Command::TownStations => with_build_levels(Step::TownStations)?,
        Command::EffectAreas { levels } => at_levels(Step::EffectAreas, &levels)?,
        Command::Design { check } => {
            let mode = if check {
                DesignMode::Check
            } else {
                DesignMode::Write
            };
            run_design_step(&layout, &cli.design_dir, mode)?;
        }
        Command::CreatureAnimations => with_build_levels(Step::CreatureAnimations)?,
        Command::AiData => with_build_levels(Step::AiData)?,
        Command::PlayerAttacks => with_build_levels(Step::PlayerAttacks)?,
        Command::PlayerAbilities => with_build_levels(Step::PlayerAbilities)?,
        Command::SlayerRecipes => with_build_levels(Step::SlayerRecipes)?,
        Command::PlayerSlayer => with_build_levels(Step::PlayerSlayer)?,
        Command::PlayerScript => with_build_levels(Step::PlayerScript)?,
        Command::LevelScripts => with_build_levels(Step::LevelScripts)?,
        Command::PlayerScriptListing { out } => {
            let table = PlayerScript::load(&layout)?;
            write_listing(&table, &out)?;
            println!(
                "player-script-listing: {} functions -> {}",
                table.functions.len(),
                out.display()
            );
        }
        Command::PlayerScriptRun { out } => {
            let run = run_installed_script(&PlayerScript::load(&layout)?, &layout)?;
            write_run(&run, &out)?;
            print_script_run(&run, &out);
        }
        Command::DungeonScripts => with_build_levels(Step::DungeonScripts)?,
        Command::EncounterSlices => with_build_levels(Step::EncounterSlices)?,
        Command::DungeonEntrances => with_build_levels(Step::DungeonEntrances)?,
        Command::FtueEntities => with_build_levels(Step::FtueEntities)?,
        Command::DungeonGates => with_build_levels(Step::DungeonGates)?,
        Command::MusicCharts => with_build_levels(Step::MusicCharts)?,
        Command::CatacombTiles => with_build_levels(Step::CatacombTiles)?,
        Command::CampSlices => with_build_levels(Step::CampSlices)?,
        Command::StationBuildings => with_build_levels(Step::StationBuildings)?,
        Command::InteractionAnimations => with_build_levels(Step::InteractionAnimations)?,
        Command::AliasSpawners => with_build_levels(Step::AliasSpawners)?,
        Command::RandomEncounters => with_build_levels(Step::RandomEncounters)?,
        Command::SeasonalSpawns => with_build_levels(Step::SeasonalSpawns)?,
        Command::StructureBoxes => with_build_levels(Step::StructureBoxes)?,
        Command::MobPrefabs => with_build_levels(Step::MobPrefabs)?,
        Command::SpawnerBuckets => with_build_levels(Step::SpawnerBuckets)?,
        Command::SpellSlices => with_build_levels(Step::SpellSlices)?,
        Command::ShotEntities => with_build_levels(Step::ShotEntities)?,
        Command::WarForts => with_build_levels(Step::WarForts)?,
        Command::InvasionForts => with_build_levels(Step::InvasionForts)?,
        Command::OutpostStructures => with_build_levels(Step::OutpostStructures)?,
        Command::ClaimPlots => with_build_levels(Step::ClaimPlots)?,
        Command::AbilityInstances => with_build_levels(Step::AbilityInstances)?,
        Command::QuickCourses => with_build_levels(Step::QuickCourses)?,
        Command::Store => with_build_levels(Step::Store)?,
        Command::Leaderboards => with_build_levels(Step::Leaderboards)?,
        Command::TerritoryNames => with_build_levels(Step::TerritoryNames)?,
        Command::MapCut { check: true, .. } => print_map_cut(&check_map_cut(&layout)?),
        Command::MapCut { check: false, .. } => with_build_levels(Step::MapCut)?,
        Command::HitVolumes => with_build_levels(Step::HitVolumes)?,
        Command::TerritoryPlots => with_build_levels(Step::TerritoryPlots)?,
        Command::PlayerBuilds => with_build_levels(Step::PlayerBuilds)?,
        Command::TileWays => with_build_levels(Step::TileWays)?,
        Command::WayMap { levels } => at_levels(Step::WayMap, &levels)?,
        Command::QuestGuide { levels } => at_levels(Step::QuestGuide, &levels)?,
        Command::CaptureCheck { ledgers, names } => {
            let names = match names {
                Some(names) => TypeNames::load(&install.dir()?.join(TYPE_INDEX_FILE), &names)?,
                None => TypeNames::default(),
            };
            let report = run_capture_check(&ledgers)?;
            print_capture(&report, &names);
            if !report.failures.is_empty() {
                return Err(ToolError::CaptureFailures {
                    count: report.failures.len(),
                });
            }
        }
        Command::MapTiles {
            level,
            y_index,
            formats_only,
        } => {
            let source = GameSource::open(install.dir()?)?;
            print_map_tiles(&run_map_tiles(
                &source,
                &level,
                &layout.map_dir(),
                y_index,
                formats_only,
            )?);
        }
        Command::ItemIcons => {
            let bundle = ContentBundle::load(&layout)?;
            let catalog = ItemCatalog::from_tables(&bundle.tables, &bundle.text);
            drop(bundle);
            let source = GameSource::open(install.dir()?)?;
            print_item_icons(&run_item_icons(
                &source,
                &catalog,
                &layout.item_icons_dir(),
            )?);
        }
        Command::CombatCheck { level, nwdb_dir } => {
            let tables = ContentBundle::load(&layout)?.tables;
            let data = CombatData::from_tables(&tables, &CombatRows::default())?;
            drop(tables);
            let world = WorldFile::load(&layout, &level)?;
            let nwdb = read_nwdb(&nwdb_dir)?;
            print_combat(
                &check(&data, &world.vitals, &nwdb.creatures),
                nwdb.unreadable,
            );
        }
        Command::DungeonTrace { ledger } => {
            for line in content_tool::dungeon_trace::dungeon_trace(&read_ledger(&ledger)?) {
                println!("{line}");
            }
        }
        Command::AiTrace { ledger, out } => {
            let creatures = read_creatures(&layout.file(CREATURE_ANIMATIONS))?;
            let trace = trace_ledger(&read_ledger(&ledger)?, &creatures);
            write_trace(&out, &trace)?;
            print_ai_trace(&trace, &out);
        }
        Command::CatacombCheck { game_mode, runs } => {
            let tables = ContentBundle::load(&layout)?.tables;
            let index = PakIndex::open(install.dir()?).map_err(CollisionError::from)?;
            let report = catacomb_check(&tables, &game_mode, runs, |wanted| {
                index
                    .paths(|path| wanted.contains(path))
                    .into_iter()
                    .collect()
            })?;
            print_catacombs(&report);
        }
        Command::Judge { recorded, table } => {
            let recorded = ContentLayout::new(&recorded, &client_build);
            for report in judge(&layout, &recorded, table.as_deref())? {
                println!("{report}");
            }
        }
        Command::CheckTables => {
            let report = check_tables(&layout);
            for line in report.lines() {
                println!("{line}");
            }
            let errors = report.count(Severity::Error);
            if errors > 0 {
                return Err(ToolError::TableCheck { errors });
            }
        }
    }
    Ok(())
}

/// `content build`, `content status` and `content migrate`.
fn run_content(action: ContentAction, context: &StepContext<'_>) -> Result<(), ToolError> {
    let layout = context.layout;
    let options = |rebuild| BuildOptions {
        rebuild,
        has_game_dir: context.install.is_given(),
        design_dir: context.design_dir.to_path_buf(),
        server_pak: context.server_pak.to_path_buf(),
    };
    match action {
        ContentAction::Build { rebuild } => {
            let options = options(rebuild);
            build_content(
                layout,
                &options,
                |spec| run_recorded(context, spec.step, &build_levels(spec)),
                |line| print_build_line(line, &options.server_pak),
            )?;
        }
        ContentAction::Status => {
            let rows = content_status(layout, &options(false))?;
            let key_width = rows.iter().map(|row| row.key.len()).max().unwrap_or(0);
            println!("{}:", layout.build_dir().display());
            for row in rows {
                println!(
                    "  {:key_width$}  {:12}  {:8}  {:8}  {}",
                    row.key,
                    row.topic,
                    row.source.label(),
                    row.state.label(),
                    row.made_at.as_deref().unwrap_or(NO_TIME)
                );
            }
        }
        ContentAction::Migrate { dry_run } => {
            let plan = plan_migration(layout)?;
            print_migration(&plan);
            if dry_run {
                println!("dry run: nothing was moved");
            } else {
                let retail_removed = migrate(layout, &plan)?;
                println!(
                    "{} files moved into {}{}",
                    plan.moves.len(),
                    layout.build_dir().display(),
                    if retail_removed {
                        "; the empty old retail folder is removed"
                    } else {
                        ""
                    }
                );
            }
        }
    }
    Ok(())
}

/// Prints what `content build` did with a step.
fn print_build_line(line: &BuildLine, server_pak: &Path) {
    let what = line.what;
    match &line.outcome {
        BuildOutcome::Built => println!("{what}: built"),
        BuildOutcome::Fresh => println!(
            "{what}: kept, its files are newer than their inputs (--rebuild builds it again)"
        ),
        BuildOutcome::NoGameDir => {
            println!("{what}: kept, it reads the game install and NW_GAME_DIR is not set")
        }
        BuildOutcome::NoServerPak => println!(
            "{what}: skipped: Server.pak not found. The current game build does not hold it. Log in to Steam with the account that owns the game, download depot {SERVER_PAK_STEAM_DEPOT} of app {SERVER_PAK_STEAM_APP} at manifest {SERVER_PAK_STEAM_MANIFEST} (the build of {SERVER_PAK_BUILD_DATE}), copy its assets/Server.pak to {}, then build again",
            server_pak.display()
        ),
    }
}

/// Prints every move of `plan` and the entries it leaves in place.
fn print_migration(plan: &MigratePlan) {
    for done in &plan.moves {
        match &done.kind {
            MoveKind::Rename => {
                println!("{} -> {}", done.from.display(), done.to.display());
            }
            MoveKind::RemoveDuplicate => println!(
                "{} removed: {} holds the same bytes",
                done.from.display(),
                done.to.display()
            ),
            MoveKind::LinkToRetail(retail) => println!(
                "{} -> {} (equal to its retail file: a hard link to {}; the old file is removed)",
                done.from.display(),
                done.to.display(),
                retail.display()
            ),
        }
    }
    for path in &plan.left {
        println!("left in place (no content file): {}", path.display());
    }
    for file in &plan.unrecorded {
        println!(
            "recorded in the manifest (already in place): {}",
            file.key()
        );
    }
}

fn print_effect_areas(report: &EffectAreasReport) {
    println!(
        "{}: {} slices read, level areas {:?} (from spawners {:?}), script areas {:?}, {} slices \
         with areas that a gate turns, {} that its triggers turn, {} creatures that carry areas, \
         stage areas {:?}, {} spells with areas, {} areas whose \
         volume does not read",
        report.path.display(),
        report.slices,
        report.level_areas,
        report.started_areas,
        report.script_areas,
        report.turned_slices,
        report.triggered_slices,
        report.creature_slices,
        report.stage_areas,
        report.spells,
        report.tally.unread_volumes
    );
    for (why, effects) in &report.tally.left_out {
        println!("  left out, {why:?}: {effects:?}");
    }
}

fn print_quest_guide(report: &QuestGuideReport) {
    println!(
        "{}: {} objectives, {} leaf tasks ({} with a place), {} NPCs",
        report.path.display(),
        report.objectives,
        report.tasks,
        report.placed_tasks,
        report.npcs
    );
    println!(
        "  {} gatherables with {} objects, {} loot containers, {} items ({} without a source), {} \
         recipes, {} stations, {} game modes ({} with a door)",
        report.gatherables.0,
        report.gatherables.1,
        report.containers,
        report.items.0,
        report.items.1,
        report.recipes,
        report.stations,
        report.modes.0,
        report.modes.1
    );
    println!(
        "  {} kinds of map events, {} elite chests, {} trigger areas",
        report.events, report.elite_chests, report.areas
    );
    println!(
        "  {} gates, {} with no known opener that a player does not work",
        report.gates.0, report.gates.1
    );
    println!(
        "  {} tasks with no source and no place: {}",
        report.unsourced.len(),
        report.unsourced.join(", ")
    );
    for (kind, guide_kinds) in &report.kinds_by_type {
        println!("  {kind}: {guide_kinds:?}");
    }
}

fn print_map_cut(report: &MapCutReport) {
    println!("{}: {} blocks", report.path.display(), report.blocks.len());
    for (number, (block, area)) in report.blocks.iter().zip(&report.areas_km2).enumerate() {
        let kind = match block.settlement {
            Some([x, y]) => format!("busy, settlement at {x:.0}, {y:.0}"),
            None => "quiet".to_owned(),
        };
        println!(
            "  block {number}: {area:.1} km2, weight {}, {kind}",
            block.weight
        );
    }
    for border in &report.borders {
        println!(
            "  border {}-{}: {:.0} m, {} roads, {} quest places, {} spawns, edge of the nearest settlement {:.0} m",
            border.blocks.0,
            border.blocks.1,
            border.length_m,
            border.roads,
            border.places,
            border.spawns,
            border.town_edge_m
        );
    }
    println!(
        "  all borders: {:.0} m, {} roads, {} quest places",
        report
            .borders
            .iter()
            .map(|border| border.length_m)
            .sum::<f32>(),
        report
            .borders
            .iter()
            .map(|border| border.roads)
            .sum::<u64>(),
        report
            .borders
            .iter()
            .map(|border| border.places)
            .sum::<u64>()
    );
    println!(
        "  smallest distance from the edge of a settlement to a border: {:.0} m",
        report.nearest_town_edge_m()
    );
    print_line_objects(&report.objects);
}

/// Prints the objects with a state that the players of two sims reach.
fn print_line_objects(objects: &LineObjects) {
    /// The places that a line names of a kind with many nodes.
    const PLACES: usize = 4;
    let place = |at: &AtLine| {
        format!(
            "{:.0}, {:.0} ({:.1} m, blocks {}-{})",
            at.at[0], at.at[1], at.gap_m, at.blocks.0, at.blocks.1
        )
    };
    println!(
        "  solids with a state near a border: {}",
        objects.solids.len()
    );
    for solid in &objects.solids {
        println!(
            "    entity {:016x} at {}{}",
            solid.entity,
            place(&solid.at),
            if solid.timed { ", with a timeline" } else { "" }
        );
    }
    println!(
        "  gather nodes near a border: {}",
        objects.nodes.values().map(Vec::len).sum::<usize>()
    );
    for (kind, nodes) in &objects.nodes {
        let places: Vec<String> = nodes.iter().take(PLACES).map(place).collect();
        println!("    {kind}: {}, {}", nodes.len(), places.join("; "));
    }
}

fn print_way_map(report: &WayMapReport) {
    println!(
        "{}: {} bytes, cells of {} m, {} floors ({} with no step, {} road, {} water), {} climbs, {} gaps, {} doors, {} jump pads with {} landings",
        report.path.display(),
        report.bytes,
        report.cell_m,
        report.floors,
        report.closed,
        report.roads,
        report.water,
        report.climbs,
        report.gaps,
        report.doors,
        report.pads,
        report.landings
    );
}

fn print_quest_volumes(report: &QuestVolumesReport) {
    println!(
        "{}: {} placements, {} slices read, {} quest volumes of {} tags, {} tagged entities with no volume ({} tags with no volume)",
        report.path.display(),
        report.placements,
        report.slices,
        report.volumes,
        report.tags,
        report.unread,
        report.tags_without_volume
    );
}

fn print_territory_areas(report: &TerritoryAreasReport) {
    println!(
        "{}: {} slices read, {} shapes of {} territories, {} territory entities with no polygon",
        report.path.display(),
        report.slices,
        report.areas,
        report.territories,
        report.unshaped
    );
}

fn print_level_doors(report: &LevelDoorsReport) {
    println!(
        "{}: {} capitals ({} slices not in the catalog), {} slices read, {} door slices, {} door capitals",
        report.path.display(),
        report.capitals,
        report.unresolved,
        report.slices,
        report.door_slices,
        report.doors
    );
}

fn print_loot_locks(report: &LootLocksReport) {
    println!(
        "{}: {} kinds of lock, {} locks, {} guards of them, {} lock slices left out: {:?}",
        report.path.display(),
        report.kinds,
        report.locks,
        report.guards,
        report.missing.len(),
        report.missing
    );
}

fn print_dungeon_gates(report: &DungeonGatesReport) {
    println!(
        "{}: {} levels, {} gates ({} blockers), {} timelines ({} without their asset), {} encounter slices with {} replicated entities",
        report.path.display(),
        report.levels,
        report.gates,
        report.blockers,
        report.timelines,
        report.unread_timelines,
        report.encounter_slices,
        report.encounter_entities
    );
    if !report.skipped_modes.is_empty() {
        println!(
            "game modes without a script: {}",
            report.skipped_modes.join(", ")
        );
    }
    for path in report.missing_slices.iter().take(SHOWN_FAILURES) {
        println!("not in the paks: {path}");
    }
}

fn print_dungeon_scripts(report: &DungeonScriptsReport) {
    println!(
        "{}: {} levels, {} encounters, {} stages, {} spawns, {} chests",
        report.path.display(),
        report.levels,
        report.encounters,
        report.stages,
        report.spawns,
        report.chests
    );
    println!(
        "open world spawn groups: {} encounters; {} of alias spawners; {} of spawners that wait for players; {} of a territory level's difficulty; {} encounters with spawner rules; {} with a schedule; {} detection volumes placed, {} of a shape not read",
        report.open_world_encounters,
        report.grouped_encounters,
        report.area_encounters,
        report.level_difficulties,
        report.encounters_with_spawner_rules,
        report.encounters_with_schedule,
        report.detectors,
        report.unread_detectors
    );
    println!(
        "target slices: {} spawner mobs ({} without a level), {} other slices",
        report.spawner_mobs, report.levelless_mobs, report.other_slices
    );
    if !report.skipped_modes.is_empty() {
        println!(
            "game modes without a script: {}",
            report.skipped_modes.join(", ")
        );
    }
    for path in report.missing_slices.iter().take(SHOWN_FAILURES) {
        println!("not in the paks: {path}");
    }
}

fn print_catacombs(report: &CatacombCheck) {
    println!(
        "{}: {} runs from cell {:?}: {} to {} tiles, {} to {} connectors",
        report.game_mode,
        report.runs,
        report.start_cell,
        report.tiles.0,
        report.tiles.1,
        report.connectors.0,
        report.connectors.1
    );
    println!(
        "run 0: cluster {}, theme {}, 1635 frame {:?}",
        report.first.cluster,
        report.first.theme.as_deref().unwrap_or("-"),
        report.first.frame()
    );
    for row in catacomb_map_rows(&report.first) {
        println!("  {row}");
    }
    if report.missing_slices.is_empty() {
        println!("every tile variation slice is in the paks");
    }
    for slice in &report.missing_slices {
        println!("missing tile slice: {slice}");
    }
}

/// Missing values printed per kind by `ai-data`.
const SHOWN_AI_GAPS: usize = 40;

fn print_ai_data(report: &AiDataReport, out: &Path) {
    println!(
        "ai-data: {} trees, {} shared nodes ({} expanded), {} creatures, {} archetypes, {} grids, {} CAGE actions -> {}",
        report.trees,
        report.nodes,
        report.expanded_nodes,
        report.creatures,
        report.archetypes,
        report.grids,
        report.cage_actions,
        out.display()
    );
    println!(
        "archetypes with a Server.pak tree {}, a grid {}, an animation database {}; fragment entries {}, with a length {}",
        report.with_tree,
        report.with_grid,
        report.with_animation_database,
        report.variants,
        report.timed_variants
    );
    println!(
        "trees named by slices and not in Server.pak: {}",
        report.missing_trees.len()
    );
    for (tree, slices) in report.missing_trees.iter().take(SHOWN_AI_GAPS) {
        println!("  {tree}: {} slices", slices.len());
    }
    println!("creatures with a tree of ours: {}", report.filled_trees);
    println!(
        "creatures that lost moves to our filters: {}",
        report.removed_moves.len()
    );
    for (slice, moves) in &report.removed_moves {
        println!("  {slice}");
        for (why, tasks) in moves {
            let tasks: Vec<&str> = tasks.iter().map(String::as_str).collect();
            println!("    {}: {}", why.reason(), tasks.join(", "));
        }
    }
    println!(
        "creatures whose slice brings more after a signal: {}",
        report.later_spawns.len()
    );
    for (slice, later) in &report.later_spawns {
        let later: Vec<&str> = later.iter().map(String::as_str).collect();
        println!("  {slice}: {}", later.join(", "));
    }
    for (gap, slices) in &report.fight_gaps {
        let what = match gap {
            FightGap::NoTree => "HAS NO TREE",
            FightGap::NoAttack => "HAS NO ATTACK IN ITS TREE",
            FightGap::Harmless => {
                println!("creatures with no attack in their grid: {slices:?}");
                continue;
            }
        };
        for slice in slices {
            println!("WARNING: {slice} {what}");
        }
    }
    println!(
        "slices whose tree runs a task their grid lacks: {}",
        report.missing_tasks.len()
    );
    for (slice, tasks) in report.missing_tasks.iter().take(SHOWN_AI_GAPS) {
        println!("  {slice}: {tasks:?}");
    }
    println!(
        "hit shape paths: {}, of a joint in the bind pose {}, damage clips without a path {}",
        report.hit_shapes,
        report.bind_posed_shapes,
        report.shape_faults.values().sum::<usize>()
    );
    for (reason, clips) in report.shape_faults.iter().take(SHOWN_AI_GAPS) {
        println!("  {reason}: {clips} clips");
    }
    println!("clips of Unknown length: {}", report.unknown_clips.len());
    for (clip, reason) in report.unknown_clips.iter().take(SHOWN_AI_GAPS) {
        println!("  {clip}: {reason}");
    }
    println!(
        "fragment entries of Unknown length: {} in {} animation databases",
        report.unknown_fragments.values().sum::<usize>(),
        report.unknown_fragments.len()
    );
    println!(
        "ranged attacks: {}, ammo of the mobs: {}, projectile slices of the mob ranged clips and \
         the ammo: {}, with an entity: {}",
        report.ranged_attacks, report.ammo, report.projectile_slices, report.projectile_entities
    );
    println!("files not used: {}", report.skipped.len());
    for (file, reason) in &report.skipped {
        println!("  {file}: {reason}");
    }
}

fn print_ai_trace(trace: &AiTrace, out: &Path) {
    let stats = &trace.stats;
    println!(
        "ai-trace: {} mob lifetimes, {} mob states, {} player positions, {} player hits ({} by an unknown attacker) -> {}",
        trace.mobs.len(),
        stats.mob_states,
        trace.player.len(),
        trace.player_hits.len(),
        stats.unknown_attackers,
        out.display()
    );
    println!(
        "  {} bundles, {} groups, {} resyncs, {} other-component states, {} bad scope blobs",
        stats.bundles,
        stats.groups,
        stats.resyncs,
        stats.other_component_states,
        stats.bad_scope_blobs
    );
}

fn print_player_attacks(report: &PlayerAttacksReport, out: &Path) {
    println!(
        "player-attacks: {} stances -> {}",
        report.stances,
        out.display()
    );
    for (stance, why) in &report.skipped {
        println!("  skipped {stance}: {why}");
    }
}

fn print_slayer_recipes(report: &SlayerRecipesReport, out: &Path) {
    println!(
        "slayer-recipes: {} script members ({} sequences, {} states, {} others), {} named, {} \
         with clips, {} with tags, {} tag bits learned, {} clip names of {} databases ({} not \
         read) -> {}",
        report.members,
        report.sequences,
        report.states,
        report.others,
        report.named,
        report.with_clips,
        report.tagged,
        report.tags_solved,
        report.clip_names,
        report.databases,
        report.bad_databases,
        out.display()
    );
}

fn print_player_slayer(report: &PlayerSlayerReport, out: &Path) {
    println!(
        "player-slayer: {} fragments, {} entries, {} sequences ({} named, {} with tags) \
         -> {}",
        report.fragments,
        report.entries,
        report.sequences,
        report.named,
        report.tagged,
        out.display()
    );
}

/// Runs the script of `table` through with the inputs and the rows of `layout`.
fn run_installed_script(
    table: &PlayerScript,
    layout: &ContentLayout,
) -> Result<ScriptRun, ToolError> {
    let inputs = PlayerAbilities::load(layout)?.inputs;
    let tables = ComponentTables::from_tables(&ContentBundle::load(layout)?.tables);
    Ok(run_script(table, inputs, tables)?)
}

fn print_script_run(run: &ScriptRun, out: &Path) {
    let really = run
        .calls
        .iter()
        .filter(|call| run.came_to.contains_key(call));
    println!(
        "player-script-run: {} states, {} sequences, {} steps, {} calls of the server ({} on a real path), {} without an answer -> {}",
        run.states,
        run.sequences,
        run.steps.len(),
        run.calls.len(),
        really.count(),
        run.gaps.len(),
        out.display()
    );
    for gap in &run.gaps {
        println!("player-script-run: no answer: {gap}");
    }
}

fn print_level_scripts(table: &LevelScripts, report: &LevelScriptsReport, out: &Path) {
    println!(
        "{}: {} modules, {} functions, {} left out",
        out.display(),
        table.modules.len(),
        report.functions,
        report.left_out.len()
    );
    for line in &report.left_out {
        println!("  {line}");
    }
    if !report.no_module.is_empty() {
        println!("  no module for the script names {:x?}", report.no_module);
    }
}

fn print_player_script(report: &PlayerScriptReport, out: &Path) {
    println!(
        "player-script: {} roots, {} functions, {} built-ins, {} animations, {} data bytes -> {}",
        report.roots,
        report.functions,
        report.built_ins,
        report.animations,
        report.data_bytes,
        out.display()
    );
    for address in &report.left_out {
        println!("player-script: left out {address:#x}: it uses a value the reader cannot give");
    }
}

fn print_player_abilities(report: &PlayerAbilitiesReport, out: &Path) {
    println!(
        "player-abilities: {} input actions, {} hits, {} spells, {} cooldowns, {} accuracy values -> {}",
        report.inputs,
        report.hits,
        report.spells,
        report.cooldowns,
        report.accuracy,
        out.display()
    );
    for (part, why) in &report.skipped {
        println!("  skipped {part}: {why}");
    }
}

fn print_creature_animations(report: &CreatureAnimationsReport, out: &Path) {
    println!(
        "creature-animations: {} of {} creature assets -> {}",
        report.creatures,
        report.assets,
        out.display()
    );
    for (asset, why) in &report.skipped {
        println!("  skipped {asset}: {why}");
    }
    println!(
        "  {} vitals rows name the creature slice their spawners spawn",
        report.spawned_vitals
    );
}

fn print_mob_prefabs(report: &MobPrefabsReport) {
    println!(
        "mob prefabs: {} prefabs of {} vitals ids, {} of minion rows alone, from {} creature \
         slices ({} slices read)",
        report.entries,
        report.vitals_ids,
        report.minions,
        report.creature_slices,
        report.slices_read
    );
    println!("  bodies of the creature slices: {:?}", report.bodies);
    if !report.uncatalogued.is_empty() {
        println!(
            "  not in the asset catalog: {}",
            report.uncatalogued.join(", ")
        );
    }
    for item in &report.unindexed_items {
        println!("  paperdoll item without an item row: {item}");
    }
}

fn print_map_tiles(report: &MapTilesReport) {
    println!("map-tiles: tiles per level {:?}", report.per_level);
    println!("formats: {:?}", report.formats);
    println!("unreadable tiles (left out): {}", report.unreadable.len());
    for (path, reason) in &report.unreadable {
        println!("  {path}: {reason}");
    }
}

fn print_item_icons(report: &ItemIconsReport) {
    println!(
        "item-icons: {} of {} icon names written",
        report.written, report.wanted
    );
    println!("formats: {:?}", report.formats);
    println!("icon names with no pak entry: {}", report.missing.len());
    println!("unreadable icons (left out): {}", report.unreadable.len());
    for (path, reason) in &report.unreadable {
        println!("  {path}: {reason}");
    }
}

fn print_combat(report: &CombatCheck, unreadable: usize) {
    println!(
        "combat-check: {} spawns, {} without a mob type row, {} without a level row",
        report.spawns, report.without_type, report.without_level
    );
    println!(
        "nwdb: {} of {} creature records match our max health, {} more match it at another level ({} files unreadable)",
        report.nwdb_matched, report.nwdb_records, report.nwdb_other_level, unreadable
    );
    for mismatch in &report.mismatches {
        let ours = mismatch
            .ours
            .map_or_else(|| "no rows".to_owned(), |ours| ours.to_string());
        println!(
            "  {} level {}: nwdb {}, ours {ours}",
            mismatch.vitals_id, mismatch.level, mismatch.nwdb
        );
    }
}

fn run_capture_check(ledgers: &[PathBuf]) -> Result<CaptureReport, ToolError> {
    let mut report = CaptureReport::default();
    for path in ledgers {
        let bytes = std::fs::read(path).map_err(|source| CaptureError::Io {
            path: path.clone(),
            source,
        })?;
        report.check_ledger(path, &bytes)?;
    }
    Ok(report)
}

fn print_capture(report: &CaptureReport, names: &TypeNames) {
    println!(
        "capture-check: {} files, {} + {} datagrams (server, client), {} + {} messages, {} inline-UUID types, {} decode failures",
        report.files,
        report.datagrams[SERVER_TO_CLIENT as usize],
        report.datagrams[CLIENT_TO_SERVER as usize],
        report.messages[SERVER_TO_CLIENT as usize],
        report.messages[CLIENT_TO_SERVER as usize],
        report.inline_uuid_messages,
        report.failures.len()
    );
    let registration = &report.registration;
    println!(
        "registration: {} responses; status {:?}; four bytes {:?}; versions {:?}; token lengths {:?}; clock within {} ms",
        registration.responses,
        registration.statuses,
        registration.flags,
        registration.versions,
        registration.token_lengths,
        registration.max_clock_offset_ms
    );
    println!(
        "M4 bodies decoded and encoded to the same bytes, by type: {:?}",
        report.bodies
    );
    println!(
        "bundle members decoded and encoded to the same bytes, by class: {:?}; payloads read to the end: {}",
        report.members, report.complete_payloads
    );
    println!(
        "new connections inside a capture context: {}",
        report.connections
    );
    for (direction, label) in [
        (SERVER_TO_CLIENT, "server to client"),
        (CLIENT_TO_SERVER, "client to server"),
    ] {
        let mut types: Vec<(u64, u64)> = report
            .types
            .iter()
            .filter(|((from, _), _)| *from == direction)
            .map(|((_, index), count)| (*index, *count))
            .collect();
        types.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
        println!("types {label}: {} kinds", types.len());
        for (index, count) in types.iter().take(TOP_TYPES) {
            println!(
                "  {index:>5} {count:>9} {}",
                names.name(*index).unwrap_or("")
            );
        }
    }
    for failure in report.failures.iter().take(SHOWN_FAILURES) {
        println!(
            "  failure: {} record {}: {}",
            failure.file.display(),
            failure.record,
            failure.reason
        );
    }
}

fn print_world(reports: &[LevelReport]) {
    for report in reports {
        print_level_summary(
            &format!("world {}", report.level),
            &report.counts,
            report.file_bytes,
            &report.skipped,
            &report.unmatched,
        );
        println!("  file: {}", report.path.display());
    }
    let totals = world_totals(reports);
    print_level_summary(
        &format!("world total ({} levels)", totals.levels),
        &totals.counts,
        totals.file_bytes,
        &totals.skipped,
        &totals.unmatched,
    );
}

fn print_level_summary(
    label: &str,
    counts: &RecordCounts,
    file_bytes: u64,
    skipped: &SkipCounts,
    unmatched: &UnmatchedIds,
) {
    println!(
        "{label}: {} regions ({} with terrain), {} npcs, {} vitals, {} gatherables, {} lore, {} landmarks, {} encounters, {} capitals, {} spawned slices, {} stations, {file_bytes} bytes",
        counts.regions,
        counts.terrain_regions,
        counts.npcs,
        counts.vitals,
        counts.gatherables,
        counts.lore,
        counts.landmarks,
        counts.encounters,
        counts.capitals,
        counts.spawned,
        counts.stations,
    );
    for (section, records) in &skipped.sections {
        println!("  skipped section {section:08x}: {records} records");
    }
    for ((section, field), count) in &skipped.fields {
        println!("  skipped field {section:08x}/{field:08x}: {count}");
    }
    println!(
        "  unmatched ids: {} npcs, {} vitals, {} gatherables, {} lore",
        unmatched.npcs, unmatched.vitals, unmatched.gatherables, unmatched.lore
    );
}

fn print_tutorial_entities(report: &TutorialEntitiesReport) {
    let level = &report.level;
    println!(
        "{}: {} entities, {} creatures, missing {:?}",
        report.path.display(),
        level.entities.len(),
        level.creatures.len(),
        report.missing
    );
}

/// The bytes of the ledger file `path`.
fn read_ledger(path: &Path) -> Result<Vec<u8>, ToolError> {
    std::fs::read(path).map_err(|source| ToolError::ContentIo {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// The argument `id` of the command line.
    fn argument(id: &str) -> clap::Arg {
        Cli::command()
            .get_arguments()
            .find(|argument| argument.get_id() == id)
            .cloned()
            .unwrap_or_else(|| panic!("no argument {id}"))
    }

    #[test]
    fn effect_areas_are_read_for_the_tutorial_and_no_level_twice() {
        let levels = std::collections::BTreeSet::from(DEFAULT_EFFECT_AREA_LEVELS);
        assert_eq!(levels.len(), DEFAULT_EFFECT_AREA_LEVELS.len());
        assert!(levels.contains(TUTORIAL_LEVEL));
    }

    #[test]
    fn water_defaults_match_content_build_and_allow_a_single_level() {
        let water_levels = |args: &[&str]| {
            let cli = Cli::try_parse_from(args).expect("water command");
            let Command::Water { levels } = cli.command else {
                panic!("expected water");
            };
            levels
        };
        let levels = water_levels(&["content-tool", "water"]);
        assert_eq!(levels, build_levels(spec_of(Step::Water)));
        let names: std::collections::BTreeSet<_> = levels.iter().map(String::as_str).collect();
        assert_eq!(names.len(), levels.len());
        assert_eq!(names.len(), 17);
        assert!(names.contains(TUTORIAL_LEVEL));
        assert!(names.contains(OPEN_WORLD_LEVEL));
        assert!(names.contains("nw_dungeon_greatcleave_00"));
        assert_eq!(
            water_levels(&["content-tool", "water", "ftue_v2"]),
            ["ftue_v2"]
        );
    }

    #[test]
    fn the_content_folder_follows_nw_content_dir_with_the_layout_default() {
        let content_dir = argument("content_dir");
        assert_eq!(
            content_dir.get_env(),
            Some(std::ffi::OsStr::new(CONTENT_DIR_ENV))
        );
        assert_eq!(
            content_dir.get_default_values(),
            [std::ffi::OsStr::new(DEFAULT_CONTENT_DIR)]
        );
        let server_pak = argument("server_pak");
        assert_eq!(
            server_pak.get_env(),
            Some(std::ffi::OsStr::new(SERVER_PAK_ENV))
        );
    }

    #[test]
    fn the_folders_are_options_of_the_tool_not_of_a_command() {
        let cli = Cli::try_parse_from([
            "content-tool",
            "--content-dir",
            "/srv/content",
            "--design-dir",
            "design",
            "--server-pak",
            "Server.pak",
            "content",
            "build",
        ])
        .expect("command line");
        assert_eq!(
            (cli.content_dir, cli.design_dir, cli.server_pak),
            (
                PathBuf::from("/srv/content"),
                PathBuf::from("design"),
                PathBuf::from("Server.pak")
            )
        );
        assert!(Cli::try_parse_from(["content-tool", "ai-data", "--server-pak", "x"]).is_err());
    }
}
