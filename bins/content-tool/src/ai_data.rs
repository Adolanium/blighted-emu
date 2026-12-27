// SPDX-License-Identifier: AGPL-3.0-or-later
//! `ai-data`: builds the AI data file (`mobs/ai-data.bin`, read by `nw_ai::data::AiData`)
//! from Server.pak and the game paks (behavior-tree study 2026-09-18, sections 2.4, 3 and 5.1).
//!
//! - Every Server.pak `.behaviortree` goes into one shared node arena (`nw_ai::decode`).
//! - Every creature slice of the creature animation table gives an archetype: its
//!   `BehaviorTreeComponent.m_behaviorTreeAssets`, `m_configParams`, auto-evaluated keys,
//!   vision and aggro values, targeting profile, navigation configs (`m_navConfigs`), body slope,
//!   CAGE grid, animation database, damage table (and its datasheet's unique id) and main-hand
//!   item (field names Observed: each field CRC is the
//!   lower-case CRC32 of the name, study `fieldnames-all.tsv`; `m_actionGridNew` is the
//!   `0x0d5832e9` field of `creature_animations`).
//! - Every grid action list `Action` whose `IfHTNCAGEAction` or `IfBehaviorTreeTask` names a task
//!   becomes a CAGE action: fragment, completion offsets, `SetMannequinTag` activities, motion
//!   multiplier, and the fragment's entries in the creature's animation database with their
//!   length and procedural clips (`CAGE-Damage`, `Homing`, ...).
//! - A fragment's length comes from its base animation layer: each clip plays its `.caf` length
//!   (`MotionParams` chunk: frames x ticks per frame x seconds per tick) from its blend
//!   `StartTime`, divided by its `speed`; a blend space plays the length its example clips share.
//!   A length that cannot be read is Unknown and listed in the report; nothing is filled in.
//! - Every targeting profile that a tree or a creature slice names ([`targeting`]).

mod beams;
mod brought;
mod hearing;
mod hit_shapes;
pub(crate) mod launchers;
mod targeting;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use nw_ai::data::{
    AiData, AmmoPlace, ArcTrajectory, Archetype, BlockActivity, BlockEffect, CageAction,
    CageCondition, Completion, Creature, CreatureAmmo, DamageTableRows, DelayedEvent,
    EffectActivity, EffectRemoval, EntityTrigger, FacingLength, FacingMode, FragmentCase,
    FragmentLength, FragmentVariant, Grid, Landing, NavConfig, OutOfReach, ProcWindow,
    ProjectileEntity, ProjectileImpact, ProjectileSlice, RangedAttack, RangedAttackStream,
    SPAWN_SLICE_CLIP, SPAWN_SLICE_CONDITION, SliceTriggerRef, TagActivity, TagCase, TagEffect,
    TreeRef, Vision,
};
use nw_ai::decode::{DecodeError, ServerPakError, TreeDecoder, decode_entries, server_pak_entries};
use nw_ai::node::{AssetRef as AiAssetRef, Node, NodeId, NodeKind};
use nw_ai::value::{CompareOp, Condition as FactTest, KeyId, NameId, Param, Value};
use nw_content::Tables;
use nw_content::combat::CombatSource;
use nw_content::creature_animations::CreatureRow;
use nw_content::player_abilities::PlayerAbilities;
use nw_content::player_attacks::{AttackMotion, ShapePath};
use nw_content::tree_things::{
    BROUGHT_THINGS, LANDING_CREATURES, TREE_THINGS, TreeThing, comes_as_a_thing,
};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, slice_assets_in};
use nw_formats::azcs::{decode_azcs, is_azcs};
use nw_formats::caf::Caf;
use nw_formats::datasheet::Datasheet;
use nw_formats::mannequin::{
    ActionList, AnimClip, AnimDatabase, BlockActivity as NwBlockActivity, BlockChange, CageGrid,
    Condition, DeathActivity, EngineTest, EntityTrigger as NwEntityTrigger, Fragment,
    FragmentCase as NwFragmentCase, GridList, MannequinError, Node as XmlNode, ProcClip,
    ReviveActivity, StackTest, StaminaActivities, StateCase, StatusEffectChange, StatusTest,
    TagActivity as NwTagActivity, TagChange, ValueCompare, parse_tree, same_condition_name,
};
use nw_formats::objectstream::{Element, lowercase_crc32, parse_object_stream};
use nw_formats::pak::{PakArchive, PakError, find_paks};
use nw_formats::skeleton::Skeleton;
use nw_oodle::KrakenDecompressor;
use nw_sim_core::hit_tests::{DAMAGED_POWER_TEST, DAMAGED_TEST, STUNNED_TEST};
use nw_world::level_script::{
    AssetRef, DELAYED_EVENT_TYPE, DETECTABLE_OBJECT_TYPE, NETWORK_POSITION_TYPE,
    PROJECTILE_COMPONENT_TYPE, SPARES_DOWNED, asset as level_asset, pak_path,
};
use nw_world::slice_triggers::slice_triggers;
use nw_world::stations::OWNERSHIP;

use crate::collision::{COLLISION_FILTERS_ENTRY, CollisionFilters};
use crate::creature_animations::{
    ammo_items, item_weapons, read_databases, read_entries, slice_character, text_of, weapon_item,
};
use crate::error::ToolError;
use crate::fight_report::{FightGap, RemovedMoves, fight_gap};
use crate::later_tree_changes::{LaterChangeError, make_later_changes};
use crate::level_doors::replica_index;
use crate::melee_shapes::{RootPath, root_path_on};
use crate::player_attacks::{
    RANGED_ATTACK_DATABASE, RANGED_CLIP, ammo_slice, ranged_attack_entries, ranged_attacks,
    root_motion, slice_flight,
};
use crate::source::GameSource;
use crate::spell_slices::slice_paths as spell_slice_paths;
use crate::stand_in_trees::{StandInError, fill_missing_trees, stand_in_trees};
use crate::wipes::Wipes;

use self::beams::{SliceBeam, slice_beams};
use self::brought::{brought_things, comes_with, hit_thing, landing_thing, takes_hit_along};
use self::hit_shapes::{BodyKey, HitBodies, HitBody, HitShapes, damage_fragments, fragment_start};
use self::launchers::{
    LAUNCHER_SLICES, OwnSpawn, ShotNames, SliceLauncher, launchers, own_launchers, own_slices,
    own_spawns,
};
use self::targeting::targeting_profiles;

/// the fragment that a creature plays while things hang on its joints (`tendril_leviathan_base`
/// plays it from the start of the fight to its end).
///
/// Observed (404): the lines of sight of the 16 hits on the eyes of both arms pass 0.4 m from the
/// eyes of its first pose, 0.8 m at the most; they pass 13 m from those of the bind pose.
///
/// A creature without it hangs its things as it stands in a fight. Observed (retail, in the frame of
/// the owner in `Combat_Idle`: right, forward, up): the focus of the mammoth of First Light at (0.0,
/// 0.34, 7.24) (937, 971), the flower of the hercyne broodmother at (-0.15, -0.7, 2.92) (981, 999,
/// 1018); in her `Intro_Idle` it is 5.6 m behind her and 15.3 m up.
const HANGING_FRAGMENTS: [&str; 2] = ["Tethered_Idle", "Combat_Idle"];

/// Where the user keeps the retrieved Server.pak (server-pak note).
pub const DEFAULT_SERVER_PAK: &str = "local-data/server-pak/Server.pak";
/// The Steam app of the game.
pub const SERVER_PAK_STEAM_APP: u32 = 1_063_730;
/// The Steam depot that holds Server.pak.
pub const SERVER_PAK_STEAM_DEPOT: u32 = 1_063_731;
/// The depot manifest that holds Server.pak. Later builds, the pinned client build too, do not
/// hold the file.
pub const SERVER_PAK_STEAM_MANIFEST: u64 = 3_129_454_692_625_577_733;
/// The date of the game build of [`SERVER_PAK_STEAM_MANIFEST`].
pub const SERVER_PAK_BUILD_DATE: &str = "2024-02-13";
/// The environment variable that names the Server.pak file of `content-tool`.
pub const SERVER_PAK_ENV: &str = "NW_SERVER_PAK";
/// The `CAGE-RangedAttack` parameter that names the projectile slice.
pub(crate) const SLICE_OVERRIDE_PARAM: &str = "SliceOverride";
/// The folder of the dynamic slices in the asset catalog.
const SLICES_FOLDER: &str = "slices/";
/// where the slices of the creatures and of their spells lie
const CREATURE_SLICES: &str = "slices/characters/";
/// The column of a damage table's row ids.
const DAMAGE_ID_COLUMN: &str = "DamageID";
/// The projectile component's slice to spawn where it hits.
const SPAWN_ON_HIT: &str = "m_spawnOnHitAsset";
/// The projectile component's stay after a hit.
pub(crate) const STUCK_LIFETIME: &str = "m_stuckLifetime";
/// A damage component's hit (Observed in the grenadier bomb's explosion and the anchor's impact:
/// `m_damageData` > `m_damageDataTable`, `m_damageDataEntry`; the radius of its `m_shape`).
const DAMAGE_DATA: &str = "m_damageData";
const DAMAGE_DATA_TABLE: &str = "m_damageDataTable";
const DAMAGE_DATA_ENTRY: &str = "m_damageDataEntry";
const DAMAGE_SHAPE: &str = "m_shape";
const SHAPE_RADIUS: &str = "m_radius";
/// A delayed event component's delay.
const DELAY_SECONDS: &str = "m_timeDelaySeconds";
/// A ranged attack's arc settings (field names from the client's reflection strings).
const ARC_SETTINGS: &str = "m_arcTrajectorySettings";
const ARC_ENABLED: &str = "m_useArcTrajectories";
const ARC_LOB_MIN: &str = "m_lobHeightMin";
const ARC_LOB_MAX: &str = "m_lobHeightMax";
const ARC_GRAVITY_MIN: &str = "m_gravityOverrideMin";
const ARC_GRAVITY_MAX: &str = "m_gravityOverrideMax";
const ARC_DISTANCE_MIN: &str = "m_distanceLerpMin";
const ARC_DISTANCE_MAX: &str = "m_distanceLerpMax";

/// Slice fields (Observed names).
const TREE_ASSETS: &str = "m_behaviorTreeAssets";
const ASSET_REF: &str = "m_assetRef";
const CONFIG_PARAMS: &str = "m_configParams";
const CONFIG_NAME: &str = "m_name";
const CONFIG_VALUE: &str = "m_value";
const AUTO_EVALUATE: &str = "m_autoEvaluateBlackboardVariables";
const AUTO_EVALUATION_FREQUENCY: &str = "m_autoEvaluationFrequency";
const AMBIENT_VISION: &str = "m_ambientVisionProfile";
const COMBAT_VISION: &str = "m_combatVisionProfile";
const NOISE_LIST: &str = "m_AIAudioTriggerConfiguration";
const VISION_ANGLE: &str = "m_visionAngle";
const VISION_DISTANCE: &str = "m_visionDistance";
const GROUP_AGGRO_DISTANCE: &str = "m_groupAggroDistance";
const GROUP_AGGRO_CAP: &str = "m_groupAggroShareCap";
/// The `PerceptionComponentServerFacet` field that names the collision filter of its call for help.
const CALL_FILTER: &str = "m_targetSelectionSharingFilter";
/// `CharacterComponent` (the client's class table).
pub(crate) const CHARACTER_COMPONENT_TYPE: [u8; 16] =
    0x1540_7caa_4970_4d06_8b5c_612f_ba11_bb45_u128.to_be_bytes();
/// The components that give a creature a body that a call finds. Observed: each of the 1,261 AI
/// slices has one or both; on 1,023 pairs of retail captures the first alone gives the same answer.
const BODY_COMPONENT_TYPES: [[u8; 16]; 2] = [CHARACTER_COMPONENT_TYPE, DETECTABLE_OBJECT_TYPE];
/// Their field that names the body's collision filter.
const BODY_FILTER: &str = "m_strFilter";
const TARGETING_PROFILE: &str = "m_targetingProfile";
const OVERRIDE_AGGRO_DELAY: &str = "m_overrideAggroDelay";
const AGGRO_DELAY: &str = "m_aggroDelayOverrideSec";
const NAV_CONFIGS: &str = "m_navConfigs";
const NAV_CONFIG_TYPE: &str = "m_navConfigType";
const NAV_MAX_SPEED: &str = "m_maxSpeed";
const NAV_MIN_SPEED: &str = "m_minSpeed";
const NAV_TURN_RATE: &str = "m_turnRateDegs";
const NAV_ACCELERATION: &str = "m_linearAcceleration";
const NAV_DECELERATION: &str = "m_linearDeceleration";
const NAV_ARRIVAL: &str = "m_arrivalThreshold";
const NAV_REPATH: &str = "m_targetRepathDistance";
const NAV_SELECT_POSITION: &str = "m_selectPositionParams";
const NAV_ACTION_PARAMS: &str = "m_navActionParams";
const NAV_STRAFE_PARAMS: &str = "m_strafeActionParams";
const NAV_TELEPORT: &str = "m_teleport";
const NAV_TURN_ACTION: &str = "m_turnActionName";
const NAV_START_ACTION: &str = "m_startActionName";
const NAV_START_RULE: &str = "m_navStartRule";
const MAX_SLOPE: &str = "m_maxSlope";
/// The `NavigationProfile` field of what the creature does on its way, and its value for a swim
/// (`NavAbility` of the client: `WALK` 1, `SWIM` 2, `STEEP` 4).
const NAV_ABILITIES: &str = "m_navAbilities";
const NAV_ABILITY_SWIM: u32 = 2;
/// The `StatusEffectsComponent` field of the effects the creature spawns with.
const INITIAL_STATUS_EFFECTS: &str = "m_initialStatusEffects";
/// The `AbilityComponent` field of the abilities the creature spawns with, and the id of one.
const INITIAL_ABILITIES: &str = "m_initialAbilities";
const ABILITY_ID: &str = "m_abilityId";
/// `NWTagComponentServerFacet` (the client's class table: `62E0BC1E-9FB2-489B-B575-C890CE0C300B`)
/// and its field of the entity's networked tags.
pub(crate) const NW_TAG_COMPONENT_TYPE: [u8; 16] = [
    0x62, 0xe0, 0xbc, 0x1e, 0x9f, 0xb2, 0x48, 0x9b, 0xb5, 0x75, 0xc8, 0x90, 0xce, 0x0c, 0x30, 0x0b,
];
const NW_TAGS: &str = "Tags";
/// The `GritComponent` field (client reflection `FUN_1468e90f0`) that makes the grit value the
/// stamina.
const GRIT_USES_STAMINA: &str = "m_useStaminaAsValue";
/// The `FxScriptComponent` field of the FX lists it names, and the name of each entry (client
/// reflection strings beside `FxScriptComponent`; Observed in the bear slice:
/// `m_scriptDataContainer` > element > `m_scriptName`).
const FX_SCRIPT_CONTAINER: &str = "m_scriptDataContainer";
const FX_SCRIPT_NAME: &str = "m_scriptName";
/// The FX list of the large bodies ([`nw_ai::data::Archetype::large_status_effects_fx`]).
const LARGE_STATUS_EFFECTS_FX: &str = "fxscriptlist_npc_statuseffects_large";
const ACTION_GRID: &str = "m_actionGridNew";
const ANIMATION_DATABASE: &str = "m_animationDatabase";
const DAMAGE_TABLE: &str = "m_damageTable";
const ASSET_PATH: &str = "AssetPath";
const BASE_CLASS: &str = "BaseClass1";
const DAMAGE_TABLE_ASSET: &str = "Asset";
/// The file endings of a damage table in the slice and in the paks.
const DAMAGE_TABLE_SUFFIX: &str = ".xml";
const DATASHEET_SUFFIX: &str = ".datasheet";

/// Grid and action list XML (Observed in `predator/cage/boar/boar.grid`, `boar_combat.actionlist`).
const ACTION_ELEMENT: &str = "Action";
const NAME_ATTRIBUTE: &str = "Name";
const FRAGMENT_NAME_ATTRIBUTE: &str = "FragmentName";
const ACTIVATION_ELEMENT: &str = "ActivationCondition";
const TASK_TESTS: [&str; 2] = ["IfHTNCAGEAction", "IfBehaviorTreeTask"];
const TASK_ATTRIBUTE: &str = "ActionName";
const COMPLETION_ACTIVITIES: [&str; 2] = ["HTNPlanDoneActivity", "BehaviorTreeTask"];
const DEFAULT_ELEMENT: &str = "Default";
const CONDITIONAL_ELEMENT: &str = "Conditional";
const COMPLETION_OFFSET: &str = "CompletionFragmentOffset";
const MOTION_ACTIVITY: &str = "AnimationDrivenMotion";
const MOTION_MULTIPLIER: &str = "MotionMultiplier";
/// The facing activity (Observed in `baseai_turninplace.actionlist`).
const FACING_ACTIVITY: &str = "SetDesiredFacingBlendParam";
const FACING_MODE: &str = "FacingMode";
/// The value of an `IfDamagedByPowerLevel`.
const VALUE_ATTRIBUTE: &str = "Value";
/// The activity that gives an action a reaction table, and its attributes.
const REACTION_ACTIVITY: &str = "SetReactionFragment";
const REACTION_TABLE_ATTRIBUTE: &str = "ReactionTablePath";
const FULL_BODY_ATTRIBUTE: &str = "IsFullBody";
/// The end of the path of the reaction tables with no reaction in them (Observed:
/// `BaseAI/CAGE/EmptyReactionTableHarness.actionlist` and
/// `BaseAI/CAGE/BaseAI_EmptyReactionTableHarness.actionlist`).
const EMPTY_REACTION_TABLE: &str = "emptyreactiontableharness.actionlist";
/// The words of a bool.
const TRUE_TEXT: &str = "true";
const FALSE_TEXT: &str = "false";
/// Tests of a self-started action (their attributes are the client's own names).
const HEALTH_TEST: &str = "IfHealthPercentage";
const COMPARISON_ATTRIBUTE: &str = "Comparison";
const PERCENTAGE_ATTRIBUTE: &str = "Percentage";
const FACT_TEST: &str = "BlackboardCondition";
const LEFT_OPERAND_ATTRIBUTE: &str = "LeftOperand";
const OPERATOR_ATTRIBUTE: &str = "Operator";
const RIGHT_OPERAND_ATTRIBUTE: &str = "RightOperand";
/// What encloses the key's name in an operand (`%Phase2%false`: the key and its fall-back).
const KEY_MARK: char = '%';
/// the effects of the jesters' halls, which only ground areas for mobs give
/// (`jester_hall_check.dynamicslice`, filter `AI`) and the effect areas file leaves out. with none
/// of them on, each jester would play `Reaction_OOB` as it comes; retail: 1 of 18
const UNGIVEN_EFFECTS: [&str; 3] = [
    "AI_Jester_Hall_Check",
    "AI_Jester_Church_Check",
    "AI_Jester_Tree_Check",
];
/// Tests that the runtime answers by their element name: a living mob is not dead, and one at
/// death's door knows it.
const NAMED_TESTS: [&str; 3] = ["IfHasAttackTarget", "IfDead", "IfDeathsDoor"];

/// Animation files by extension.
const CAF_EXTENSION: &str = ".caf";
/// Skeleton files.
const SKELETON_EXTENSION: &str = ".chr";
const BLEND_SPACE_EXTENSION: &str = ".bspace";
const COMBINED_BLEND_SPACE_EXTENSION: &str = ".comb";
const CLIP_EXTENSIONS: [&str; 3] = [
    CAF_EXTENSION,
    BLEND_SPACE_EXTENSION,
    COMBINED_BLEND_SPACE_EXTENSION,
];
/// Blend space XML (Observed in `boar_combat_turn_blend_l.bspace` and `_comb.comb`).
const EXAMPLE_ELEMENT: &str = "Example";
const BLEND_SPACE_ELEMENT: &str = "BlendSpace";
const CLIP_NAME_ATTRIBUTE: &str = "AName";
/// The dimensions of a blend space and the place of each example in them (Observed in
/// `mc_broken_combat_turn_blend_l.bspace`: `<Dimensions><Param Name="DesiredFacing" Min="0"
/// Max="3.1400001"/>`, `<Example SetPara0="1.575" AName="mc_broken_combat_idleturn90_l"/>`; the
/// `.comb` files write the dimension's attribute `name`).
const DIMENSIONS_ELEMENT: &str = "Dimensions";
const PARAM_ELEMENT: &str = "Param";
const PARAM_NAME_ATTRIBUTE: &str = "Name";
const EXAMPLE_PARAM_ATTRIBUTE: &str = "SetPara0";
/// An example's place in dimension `n` is `SetPara` and `n`.
const EXAMPLE_PARAM_PREFIX: &str = "SetPara";
/// The blend parameter of the speed over the ground.
const SPEED_PARAM: &str = "MoveSpeed";
/// The blend parameter of a turn: the signed angle the mob turns by, radians
/// (`SetDesiredFacingBlendParam` sets it).
const FACING_PARAM: &str = "DesiredFacing";
/// Two clip lengths closer than this are the same (one 30 fps frame is 33 ms).
const SAME_LENGTH_S: f64 = 1e-4;

/// CAF chunk file (Observed: `CrCh` magic; chunk count and table offset at bytes 8 and 12; a
/// 16-byte table entry of type `u16`, version `u16`, id, size and offset `u32`; the
/// `MotionParams` chunk `0x3002` holds flags, compression, ticks per frame, seconds per tick,
/// start and end frame; boar_gore: 46 frames at 1/30 s, read by the audit script
/// `cafdur.py`).
const CAF_MAGIC: &[u8; 4] = b"CrCh";
const CAF_CHUNK_COUNT_AT: usize = 8;
const CAF_CHUNK_TABLE_AT: usize = 12;
const CAF_CHUNK_ENTRY_LEN: usize = 16;
const CAF_CHUNK_TYPE_LEN: usize = 2;
const CAF_CHUNK_OFFSET_AT: usize = 12;
const CAF_MOTION_PARAMS: u16 = 0x3002;
const MOTION_TICKS_PER_FRAME_AT: usize = 8;
const MOTION_SECONDS_PER_TICK_AT: usize = 12;
const MOTION_START_AT: usize = 16;
const MOTION_END_AT: usize = 20;

/// A failure of the AI data build.
#[derive(Debug, thiserror::Error)]
pub enum AiDataError {
    /// Server.pak cannot be read.
    #[error(transparent)]
    ServerPak(#[from] ServerPakError),
    /// A pak of the install cannot be listed.
    #[error(transparent)]
    Pak(#[from] PakError),
    /// A slice value does not decode.
    #[error("{path}: {source}")]
    Decode {
        /// The slice.
        path: String,
        /// Why.
        source: DecodeError,
    },
    /// A stand-in tree cannot be built.
    #[error(transparent)]
    StandIn(#[from] StandInError),
    /// A later change of a tree does not fit.
    #[error(transparent)]
    LaterChange(#[from] LaterChangeError),
    /// The collision filter file is not in the paks, or cannot be read.
    #[error("{COLLISION_FILTERS_ENTRY}: {0}")]
    CollisionFilters(String),
    /// The creature animation table has a bad asset id.
    #[error("creature animation table: bad asset {0}")]
    Asset(String),
}

/// What the build did, and every value it could not find.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiDataReport {
    /// Server.pak trees.
    pub trees: usize,
    /// Shared nodes.
    pub nodes: usize,
    /// Nodes with every sub-tree copy counted.
    pub expanded_nodes: u64,
    /// Creature slice assets.
    pub creatures: usize,
    /// Archetypes (distinct slices).
    pub archetypes: usize,
    /// Grid and animation database pairs.
    pub grids: usize,
    /// Distinct CAGE actions.
    pub cage_actions: usize,
    /// Archetypes with a Server.pak tree, with a grid, and with an animation database.
    pub with_tree: usize,
    /// Archetypes with a grid.
    pub with_grid: usize,
    /// Archetypes with an animation database.
    pub with_animation_database: usize,
    /// Fragment entries over all CAGE actions, and those with a known length.
    pub variants: usize,
    /// Fragment entries with a length in seconds (one length, or one per turn).
    pub timed_variants: usize,
    /// Trees a slice names that Server.pak does not have, with the slices that name them.
    pub missing_trees: BTreeMap<String, BTreeSet<String>>,
    /// Creatures without a Server.pak tree that got one of ours.
    pub filled_trees: usize,
    /// The moves that the filters of our trees took from a creature, by slice.
    pub removed_moves: BTreeMap<String, RemovedMoves>,
    /// what the slice of a creature brings only after a signal, by slice.
    pub later_spawns: BTreeMap<String, BTreeSet<String>>,
    /// The creatures that cannot fight, by what they lack.
    pub fight_gaps: BTreeMap<FightGap, BTreeSet<String>>,
    /// CAGE tasks a slice's tree runs that its grid has no action for, by slice.
    pub missing_tasks: BTreeMap<String, BTreeSet<String>>,
    /// Clips whose length is Unknown, with the reason.
    pub unknown_clips: BTreeMap<String, String>,
    /// Fragment entries whose length is Unknown, by animation database.
    pub unknown_fragments: BTreeMap<String, usize>,
    /// Hit shape paths of the damage clips.
    pub hit_shapes: usize,
    /// Hit shape paths of a joint in the bind pose: its animation is not read.
    pub bind_posed_shapes: usize,
    /// Damage clips without a path of their shape, by the reason.
    pub shape_faults: BTreeMap<String, usize>,
    /// Attacks of the ranged attack database.
    pub ranged_attacks: usize,
    /// the ammo items of the creatures that have a projectile slice
    pub ammo: usize,
    /// Projectile slices the ranged clips name, with a flight.
    pub projectile_slices: usize,
    /// Projectile slices the ranged clips name, with a replicated entity.
    pub projectile_entities: usize,
    /// Targeting profiles the trees and slices name.
    pub targeting_profiles: usize,
    /// Files that could not be used, with the reason.
    pub skipped: BTreeMap<String, String>,
}

/// The AI of one slice before the arena exists.
#[derive(Debug, Clone, Default)]
struct SliceAi {
    trees: Vec<String>,
    config: Vec<(String, Value)>,
    auto_evaluate: Vec<String>,
    auto_evaluation_s: Option<f32>,
    ambient_vision: Option<Vision>,
    combat_vision: Option<Vision>,
    /// The noise list it hears by (`.virtualaudiodb`).
    noise_list: Option<String>,
    group_aggro_distance: Option<f32>,
    group_aggro_cap: Option<u32>,
    /// `m_targetSelectionSharingFilter`.
    call_filter: Option<String>,
    /// The collision filters of its bodies ([`BODY_COMPONENT_TYPES`]).
    body_filters: Vec<String>,
    targeting_profile: Option<AiAssetRef>,
    aggro_delay_override_s: Option<f32>,
    nav_configs: Vec<NavConfig>,
    max_slope_deg: Option<f32>,
    /// Its navigation profile has no `SWIM`.
    walks_only: bool,
    grid: Option<String>,
    animation_database: Option<String>,
    damage_table: Option<String>,
    weapon: Option<String>,
    /// its ammo items, each with the `AmmoSlot` that takes it
    ammo: Vec<(&'static str, String)>,
    /// Its character definition.
    character: Option<String>,
    /// The slice's `TriggerEntityComponent`s: name, child (main `Id` XOR owner `Id`), component.
    triggers: Vec<(String, u64, u64)>,
    /// `Tags` of its `NWTagComponent`s, in stream order.
    nw_tags: Vec<String>,
    /// `m_initialStatusEffects`, in stream order.
    initial_effects: Vec<String>,
    /// `m_initialAbilities`, in stream order.
    abilities: Vec<String>,
    /// `GritComponent.m_useStaminaAsValue`.
    grit_uses_stamina: bool,
    /// An `FxScriptComponent` names [`LARGE_STATUS_EFFECTS_FX`].
    large_status_effects_fx: bool,
    /// The beams of its beam component, in its order.
    beams: Vec<SliceBeam>,
    /// What its own spawners and its transform link bring as it comes.
    own_spawns: Vec<OwnSpawn>,
}

fn crc(name: &str) -> u32 {
    lowercase_crc32(name)
}

/// The first text value at or below `element`, depth first.
fn text_leaf(element: &Element) -> Option<String> {
    if !element.value.is_empty() {
        return element.as_string().ok().map(str::to_owned);
    }
    element.children.iter().find_map(text_leaf)
}

/// The first element named `name` below `element`, depth first.
fn first<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    every(element, name).next()
}

/// Every element named `name` below `element`, depth first.
fn every<'a>(element: &'a Element, name: &str) -> impl Iterator<Item = &'a Element> + use<'a> {
    let wanted = crc(name);
    let mut stack: Vec<&Element> = element.children.iter().rev().collect();
    std::iter::from_fn(move || {
        while let Some(next) = stack.pop() {
            stack.extend(next.children.iter().rev());
            if next.name_crc == Some(wanted) {
                return Some(next);
            }
        }
        None
    })
}

/// The field `name` of a class element: a direct child, or one in its `BaseClass1` chain
/// (Observed: a config param's `m_name` sits in `BaseClass1`, its `m_value` beside it).
fn field<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    child(element, name).or_else(|| field(child(element, BASE_CLASS)?, name))
}

/// The direct child named `name`.
fn child<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    element.child(crc(name))
}

fn decode_err(path: &str) -> impl Fn(DecodeError) -> AiDataError + '_ {
    move |source| AiDataError::Decode {
        path: path.to_owned(),
        source,
    }
}

fn float_value(value: Value) -> Option<f32> {
    match value {
        Value::Float(value) => Some(value),
        // Small whole numbers only; a slice stores counts and degrees this way.
        Value::Int(value) => Some(value as f32),
        Value::Bool(_) | Value::Text(_) | Value::Vec3(_) => None,
    }
}

fn text_value(decoder: &TreeDecoder, value: Value) -> Option<String> {
    match value {
        Value::Text(text) => Some(decoder.name(text).to_owned()),
        _ => None,
    }
}

impl SliceAi {
    /// The collision categories that its call for help reaches ([`Archetype::call_classes`]).
    fn call_classes(&self, filters: &CollisionFilters) -> BTreeSet<String> {
        self.call_filter
            .as_ref()
            .map(|filter| filters.collides(filter))
            .unwrap_or_default()
    }

    /// The collision categories of its bodies ([`Archetype::classes`]).
    fn classes(&self, filters: &CollisionFilters) -> BTreeSet<String> {
        self.body_filters
            .iter()
            .flat_map(|filter| filters.categories(filter))
            .collect()
    }

    fn read(root: &Element, decoder: &mut TreeDecoder, path: &str) -> Result<Self, AiDataError> {
        let err = decode_err(path);
        let mut slice = Self::default();
        let value = |decoder: &mut TreeDecoder, element: &Element, field: &'static str| {
            decoder.value_of(field, element).map_err(&err)
        };
        if let Some(assets) = first(root, TREE_ASSETS) {
            for entry in &assets.children {
                if let Some(reference) = child(entry, ASSET_REF)
                    && let Some(asset) = decoder.asset_of(ASSET_REF, reference).map_err(&err)?
                    && let Some(hint) = asset.hint
                {
                    slice.trees.push(decoder.name(hint).to_owned());
                }
            }
        }
        if let Some(params) = first(root, CONFIG_PARAMS) {
            let mut stack = vec![params];
            while let Some(next) = stack.pop() {
                match (field(next, CONFIG_NAME), child(next, CONFIG_VALUE)) {
                    (Some(name), Some(stored)) => {
                        let name = value(decoder, name, CONFIG_NAME)?;
                        let name = text_value(decoder, name).ok_or_else(|| {
                            err(DecodeError::MissingField {
                                class: nw_ai::classes::Class::String,
                                field: CONFIG_NAME,
                            })
                        })?;
                        slice
                            .config
                            .push((name, value(decoder, stored, CONFIG_VALUE)?));
                    }
                    _ => stack.extend(next.children.iter().rev()),
                }
            }
        }
        if let Some(keys) = first(root, AUTO_EVALUATE) {
            for key in &keys.children {
                let key = value(decoder, key, AUTO_EVALUATE)?;
                slice.auto_evaluate.extend(text_value(decoder, key));
            }
        }
        let float = |decoder: &mut TreeDecoder,
                     within: &Element,
                     field: &'static str|
         -> Result<Option<f32>, AiDataError> {
            match first(within, field) {
                Some(element) => Ok(float_value(value(decoder, element, field)?)),
                None => Ok(None),
            }
        };
        slice.auto_evaluation_s = float(decoder, root, AUTO_EVALUATION_FREQUENCY)?;
        for (field, vision) in [
            (AMBIENT_VISION, &mut slice.ambient_vision),
            (COMBAT_VISION, &mut slice.combat_vision),
        ] {
            if let Some(profile) = first(root, field) {
                *vision = match (
                    float(decoder, profile, VISION_ANGLE)?,
                    float(decoder, profile, VISION_DISTANCE)?,
                ) {
                    (Some(angle_deg), Some(distance_m)) => Some(Vision {
                        angle_deg,
                        distance_m,
                    }),
                    _ => None,
                };
            }
        }
        slice.group_aggro_distance = float(decoder, root, GROUP_AGGRO_DISTANCE)?;
        slice.group_aggro_cap = float(decoder, root, GROUP_AGGRO_CAP)?.map(|cap| cap as u32);
        slice.call_filter = first(root, CALL_FILTER).and_then(text_leaf);
        slice.body_filters = BODY_COMPONENT_TYPES
            .iter()
            .flat_map(|type_id| components_of(root, type_id))
            .filter_map(|component| text_leaf(child(component, BODY_FILTER)?))
            .collect();
        slice.max_slope_deg = float(decoder, root, MAX_SLOPE)?;
        slice.walks_only = first(root, NAV_ABILITIES).is_some_and(|abilities| {
            !abilities
                .children
                .iter()
                .any(|ability| ability.as_u32() == Ok(NAV_ABILITY_SWIM))
        });
        if let Some(effects) = first(root, INITIAL_STATUS_EFFECTS) {
            // Each entry holds the effect id as its one text value (Observed in the bear slice).
            slice.initial_effects = effects.children.iter().filter_map(text_leaf).collect();
        }
        if let Some(abilities) = first(root, INITIAL_ABILITIES) {
            slice.abilities = abilities
                .children
                .iter()
                .filter_map(|entry| text_leaf(child(entry, ABILITY_ID)?))
                .collect();
        }
        slice.nw_tags = nw_tags(root);
        slice.grit_uses_stamina = first(root, GRIT_USES_STAMINA)
            .and_then(|element| element.as_bool().ok())
            .unwrap_or(false);
        slice.large_status_effects_fx = every(root, FX_SCRIPT_CONTAINER)
            .flat_map(|container| &container.children)
            .filter_map(|entry| child(entry, FX_SCRIPT_NAME))
            .any(|name| {
                name.as_string()
                    .is_ok_and(|name| name.eq_ignore_ascii_case(LARGE_STATUS_EFFECTS_FX))
            });
        let overridden = match first(root, OVERRIDE_AGGRO_DELAY) {
            Some(element) => value(decoder, element, OVERRIDE_AGGRO_DELAY)?.as_bool(),
            None => None,
        };
        if overridden == Some(true) {
            slice.aggro_delay_override_s = float(decoder, root, AGGRO_DELAY)?;
        }
        let asset = |decoder: &mut TreeDecoder,
                     field: &'static str|
         -> Result<Option<AiAssetRef>, AiDataError> {
            match first(root, field) {
                Some(element) => decoder.asset_of(field, element).map_err(&err),
                None => Ok(None),
            }
        };
        slice.targeting_profile = asset(decoder, TARGETING_PROFILE)?;
        slice.noise_list = asset(decoder, NOISE_LIST)?
            .and_then(|asset| asset.hint)
            .map(|hint| decoder.name(hint).to_lowercase());
        slice.grid = asset(decoder, ACTION_GRID)?
            .and_then(|asset| asset.hint)
            .map(|hint| decoder.name(hint).to_owned());
        let text_at = |decoder: &mut TreeDecoder,
                       element: Option<&Element>|
         -> Result<Option<String>, AiDataError> {
            // `AssetPath` sits in the field's `BaseClass1` (Observed in the boar slice).
            match element.and_then(|element| first(element, ASSET_PATH)) {
                Some(path) => {
                    let stored = value(decoder, path, ASSET_PATH)?;
                    Ok(text_value(decoder, stored).map(|path| path.to_lowercase()))
                }
                None => Ok(None),
            }
        };
        slice.animation_database = text_at(decoder, first(root, ANIMATION_DATABASE))?;
        slice.damage_table = text_at(
            decoder,
            first(root, DAMAGE_TABLE).and_then(|table| child(table, DAMAGE_TABLE_ASSET)),
        )?;
        if let Some(configs) = first(root, NAV_CONFIGS) {
            for entry in &configs.children {
                slice.nav_configs.push(nav_config(entry, decoder, path)?);
            }
        }
        Ok(slice)
    }
}

/// The networked tags of the slice `root`: those of its `NWTagComponent`s, in stream order.
pub(crate) fn nw_tags(root: &Element) -> Vec<String> {
    components_of(root, &NW_TAG_COMPONENT_TYPE)
        .into_iter()
        .filter_map(|component| child(component, NW_TAGS))
        .flat_map(|tags| tags.children.iter().filter_map(text_leaf))
        .collect()
}

fn nav_config(
    entry: &Element,
    decoder: &mut TreeDecoder,
    path: &str,
) -> Result<NavConfig, AiDataError> {
    let err = decode_err(path);
    let missing = |field: &'static str| {
        err(DecodeError::MissingField {
            class: nw_ai::classes::Class::Float,
            field,
        })
    };
    let value = |decoder: &mut TreeDecoder, field: &'static str| -> Result<Value, AiDataError> {
        let element = child(entry, field).ok_or_else(|| missing(field))?;
        decoder.value_of(field, element).map_err(&err)
    };
    let number = |decoder: &mut TreeDecoder, field: &'static str| -> Result<f32, AiDataError> {
        float_value(value(decoder, field)?).ok_or_else(|| missing(field))
    };
    let stored = value(decoder, NAV_CONFIG_TYPE)?;
    let kind_text = text_value(decoder, stored).ok_or_else(|| missing(NAV_CONFIG_TYPE))?;
    let kind = decoder.intern(&kind_text);
    let max_speed = number(decoder, NAV_MAX_SPEED)?;
    let min_speed = number(decoder, NAV_MIN_SPEED)?;
    let turn_rate_deg = number(decoder, NAV_TURN_RATE)?;
    let linear_acceleration = number(decoder, NAV_ACCELERATION)?;
    let linear_deceleration = number(decoder, NAV_DECELERATION)?;
    let arrival_threshold = number(decoder, NAV_ARRIVAL)?;
    let target_repath_distance = number(decoder, NAV_REPATH)?;
    let select_position = match child(entry, NAV_SELECT_POSITION) {
        Some(params) => Some(decoder.select_position_of(params).map_err(&err)?),
        None => None,
    };
    let teleport = match child(entry, NAV_TELEPORT) {
        Some(element) => decoder
            .value_of(NAV_TELEPORT, element)
            .map_err(&err)?
            .as_bool()
            .unwrap_or(false),
        None => false,
    };
    let task =
        |decoder: &mut TreeDecoder, field: &'static str| -> Result<Option<NameId>, AiDataError> {
            let Some(element) = child(entry, field) else {
                return Ok(None);
            };
            let stored = decoder.value_of(field, element).map_err(&err)?;
            let text = text_value(decoder, stored);
            Ok(text
                .filter(|text| !text.is_empty())
                .map(|text| decoder.intern(&text)))
        };
    let turn_action = task(decoder, NAV_TURN_ACTION)?;
    let start_action = task(decoder, NAV_START_ACTION)?;
    let start_rule = match child(entry, NAV_START_RULE) {
        Some(element) => match decoder.value_of(NAV_START_RULE, element).map_err(&err)? {
            Value::Int(rule) => rule,
            _ => return Err(missing(NAV_START_RULE)),
        },
        None => return Err(missing(NAV_START_RULE)),
    };
    let mut action_params = Vec::new();
    for group in [NAV_ACTION_PARAMS, NAV_STRAFE_PARAMS] {
        if let Some(params) = child(entry, group) {
            for field in &params.children {
                if let Some(name_crc) = field.name_crc {
                    action_params.push((name_crc, decoder.value_of(group, field).map_err(&err)?));
                }
            }
        }
    }
    Ok(NavConfig {
        kind,
        max_speed,
        min_speed,
        turn_rate_deg,
        linear_acceleration,
        linear_deceleration,
        arrival_threshold,
        target_repath_distance,
        select_position,
        teleport,
        turn_action,
        start_action,
        start_rule,
        action_params,
    })
}

/// One action of an action list, before interning.
#[derive(Debug, Clone, Default, PartialEq)]
struct ListAction {
    name: String,
    fragment: String,
    tasks: Vec<String>,
    completion: Option<(f32, Vec<(String, f32)>)>,
    /// What its `SetReactionFragment` does with the body.
    body: BodyUse,
    /// Its `ModifyStatusEffects` activities: the branch condition and the `<Default>` change.
    effects: Vec<(Condition, StatusEffectChange)>,
    /// Its `SetMannequinTag` activities (read by `nw_formats::mannequin`, which knows `Unset`:
    /// the mob lists write it, never `Clear`).
    tags: Vec<NwTagActivity>,
    triggers: Vec<NwEntityTrigger>,
    death: Option<DeathActivity>,
    revive: Option<ReviveActivity>,
    orders: Vec<(Condition, String)>,
    motion_multiplier: Option<f32>,
    facing: Option<FacingMode>,
    activation: Option<Condition>,
    deactivation: Option<Condition>,
    blocks: Vec<NwBlockActivity>,
    stamina: StaminaActivities,
    /// Its `ChangeActionFragment` cases (read by `nw_formats::mannequin`).
    fragment_cases: Vec<NwFragmentCase>,
}

/// What the `SetReactionFragment` of an action does with the body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum BodyUse {
    /// It has none.
    #[default]
    Free,
    /// It plays the reaction to a hit, or keeps a part of the body.
    Reacts,
    /// It keeps the whole body with an empty reaction table ([`CageAction::own_move`]).
    Whole,
}

impl BodyUse {
    /// The use the `<Default>` of a `SetReactionFragment` says.
    fn of(default: &XmlNode) -> Self {
        let whole = default
            .attribute(FULL_BODY_ATTRIBUTE)
            .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_TEXT));
        let empty = default
            .attribute(REACTION_TABLE_ATTRIBUTE)
            .is_some_and(|path| path.to_lowercase().ends_with(EMPTY_REACTION_TABLE));
        if whole && empty {
            Self::Whole
        } else {
            Self::Reacts
        }
    }
}

fn parse_number(text: Option<&str>) -> Option<f32> {
    text?.trim().parse().ok()
}

/// The runtime's effect of a tag change.
const fn tag_effect(change: TagChange) -> TagEffect {
    match change {
        TagChange::Set => TagEffect::Set,
        TagChange::Unset => TagEffect::Clear,
        TagChange::Keep => TagEffect::NoEffect,
    }
}

/// The runtime's effect of a block change.
const fn block_effect(change: BlockChange) -> BlockEffect {
    match change {
        BlockChange::Raise => BlockEffect::Raise,
        BlockChange::Lower => BlockEffect::Lower,
        BlockChange::Keep => BlockEffect::Keep,
    }
}

/// A condition that tests something: an empty `<ActivationCondition/>` reads as an empty `And`.
fn testing(condition: Option<&Condition>) -> Option<&Condition> {
    condition.filter(|condition| !matches!(condition, Condition::All(parts) if parts.is_empty()))
}

/// Milliseconds per second of a tag delay.
const MS_PER_SECOND: f32 = 1000.0;

fn children_named<'a>(node: &'a XmlNode, name: &'a str) -> impl Iterator<Item = &'a XmlNode> {
    node.children.iter().filter(move |child| child.name == name)
}

/// An action list: its actions and its named conditions.
#[derive(Debug, Clone, Default, PartialEq)]
struct ParsedList {
    actions: Vec<ListAction>,
    conditions: Vec<(String, Condition)>,
}

/// The tasks and the action names of a grid with their CAGE actions, each sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GridIndex {
    tasks: Vec<(NameId, u32)>,
    actions: Vec<(NameId, u32)>,
}

/// The actions of an action list and its named conditions.
fn list_actions(text: &str) -> Result<ParsedList, MannequinError> {
    let root = parse_tree(text)?;
    let mut actions = Vec::new();
    root.descendants(ACTION_ELEMENT, &mut actions);
    let mut out = Vec::new();
    for action in actions {
        let Some(name) = action.attribute(NAME_ATTRIBUTE) else {
            continue;
        };
        // An action without a `FragmentName` is kept when the engine starts it by its
        // condition (the `ActivateGrit` action of `baseai_stagger.actionlist`); one a task
        // names needs a fragment to play.
        let engine_started = children_named(action, ACTIVATION_ELEMENT).next().is_some();
        let fragment = action
            .attribute(FRAGMENT_NAME_ATTRIBUTE)
            .unwrap_or_default();
        let mut tasks = Vec::new();
        for activation in children_named(action, ACTIVATION_ELEMENT) {
            for test in TASK_TESTS {
                let mut found = Vec::new();
                activation.descendants(test, &mut found);
                tasks.extend(
                    found
                        .iter()
                        .filter_map(|node| node.attribute(TASK_ATTRIBUTE))
                        .map(str::to_owned),
                );
            }
        }
        if action.attribute(FRAGMENT_NAME_ATTRIBUTE).is_none()
            && (!engine_started || !tasks.is_empty())
        {
            continue;
        }
        let mut completion = None;
        let mut motion_multiplier = None;
        let mut facing = None;
        let mut body = BodyUse::Free;
        for activities in action
            .children
            .iter()
            .filter(|node| node.name == "Activities")
        {
            for activity in &activities.children {
                let default = children_named(activity, DEFAULT_ELEMENT).next();
                if COMPLETION_ACTIVITIES.contains(&activity.name.as_str()) && completion.is_none() {
                    if let Some(offset) =
                        default.and_then(|node| parse_number(node.attribute(COMPLETION_OFFSET)))
                    {
                        let conditional = children_named(activity, CONDITIONAL_ELEMENT)
                            .filter_map(|node| {
                                Some((
                                    node.attribute(NAME_ATTRIBUTE)?.to_owned(),
                                    parse_number(node.attribute(COMPLETION_OFFSET))?,
                                ))
                            })
                            .collect();
                        completion = Some((offset, conditional));
                    }
                } else if activity.name == MOTION_ACTIVITY {
                    motion_multiplier =
                        default.and_then(|node| parse_number(node.attribute(MOTION_MULTIPLIER)));
                } else if activity.name == FACING_ACTIVITY {
                    facing = default
                        .and_then(|node| node.attribute(FACING_MODE))
                        .and_then(FacingMode::of);
                } else if activity.name == REACTION_ACTIVITY {
                    body = default.map_or(BodyUse::Reacts, BodyUse::of);
                }
            }
        }
        out.push(ListAction {
            name: name.to_owned(),
            fragment: fragment.to_owned(),
            tasks,
            completion,
            body,
            effects: Vec::new(),
            tags: Vec::new(),
            triggers: Vec::new(),
            death: None,
            revive: None,
            orders: Vec::new(),
            motion_multiplier,
            facing,
            activation: None,
            deactivation: None,
            blocks: Vec::new(),
            stamina: StaminaActivities::default(),
            fragment_cases: Vec::new(),
        });
    }
    let parsed = ActionList::parse(text)?;
    for action in &mut out {
        if let Some(list_action) = parsed.action(&action.name) {
            action.triggers.clone_from(&list_action.triggers);
            action.death = list_action.death;
            action.revive = list_action.revive;
            action.orders.clone_from(&list_action.orders);
            action.tags.clone_from(&list_action.tag_activities);
            action.activation.clone_from(&list_action.activation);
            action.deactivation.clone_from(&list_action.deactivation);
            action.blocks.clone_from(&list_action.block_activities);
            action.stamina.clone_from(&list_action.stamina);
            action.effects = list_action
                .state_activities
                .iter()
                .filter_map(|activity| match &activity.default {
                    Some(StateCase::StatusEffects(change)) => {
                        Some((activity.condition.clone(), change.clone()))
                    }
                    _ => None,
                })
                .collect();
            action
                .fragment_cases
                .clone_from(&list_action.fragment_cases);
        }
    }
    Ok(ParsedList {
        actions: out,
        conditions: parsed.conditions,
    })
}

/// The tag activity `activity` with its names interned: its cases, then its default.
fn tag_activity(decoder: &mut TreeDecoder, activity: &NwTagActivity) -> TagActivity {
    let default = activity
        .default
        .as_ref()
        .map(|case| (&Condition::True, case));
    let cases = activity
        .cases
        .iter()
        .map(|(condition, case)| (condition, case))
        .chain(default);
    TagActivity {
        condition: cage_condition(decoder, &activity.condition),
        cases: cases
            .map(|(condition, case)| {
                let case = TagCase {
                    tag: decoder.tag(&case.tag),
                    on_enter: tag_effect(case.on_enter),
                    on_exit: tag_effect(case.on_exit),
                    // A delay of a few seconds.
                    delay_s: case.delay_ms as f32 / MS_PER_SECOND,
                };
                (cage_condition(decoder, condition), case)
            })
            .collect(),
    }
}

/// How long before its fragment's end an action with the deactivation `condition` ends by
/// itself, seconds: the `ExitOffsetSeconds` of the `IfFragmentDone` that is enough to end it,
/// of the action's own fragment (`own`: also by this name).
fn end_offset_s(condition: &Condition, own: Option<&str>) -> Option<f32> {
    match condition {
        Condition::FragmentDone {
            fragment,
            exit_offset_ms,
        } if fragment.as_deref().is_none_or(|name| Some(name) == own) => {
            Some(*exit_offset_ms as f32 / MS_PER_SECOND)
        }
        Condition::All(parts) => match parts.as_slice() {
            [part] => end_offset_s(part, own),
            _ => None,
        },
        Condition::Any(parts) => parts
            .iter()
            .filter_map(|part| end_offset_s(part, own))
            .reduce(f32::max),
        _ => None,
    }
}

/// Whether the runtime answers every test of `condition`, the activation of a move that does
/// not play yet. One it does not know would read as not holding, and behind a `<Not>` it would
/// start the move at once: the tests of a hit (`IfDamaged`, `IfStaminaValue`,
/// `IfActionStatus`), whose reactions the sim starts, and an effect that nothing here gives
/// ([`UNGIVEN_EFFECTS`]).
fn answers(condition: &Condition) -> bool {
    match condition {
        Condition::All(parts) | Condition::Any(parts) => parts.iter().all(answers),
        Condition::Not(part) => answers(part),
        Condition::True | Condition::Tag(_) | Condition::Marker(_) => true,
        // The move's own fragment does not play before it starts, whatever its time.
        Condition::FragmentPlaying { fragment, time } => fragment.is_none() || time.is_none(),
        Condition::StatusEffect(test) => mob_status(test).is_some_and(|status| status.is_given()),
        Condition::Other(test) => reads_mob(test) || NAMED_TESTS.contains(&test.name.as_str()),
        _ => false,
    }
}

/// Whether `test` reads the mob's health or its blackboard.
fn reads_mob(test: &EngineTest) -> bool {
    [HEALTH_TEST, FACT_TEST].contains(&test.name.as_str())
}

/// Whether a part of `condition` reads the mob's health or its blackboard.
fn has_mob_test(condition: &Condition) -> bool {
    match condition {
        Condition::All(parts) | Condition::Any(parts) => parts.iter().any(has_mob_test),
        Condition::Not(part) => has_mob_test(part),
        Condition::Other(test) => reads_mob(test),
        _ => false,
    }
}

/// what a status test of a mob asks for
enum MobStatus<'a> {
    /// an effect, with its stack test
    Effect(&'a str, Option<StackTest>),
    /// an effect of a category
    Category(&'a str),
}

impl MobStatus<'_> {
    fn is_given(&self) -> bool {
        match self {
            Self::Effect(effect, _) => !UNGIVEN_EFFECTS.contains(effect),
            Self::Category(_) => true,
        }
    }
}

/// What `test` asks for; `None` with an owner or a prediction setting, which no mob's list has.
/// Observed (client, `FUN_142c1de30`): it looks at the category only without an effect.
fn mob_status(test: &StatusTest) -> Option<MobStatus<'_>> {
    if test.owned_only || test.predicted {
        return None;
    }
    match (&test.effect, &test.category) {
        (Some(effect), _) => Some(MobStatus::Effect(effect, test.stack)),
        (None, Some(category)) => Some(MobStatus::Category(category)),
        (None, None) => None,
    }
}

/// Whether `effect` must be on (`true`) or off for `condition` to hold; `None` when it has no say
/// alone, as when a number of its stacks must not be there. `holds`: the condition itself must
/// hold, not fail.
fn demands(condition: &Condition, effect: &str, holds: bool) -> Option<bool> {
    let each = |parts: &[Condition], all: bool| {
        (all || parts.len() == 1)
            .then(|| parts.iter().find_map(|part| demands(part, effect, holds)))
            .flatten()
    };
    match condition {
        Condition::All(parts) => each(parts, holds),
        Condition::Any(parts) => each(parts, !holds),
        Condition::Not(part) => demands(part, effect, !holds),
        Condition::StatusEffect(test) => match mob_status(test)? {
            MobStatus::Effect(tested, stack) => {
                (tested.eq_ignore_ascii_case(effect) && (holds || stack.is_none())).then_some(holds)
            }
            MobStatus::Category(_) => None,
        },
        _ => None,
    }
}

/// Whether an effect that `action` puts on or takes off as it starts shuts its own activation.
fn shuts_its_own_tests(action: &ListAction) -> bool {
    let Some(tests) = action.activation.as_ref() else {
        return false;
    };
    let shut = |effects: &[String], on: bool| {
        effects
            .iter()
            .any(|it| demands(tests, it, true) == Some(!on))
    };
    action.effects.iter().any(|(_, change)| {
        shut(&change.apply_on_enter, true) || shut(&change.remove_on_enter, false)
    })
}

/// Whether `action` is a move of the mob's own ([`CageAction::own_move`]): it keeps the whole
/// body or shuts its own tests as it starts, no task starts it, the runtime answers its tests, and
/// it ends with its fragment.
fn is_own_move(action: &ListAction) -> bool {
    (action.body == BodyUse::Whole || shuts_its_own_tests(action))
        && action.tasks.is_empty()
        && testing(action.activation.as_ref()).is_some_and(answers)
        && action
            .deactivation
            .as_ref()
            .and_then(|condition| end_offset_s(condition, Some(&action.fragment)))
            .is_some()
}

/// Whether `action` is a move that a hit starts and that kills ([`CageAction::hit_move`]). Its tests
/// must ask for a hit, and it ends with its fragment.
fn is_hit_move(action: &ListAction) -> bool {
    action.body == BodyUse::Whole
        && action.tasks.is_empty()
        && action.death.is_some()
        && testing(action.activation.as_ref()).is_some_and(needs_hit)
        && action
            .deactivation
            .as_ref()
            .and_then(|condition| end_offset_s(condition, Some(&action.fragment)))
            .is_some()
}

/// Whether `condition` holds only on a hit.
fn needs_hit(condition: &Condition) -> bool {
    match condition {
        Condition::All(parts) => parts.iter().any(needs_hit),
        Condition::Any(parts) => !parts.is_empty() && parts.iter().all(needs_hit),
        Condition::DamagedByAngle { .. } => true,
        Condition::Other(test) => asks_any_hit(test),
        _ => false,
    }
}

/// Whether `test` is an `<IfDamaged>` that asks nothing of the hit: each of its settings is off.
fn asks_any_hit(test: &EngineTest) -> bool {
    let mut settings = test.attributes.iter();
    test.name == DAMAGED_TEST && settings.all(|(_, value)| value.is_empty() || value == "false")
}

/// The status effect activity `change` in the branch `condition`, with its names interned.
fn effect_activity(
    decoder: &mut TreeDecoder,
    condition: &Condition,
    change: &StatusEffectChange,
) -> EffectActivity {
    let mut changes = |off: &[String], on: &[String]| {
        let off = off.iter().map(|effect| (effect, false));
        let on = on.iter().map(|effect| (effect, true));
        off.chain(on)
            .map(|(effect, on)| (decoder.intern(effect), on))
            .collect()
    };
    let on_enter = changes(&change.remove_on_enter, &change.apply_on_enter);
    let on_exit = changes(&change.remove_on_exit, &change.apply_on_exit);
    EffectActivity {
        condition: cage_condition(decoder, condition),
        on_enter,
        on_exit,
        removal: EffectRemoval {
            one_stack: change.one_stack,
            owned_only: change.owned_only,
        },
    }
}

/// The test `<IfHealthPercentage>` or `<BlackboardCondition>` as the runtime reads it; `None`
/// for another test and for one without its number, key or operator.
fn mob_test(decoder: &mut TreeDecoder, test: &EngineTest) -> Option<CageCondition> {
    match test.name.as_str() {
        HEALTH_TEST => Some(CageCondition::HealthShare {
            compare: ValueCompare::of(test.attribute(COMPARISON_ATTRIBUTE)),
            share: parse_number(test.attribute(PERCENTAGE_ATTRIBUTE))?,
        }),
        FACT_TEST => Some(CageCondition::Fact(FactTest {
            left: operand(decoder, test.attribute(LEFT_OPERAND_ATTRIBUTE)?),
            op: CompareOp::named(test.attribute(OPERATOR_ATTRIBUTE)?)?,
            right: operand(decoder, test.attribute(RIGHT_OPERAND_ATTRIBUTE)?),
            auto_plan: false,
            allow_dynamic_scaling: false,
        })),
        _ => None,
    }
}

/// The operand `text`: a key between two [`KEY_MARK`]s with its fall-back after it
/// (`%Health_Percent%100`), or a literal.
fn operand(decoder: &mut TreeDecoder, text: &str) -> Param {
    match text
        .strip_prefix(KEY_MARK)
        .and_then(|rest| rest.split_once(KEY_MARK))
    {
        Some((key, fall_back)) => Param {
            key: Some(decoder.key(key)),
            value: literal(decoder, fall_back),
        },
        None => Param {
            key: None,
            value: literal(decoder, text),
        },
    }
}

/// The value `text` writes: a bool, a number or a text; `None` when it is empty.
fn literal(decoder: &mut TreeDecoder, text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let bool_value = [(TRUE_TEXT, true), (FALSE_TEXT, false)]
        .into_iter()
        .find(|(name, _)| text.eq_ignore_ascii_case(name))
        .map(|(_, value)| Value::Bool(value));
    bool_value
        .or_else(|| text.parse().ok().map(Value::Int))
        .or_else(|| text.parse().ok().map(Value::Float))
        .or_else(|| Some(Value::Text(decoder.intern(text))))
}

/// The action lists of a grid, in file order: the pak path of each and the alias of each of
/// its actions (`<AliasMap><Action ActionName Alias>`).
fn grid_lists(text: &str) -> Result<GridLists, MannequinError> {
    let lists = CageGrid::lists(text)?;
    Ok(GridLists {
        aliases: lists
            .iter()
            .flat_map(|list| &list.aliased)
            .filter_map(|action| Some((action.name.clone(), action.alias.clone()?)))
            .collect(),
        lists,
    })
}

/// What a grid names: its action lists (with the actions each list's `<AliasMap>` names) and
/// the alias of each action.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GridLists {
    lists: Vec<GridList>,
    aliases: Vec<(String, String)>,
}

/// The length of one clip in seconds, or why it is Unknown.
pub(crate) type ClipLength = Result<f64, String>;

/// The length of a `.caf` (its `MotionParams` chunk): its frames times its ticks per frame times
/// its f32 seconds per tick, in f32 as the game holds it (Inferred from the retail scope times:
/// the corruption grunt's `Fidget` of 150 frames at speed 1.25 stopped at tick 120 in 105
/// plays, so its length is past 4 s, as 150 x 0.033333335 rounded to f32 (5.0000005) / 1.25;
/// the same product in f64 rounds to exactly 4 s, a tick short; the damned great axe
/// `POI_Patrol_Fidget` of 540 frames stopped at 539 in 59 plays: 18 s in f32).
fn caf_seconds(bytes: &[u8]) -> Option<f64> {
    if bytes.get(..CAF_MAGIC.len())? != CAF_MAGIC {
        return None;
    }
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let count = u32_at(CAF_CHUNK_COUNT_AT)? as usize;
    let table = u32_at(CAF_CHUNK_TABLE_AT)? as usize;
    for index in 0..count {
        let entry = table + index * CAF_CHUNK_ENTRY_LEN;
        let kind = u16::from_le_bytes(
            bytes
                .get(entry..entry + CAF_CHUNK_TYPE_LEN)?
                .try_into()
                .ok()?,
        );
        if kind != CAF_MOTION_PARAMS {
            continue;
        }
        let at = u32_at(entry + CAF_CHUNK_OFFSET_AT)? as usize;
        // Frame and tick counts of a few thousand at most.
        #[allow(clippy::cast_precision_loss, reason = "counts of a few thousand")]
        let (ticks_per_frame, start, end) = (
            u32_at(at + MOTION_TICKS_PER_FRAME_AT)? as i32 as f32,
            u32_at(at + MOTION_START_AT)? as i32 as f32,
            u32_at(at + MOTION_END_AT)? as i32 as f32,
        );
        let seconds_per_tick = f32::from_bits(u32_at(at + MOTION_SECONDS_PER_TICK_AT)?);
        return Some(f64::from(
            (end - start) * ticks_per_frame * seconds_per_tick,
        ));
    }
    None
}

/// The clip names a blend space or combined blend space plays (lower-case base names).
pub(crate) fn blend_members(text: &str) -> Result<Vec<String>, MannequinError> {
    let root = parse_tree(text)?;
    let mut members = Vec::new();
    for element in [EXAMPLE_ELEMENT, BLEND_SPACE_ELEMENT] {
        let mut found = Vec::new();
        root.descendants(element, &mut found);
        members.extend(
            found
                .iter()
                .filter_map(|node| node.attribute(CLIP_NAME_ATTRIBUTE))
                .map(base_name),
        );
    }
    Ok(members)
}

/// The clips a blend space plays for a mob that goes straight ahead: its examples with every
/// blend value but the speed at 0, all of them when none is; a combined blend space gives its
/// first space (lower-case base names).
pub(crate) fn straight_members(text: &str) -> Result<Vec<String>, MannequinError> {
    let root = parse_tree(text)?;
    let name_of = |node: &&XmlNode| node.attribute(CLIP_NAME_ATTRIBUTE).map(base_name);
    let mut spaces = Vec::new();
    root.descendants(BLEND_SPACE_ELEMENT, &mut spaces);
    if let Some(first) = spaces.iter().find_map(name_of) {
        return Ok(vec![first]);
    }
    let mut dimensions = Vec::new();
    root.descendants(DIMENSIONS_ELEMENT, &mut dimensions);
    let mut params = Vec::new();
    for dimension in dimensions {
        dimension.descendants(PARAM_ELEMENT, &mut params);
    }
    let mut examples = Vec::new();
    root.descendants(EXAMPLE_ELEMENT, &mut examples);
    let straight = |example: &&&XmlNode| {
        params.iter().enumerate().all(|(index, param)| {
            let is_speed = param
                .attribute_any_case(PARAM_NAME_ATTRIBUTE)
                .is_some_and(|name| name.eq_ignore_ascii_case(SPEED_PARAM));
            is_speed
                || example
                    .attribute(&format!("{EXAMPLE_PARAM_PREFIX}{index}"))
                    .and_then(|value| value.parse::<f32>().ok())
                    .is_none_or(|value| value == 0.0)
        })
    };
    let ahead: Vec<String> = examples
        .iter()
        .filter(straight)
        .filter_map(name_of)
        .collect();
    Ok(if ahead.is_empty() {
        examples.iter().filter_map(name_of).collect()
    } else {
        ahead
    })
}

/// The `DesiredFacing` of each example of a blend space, in file order; `None` when
/// `DesiredFacing` is not its one dimension or an example has no place in it.
fn facing_params(text: &str) -> Option<Vec<f64>> {
    let root = parse_tree(text).ok()?;
    let mut dimensions = Vec::new();
    root.descendants(DIMENSIONS_ELEMENT, &mut dimensions);
    let mut params = Vec::new();
    for dimension in dimensions {
        dimension.descendants(PARAM_ELEMENT, &mut params);
    }
    let [param] = params.as_slice() else {
        return None;
    };
    if param.attribute_any_case(PARAM_NAME_ATTRIBUTE) != Some(FACING_PARAM) {
        return None;
    }
    let mut examples = Vec::new();
    root.descendants(EXAMPLE_ELEMENT, &mut examples);
    examples
        .iter()
        .map(|example| example.attribute(EXAMPLE_PARAM_ATTRIBUTE)?.parse().ok())
        .collect()
}

/// The lower-case file name of a path without its folder and extension.
pub(crate) fn base_name(path: &str) -> String {
    let file = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    CLIP_EXTENSIONS
        .iter()
        .find_map(|extension| file.strip_suffix(extension))
        .map_or(file.clone(), str::to_owned)
}

/// The animation files of the install (lower-case paths) by base name.
///
/// # Errors
///
/// Returns [`ToolError`] when a pak cannot be listed.
fn clip_files(game_dir: &Path) -> Result<HashMap<String, Vec<String>>, ToolError> {
    let mut files: HashMap<String, Vec<String>> = HashMap::new();
    for pak in find_paks(game_dir).map_err(AiDataError::from)? {
        let mut archive = PakArchive::open(&pak).map_err(AiDataError::from)?;
        for entry in archive.entries().map_err(AiDataError::from)? {
            let path = entry.path.to_lowercase();
            if CLIP_EXTENSIONS
                .iter()
                .any(|extension| path.ends_with(extension))
            {
                files.entry(base_name(&path)).or_default().push(path);
            }
        }
    }
    Ok(files)
}

/// The clips and skeletons that give the root motion of a CAGE action's entries
/// ([`FragmentVariant::root_motion`]).
///
/// The root motion is the path of the skeleton's root joint, as for the player's attacks
/// ([`root_path_on`], [`root_motion`]). Observed (build 25810808, the 155 `.chr` files of the
/// paks that read, probe `mobroots` of the tools repo's capdecode crate): every skeleton's first
/// joint is its root (`Xform` in 134, `XFORM` in 8, `xform` in 5, an `xform_..._jnt` in 7,
/// `vinesMulti_rootJoint` in 1), with no parent, and its controller id is the CRC-32 of its name
/// as written. So the root track of a clip is the track of one of these root ids, and any skeleton
/// of that root gives the same root path. The bind pose of the root is at the origin in all but
/// three of the 108 skeletons of the creatures with hit parts: the armored dragon, the chameleon
/// and the sulfur dragon hold theirs 0.65 m behind it ([`Skeleton::bind_from_root`]).
pub(crate) struct RootClips {
    /// The clips by base name; a name that two files share is left out.
    clips: HashMap<String, Caf>,
    /// One skeleton of each root joint, by the root's controller id.
    roots: HashMap<u32, Skeleton>,
}

impl RootClips {
    /// Reads the `.caf` clips `names` (base names) and every skeleton of the paks.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] when the paks cannot be read.
    fn read(
        source: &GameSource,
        game_dir: &Path,
        names: &BTreeSet<String>,
    ) -> Result<Self, ToolError> {
        let files = clip_files(game_dir)?;
        let wanted: HashSet<String> = names
            .iter()
            .filter_map(|name| match files.get(name).map(Vec::as_slice) {
                Some([path]) if path.ends_with(CAF_EXTENSION) => Some(path.clone()),
                _ => None,
            })
            .collect();
        let clips = read_entries(source, &wanted)?
            .into_iter()
            .filter_map(|(path, bytes)| Some((base_name(&path), Caf::parse(&bytes).ok()?)))
            .collect();
        let mut roots = HashMap::new();
        source.for_each_entry(
            |path| path.ends_with(SKELETON_EXTENSION),
            |_, bytes| {
                if let Ok(skeleton) = Skeleton::parse(&bytes)
                    && let Some(root) = skeleton.joints.first().map(|joint| joint.controller_id)
                {
                    roots.entry(root).or_insert(skeleton);
                }
                Ok::<(), ToolError>(())
            },
        )?;
        Ok(Self { clips, roots })
    }

    /// The root motion of `fragment`, of length `length`: the root paths of its main animation
    /// and of the ones after it in the layer, each from where the one before ended; `None` for a
    /// fragment that loops, whose length is not one time or whose root stays, and when the main
    /// animation is not a read `.caf` (a blend space) or has no root track.
    ///
    /// Observed (four retail beetles, `Attack_Scarab_Charge`: a start, a loop and an end): the
    /// body moves on through all three, 7 to 8 m; the start alone gives 1 m.
    fn motion(
        &self,
        fragment: &Fragment,
        length: &FragmentLength,
        lengths: &ClipLengths,
    ) -> Option<AttackMotion> {
        let FragmentLength::Seconds(length_s) = length else {
            return None;
        };
        let length_s = f64::from(*length_s);
        let clips = Self::main_layer(fragment, lengths)?;
        let (main, later) = clips.split_first()?;
        let (step_s, mut path) = self.root_path(main, length_s)?;
        for clip in later {
            if let Some(next) = self.root_path(clip, length_s) {
                append_path(&mut path, next, clip.start_s);
            }
        }
        root_motion((step_s, path))
    }

    /// The main animation of `fragment` and the ones after it in its layer, timed by `lengths`;
    /// the main one alone when a length is Unknown, as nobody knows when the later ones start.
    fn main_layer(fragment: &Fragment, lengths: &ClipLengths) -> Option<Vec<AnimClip>> {
        let main = fragment.main_animation()?;
        let layer = fragment
            .anim_layers
            .iter()
            .position(|layer| layer.iter().any(|clip| std::ptr::eq(clip, main)))?;
        let mut timed = timed_layer(fragment, layer, lengths);
        let mut clips = timed.anim_layers.pop()?;
        let first = clips.iter().position(|clip| clip.name == main.name)?;
        clips.drain(..first);
        if timed.awaits_clip_lengths {
            clips.truncate(1);
        }
        Some(clips)
    }

    /// The root path of `clip` over a fragment of `length_s`, still from the clip's end on.
    fn root_path(&self, clip: &AnimClip, length_s: f64) -> Option<(f64, RootPath)> {
        let caf = self.clips.get(&clip.name.to_lowercase())?;
        let skeleton = caf.tracks.keys().find_map(|id| self.roots.get(id))?;
        let (step_s, mut path) = root_path_on(skeleton, caf, clip, length_s).ok()?;
        if let Some(end_s) = clip.end_s {
            // the frame at the end counts, whatever the rounding of its time
            let ended = path.partition_point(|(time_s, _)| *time_s < end_s + step_s / 2.0);
            let end = path[..ended].last().map_or([0.0; 2], |(_, at)| *at);
            path[ended..].iter_mut().for_each(|(_, at)| *at = end);
        }
        Some((step_s, path))
    }
}

/// Adds the way of the clip that starts at `start_s` (its path `next`, a step each `step_s`) to
/// `path`.
fn append_path(path: &mut RootPath, (step_s, next): (f64, RootPath), start_s: f64) {
    for (time_s, at) in path.iter_mut().filter(|(time_s, _)| *time_s > start_s) {
        // A fragment is a few seconds long.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = (*time_s / step_s).round() as usize;
        if let Some((_, went)) = next.get(step).or(next.last()) {
            at[0] += went[0];
            at[1] += went[1];
        }
    }
}

/// Layer `layer` of `fragment` alone, with its chained clips timed by `lengths`.
pub(crate) fn timed_layer(fragment: &Fragment, layer: usize, lengths: &ClipLengths) -> Fragment {
    let mut alone = Fragment {
        anim_layers: fragment
            .anim_layers
            .get(layer)
            .cloned()
            .into_iter()
            .collect(),
        layer_ends_s: vec![fragment.layer_ends_s.get(layer).copied().flatten()],
        ..Fragment::default()
    };
    alone.time_chained_clips(&|name| lengths.get(&name.to_lowercase()).ok());
    alone
}

/// The bytes of one animation file, or why it was not read.
pub(crate) type ClipBytes = Result<Vec<u8>, String>;

/// The animation files that the clips `names` (base names) play, by base name: each clip's own,
/// and those of the clips their blend spaces play.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub(crate) fn read_clip_files(
    source: &GameSource,
    game_dir: &Path,
    names: &BTreeSet<String>,
) -> Result<HashMap<String, ClipBytes>, ToolError> {
    let files = clip_files(game_dir)?;
    let mut raw: HashMap<String, ClipBytes> = HashMap::new();
    let mut pending: BTreeSet<String> = names.clone();
    while !pending.is_empty() {
        let mut wanted = HashSet::new();
        for name in &pending {
            match files.get(name).map(Vec::as_slice) {
                Some([path]) => {
                    wanted.insert(path.clone());
                }
                Some(paths) => {
                    raw.insert(
                        name.clone(),
                        Err(format!("{} files have this name", paths.len())),
                    );
                }
                None => {
                    raw.insert(
                        name.clone(),
                        Err("no animation file has this name".to_owned()),
                    );
                }
            }
        }
        let read = read_entries(source, &wanted)?;
        let mut next = BTreeSet::new();
        for (path, bytes) in read {
            let name = base_name(&path);
            if !path.ends_with(CAF_EXTENSION) {
                match text_of(Some(&bytes)).map(blend_members) {
                    Some(Ok(members)) => next.extend(
                        members
                            .into_iter()
                            .filter(|member| !raw.contains_key(member)),
                    ),
                    Some(Err(error)) => {
                        raw.insert(name, Err(error.to_string()));
                        continue;
                    }
                    None => {
                        raw.insert(name, Err("blend space is not UTF-8".to_owned()));
                        continue;
                    }
                }
            }
            raw.insert(name, Ok(bytes));
        }
        pending = next
            .into_iter()
            .filter(|name| !raw.contains_key(name))
            .collect();
    }
    Ok(raw)
}

/// The example clips of a blend space on `DesiredFacing`: the facing (radians) and the length
/// (seconds) of each, sorted by facing.
type FacingClips = Vec<(f64, f64)>;

/// Clip lengths by base name, read from the game paks.
pub(crate) struct ClipLengths {
    lengths: HashMap<String, ClipLength>,
    /// The blend spaces on `DesiredFacing`, and the combined blend spaces of such.
    facing: HashMap<String, FacingClips>,
}

impl ClipLengths {
    /// The lengths `entries`, by clip name.
    #[cfg(test)]
    pub(crate) fn of(entries: &[(&str, ClipLength)]) -> Self {
        Self {
            lengths: entries
                .iter()
                .map(|(name, length)| ((*name).to_owned(), length.clone()))
                .collect(),
            facing: HashMap::new(),
        }
    }

    /// Lists the animation files of the install and reads the clips `names` play, and the clips
    /// their blend spaces play ([`read_clip_files`]).
    pub(crate) fn read(
        source: &GameSource,
        game_dir: &Path,
        names: &BTreeSet<String>,
    ) -> Result<Self, ToolError> {
        Ok(Self::resolved(&read_clip_files(source, game_dir, names)?))
    }

    /// The lengths of the animation files `raw`, by base name: the bytes of each, or why it
    /// was not read.
    pub(crate) fn resolved(raw: &HashMap<String, ClipBytes>) -> Self {
        let mut lengths = HashMap::new();
        let mut facing = HashMap::new();
        for name in raw.keys() {
            let length = Self::resolve(name, raw, &mut lengths, &mut facing, &mut Vec::new());
            lengths.insert(name.clone(), length);
        }
        Self { lengths, facing }
    }

    /// The length of `name`: a `.caf` from its chunk, a blend space from the clips it plays when
    /// they all have one length ([`Self::blend_length`]).
    fn resolve(
        name: &str,
        raw: &HashMap<String, Result<Vec<u8>, String>>,
        lengths: &mut HashMap<String, ClipLength>,
        facing: &mut HashMap<String, FacingClips>,
        stack: &mut Vec<String>,
    ) -> ClipLength {
        if let Some(known) = lengths.get(name) {
            return known.clone();
        }
        if stack.iter().any(|open| open == name) {
            return Err("blend space plays itself".to_owned());
        }
        let length = match raw.get(name) {
            None => Err("not read".to_owned()),
            Some(Err(reason)) => Err(reason.clone()),
            Some(Ok(bytes)) => match caf_seconds(bytes) {
                Some(seconds) => Ok(seconds),
                None => match text_of(Some(bytes)).map(|text| (text, blend_members(text))) {
                    Some((text, Ok(members))) if !members.is_empty() => {
                        stack.push(name.to_owned());
                        let parts: Vec<ClipLength> = members
                            .iter()
                            .map(|member| Self::resolve(member, raw, lengths, facing, stack))
                            .collect();
                        stack.pop();
                        Self::blend_length(name, text, &members, &parts, facing)
                    }
                    _ => Err("neither a CAF nor a blend space".to_owned()),
                },
            },
        };
        lengths.insert(name.to_owned(), length.clone());
        length
    }

    /// The length of the blend space `name` (its file `text`), which plays `members` of the
    /// lengths `parts`: their one length; Unknown when they differ. A blend space on
    /// `DesiredFacing`, and a combined blend space of such, also gives `facing` its examples:
    /// its length is then the blend of the examples around the mob's turn
    /// ([`FragmentLength::ByFacing`]).
    fn blend_length(
        name: &str,
        text: &str,
        members: &[String],
        parts: &[ClipLength],
        facing: &mut HashMap<String, FacingClips>,
    ) -> ClipLength {
        let own = facing_params(text)
            .filter(|params| params.len() == parts.len())
            .and_then(|params| {
                params
                    .into_iter()
                    .zip(parts)
                    .map(|(param, part)| Some((param, *part.as_ref().ok()?)))
                    .collect::<Option<FacingClips>>()
            });
        let combined = || {
            members
                .iter()
                .map(|member| facing.get(member).cloned())
                .collect::<Option<Vec<FacingClips>>>()
                .map(|spaces| spaces.concat())
        };
        if let Some(mut examples) = own.or_else(combined) {
            examples.sort_by(|a, b| a.0.total_cmp(&b.0));
            examples.dedup_by(|a, b| a.0 == b.0);
            facing.insert(name.to_owned(), examples);
        }
        if let Some(reason) = parts.iter().find_map(|part| part.as_ref().err()) {
            return Err(format!("a blended clip: {reason}"));
        }
        let mut values = parts.iter().flatten();
        let first = *values.next().ok_or("a blend space of no clips")?;
        if values.all(|value| (value - first).abs() < SAME_LENGTH_S) {
            Ok(first)
        } else {
            Err("blends clips of different lengths".to_owned())
        }
    }

    fn get(&self, name: &str) -> ClipLength {
        self.lengths
            .get(name)
            .cloned()
            .unwrap_or_else(|| Err("not read".to_owned()))
    }

    /// The examples of the blend space `name` on `DesiredFacing`; `None` when it is none.
    fn facing(&self, name: &str) -> Option<&FacingClips> {
        self.facing.get(name)
    }
}

/// How long a fragment entry plays, from its base animation layer (the first; the shared
/// clip timing of [`Fragment::time_chained_clips`]): each clip starts at the sum of the layer's
/// exit times, a chained clip (negative exit time) where the clip before it ends, and plays
/// `(length - StartTime) / speed`; a layer whose last `<Animation>` is empty ends where that
/// clip starts ([`Fragment::layer_ends_s`]; one of negative exit time: at the end of the clip
/// before, [`nw_formats::mannequin::AnimClip::chained_end`]); else the entry ends with its last
/// clip, and a looping last clip never ends. A last clip that is a blend space on
/// `DesiredFacing` of clips of different lengths ends by the mob's turn
/// ([`FragmentLength::ByFacing`]: each example as that clip alone would end). The time base of
/// `ExitTime` and `StartTime` (seconds) is Inferred; it fits the retail boar `Attack_Gore` (one clip; 1,465 and 1,498 ms
/// observed against 1,404 ms + one or two ticks) and `Combat_Turn` (a blend space of 1.8 s
/// clips, 1,632 and 1,683 ms against 1,600 ms). Unknown: an entry without an animation layer or
/// whose base layer has no `<Animation>`, and one whose last clip or a clip before a chained
/// clip has no known length.
pub(crate) fn fragment_length(
    fragment: &Fragment,
    lengths: &ClipLengths,
) -> Result<FragmentLength, String> {
    if fragment.anim_layers.is_empty() {
        return Err("no animation layer".to_owned());
    }
    let base = timed_layer(fragment, 0, lengths);
    if base.awaits_clip_lengths {
        return Err("a chained clip follows a clip of no known end".to_owned());
    }
    if let Some(end_s) = base.layer_ends_s[0] {
        return Ok(FragmentLength::Seconds(end_s as f32));
    }
    let Some(last) = base.anim_layers[0].last() else {
        return Err("the base layer has no animation".to_owned());
    };
    if last.looped {
        return Ok(FragmentLength::Loops);
    }
    let name = last.name.to_lowercase();
    match (lengths.get(&name), lengths.facing(&name)) {
        (Ok(length), _) => Ok(FragmentLength::Seconds(last.natural_end_s(length) as f32)),
        (Err(_), Some(examples)) => Ok(FragmentLength::ByFacing(
            examples
                .iter()
                .map(|(facing, length)| FacingLength {
                    facing_rad: *facing as f32,
                    seconds: last.natural_end_s(*length) as f32,
                })
                .collect(),
        )),
        (Err(reason), None) => Err(format!("{}: {reason}", last.name)),
    }
}

/// The lower-case names of the clips the base animation layers of `databases` play: the clips
/// whose lengths [`fragment_length`] reads.
pub(crate) fn base_clip_names<'a>(
    databases: impl IntoIterator<Item = &'a AnimDatabase>,
) -> BTreeSet<String> {
    databases
        .into_iter()
        .flat_map(|database| &database.fragments)
        .filter_map(|fragment| fragment.anim_layers.first())
        .flatten()
        .map(|clip| clip.name.to_lowercase())
        .collect()
}

/// The comparison and the level of an `<IfDamagedByPowerLevel Comparison Value>`.
fn damaged_power(test: &EngineTest) -> Option<(ValueCompare, i32)> {
    if test.name != DAMAGED_POWER_TEST {
        return None;
    }
    let level = test.attribute(VALUE_ATTRIBUTE)?.parse().ok()?;
    Some((
        ValueCompare::of(test.attribute(COMPARISON_ATTRIBUTE)),
        level,
    ))
}

fn cage_condition(decoder: &mut TreeDecoder, condition: &Condition) -> CageCondition {
    match condition {
        Condition::All(parts) => CageCondition::All(
            parts
                .iter()
                .map(|part| cage_condition(decoder, part))
                .collect(),
        ),
        Condition::Any(parts) => CageCondition::Any(
            parts
                .iter()
                .map(|part| cage_condition(decoder, part))
                .collect(),
        ),
        Condition::Not(part) => CageCondition::Not(Box::new(cage_condition(decoder, part))),
        Condition::True => CageCondition::True,
        Condition::Tag(tag) => CageCondition::Tag(decoder.tag(tag)),
        Condition::Marker(marker) => CageCondition::Marker(decoder.intern(marker)),
        Condition::StatusEffect(test) if let Some(status) = mob_status(test) => match status {
            MobStatus::Effect(effect, stack) => {
                CageCondition::StatusEffect(decoder.intern(effect), stack)
            }
            MobStatus::Category(category) => {
                CageCondition::StatusCategory(decoder.intern(category))
            }
        },
        Condition::FragmentPlaying {
            fragment: Some(fragment),
            time: None,
        } => CageCondition::FragmentPlaying(decoder.intern(fragment)),
        Condition::DamagedByAngle {
            min_deg, max_deg, ..
        } => CageCondition::DamagedByAngle {
            min_deg: *min_deg,
            max_deg: *max_deg,
        },
        Condition::Other(test) if test.name == STUNNED_TEST => CageCondition::Stunned,
        Condition::Other(test) if asks_any_hit(test) => CageCondition::Damaged,
        Condition::Other(test) if let Some((compare, level)) = damaged_power(test) => {
            CageCondition::DamagedByPower { compare, level }
        }
        Condition::Other(test) if reads_mob(test) => mob_test(decoder, test)
            .unwrap_or_else(|| CageCondition::Other(decoder.intern(&test.name))),
        // A mob reads tags, markers, status effects, named playing fragments with no time, its stun, the power level of its hit, its health and its blackboard: every other test
        // stays a test by its element name.
        other => CageCondition::Other(decoder.intern(other.test_element().unwrap_or_default())),
    }
}

/// The task a node requests of creature `arch`: a literal, or what the config gives a keyed
/// `ActionName`.
pub(crate) fn task_of(kind: &NodeKind, arch: &Archetype) -> Option<NameId> {
    match kind.task()?.resolve(arch) {
        Some(Value::Text(task)) => Some(task),
        _ => None,
    }
}

/// The nodes under `root`, itself included, each once.
pub(crate) fn tree_nodes<'a>(
    nodes: &'a [Node],
    child_ids: &[NodeId],
    root: NodeId,
) -> Vec<&'a NodeKind> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let kind = &nodes[id as usize].kind;
        found.push(kind);
        stack.extend(kind.child());
        if let Some(children) = kind.children() {
            let first = children.first as usize;
            stack.extend_from_slice(&child_ids[first..first + children.count as usize]);
        }
    }
    found
}

/// The tasks a tree can request, by name ([`task_of`]).
fn tree_tasks(kinds: &[&NodeKind], arch: &Archetype) -> BTreeSet<NameId> {
    kinds
        .iter()
        .filter_map(|kind| task_of(kind, arch))
        .collect()
}

/// The facts that the conditions of a tree with `AutoPlan` read.
fn plan_facts(kinds: &[&NodeKind]) -> BTreeSet<KeyId> {
    kinds
        .iter()
        .filter_map(|kind| kind.gates())
        .flat_map(|gates| [&gates.entry, &gates.continuation, &gates.interrupt])
        .flat_map(|group| &group.conditions)
        .filter(|condition| condition.auto_plan)
        .flat_map(|condition| [condition.left.key, condition.right.key])
        .flatten()
        .collect()
}

/// The pak path of the datasheet of a slice's `m_damageTable` (Observed: the slice names
/// `.../javelindata_damagetable_boar.xml`, the paks hold `.../javelindata_damagetable_boar.datasheet`).
fn datasheet_path(table: &str) -> String {
    table.strip_suffix(DAMAGE_TABLE_SUFFIX).map_or_else(
        || table.to_owned(),
        |stem| format!("{stem}{DATASHEET_SUFFIX}"),
    )
}

/// A damage table datasheet: its unique id and its rows' `DamageID`s in sheet order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DamageSheet {
    unique_id: String,
    rows: Vec<String>,
}

impl DamageSheet {
    fn of(sheet: Datasheet) -> Self {
        let id_column = sheet
            .columns
            .iter()
            .position(|column| column.name == DAMAGE_ID_COLUMN);
        let rows = id_column.map_or_else(Vec::new, |column| {
            sheet
                .rows
                .iter()
                .filter_map(|row| row.get(column).cloned())
                .collect()
        });
        Self {
            unique_id: sheet.unique_id,
            rows,
        }
    }
}

/// The damage table datasheet of each slice that names one, by the slice's table path; a
/// datasheet that is missing or does not parse is listed in the report.
fn damage_tables(
    source: &GameSource,
    slices: &BTreeMap<String, SliceAi>,
    report: &mut AiDataReport,
) -> Result<HashMap<String, DamageSheet>, ToolError> {
    let tables: HashSet<String> = slices
        .values()
        .filter_map(|slice| slice.damage_table.clone())
        // Some slices hold an empty path: they name no table.
        .filter(|table| !table.is_empty())
        .collect();
    let sheets: HashSet<String> = tables.iter().map(|table| datasheet_path(table)).collect();
    let bytes = read_entries(source, &sheets)?;
    let mut ids = HashMap::new();
    for table in tables {
        let sheet = datasheet_path(&table);
        match bytes.get(&sheet).map(|bytes| Datasheet::parse(bytes)) {
            Some(Ok(parsed)) => {
                ids.insert(table, DamageSheet::of(parsed));
            }
            Some(Err(error)) => {
                report.skipped.insert(sheet, error.to_string());
            }
            None => {
                report.skipped.insert(sheet, "not in the paks".to_owned());
            }
        }
    }
    Ok(ids)
}

fn asset_bytes(hex: &str) -> Result<[u8; 16], AiDataError> {
    let bytes = hex::decode(hex).map_err(|_| AiDataError::Asset(hex.to_owned()))?;
    bytes
        .try_into()
        .map_err(|_| AiDataError::Asset(hex.to_owned()))
}

fn slice_root(bytes: &[u8]) -> Result<Element, String> {
    let stream = if is_azcs(bytes) {
        decode_azcs(bytes).map_err(|error| error.to_string())?
    } else {
        bytes.to_vec()
    };
    parse_object_stream(&stream).map_err(|error| error.to_string())
}

/// The collision filters of the paks of `source`.
pub(crate) fn collision_filters(source: &GameSource) -> Result<CollisionFilters, AiDataError> {
    let entry = HashSet::from([COLLISION_FILTERS_ENTRY.to_owned()]);
    let failed = |reason: String| AiDataError::CollisionFilters(reason);
    let bytes = read_entries(source, &entry)
        .map_err(|error| failed(error.to_string()))?
        .remove(COLLISION_FILTERS_ENTRY)
        .ok_or_else(|| failed("not in the paks".to_owned()))?;
    Ok(CollisionFilters::of(&slice_root(&bytes).map_err(failed)?))
}

/// Builds the AI data from `source` (the install at `game_dir`), the Server.pak at
/// `server_pak`, the creature animation table `creatures`, the data tables `content` and the spells
/// of `abilities`.
///
/// # Errors
///
/// Returns [`ToolError`] when Server.pak or a pak cannot be read, or a tree does not decode.
pub fn build_ai_data(
    source: &GameSource,
    game_dir: &Path,
    server_pak: &Path,
    creatures: &[CreatureRow],
    (content, abilities): (&Tables, &PlayerAbilities),
) -> Result<(AiData, AiDataReport), ToolError> {
    let mut report = AiDataReport::default();
    let mut decoder = TreeDecoder::default();
    let weapons = item_weapons(content);
    {
        let mut entries =
            server_pak_entries(server_pak, &KrakenDecompressor).map_err(AiDataError::from)?;
        make_later_changes(&mut entries).map_err(AiDataError::from)?;
        decode_entries(&mut decoder, &entries).map_err(AiDataError::from)?;
        for (path, root) in stand_in_trees(&entries).map_err(AiDataError::from)? {
            decoder
                .add_tree(path, &root)
                .map_err(|source| AiDataError::Decode {
                    path: path.to_owned(),
                    source,
                })?;
        }
    }
    // In path order: reading a slice names its strings in the tree decoder, and the file must
    // come out the same on each build (a hash set's order differs from run to run).
    let mut slice_paths: BTreeSet<String> = creatures
        .iter()
        .map(|row| row.slice.to_lowercase())
        .chain(LAUNCHER_SLICES.map(str::to_owned))
        .chain(thinking_things().map(|thing| thing.slice.to_owned()))
        .collect();
    let mut brought: BTreeSet<String> = BROUGHT_THINGS.map(str::to_owned).into();
    brought.extend(LANDING_CREATURES.map(str::to_owned));
    brought.extend(things_of_spells(content));
    brought.retain(|path| slice_paths.insert(path.clone()));
    let slice_bytes = read_entries(source, &slice_paths.iter().cloned().collect())?;
    let mut slices: BTreeMap<String, SliceAi> = BTreeMap::new();
    for path in &slice_paths {
        let Some(bytes) = slice_bytes.get(path) else {
            report
                .skipped
                .insert(path.clone(), "not in the paks".to_owned());
            continue;
        };
        match slice_root(bytes) {
            Ok(root) => {
                // most brought things have no tree
                if brought.contains(path) && !names_a_tree(&root) {
                    continue;
                }
                let mut slice = SliceAi::read(&root, &mut decoder, path)?;
                slice.weapon = weapon_item(&root);
                slice.ammo = ammo_items(&root);
                slice.character = slice_character(&root);
                match slice_beams(&root) {
                    Ok(beams) => slice.beams = beams,
                    Err(reason) => {
                        report.skipped.insert(format!("{path}: beams"), reason);
                    }
                }
                match own_spawns(&root) {
                    Ok(own) => {
                        slice.own_spawns = own.at_load;
                        if own.names_alias {
                            let reason = "its spawner names an alias".to_owned();
                            report.skipped.insert(format!("{path}: own things"), reason);
                        }
                        if !own.later.is_empty() {
                            report.later_spawns.insert(path.clone(), own.later);
                        }
                    }
                    Err(error) => {
                        report
                            .skipped
                            .insert(format!("{path}: own things"), error.to_string());
                    }
                }
                match slice_triggers(&root) {
                    Ok(triggers) => {
                        let own = triggers.into_iter().map(|trigger| {
                            (
                                trigger.name,
                                trigger.main ^ trigger.owner,
                                trigger.component,
                            )
                        });
                        slice.triggers = own.collect();
                    }
                    Err(error) => {
                        report
                            .skipped
                            .insert(format!("{path}: triggers"), error.to_string());
                    }
                }
                slices.insert(path.clone(), slice);
            }
            Err(reason) => {
                report.skipped.insert(path.clone(), reason);
            }
        }
    }
    drop(slice_bytes);
    let filters = collision_filters(source)?;
    let noise_lists = slices
        .values()
        .filter_map(|slice| slice.noise_list.clone())
        .collect();
    let hearings = hearing::hearings(source, &noise_lists, &mut report)?;
    let tables = damage_tables(source, &slices, &mut report)?;
    let grid_paths: HashSet<String> = slices
        .values()
        .filter_map(|slice| slice.grid.clone())
        .collect();
    let grid_bytes = read_entries(source, &grid_paths)?;
    let mut grid_lists_by_path: HashMap<String, GridLists> = HashMap::new();
    for path in &grid_paths {
        match text_of(grid_bytes.get(path)).map(grid_lists) {
            Some(Ok(lists)) => {
                grid_lists_by_path.insert(path.clone(), lists);
            }
            Some(Err(error)) => {
                report.skipped.insert(path.clone(), error.to_string());
            }
            None => {
                report
                    .skipped
                    .insert(path.clone(), "grid missing or not UTF-8".to_owned());
            }
        }
    }
    let list_paths: HashSet<String> = grid_lists_by_path
        .values()
        .flat_map(|lists| lists.lists.iter().map(GridList::pak_path))
        .collect();
    let list_bytes = read_entries(source, &list_paths)?;
    let mut lists: HashMap<String, ParsedList> = HashMap::new();
    for path in &list_paths {
        match text_of(list_bytes.get(path)).map(list_actions) {
            Some(Ok(parsed)) => {
                lists.insert(path.clone(), parsed);
            }
            Some(Err(error)) => {
                report.skipped.insert(path.clone(), error.to_string());
            }
            None => {
                report
                    .skipped
                    .insert(path.clone(), "action list missing or not UTF-8".to_owned());
            }
        }
    }
    // The animation database of each slice's main-hand weapon (its creature row's).
    let weapon_adbs: HashMap<String, String> = creatures
        .iter()
        .filter_map(|row| {
            Some((
                row.slice.to_lowercase(),
                row.weapon_animation_database.clone()?,
            ))
        })
        .collect();
    let adb_paths: HashSet<String> = slices
        .values()
        .filter_map(|slice| slice.animation_database.clone())
        .chain(weapon_adbs.values().cloned())
        .collect();
    let mut adbs: HashMap<String, AnimDatabase> = HashMap::new();
    for (path, parsed) in read_databases(source, &adb_paths)? {
        match parsed {
            Ok(parsed) => {
                adbs.insert(path, parsed);
            }
            Err(reason) => {
                report.skipped.insert(path, reason);
            }
        }
    }
    let clip_names = base_clip_names(adbs.values());
    let lengths = ClipLengths::read(source, game_dir, &clip_names)?;
    for name in &clip_names {
        if let Err(reason) = lengths.get(name)
            && lengths.facing(name).is_none()
        {
            report.unknown_clips.insert(name.clone(), reason);
        }
    }

    // The animations of the entries of the actions that the animation's root moves, of the
    // entries with a damage clip, whose shape hangs on a joint, and of all entries of a creature
    // with a beam on a bone.
    let motion_fragments: HashSet<&str> = lists
        .values()
        .flat_map(|list| &list.actions)
        .filter(|action| action.motion_multiplier.is_some())
        .flat_map(|action| {
            std::iter::once(action.fragment.as_str()).chain(
                action
                    .fragment_cases
                    .iter()
                    .map(|case| case.fragment.as_str()),
            )
        })
        .chain(damage_fragments(adbs.values()))
        .collect();
    let root_clip_names: BTreeSet<String> = adbs
        .values()
        .flat_map(|database| &database.fragments)
        .filter(|fragment| motion_fragments.contains(fragment.name.as_str()))
        .chain(
            slices
                .values()
                .filter(|slice| slice.beams.iter().any(|beam| beam.bone.is_some()))
                .filter_map(|slice| adbs.get(slice.animation_database.as_ref()?))
                .flat_map(|database| &database.fragments),
        )
        .chain(
            slices
                .values()
                .filter(|slice| slice.own_spawns.iter().any(|spawn| spawn.hook.is_some()))
                .filter_map(|slice| adbs.get(slice.animation_database.as_ref()?))
                .flat_map(|database| &database.fragments)
                .filter(|fragment| HANGING_FRAGMENTS.contains(&fragment.name.as_str())),
        )
        .flat_map(|fragment| fragment.anim_layers.iter().flatten())
        .map(|clip| clip.name.to_lowercase())
        .collect();
    let roots = RootClips::read(source, game_dir, &root_clip_names)?;
    let (body_keys, hit_bodies) = HitBodies::read(
        source,
        slices.iter().map(|(path, slice)| {
            let weapon = slice
                .weapon
                .as_ref()
                .and_then(|item| weapons.get(&item.to_lowercase()));
            (path.as_str(), slice.character.as_deref(), weapon)
        }),
    )?;
    let mut builder = CageBuilder::new(&lists, &lengths, &roots);
    let mut grids: Vec<Grid> = Vec::new();
    let mut grid_index: HashMap<GridKey, u32> = HashMap::new();
    let mut archetypes: Vec<Archetype> = Vec::new();
    let mut spawns_of: Vec<Vec<(OwnSpawn, Option<[f32; 3]>)>> = Vec::new();
    let mut archetype_of_slice: HashMap<String, u32> = HashMap::new();
    for (path, slice) in &slices {
        let weapon_adb = weapon_adbs.get(path);
        let body_key = body_keys.get(path).cloned().unwrap_or_default();
        let grid = match &slice.grid {
            Some(grid) if grid_lists_by_path.contains_key(grid) => {
                let beam_bones: Vec<ProcClip> = slice
                    .beams
                    .iter()
                    .filter_map(|beam| beam.bone.clone())
                    .collect();
                let key = (
                    grid.clone(),
                    slice.animation_database.clone(),
                    weapon_adb.cloned(),
                    body_key.clone(),
                    beam_bones.iter().map(|clip| clip.params.clone()).collect(),
                );
                match grid_index.get(&key) {
                    Some(index) => Some(*index),
                    None => {
                        let named = &grid_lists_by_path[grid];
                        let GridIndex { tasks, actions } = builder.grid(
                            &mut decoder,
                            &named.lists,
                            Animations {
                                body: database(&adbs, slice.animation_database.as_deref()),
                                weapon: database(&adbs, weapon_adb.map(String::as_str)),
                                hit_body: hit_bodies.body(&body_key).as_ref(),
                                beam_bones: &beam_bones,
                            },
                        );
                        let mut first_alias: BTreeMap<NameId, NameId> = BTreeMap::new();
                        for (action, alias) in &named.aliases {
                            let action = decoder.intern(action);
                            let alias = decoder.intern(alias);
                            first_alias.entry(action).or_insert(alias);
                        }
                        let aliases: Vec<(NameId, NameId)> = first_alias.into_iter().collect();
                        let index = u32::try_from(grids.len()).unwrap_or(u32::MAX);
                        grids.push(Grid {
                            path: decoder.intern(grid),
                            animation_database: slice
                                .animation_database
                                .as_ref()
                                .map(|adb| decoder.intern(adb)),
                            tasks,
                            actions,
                            aliases,
                        });
                        grid_index.insert(key, index);
                        Some(index)
                    }
                }
            }
            _ => None,
        };
        let config = slice
            .config
            .iter()
            .map(|(name, value)| (decoder.key(name), *value))
            .collect();
        let auto_evaluate = slice
            .auto_evaluate
            .iter()
            .map(|name| decoder.key(name))
            .collect();
        let row_tags: BTreeSet<&String> = creatures
            .iter()
            .filter(|row| row.slice.to_lowercase() == *path)
            .flat_map(|row| &row.default_tags)
            .collect();
        let archetype = Archetype {
            slice: decoder.intern(path),
            trees: slice
                .trees
                .iter()
                .map(|tree| TreeRef {
                    path: decoder.intern(tree),
                    tree: None,
                })
                .collect(),
            config,
            auto_evaluate,
            auto_evaluation_s: slice.auto_evaluation_s,
            ambient_vision: slice.ambient_vision,
            combat_vision: slice.combat_vision,
            hearing: slice
                .noise_list
                .as_ref()
                .and_then(|list| hearings.get(list))
                .copied(),
            group_aggro_distance: slice.group_aggro_distance,
            group_aggro_cap: slice.group_aggro_cap,
            call_classes: slice
                .call_classes(&filters)
                .iter()
                .map(|class| decoder.intern(class))
                .collect(),
            classes: slice
                .classes(&filters)
                .iter()
                .map(|class| decoder.intern(class))
                .collect(),
            targeting_profile: slice.targeting_profile.map(|profile| profile.guid),
            aggro_delay_override_s: slice.aggro_delay_override_s,
            nav_configs: slice.nav_configs.clone(),
            max_slope_deg: slice.max_slope_deg,
            swims: !slice.walks_only,
            grid,
            animation_database: slice
                .animation_database
                .as_ref()
                .map(|adb| decoder.intern(adb)),
            damage_table: slice
                .damage_table
                .as_ref()
                .map(|table| decoder.intern(table)),
            damage_table_id: slice
                .damage_table
                .as_ref()
                .and_then(|table| tables.get(table))
                .map(|sheet| decoder.intern(&sheet.unique_id)),
            weapon_item: slice.weapon.as_ref().map(|item| decoder.intern(item)),
            default_tags: row_tags.into_iter().map(|tag| decoder.tag(tag)).collect(),
            nw_tags: slice
                .nw_tags
                .iter()
                .map(|tag| decoder.intern(tag))
                .collect(),
            initial_effects: slice
                .initial_effects
                .iter()
                .map(|effect| decoder.intern(effect))
                .collect(),
            abilities: slice
                .abilities
                .iter()
                .map(|ability| decoder.intern(ability))
                .collect(),
            grit_uses_stamina: slice.grit_uses_stamina,
            large_status_effects_fx: slice.large_status_effects_fx,
            // known with the trees ([`Wipes::out_of_reach`])
            out_of_reach: OutOfReach::NoWipe,
            beams: slice
                .beams
                .iter()
                .zip(0..)
                .map(|(beam, index)| {
                    let body = hit_bodies.body(&body_key);
                    beam.beam(index, body.as_ref(), &filters, &mut decoder)
                })
                .collect(),
            launcher: None,
            own_launchers: Vec::new(),
            triggers: slice
                .triggers
                .iter()
                .map(|(name, child, component)| SliceTriggerRef {
                    name: decoder.intern(name),
                    child: *child,
                    component: *component,
                })
                .collect(),
        };
        archetype_of_slice.insert(
            path.clone(),
            u32::try_from(archetypes.len()).unwrap_or(u32::MAX),
        );
        archetypes.push(archetype);
        let body = hit_bodies.body(&body_key);
        let hangs = database(&adbs, slice.animation_database.as_deref()).and_then(|(_, adb)| {
            HANGING_FRAGMENTS
                .iter()
                .find_map(|fragment| fragment_start(adb, fragment, &lengths, &roots))
        });
        let mut spawns = Vec::new();
        for spawn in &slice.own_spawns {
            let place = spawn.hook.as_ref().map(|hook| {
                let (clip, file) = hangs.as_ref()?;
                body.as_ref()?
                    .attachment_at(&hook.attachment, (clip, *file))
            });
            match place {
                None => spawns.push((spawn.clone(), None)),
                Some(Some(at)) => spawns.push((spawn.clone(), Some(at))),
                Some(None) => {
                    let joint = spawn.hook.as_ref().map(|hook| hook.attachment.as_str());
                    let reason = format!(
                        "no place for {} in {HANGING_FRAGMENTS:?}: nothing hangs on it",
                        joint.unwrap_or_default()
                    );
                    report.skipped.insert(format!("{path}: links"), reason);
                }
            }
        }
        spawns_of.push(spawns);
    }
    let ammo = creature_ammo(&mut decoder, content, &slices);
    report.ammo = ammo.len();
    let shots = ranged_shots(source, &mut decoder, (&builder.actions, &ammo), &mut report)?;
    let names = ShotNames {
        tables: content,
        attacks: &shots.attacks,
        streams: &shots.streams,
    };
    let launchers = launchers(source, &names, &filters, &mut decoder, &mut report)?;
    let all_spawns = spawns_of.iter().flatten().map(|(spawn, _)| spawn);
    let things = own_slices(source, all_spawns, &mut report)?;
    for (archetype, spawns) in archetypes.iter_mut().zip(&spawns_of) {
        archetype.own_launchers = own_launchers(spawns, &launchers, &things, &mut decoder);
    }
    let damage_table_rows = table_rows(&mut decoder, tables.into_values());
    for archetype in &mut archetypes {
        for reference in &mut archetype.trees {
            let path = decoder.name(reference.path).to_owned();
            reference.tree = decoder.tree_by_path(&path).map(|(index, _)| index);
        }
    }
    let wipes = Wipes::of(&CombatSource::from_tables(content), abilities);
    let filled = fill_missing_trees(
        &mut decoder,
        &mut archetypes,
        &grids,
        &builder.actions,
        (&damage_table_rows, &wipes),
    )
    .map_err(|source| AiDataError::Decode {
        path: "stand-in".to_owned(),
        source,
    })?;
    report.filled_trees = filled.filled;
    report.removed_moves = filled.removed;
    let profile_assets = decoder
        .targeting_profiles()
        .chain(archetypes.iter().filter_map(|arch| arch.targeting_profile))
        .collect();
    let targeting_profiles =
        targeting_profiles(source, &profile_assets, &mut decoder, &mut report)?;
    let clip_conditions =
        clip_conditions(&mut decoder, &builder.actions, &lists, &mut report.skipped);
    let trees = decoder.finish();
    for archetype in &mut archetypes {
        for reference in &archetype.trees {
            if reference.tree.is_none() {
                report
                    .missing_trees
                    .entry(trees.names[reference.path as usize].clone())
                    .or_default()
                    .insert(trees.names[archetype.slice as usize].clone());
            }
        }
        let roots = archetype.trees.iter().filter_map(|reference| {
            let tree = reference.tree?;
            trees.trees[tree as usize].root
        });
        let mut all_kinds = Vec::new();
        for root in roots {
            let kinds = tree_nodes(&trees.nodes, &trees.child_ids, root);
            for key in plan_facts(&kinds) {
                if !archetype.auto_evaluate.contains(&key) {
                    archetype.auto_evaluate.push(key);
                }
            }
            let grid = archetype.grid.and_then(|grid| grids.get(grid as usize));
            for task in tree_tasks(&kinds, archetype) {
                if grid.and_then(|grid| grid.action(task)).is_none() {
                    report
                        .missing_tasks
                        .entry(trees.names[archetype.slice as usize].clone())
                        .or_default()
                        .insert(trees.names[task as usize].clone());
                }
            }
            all_kinds.extend(kinds);
        }
        let name_of = |id: NameId| trees.names[id as usize].as_str();
        let grid = archetype.grid.and_then(|grid| grids.get(grid as usize));
        let own = (grid, builder.actions.as_slice());
        // a farm animal or a player names no tree
        if !archetype.trees.is_empty()
            && let Some(gap) = fight_gap(&name_of, archetype, &all_kinds, own)
        {
            let slice = name_of(archetype.slice).to_owned();
            report.fight_gaps.entry(gap).or_default().insert(slice);
        }
    }
    let mut creature_list = Vec::new();
    for SliceLauncher {
        path,
        asset,
        launcher,
    } in launchers
    {
        if let Some(archetype) = archetype_of_slice.get(&path) {
            creature_list.push(Creature {
                asset,
                archetype: *archetype,
            });
            archetypes[*archetype as usize].launcher = Some(launcher);
        }
    }
    brought.retain(|path| archetype_of_slice.contains_key(path));
    for (path, asset) in slice_assets(source, &brought, &mut report)? {
        creature_list.push(Creature {
            asset,
            archetype: archetype_of_slice[&path],
        });
    }
    for thing in thinking_things() {
        if let Some(archetype) = archetype_of_slice.get(thing.slice) {
            creature_list.push(Creature {
                asset: thing.asset,
                archetype: *archetype,
            });
        }
    }
    for row in creatures {
        if let Some(archetype) = archetype_of_slice.get(&row.slice.to_lowercase()) {
            creature_list.push(Creature {
                asset: asset_bytes(&row.asset)?,
                archetype: *archetype,
            });
        }
    }
    creature_list.sort_by_key(|creature| creature.asset);
    creature_list.dedup_by(|left, right| left.asset == right.asset);
    report.trees = trees.trees.len();
    report.nodes = trees.nodes.len();
    report.expanded_nodes = trees
        .trees
        .iter()
        .map(|tree| u64::from(tree.expanded_nodes))
        .sum();
    report.creatures = creature_list.len();
    report.archetypes = archetypes.len();
    report.grids = grids.len();
    report.cage_actions = builder.actions.len();
    report.with_tree = archetypes
        .iter()
        .filter(|arch| arch.trees.iter().any(|tree| tree.tree.is_some()))
        .count();
    report.with_grid = archetypes.iter().filter(|arch| arch.grid.is_some()).count();
    report.with_animation_database = archetypes
        .iter()
        .filter(|arch| arch.animation_database.is_some())
        .count();
    let variants = builder.actions.iter().flat_map(|action| &action.variants);
    report.variants = variants.clone().count();
    report.timed_variants = variants
        .filter(|variant| {
            matches!(
                variant.length,
                FragmentLength::Seconds(_) | FragmentLength::ByFacing(_)
            )
        })
        .count();
    report.unknown_fragments = builder.unknown_fragments;
    report.hit_shapes = builder
        .actions
        .iter()
        .flat_map(|action| action.variants.iter().chain(&action.weapon_variants))
        .flat_map(|variant| &variant.windows)
        .flat_map(|window| &window.shapes)
        .flatten()
        .count();
    report.bind_posed_shapes = builder.hit_shapes.bind_posed;
    report.shape_faults = builder.hit_shapes.faults;
    let mut data = AiData {
        names: trees.names,
        keys: trees.keys,
        nodes: trees.nodes,
        child_ids: trees.child_ids,
        trees: trees.trees,
        archetypes,
        grids,
        cage_actions: builder.actions,
        creatures: creature_list,
        ranged_attacks: shots.attacks,
        projectile_slices: shots.flights,
        ranged_attack_streams: shots.streams,
        projectile_entities: shots.entities,
        ammo,
        damage_table_rows,
        targeting_profiles,
        brought_things: Vec::new(),
        clip_conditions,
    };
    data.brought_things = brought_things(source, &data, &mut report)?;
    let out_of_reach: Vec<OutOfReach> = data
        .archetypes
        .iter()
        .map(|creature| wipes.out_of_reach(&data, creature))
        .collect();
    for (creature, what) in data.archetypes.iter_mut().zip(out_of_reach) {
        creature.out_of_reach = what;
    }
    Ok((data, report))
}

/// the conditions that the spawn clips of `actions` name, out of `lists`; one that no list holds
/// goes to `skipped`
fn clip_conditions(
    decoder: &mut TreeDecoder,
    actions: &[CageAction],
    lists: &HashMap<String, ParsedList>,
    skipped: &mut BTreeMap<String, String>,
) -> Vec<(NameId, CageCondition)> {
    let [clip, param] = [SPAWN_SLICE_CLIP, SPAWN_SLICE_CONDITION].map(|name| decoder.intern(name));
    let names: BTreeSet<NameId> = actions
        .iter()
        .flat_map(|action| action.variants.iter().chain(&action.weapon_variants))
        .flat_map(|variant| &variant.windows)
        .filter(|window| window.kind == clip)
        .flat_map(|window| &window.params)
        .filter(|(name, value)| *name == param && !decoder.name(*value).is_empty())
        .map(|(_, value)| *value)
        .collect();
    let mut by_path: Vec<_> = lists.iter().collect();
    by_path.sort_unstable_by_key(|(path, _)| *path);
    let mut found = Vec::new();
    for name in names {
        let text = decoder.name(name).to_owned();
        let mut all = by_path.iter().flat_map(|(_, list)| &list.conditions);
        match all.find(|(own, _)| same_condition_name(own, &text)) {
            Some((_, condition)) => found.push((name, cage_condition(decoder, condition))),
            None => {
                skipped.insert(text, "no action list has this condition".to_owned());
            }
        }
    }
    found
}

/// What the ranged clips of the creatures fire: every attack of the ranged attack database (its
/// range and radius, and its stream place and arc), and the flight and replicated entity of each
/// projectile slice they name.
struct RangedShots {
    attacks: Vec<RangedAttack>,
    streams: Vec<RangedAttackStream>,
    flights: Vec<ProjectileSlice>,
    entities: Vec<ProjectileEntity>,
}

/// The attacks of the ranged attack database `root`, sorted by profile and attack, with the
/// stream place and arc of each.
fn database_attacks(
    decoder: &mut TreeDecoder,
    root: &Element,
) -> (Vec<RangedAttack>, Vec<RangedAttackStream>) {
    let mut attacks: Vec<_> = ranged_attacks(root).into_iter().collect();
    attacks.sort_by(|left, right| left.0.cmp(&right.0));
    let ranged = attacks
        .into_iter()
        .map(|((profile, attack), shot)| RangedAttack {
            profile: decoder.intern(&profile),
            attack: decoder.intern(&attack),
            range_m: shot.range_m,
            radius_m: shot.radius_m,
            hit_scan: shot.hit_scan,
        })
        .collect();
    let streams = ranged_attack_entries(root)
        .into_iter()
        .map(|entry| RangedAttackStream {
            profile: decoder.intern(&entry.profile),
            attack: decoder.intern(&entry.attack),
            index: entry.index,
            arc: arc_trajectory(entry.data),
        })
        .collect();
    (ranged, streams)
}

/// The `m_arcTrajectorySettings` of the ranged attack data `data`, when `m_useArcTrajectories`
/// is set and every value is there.
fn arc_trajectory(data: &Element) -> Option<ArcTrajectory> {
    let settings = child(data, ARC_SETTINGS)?;
    if !child(settings, ARC_ENABLED)?.as_bool().ok()? {
        return None;
    }
    let float = |name: &str| child(settings, name)?.as_f32().ok();
    Some(ArcTrajectory {
        lob_height_m: [float(ARC_LOB_MIN)?, float(ARC_LOB_MAX)?],
        gravity_mps2: [float(ARC_GRAVITY_MIN)?, float(ARC_GRAVITY_MAX)?],
        distance_m: [float(ARC_DISTANCE_MIN)?, float(ARC_DISTANCE_MAX)?],
    })
}

/// Every element of type `type_id` at or below `root`, depth first.
fn components_of<'a>(root: &'a Element, type_id: &[u8; 16]) -> Vec<&'a Element> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(next) = stack.pop() {
        if &next.type_id == type_id {
            found.push(next);
        }
        stack.extend(next.children.iter().rev());
    }
    found
}

/// The replica index of the first component of type `type_id` in the slice `root` that has one
/// above 0 (0: not replicated).
fn replicated(root: &Element, type_id: &[u8; 16]) -> Option<u64> {
    components_of(root, type_id)
        .into_iter()
        .find_map(|component| replica_index(component).filter(|index| *index > 0))
}

/// The projectile component of the slice `root`: its replica index, its `m_stuckLifetime` and
/// the impact slice it spawns where it hits (`m_spawnOnHitAsset`), when it names one.
pub(crate) fn projectile_component(root: &Element) -> Option<(u64, f32, Option<AssetRef>)> {
    let component = components_of(root, &PROJECTILE_COMPONENT_TYPE)
        .into_iter()
        .find(|component| replica_index(component).is_some_and(|index| index > 0))?;
    let stuck_s = first(component, STUCK_LIFETIME)?.as_f32().ok()?;
    let impact = level_asset(first(component, SPAWN_ON_HIT)).ok().flatten();
    Some((replica_index(component)?, stuck_s, impact))
}

/// The area hit of the impact slice `root`: the first component whose `m_damageData` names a
/// row, with the radius of its shape and whether it spares a downed player; `None` when no
/// component of it hurts.
fn impact_hit(root: &Element) -> Option<(String, String, f32, bool)> {
    let mut stack = vec![root];
    while let Some(next) = stack.pop() {
        let damage = child(next, DAMAGE_DATA);
        let text = |name: &str| {
            damage
                .and_then(|damage| child(damage, name))
                .and_then(|value| value.as_string().ok())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        if let (Some(table), Some(row)) = (text(DAMAGE_DATA_TABLE), text(DAMAGE_DATA_ENTRY)) {
            let radius_m = first(next, DAMAGE_SHAPE)
                .and_then(|shape| first(shape, SHAPE_RADIUS))
                .and_then(|radius| radius.as_f32().ok())?;
            let spares_downed = damage
                .and_then(|damage| child(damage, SPARES_DOWNED)?.as_bool().ok())
                .unwrap_or_default();
            return Some((table, row, radius_m, spares_downed));
        }
        stack.extend(next.children.iter().rev());
    }
    None
}

/// What an impact slice holds: the row of its area hit, the radius of the hit's shape and the
/// components of its replicated states.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImpactParts {
    /// `m_damageDataTable`.
    pub table: String,
    /// `m_damageDataEntry`.
    pub row: String,
    /// The `m_radius` of its damage shape, m.
    pub radius_m: f32,
    /// [`SPARES_DOWNED`]
    pub spares_downed: bool,
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// The component of its position state, when it has one.
    pub position_component: Option<u64>,
    /// Its delayed events, in component order.
    pub delayed_events: Vec<DelayedEvent>,
}

/// The parts of the impact slice `root`; `None` when it hurts no one.
pub(crate) fn impact_parts(root: &Element) -> Option<ImpactParts> {
    let (table, row, radius_m, spares_downed) = impact_hit(root)?;
    let mut delayed_events: Vec<DelayedEvent> = components_of(root, &DELAYED_EVENT_TYPE)
        .into_iter()
        .filter_map(|event| {
            Some(DelayedEvent {
                component: replica_index(event).filter(|index| *index > 0)?,
                delay_s: child(event, DELAY_SECONDS)?.as_f32().ok()?,
            })
        })
        .collect();
    delayed_events.sort_by_key(|event| event.component);
    Some(ImpactParts {
        table,
        row,
        radius_m,
        spares_downed,
        ownership_component: replicated(root, &OWNERSHIP),
        position_component: replicated(root, &NETWORK_POSITION_TYPE),
        delayed_events,
    })
}

/// The impact of the impact slice `root` of asset `asset`; `None` when it hurts no one.
fn projectile_impact(
    decoder: &mut TreeDecoder,
    root: &Element,
    asset: [u8; 16],
) -> Option<ProjectileImpact> {
    let parts = impact_parts(root)?;
    Some(ProjectileImpact {
        asset,
        table: decoder.intern(&parts.table),
        row: decoder.intern(&parts.row),
        radius_m: parts.radius_m,
        spares_downed: parts.spares_downed,
        ownership_component: parts.ownership_component,
        position_component: parts.position_component,
        delayed_events: parts.delayed_events,
    })
}

/// the things that trees make and that have a tree of their own
fn thinking_things() -> impl Iterator<Item = &'static TreeThing> {
    TREE_THINGS.iter().filter(|thing| thing.thinks)
}

/// the slices of the spells of `content` that lie with the creatures: those with a tree have a mind
/// too, as the suns of Horus and of the scarab. those of the players lie with the weapons
fn things_of_spells(content: &Tables) -> impl Iterator<Item = String> {
    let slices = spell_slice_paths(content).into_values();
    slices.filter(|path| path.starts_with(CREATURE_SLICES))
}

/// whether the slice `root` names a behaviour tree
fn names_a_tree(root: &Element) -> bool {
    first(root, TREE_ASSETS).is_some_and(|trees| !trees.children.is_empty())
}

/// The asset GUID of each of the dynamic slices `paths` in the asset catalog of `source`
/// ([`catalog_slices`]).
fn slice_assets(
    source: &GameSource,
    paths: &BTreeSet<String>,
    report: &mut AiDataReport,
) -> Result<HashMap<String, [u8; 16]>, ToolError> {
    let mut assets = catalog_slices(source, report)?;
    assets.retain(|path, _| paths.contains(path));
    Ok(assets)
}

/// The asset GUID of each dynamic slice in the asset catalog of `source`, by its pak path; a
/// catalog that cannot be read is listed in the report and gives none.
fn catalog_slices(
    source: &GameSource,
    report: &mut AiDataReport,
) -> Result<HashMap<String, [u8; 16]>, ToolError> {
    let mut catalog = None;
    source.for_each_entry(
        |path| path == ASSET_CATALOG_ENTRY,
        |_, bytes| {
            catalog = Some(slice_assets_in(&bytes, SLICES_FOLDER));
            Ok::<(), ToolError>(())
        },
    )?;
    let assets = match catalog {
        Some(Ok(assets)) => assets,
        Some(Err(error)) => {
            report
                .skipped
                .insert(ASSET_CATALOG_ENTRY.to_owned(), error.to_string());
            return Ok(HashMap::new());
        }
        None => {
            report
                .skipped
                .insert(ASSET_CATALOG_ENTRY.to_owned(), "not in the paks".to_owned());
            return Ok(HashMap::new());
        }
    };
    Ok(assets
        .into_iter()
        .map(|(path, (guid, _))| (path.to_lowercase(), guid))
        .collect())
}

/// the ammo of the creatures `slices` that has a projectile slice (`AmmoItemDefinitions`): the
/// weapon in the hand when it is one, and the items of the ammo slots
fn creature_ammo(
    decoder: &mut TreeDecoder,
    content: &Tables,
    slices: &BTreeMap<String, SliceAi>,
) -> Vec<CreatureAmmo> {
    let mut all = Vec::new();
    for (path, slice) in slices {
        let hand = slice.weapon.iter().map(|item| (None, item));
        let slots = slice.ammo.iter().map(|(slot, item)| (Some(*slot), item));
        for (slot, item) in hand.chain(slots) {
            let Some(projectile) = ammo_slice(content, item) else {
                continue;
            };
            all.push(CreatureAmmo {
                creature: decoder.intern(path),
                place: match slot {
                    Some(slot) => AmmoPlace::Slot(decoder.intern(slot)),
                    None => AmmoPlace::Hand,
                },
                item: decoder.intern(item),
                slice: decoder.intern(&projectile),
            });
        }
    }
    all.sort_by_key(|ammo| (ammo.creature, ammo.place));
    all
}

/// Every attack of the ranged attack database, and the flight and replicated entity of each
/// projectile slice that a `CAGE-RangedAttack` clip of `actions` names (`SliceOverride`) or that
/// comes with the `ammo` of a creature. A slice that is missing, has no projectile component or is
/// not in the asset catalog, and an impact slice that is missing, go to the report's skipped files.
fn ranged_shots(
    source: &GameSource,
    decoder: &mut TreeDecoder,
    (actions, ammo): (&[CageAction], &[CreatureAmmo]),
    report: &mut AiDataReport,
) -> Result<RangedShots, ToolError> {
    let ranged_clip = decoder.intern(RANGED_CLIP);
    let slice_param = decoder.intern(SLICE_OVERRIDE_PARAM);
    let slice_paths: BTreeSet<String> = actions
        .iter()
        .flat_map(|action| action.variants.iter().chain(&action.weapon_variants))
        .flat_map(|variant| &variant.windows)
        .filter(|window| window.kind == ranged_clip)
        .filter_map(|window| {
            window
                .params
                .iter()
                .find(|(name, _)| *name == slice_param)
                .map(|(_, slice)| pak_path(decoder.name(*slice).trim()))
        })
        .chain(ammo.iter().map(|ammo| decoder.name(ammo.slice).to_owned()))
        .filter(|slice| !slice.is_empty() && !comes_as_a_thing(slice))
        .collect();
    let wanted: HashSet<String> = slice_paths
        .iter()
        .cloned()
        .chain([RANGED_ATTACK_DATABASE.to_owned()])
        .collect();
    let bytes = read_entries(source, &wanted)?;
    let (attacks, streams) = match bytes
        .get(RANGED_ATTACK_DATABASE)
        .map(|bytes| slice_root(bytes))
    {
        Some(Ok(root)) => database_attacks(decoder, &root),
        Some(Err(reason)) => {
            report
                .skipped
                .insert(RANGED_ATTACK_DATABASE.to_owned(), reason);
            (Vec::new(), Vec::new())
        }
        None => {
            report.skipped.insert(
                RANGED_ATTACK_DATABASE.to_owned(),
                "not in the paks".to_owned(),
            );
            (Vec::new(), Vec::new())
        }
    };
    let assets = catalog_slices(source, report)?;
    let path_of: HashMap<[u8; 16], &str> = assets
        .iter()
        .map(|(path, asset)| (*asset, path.as_str()))
        .collect();
    let mut flights = Vec::new();
    let mut projectiles = Vec::new();
    for path in &slice_paths {
        let root = bytes
            .get(path)
            .ok_or_else(|| "not in the paks".to_owned())
            .and_then(|bytes| slice_root(bytes));
        let flight = root.as_ref().map_err(String::clone).and_then(|root| {
            slice_flight(root).ok_or_else(|| "no projectile component".to_owned())
        });
        match flight {
            Ok(flight) => flights.push(ProjectileSlice {
                slice: decoder.intern(path),
                flight,
            }),
            Err(reason) => {
                report.skipped.insert(path.clone(), reason);
            }
        }
        let Ok(root) = root else { continue };
        let Some((component, stuck_s, impact)) = projectile_component(&root) else {
            continue;
        };
        let Some(asset) = assets.get(path) else {
            report
                .skipped
                .insert(path.clone(), "not in the asset catalog".to_owned());
            continue;
        };
        let lands = landing_thing(&root).unwrap_or_else(|error| {
            let what = format!("{path}: what lands");
            report.skipped.insert(what, error.to_string());
            None
        });
        // the path beside an asset can be an old one (the fireball of the mammoth)
        let hit = impact.map(|hit| {
            let path = path_of.get(&hit.guid);
            let path = path.map_or(hit.path, |path| (*path).to_owned());
            let hit = Landing {
                asset: hit.guid,
                goes_with_shot: takes_hit_along(&root),
            };
            (path, hit)
        });
        let entity = ProjectileEntity {
            slice: decoder.intern(path),
            asset: *asset,
            projectile_component: component,
            stuck_lifetime_s: stuck_s,
            ownership_component: replicated(&root, &OWNERSHIP),
            impact: None,
            lands,
        };
        projectiles.push((entity, hit));
    }
    let is_blast = |(path, hit): &&(String, Landing)| hit_thing(path, *hit).is_none();
    let impact_paths: HashSet<String> = projectiles
        .iter()
        .filter_map(|(_, hit)| hit.as_ref().filter(is_blast))
        .map(|(path, _)| path.clone())
        .collect();
    let impact_bytes = read_entries(source, &impact_paths)?;
    let mut entities = Vec::new();
    for (mut entity, hit) in projectiles {
        if let Some((path, hit)) = hit {
            // a thing does by itself all that its slice does, its hits too
            let thing = hit_thing(&path, hit);
            if thing.is_none() {
                let (impact, brought) = blast_of(decoder, (&path, hit), &impact_bytes, report);
                entity.impact = impact;
                entity.lands = entity.lands.or(brought);
            }
            entity.lands = entity.lands.or(thing);
        }
        entities.push(entity);
    }
    report.ranged_attacks = attacks.len();
    report.projectile_slices = flights.len();
    report.projectile_entities = entities.len();
    Ok(RangedShots {
        attacks,
        streams,
        flights,
        entities,
    })
}

/// the hit of the slice `path` of asset `hit`, which is no thing, and what comes with it, from
/// `bytes`, those of the slices by path
fn blast_of(
    decoder: &mut TreeDecoder,
    (path, hit): (&str, Landing),
    bytes: &HashMap<String, Vec<u8>>,
    report: &mut AiDataReport,
) -> (Option<ProjectileImpact>, Option<Landing>) {
    let root = bytes
        .get(path)
        .ok_or_else(|| "not in the paks".to_owned())
        .and_then(|bytes| slice_root(bytes));
    let root = match root {
        Ok(root) => root,
        Err(reason) => {
            report.skipped.insert(path.to_owned(), reason);
            return (None, None);
        }
    };
    let brought = comes_with(&root).unwrap_or_else(|error| {
        let what = format!("{path}: what comes");
        report.skipped.insert(what, error.to_string());
        None
    });
    let impact = projectile_impact(decoder, &root, hit.asset);
    if impact.is_none() && brought.is_none() {
        let reason = "a shot brings it, and it neither hurts nor is a known thing".to_owned();
        report.skipped.insert(path.to_owned(), reason);
    }
    (impact, brought)
}

/// The rows of each of the damage tables `sheets`, once per unique id.
fn table_rows(
    decoder: &mut TreeDecoder,
    sheets: impl IntoIterator<Item = DamageSheet>,
) -> Vec<DamageTableRows> {
    let by_id: BTreeMap<String, Vec<String>> = sheets
        .into_iter()
        .map(|sheet| (sheet.unique_id, sheet.rows))
        .collect();
    by_id
        .into_iter()
        .map(|(table, rows)| DamageTableRows {
            table: decoder.intern(&table),
            rows: rows.iter().map(|row| decoder.intern(row)).collect(),
        })
        .collect()
}

/// The parsed animation database at `path` among `adbs`, with its path.
fn database<'a>(
    adbs: &'a HashMap<String, AnimDatabase>,
    path: Option<&'a str>,
) -> Option<(&'a str, &'a AnimDatabase)> {
    let path = path?;
    Some((path, adbs.get(path)?))
}

/// What tells two creatures' grids apart: the grid's path, the animation databases of the body
/// and of the weapon, what their hit shapes hang on, and the parameters of the clips of the bones
/// of their beams.
type GridKey = (
    String,
    Option<String>,
    Option<String>,
    BodyKey,
    Vec<Vec<(String, String)>>,
);

/// A creature's animation databases, with their paths, and its body.
#[derive(Clone, Copy, Default)]
struct Animations<'a> {
    body: Option<(&'a str, &'a AnimDatabase)>,
    /// Its main-hand weapon's database.
    weapon: Option<(&'a str, &'a AnimDatabase)>,
    hit_body: Option<&'a HitBody<'a>>,
    /// The bones its beams hang on ([`SliceBeam::bone`]).
    beam_bones: &'a [ProcClip],
}

/// The CAGE actions built so far, shared by the grids (equal actions are stored once).
struct CageBuilder<'a> {
    lists: &'a HashMap<String, ParsedList>,
    lengths: &'a ClipLengths,
    roots: &'a RootClips,
    actions: Vec<CageAction>,
    index: HashMap<Vec<u8>, u32>,
    unknown_fragments: BTreeMap<String, usize>,
    hit_shapes: HitShapes<'a>,
}

impl<'a> CageBuilder<'a> {
    fn new(
        lists: &'a HashMap<String, ParsedList>,
        lengths: &'a ClipLengths,
        roots: &'a RootClips,
    ) -> Self {
        Self {
            lists,
            lengths,
            roots,
            actions: Vec::new(),
            index: HashMap::new(),
            unknown_fragments: BTreeMap::new(),
            hit_shapes: HitShapes {
                lengths,
                roots,
                faults: BTreeMap::new(),
                bind_posed: 0,
            },
        }
    }

    /// The tasks and actions of one grid with the CAGE actions they resolve to, each sorted by
    /// name. A task or an action name goes to the first action, in the order of the grid's
    /// `grid_lists` and of each list's file, that the list's `<AliasMap>` names (an action the
    /// client numbers, [`CageGrid::number`]).
    ///
    /// Observed: the knife priest's grid (archetype 932) lists `damned_nav.actionlist`, whose
    /// `Move_Combat_Blocking` names `Move_Combat_CAGE_Task`, before the list of `Move_Combat`;
    /// its `<AliasMap>` names only `Move_Combat`. Resolved to `Move_Combat_Blocking`, which the
    /// client does not number, the run sent the idle entry `190/1/37` (`Idle`,
    /// `Idle_No_Task`) in 18 of 18 runs at 4.0 to 5.2 m/s, and the priest glided (live sim log
    /// 2026-11-26 05:28:32 UTC on); retail `Playthrough_Part_01` (interest 52, record ms
    /// 1792338599733) sends `355/182/45`, `Move_Combat`, for the same slice's run.
    ///
    /// An action that no `<AliasMap>` names gets no task: the client has no number for it, and
    /// its leaf fails when it starts, so the tree picks a different one. Observed: retail dryad
    /// soldiers show none of `Attack_Far_1H_Sword_03` in 340 attacks, and all of their 151 hits
    /// on the recorded player come out of a named action. With the task, 13 of 54 attacks of our
    /// dryad soldier were that one, and it slid at the player in its idle pose with no swing
    /// (live 2026-12-26).
    fn grid(
        &mut self,
        decoder: &mut TreeDecoder,
        grid_lists: &[GridList],
        animations: Animations<'_>,
    ) -> GridIndex {
        // Each action of the lists in order: whether the grid names it, its name, its tasks and
        // its CAGE action.
        let mut found: Vec<(bool, NameId, Vec<NameId>, u32)> = Vec::new();
        for grid_list in grid_lists {
            let list_path = grid_list.pak_path();
            let Some(ParsedList {
                actions,
                conditions,
            }) = self.lists.get(&list_path)
            else {
                continue;
            };
            let list = decoder.intern(&list_path);
            for action in actions {
                let named = grid_list.plays(&action.name);
                let cage = self.action(decoder, list, action, conditions, animations);
                // A grid's list holds the moves of other creatures too. Observed (retail,
                // 109,668 plays of mobs): each play is of an action that the mob's own grid
                // names; no knight of `Evil_Knights_Combat.actionlist` but the flamekeeper, whose
                // grid alone names it, plays `Flamekeeper_Phase_2_Transition` at two thirds of
                // its health.
                if (cage.own_move || cage.hit_move) && !named {
                    continue;
                }
                let name = cage.action;
                let key = serde_json::to_vec(&cage).unwrap_or_default();
                let index = match self.index.get(&key) {
                    Some(index) => *index,
                    None => {
                        let index = u32::try_from(self.actions.len()).unwrap_or(u32::MAX);
                        self.actions.push(cage);
                        self.index.insert(key, index);
                        index
                    }
                };
                let action_tasks = action
                    .tasks
                    .iter()
                    .map(|task| decoder.intern(task))
                    .collect();
                found.push((named, name, action_tasks, index));
            }
        }
        let mut tasks: BTreeMap<NameId, u32> = BTreeMap::new();
        let mut names: BTreeMap<NameId, u32> = BTreeMap::new();
        for named in [true, false] {
            for (_, name, action_tasks, index) in found.iter().filter(|entry| entry.0 == named) {
                names.entry(*name).or_insert(*index);
                for task in action_tasks.iter().filter(|_| named) {
                    tasks.entry(*task).or_insert(*index);
                }
            }
        }
        GridIndex {
            tasks: tasks.into_iter().collect(),
            actions: names.into_iter().collect(),
        }
    }

    fn action(
        &mut self,
        decoder: &mut TreeDecoder,
        list: NameId,
        action: &ListAction,
        conditions: &[(String, Condition)],
        animations: Animations<'_>,
    ) -> CageAction {
        let completion = action
            .completion
            .as_ref()
            .map(|(default_offset_s, conditional)| Completion {
                default_offset_s: *default_offset_s,
                conditional: conditional
                    .iter()
                    .map(|(name, offset)| {
                        let condition = match conditions
                            .iter()
                            .find(|(known, _)| same_condition_name(known, name))
                        {
                            Some((_, condition)) => cage_condition(decoder, condition),
                            None => CageCondition::Other(decoder.intern(name)),
                        };
                        (condition, *offset)
                    })
                    .collect(),
            });
        // The animation moves the body (`AnimationDrivenMotion`); a weapon's entry moves none.
        let moves = action.motion_multiplier.is_some();
        let variants = self.variants(decoder, &action.fragment, animations, moves);
        let weapon_variants =
            self.weapon_variants(decoder, &action.fragment, animations, &variants);
        let fragment_cases = action
            .fragment_cases
            .iter()
            .map(|case| FragmentCase {
                condition: cage_condition(decoder, &case.condition),
                fragment: decoder.intern(&case.fragment),
                variants: self.variants(decoder, &case.fragment, animations, moves),
            })
            .collect();
        let own_move = is_own_move(action);
        let hit_move = is_hit_move(action);
        CageAction {
            list,
            action: decoder.intern(&action.name),
            fragment: decoder.intern(&action.fragment),
            completion,
            tags: action
                .tags
                .iter()
                .map(|activity| tag_activity(decoder, activity))
                .collect(),
            triggers: action
                .triggers
                .iter()
                .map(|trigger| EntityTrigger {
                    trigger: decoder.intern(&trigger.name),
                    condition: cage_condition(decoder, &trigger.condition),
                })
                .collect(),
            motion_multiplier: action.motion_multiplier,
            facing: action.facing,
            variants,
            weapon_variants,
            // The engine starts an action without a task by its condition; a task action's
            // condition names its task. One that uses the body and is no move of its own does
            // not start by the mob's health or blackboard: it would never end.
            activation: testing(action.activation.as_ref())
                .filter(|_| action.tasks.is_empty())
                .filter(|condition| {
                    own_move || action.body == BodyUse::Free || !has_mob_test(condition)
                })
                .map(|condition| cage_condition(decoder, condition)),
            deactivation: testing(action.deactivation.as_ref())
                .map(|condition| cage_condition(decoder, condition)),
            end_offset_s: action.deactivation.as_ref().and_then(|condition| {
                let own = (own_move || hit_move).then_some(action.fragment.as_str());
                end_offset_s(condition, own)
            }),
            own_move,
            gives_way: own_move && action.body == BodyUse::Free,
            hit_move,
            death: action.death,
            revive: action.revive,
            // a branch with a test that the runtime does not know gives no order
            orders: action
                .orders
                .iter()
                .filter(|(condition, _)| answers(condition))
                .map(|(condition, order)| {
                    (cage_condition(decoder, condition), lowercase_crc32(order))
                })
                .collect(),
            // a branch with a test that the runtime does not know gives nothing
            effects: action
                .effects
                .iter()
                .filter(|(condition, _)| answers(condition))
                .map(|(condition, change)| effect_activity(decoder, condition, change))
                .collect(),
            blocks: action
                .blocks
                .iter()
                .map(|block| BlockActivity {
                    condition: cage_condition(decoder, &block.condition),
                    on_enter: block_effect(block.on_enter),
                    on_exit: block_effect(block.on_exit),
                })
                .collect(),
            regen_off: action
                .stamina
                .regen_off
                .as_ref()
                .map(|condition| cage_condition(decoder, condition)),
            stamina_reset: action
                .stamina
                .reset_on_exit
                .as_ref()
                .map(|condition| cage_condition(decoder, condition)),
            grit_on: action
                .stamina
                .grit_on
                .as_ref()
                .map(|condition| cage_condition(decoder, condition)),
            fragment_cases,
        }
    }

    /// The entries of `fragment` in the body's animation database, with their procedural clips,
    /// and their root motion when the action's animation `moves` the body.
    fn variants(
        &mut self,
        decoder: &mut TreeDecoder,
        fragment: &str,
        animations: Animations<'_>,
        moves: bool,
    ) -> Vec<FragmentVariant> {
        entries(animations.body, fragment)
            .map(|(adb_path, entry)| {
                let length = self.length(adb_path, entry);
                let root_motion = moves
                    .then(|| self.roots.motion(entry, &length, self.lengths))
                    .flatten();
                let mut windows: Vec<ProcWindow> = entry
                    .clips
                    .iter()
                    .map(|clip| {
                        let shapes =
                            self.hit_shapes
                                .of_body(animations.hit_body, (entry, &length), clip);
                        proc_window(decoder, clip, shapes)
                    })
                    .collect();
                for bone in animations.beam_bones {
                    let place = (entry, &length);
                    let path = self.hit_shapes.of_bone(animations.hit_body, place, bone);
                    windows.push(proc_window(decoder, bone, path));
                }
                variant(decoder, entry, length, windows, root_motion)
            })
            .collect()
    }

    /// The entries of `fragment` in the weapon's animation database, with their procedural
    /// clips, played beside the body's entries `body`.
    fn weapon_variants(
        &mut self,
        decoder: &mut TreeDecoder,
        fragment: &str,
        animations: Animations<'_>,
        body: &[FragmentVariant],
    ) -> Vec<FragmentVariant> {
        let body_entries: Vec<(&Fragment, &FragmentLength)> = entries(animations.body, fragment)
            .map(|(_, entry)| entry)
            .zip(body.iter().map(|variant| &variant.length))
            .collect();
        entries(animations.weapon, fragment)
            .map(|(adb_path, entry)| {
                let length = self.length(adb_path, entry);
                let windows = entry
                    .clips
                    .iter()
                    .map(|clip| {
                        let shapes = self.hit_shapes.of_weapon(
                            animations.hit_body,
                            &body_entries,
                            entry,
                            clip,
                        );
                        proc_window(decoder, clip, shapes)
                    })
                    .collect();
                variant(decoder, entry, length, windows, None)
            })
            .collect()
    }

    /// The length of `entry` of the animation database at `adb_path`; an Unknown one is counted.
    fn length(&mut self, adb_path: &str, entry: &Fragment) -> FragmentLength {
        fragment_length(entry, self.lengths).unwrap_or_else(|_| {
            *self
                .unknown_fragments
                .entry(adb_path.to_owned())
                .or_default() += 1;
            FragmentLength::Unknown
        })
    }
}

/// The entries of `fragment` in the animation database `adb`, each with the database's path.
fn entries<'a>(
    adb: Option<(&'a str, &'a AnimDatabase)>,
    fragment: &str,
) -> impl Iterator<Item = (&'a str, &'a Fragment)> {
    adb.into_iter()
        .flat_map(|(path, clips)| clips.fragments.iter().map(move |entry| (path, entry)))
        .filter(move |(_, entry)| entry.is_named(fragment))
}

/// The entry `entry` of `length` with its procedural clips `windows`.
fn variant(
    decoder: &mut TreeDecoder,
    entry: &Fragment,
    length: FragmentLength,
    windows: Vec<ProcWindow>,
    root_motion: Option<AttackMotion>,
) -> FragmentVariant {
    let mut names = |tags: &[String]| tags.iter().map(|tag| decoder.tag(tag)).collect();
    FragmentVariant {
        tags: names(&entry.tags),
        frag_tags: names(&entry.frag_tags),
        length,
        windows,
        root_motion,
    }
}

/// The procedural clip `clip` with the paths `shapes` of its hit shape.
fn proc_window(
    decoder: &mut TreeDecoder,
    clip: &ProcClip,
    shapes: Vec<Option<Arc<ShapePath>>>,
) -> ProcWindow {
    ProcWindow {
        kind: decoder.intern(&clip.kind),
        start_s: clip.start_s as f32,
        end_s: clip.end_s.map(|end| end as f32),
        params: clip
            .params
            .iter()
            .map(|(name, value)| (decoder.intern(name), decoder.intern(value)))
            .collect(),
        shapes,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_ai::classes::{CLASSES, Class};

    use super::*;

    /// 46 frames at 1/30 s: `boar_gore.caf` (build 25810808).
    const GORE_FRAMES: i32 = 46;
    const SECONDS_PER_FRAME: f32 = 1.0 / 30.0;

    #[test]
    fn a_mob_that_goes_ahead_plays_the_clips_without_a_turn() {
        const SPACE: &str = r#"<ParaGroup><Dimensions><Param Name="DesiredFacing"/>
            <Param Name="MoveSpeed"/></Dimensions><ExampleList>
            <Example SetPara0="1.575" SetPara1="1" AName="boar_turn_l"/>
            <Example SetPara0="0" SetPara1="1" AName="boar_walk"/>
            <Example SetPara0="0" SetPara1="5" AName="boar_run"/>
            </ExampleList></ParaGroup>"#;
        const COMBINED: &str = r#"<CombinedBlendSpace><BlendSpace AName="a/boar_move.bspace"/>
            <BlendSpace AName="a/boar_strafe.bspace"/></CombinedBlendSpace>"#;
        assert_eq!(
            straight_members(SPACE).expect("space"),
            ["boar_walk", "boar_run"]
        );
        assert_eq!(straight_members(COMBINED).expect("space"), ["boar_move"]);
    }
    const GORE_SPEED: f64 = 0.85;
    const CAF_HEADER_LEN: usize = 16;
    const MOTION_PARAMS_LEN: usize = 24;

    /// A CAF with one chunk, the `MotionParams` of a clip of `frames` frames.
    fn caf(frames: i32) -> Vec<u8> {
        let mut bytes = CAF_MAGIC.to_vec();
        bytes.extend_from_slice(&0x746_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&(CAF_HEADER_LEN as u32).to_le_bytes());
        let motion_at = (CAF_HEADER_LEN + CAF_CHUNK_ENTRY_LEN) as u32;
        bytes.extend_from_slice(&CAF_MOTION_PARAMS.to_le_bytes());
        bytes.extend_from_slice(&0x925_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&(MOTION_PARAMS_LEN as u32).to_le_bytes());
        bytes.extend_from_slice(&motion_at.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&1_i32.to_le_bytes());
        bytes.extend_from_slice(&SECONDS_PER_FRAME.to_le_bytes());
        bytes.extend_from_slice(&0_i32.to_le_bytes());
        bytes.extend_from_slice(&frames.to_le_bytes());
        bytes
    }

    fn lengths(entries: &[(&str, ClipLength)]) -> ClipLengths {
        ClipLengths::of(entries)
    }

    /// The one entry of a database whose base animation layer is `layer` (XML).
    fn entry(layer: &str) -> Fragment {
        let adb = format!(
            "<AnimDB><FragmentList><Attack><Fragment Tags=\"\"><AnimLayer>{layer}</AnimLayer>\
             </Fragment></Attack></FragmentList></AnimDB>"
        );
        let mut database = AnimDatabase::parse(&adb).expect("adb");
        database.fragments.remove(0)
    }

    #[test]
    fn a_caf_length_is_its_frames_times_the_frame_time() {
        let seconds = caf_seconds(&caf(GORE_FRAMES)).expect("length");
        assert!((seconds - f64::from(GORE_FRAMES) * f64::from(SECONDS_PER_FRAME)).abs() < 1e-6);
        // The corruption grunt's pain `Fidget`: 150 frames, f32 5.0000005 s (not 5.00000026).
        const PAIN_FRAMES: i32 = 150;
        const PAIN_F32_S: f32 = 5.000_000_5;
        assert_eq!(caf_seconds(&caf(PAIN_FRAMES)), Some(f64::from(PAIN_F32_S)));
        let mut other = caf(GORE_FRAMES);
        other[0] = b'X';
        assert_eq!(caf_seconds(&other), None);
        assert_eq!(caf_seconds(&caf(GORE_FRAMES)[..CAF_HEADER_LEN]), None);
    }

    #[test]
    fn a_fragment_plays_its_clips_by_exit_time_speed_and_loop() {
        let gore_s = f64::from(GORE_FRAMES) * f64::from(SECONDS_PER_FRAME);
        let known = lengths(&[
            ("boar_gore", Ok(gore_s)),
            ("loop", Ok(1.0)),
            ("bad", Err("x".into())),
        ]);
        let one = entry(&format!(
            r#"<Blend ExitTime="0"/><Animation name="Boar_Gore" speed="{GORE_SPEED}"/>"#
        ));
        let FragmentLength::Seconds(seconds) = fragment_length(&one, &known).expect("length")
        else {
            panic!("seconds");
        };
        assert!((f64::from(seconds) - gore_s / GORE_SPEED).abs() < 1e-5);
        let cut = entry(
            r#"<Blend ExitTime="0"/><Animation name="boar_gore"/><Blend ExitTime="2"/><Animation name=""/>"#,
        );
        assert_eq!(
            fragment_length(&cut, &known),
            Ok(FragmentLength::Seconds(2.0)),
            "an empty clip ends it"
        );
        let chained = entry(
            r#"<Blend ExitTime="0"/><Animation name="loop"/><Blend ExitTime="-1"/><Animation name="loop"/>"#,
        );
        assert_eq!(
            fragment_length(&chained, &known),
            Ok(FragmentLength::Seconds(2.0)),
            "a chained clip starts where the one before ends"
        );
        let from_start = entry(
            r#"<Blend ExitTime="0.5" StartTime="0.25"/><Animation name="loop" speed="0.5"/>"#,
        );
        assert_eq!(
            fragment_length(&from_start, &known),
            Ok(FragmentLength::Seconds(2.25)),
            "0.5 s, then the 2 s of the slow clip less 0.25 s"
        );
        let outro = entry(
            r#"<Blend ExitTime="0"/><Animation name="loop" flags="Loop"/><Blend ExitTime="0.5"/><Animation name=""/><Blend ExitTime="1"/><Animation name=""/>"#,
        );
        assert_eq!(
            fragment_length(&outro, &known),
            Ok(FragmentLength::Seconds(1.5)),
            "the last empty clip ends it (the Imhotep `Outro` shape)"
        );
        let looping = entry(r#"<Blend ExitTime="0"/><Animation name="loop" flags="Loop"/>"#);
        assert_eq!(fragment_length(&looping, &known), Ok(FragmentLength::Loops));
        let after_loop = entry(
            r#"<Blend ExitTime="0"/><Animation name="loop" flags="Loop"/><Blend ExitTime="-1"/><Animation name="loop"/>"#,
        );
        assert!(
            fragment_length(&after_loop, &known).is_err(),
            "a chained clip after a loop has no start"
        );
        let bad_first = entry(
            r#"<Blend ExitTime="0"/><Animation name="bad"/><Blend ExitTime="1"/><Animation name="loop"/>"#,
        );
        assert_eq!(
            fragment_length(&bad_first, &known),
            Ok(FragmentLength::Seconds(2.0)),
            "a clip that neither ends the entry nor leads a chained one needs no length"
        );
        assert!(
            fragment_length(
                &entry(r#"<Blend ExitTime="0"/><Animation name="bad"/>"#),
                &known
            )
            .is_err()
        );
        assert_eq!(
            fragment_length(
                &entry(r#"<Blend ExitTime="0"/><Animation name=""/>"#),
                &known
            ),
            Ok(FragmentLength::Seconds(0.0)),
            "a base layer of only an empty clip ends at once"
        );
        let silent = entry(
            r#"<Blend ExitTime="0.5"/><Animation name=""/><Blend ExitTime="0.25"/><Animation name=""/>"#,
        );
        assert_eq!(
            fragment_length(&silent, &known),
            Ok(FragmentLength::Seconds(0.75)),
            "it ends where its last empty clip starts"
        );
        assert!(
            fragment_length(&entry(""), &known).is_err(),
            "an empty AnimLayer"
        );
        let mut no_layer = entry(r#"<Blend ExitTime="0"/><Animation name="loop"/>"#);
        no_layer.anim_layers.clear();
        assert!(fragment_length(&no_layer, &known).is_err());
        assert_eq!(
            base_clip_names([&AnimDatabase {
                fragments: vec![one, cut],
            }]),
            BTreeSet::from(["boar_gore".to_owned()])
        );
    }

    /// The skeletons' turn blend space (`mc_broken_combat_turn_blend_comb.comb` and its `_l`
    /// and `_r` blend spaces, build 25810808, trimmed): an idle at 0 and the 90 and 180 degree
    /// turn clips of each side, of different lengths.
    #[test]
    fn a_turn_blend_space_of_clips_of_different_lengths_ends_by_the_turn() {
        const IDLE_FRAMES: i32 = 76;
        const QUARTER_FRAMES: i32 = 40;
        const HALF_LEFT_FRAMES: i32 = 60;
        const HALF_RIGHT_FRAMES: i32 = 66;
        const TURN_SPEED: f64 = 2.0;
        const QUARTER_RAD: f32 = 1.575;
        const HALF_RAD: f32 = 3.15;
        const COMB: &str = r#"<CombinedBlendSpace>
 <Dimensions><Param name="DesiredFacing" ChooseBlendSpace="1" locked="1"/></Dimensions>
 <AdditionalExtraction><Param name="MoveSpeed"/></AdditionalExtraction>
 <BlendSpaces>
  <BlendSpace AName="animations/Broken/BlendSpaces/turn_l.bspace"/>
  <BlendSpace AName="animations/Broken/BlendSpaces/turn_r.bspace"/>
 </BlendSpaces>
</CombinedBlendSpace>"#;
        const LEFT: &str = r#"<ParaGroup>
 <Dimensions><Param Name="DesiredFacing" Min="0" Max="3.1400001" Cells="27" locked="1"/></Dimensions>
 <AdditionalExtraction><Param name="MoveSpeed"/></AdditionalExtraction>
 <ExampleList>
  <Example SetPara0="0" AName="idle"/>
  <Example SetPara0="1.575" AName="turn90_l"/>
  <Example SetPara0="3.1500001" AName="turn180_l"/>
 </ExampleList>
</ParaGroup>"#;
        const RIGHT: &str = r#"<ParaGroup>
 <Dimensions><Param Name="DesiredFacing" Min="-3.1400001" Max="0" Cells="27" locked="1"/></Dimensions>
 <ExampleList>
  <Example SetPara0="-3.1500001" AName="turn180_r"/>
  <Example SetPara0="-1.575" AName="turn90_r"/>
  <Example SetPara0="0" AName="idle"/>
 </ExampleList>
</ParaGroup>"#;
        /// A blend space on another parameter (the walk blend spaces: `MoveSpeed`).
        const SPEED: &str = r#"<ParaGroup>
 <Dimensions><Param Name="MoveSpeed" Min="0" Max="4"/></Dimensions>
 <ExampleList>
  <Example SetPara0="0" AName="idle"/>
  <Example SetPara0="4" AName="turn90_l"/>
 </ExampleList>
</ParaGroup>"#;
        let file = |name: &str, bytes: Vec<u8>| (name.to_owned(), Ok(bytes));
        let raw: HashMap<String, Result<Vec<u8>, String>> = HashMap::from([
            file("idle", caf(IDLE_FRAMES)),
            file("turn90_l", caf(QUARTER_FRAMES)),
            file("turn90_r", caf(QUARTER_FRAMES)),
            file("turn180_l", caf(HALF_LEFT_FRAMES)),
            file("turn180_r", caf(HALF_RIGHT_FRAMES)),
            file("turn_l", LEFT.as_bytes().to_vec()),
            file("turn_r", RIGHT.as_bytes().to_vec()),
            file("turn_comb", COMB.as_bytes().to_vec()),
            file("speed", SPEED.as_bytes().to_vec()),
        ]);
        let known = ClipLengths::resolved(&raw);
        assert!(known.get("turn_comb").is_err(), "no one length");
        let turn = entry(&format!(
            r#"<Blend ExitTime="0"/><Animation name="Turn_Comb" speed="{TURN_SPEED}"/>"#
        ));
        let FragmentLength::ByFacing(examples) = fragment_length(&turn, &known).expect("length")
        else {
            panic!("by facing");
        };
        let seconds =
            |frames: i32| (f64::from(frames) * f64::from(SECONDS_PER_FRAME) / TURN_SPEED) as f32;
        let expected = [
            (-HALF_RAD, seconds(HALF_RIGHT_FRAMES)),
            (-QUARTER_RAD, seconds(QUARTER_FRAMES)),
            (0.0, seconds(IDLE_FRAMES)),
            (QUARTER_RAD, seconds(QUARTER_FRAMES)),
            (HALF_RAD, seconds(HALF_LEFT_FRAMES)),
        ];
        assert_eq!(examples.len(), expected.len(), "{examples:?}");
        for (example, (facing_rad, length_s)) in examples.iter().zip(expected) {
            assert!(
                (example.facing_rad - facing_rad).abs() < 1e-6,
                "{example:?}"
            );
            assert!((example.seconds - length_s).abs() < 1e-5, "{example:?}");
        }
        let walk = entry(r#"<Blend ExitTime="0"/><Animation name="speed"/>"#);
        assert!(
            fragment_length(&walk, &known).is_err(),
            "a blend on another parameter stays Unknown"
        );
    }

    #[test]
    fn names_and_paths_are_the_paks_form() {
        assert_eq!(base_name("animations/X/Boar_Gore.caf"), "boar_gore");
        assert_eq!(base_name("a\\b\\turn_comb.comb"), "turn_comb");
        assert_eq!(base_name("boar_combat_idle_turn"), "boar_combat_idle_turn");
    }

    /// The boar's `Attack_Gore` action (`boar_combat.actionlist`, build 25810808).
    const GORE_LIST: &str = r#"<ActionList><Actions>
<Action Name="Attack_Gore" FragmentName="Attack_Gore" Predictive="true">
 <ActivationCondition><IfHTNCAGEAction ActionName="Attack_Gore_CAGE_Task"/></ActivationCondition>
 <Activities>
  <HTNPlanDoneActivity>
   <Default InvalidatePlanOnExit="false" CompletionFragmentOffset="0.4"/>
   <Conditional Name="ChainAttack" CompletionFragmentOffset="0.8"/>
  </HTNPlanDoneActivity>
  <AnimationDrivenMotion><Default MotionMultiplier="1.00"/></AnimationDrivenMotion>
  <SetDesiredFacingBlendParam><Default FacingMode="AngleToTarget"/></SetDesiredFacingBlendParam>
  <SetMannequinTag ResetWhenReinstalled="true"><Default TagName="Alerted" OnEnter="Set" OnExit="NoEffect" DelayTimer="0.10"/></SetMannequinTag>
 </Activities>
</Action>
<Action Name="Reaction" FragmentName="r_R2_F"><Activities/></Action>
</Actions>
<Conditions><IfMannequinTag Name="ChainAttack" TagName="ChainAttack"/></Conditions>
</ActionList>"#;

    #[test]
    fn a_mob_block_list_keeps_unset_tags_its_block_and_which_actions_the_engine_starts() {
        // Retail `damned_block.actionlist` (build 25810808), trimmed. The mob lists write
        // `Unset`; the old reader knew only `Clear`, so no mob tag was ever unset.
        let text = r#"<ActionList><Actions>
 <Action Name="Block_On" FragmentName="Block_Start">
  <ActivationCondition/>
  <Activities><ActivateBlock><Default OnEnter="ActivateOffHandWeapon" OnExit="Deactivate"/></ActivateBlock>
   <SetMannequinTag ResetWhenReinstalled="true"><Default TagName="Block" OnEnter="NoEffect" OnExit="Set" DelayTimer="0.0"/></SetMannequinTag></Activities>
 </Action>
 <Action Name="Block" FragmentName="">
  <ActivationCondition><IfMannequinTag TagName="Alerted"/></ActivationCondition>
  <Activities><SetMannequinTag ResetWhenReinstalled="true"><Default TagName="Block" OnEnter="Set" OnExit="Unset" DelayTimer="0.0"/></SetMannequinTag></Activities>
 </Action>
</Actions></ActionList>"#;
        let parsed = list_actions(text).expect("list");
        let [block_on, block] = &parsed.actions[..] else {
            panic!("two actions: {:?}", parsed.actions);
        };
        assert_eq!(
            tag_activity(&mut TreeDecoder::default(), &block.tags[0]).cases[0]
                .1
                .on_exit,
            TagEffect::Clear
        );
        assert_eq!(block_on.blocks.len(), 1);
        assert_eq!(
            block_effect(block_on.blocks[0].on_enter),
            BlockEffect::Raise
        );
        assert_eq!(
            testing(block_on.activation.as_ref()),
            None,
            "an empty condition"
        );
        assert!(testing(block.activation.as_ref()).is_some());
    }

    #[test]
    fn a_stagger_list_keeps_its_engine_grit_action_without_a_fragment_and_drops_a_task_one() {
        // Retail `baseai_stagger.actionlist` (build 25810808), trimmed, and a made-up task
        // action without a fragment.
        let text = r#"<ActionList><Actions>
 <Action Name="ActivateGrit">
  <ActivationCondition><And><IfHasStatusEffect StatusEffect="AI_Enable_Stagger"/><Not><IfFragmentPlaying UseHostActionFragment="false" FragmentName="r_Stagger"/></Not></And></ActivationCondition>
  <DeactivationCondition><Or><IfFragmentPlaying UseHostActionFragment="false" FragmentName="r_Stagger"/></Or></DeactivationCondition>
  <Activities><ActivateGrit><Default OnEnter="Activate" OnExit="Deactivate" DamageTableRow=""/></ActivateGrit></Activities>
 </Action>
 <Action Name="Fragmentless_Task">
  <ActivationCondition><IfBehaviorTreeTask ActionName="Fragmentless_CAGE_Task"/></ActivationCondition>
 </Action>
</Actions></ActionList>"#;
        let parsed = list_actions(text).expect("list");
        let [grit] = &parsed.actions[..] else {
            panic!("only the engine action: {:?}", parsed.actions);
        };
        assert_eq!(
            (grit.name.as_str(), grit.fragment.as_str()),
            ("ActivateGrit", "")
        );
        assert_eq!(grit.stamina.grit_on, Some(Condition::True));
        let mut decoder = TreeDecoder::default();
        let stagger = decoder.intern("r_Stagger");
        let deactivation = cage_condition(
            &mut decoder,
            grit.deactivation.as_ref().expect("a deactivation"),
        );
        let mob = |playing: bool| {
            deactivation.holds_with(&nw_ai::data::MobCage {
                has_tag: &|_| false,
                has_marker: &|_| false,
                effect_stacks: &|_| 0,
                has_category: &|_| false,
                plays_fragment: &|fragment| playing && fragment == stagger,
                holds_test: &|_| false,
                hit: nw_ai::data::HitFacts::default(),
                health_share: None,
                holds_fact: &|_| false,
                hit_angle_deg: None,
            })
        };
        assert!(mob(true), "the playing stagger stops the grit");
        assert!(!mob(false));
    }

    /// The own moves of a list: retail `damned_reaction.actionlist` and
    /// `lost_palatineguard_archer_combat.actionlist` (build 25810808), trimmed, a move that asks
    /// for an effect nothing gives (`twin_jesters_combat.actionlist`), and a hit's reaction.
    #[test]
    fn a_whole_body_move_that_starts_by_the_mobs_health_is_its_own_move() {
        const TABLE: &str =
            "SharedAssets/Characters/BaseAI/CAGE/BaseAI_EmptyReactionTableHarness.actionlist";
        let action = |name: &str, tests: &str, done: &str| {
            format!(
                r#"<Action Name="{name}" FragmentName="{name}_F">
  <ActivationCondition><And>{tests}</And></ActivationCondition>
  <DeactivationCondition><Or><IfFragmentDone {done}/></Or></DeactivationCondition>
  <Activities><SetReactionFragment><Default ReactionTablePath="{TABLE}" IsFullBody="true"/></SetReactionFragment>
   <ModifyStatusEffects><Default><EffectsToApplyOnEnter><EffectId EffectId="Absorb"/></EffectsToApplyOnEnter><EffectsToRemoveOnExit><EffectId EffectId="Absorb"/></EffectsToRemoveOnExit></Default></ModifyStatusEffects></Activities>
 </Action>"#
            )
        };
        let host = r#"UseHostActionFragment="true" ExitOffsetSeconds="0.5""#;
        let text = format!(
            "<ActionList><Actions>{}{}{}{}</Actions></ActionList>",
            action(
                "Empower",
                r#"<IfHealthPercentage Comparison="LessThanOrEqual" Percentage="0.66"/><Not><IfDead ServerOnly="true"/></Not><IfHasAttackTarget/>"#,
                host
            ),
            action(
                "Kneel",
                r#"<Not><BlackboardCondition LeftOperand="%Phase2%" Operator="GreaterThanOrEqual" RightOperand="true"/></Not><BlackboardCondition LeftOperand="%Health_Percent%100" Operator="LessThanOrEqual" RightOperand="90.0"/>"#,
                r#"UseHostActionFragment="false" FragmentName="Kneel_F" ExitOffsetSeconds="0.2""#
            ),
            action(
                "Out_Of_Bounds",
                r#"<Not><IfHasStatusEffect StatusEffect="AI_Jester_Hall_Check" ComparisonType="GreaterThanOrEqual" StackSize="1"/></Not>"#,
                host
            ),
            action("Hit", r#"<Not><IfDamaged/></Not>"#, host),
        );
        let parsed = list_actions(&text).expect("list");
        let mut decoder = TreeDecoder::default();
        let own: Vec<bool> = parsed.actions.iter().map(is_own_move).collect();
        assert_eq!(own, [true, true, false, false]);
        let absorb = decoder.intern("Absorb");
        let [(condition, change)] = &parsed.actions[0].effects[..] else {
            panic!("one activity: {:?}", parsed.actions[0].effects);
        };
        assert_eq!(
            effect_activity(&mut decoder, condition, change),
            EffectActivity {
                condition: CageCondition::True,
                on_enter: vec![(absorb, true)],
                on_exit: vec![(absorb, false)],
                removal: EffectRemoval::WHOLE,
            }
        );
        let kneel = &parsed.actions[1];
        let ends = kneel.deactivation.as_ref().expect("an end");
        assert_eq!(end_offset_s(ends, Some("Kneel_F")), Some(0.2));
        assert_eq!(end_offset_s(ends, None), None, "another action's fragment");
        let activation = cage_condition(
            &mut decoder,
            kneel.activation.as_ref().expect("an activation"),
        );
        let (phase, health) = (decoder.key("Phase2"), decoder.key("Health_Percent"));
        let CageCondition::All(groups) = activation else {
            panic!("a group: {activation:?}");
        };
        let [CageCondition::All(parts)] = &groups[..] else {
            panic!("two tests: {groups:?}");
        };
        let fact = |left: Param, op, right| {
            CageCondition::Fact(FactTest {
                left,
                op,
                right: Param::literal(right),
                auto_plan: false,
                allow_dynamic_scaling: false,
            })
        };
        assert_eq!(
            parts[..],
            [
                CageCondition::Not(Box::new(CageCondition::All(vec![fact(
                    Param::of_key(phase),
                    CompareOp::GreaterThanOrEqual,
                    Value::Bool(true)
                )]))),
                fact(
                    Param {
                        key: Some(health),
                        value: Some(Value::Int(100)),
                    },
                    CompareOp::LessThanOrEqual,
                    Value::Float(90.0)
                ),
            ]
        );
    }

    /// `Nearby2` of `lost_palatineguard_swordsman_combat.actionlist` (build 25810808), a category
    /// (`Root`), and one stack that comes off as `Attack_Whirlwind` of an upyr guardian ends.
    #[test]
    fn a_move_keeps_the_stacks_that_it_asks_for_and_takes_off() {
        const TEXT: &str = r#"<ActionList><Actions><Action Name="Nearby2">
  <ActivationCondition><IfHasStatusEffect StatusEffect="Nearby" ComparisonType="Equal" StackSize="2"/></ActivationCondition>
  <DeactivationCondition><Not><IfHasStatusEffect StatusEffectCategory="Root"/></Not></DeactivationCondition>
  <Activities><ModifyStatusEffects><Default OnlyRemoveOwnedStatusEffects="false" OnlyRemoveOneStack="true"><EffectsToRemoveOnExit><EffectId EffectId="Fortify"/></EffectsToRemoveOnExit></Default></ModifyStatusEffects></Activities>
 </Action></Actions></ActionList>"#;
        let parsed = list_actions(TEXT).expect("list");
        let action = &parsed.actions[0];
        let mut decoder = TreeDecoder::default();
        let [nearby, root, fortify] =
            ["Nearby", "Root", "Fortify"].map(|name| decoder.intern(name));
        let starts = action.activation.as_ref().expect("an activation");
        assert!(answers(starts));
        let parts = |condition| match condition {
            CageCondition::All(mut parts) if parts.len() == 1 => parts.remove(0),
            other => other,
        };
        assert_eq!(
            parts(cage_condition(&mut decoder, starts)),
            CageCondition::StatusEffect(nearby, Some((ValueCompare::Equal, 2)))
        );
        let ends = action.deactivation.as_ref().expect("an end");
        let CageCondition::Not(part) = parts(cage_condition(&mut decoder, ends)) else {
            panic!("a not: {ends:?}");
        };
        assert_eq!(parts(*part), CageCondition::StatusCategory(root));
        let [(condition, change)] = &action.effects[..] else {
            panic!("one activity: {:?}", action.effects);
        };
        assert_eq!(
            effect_activity(&mut decoder, condition, change),
            EffectActivity {
                condition: CageCondition::True,
                on_enter: Vec::new(),
                on_exit: vec![(fortify, false)],
                removal: EffectRemoval {
                    one_stack: true,
                    owned_only: false,
                },
            }
        );
    }

    /// The two moves of `upyr_thrall_meatbag_reaction.actionlist` and
    /// `upyr_thrall_meatbag_death.actionlist` (build 25810808), trimmed, and a stun of a boss,
    /// whose own effects leave its tests alone.
    #[test]
    fn a_move_that_shuts_its_own_tests_is_the_mobs_own() {
        let action = |name: &str, tests: &str, body: &str, effects: &str| {
            format!(
                r#"<Action Name="{name}" FragmentName="{name}_F">
  <ActivationCondition><And>{tests}</And></ActivationCondition>
  <DeactivationCondition><IfFragmentDone UseHostActionFragment="true" ExitOffsetSeconds="0.25"/></DeactivationCondition>
  <Activities>{body}<ModifyStatusEffects><Default>{effects}</Default></ModifyStatusEffects></Activities>
 </Action>"#
            )
        };
        const REACTS: &str = r#"<SetReactionFragment><Default ReactionTablePath="CAGE/BaseAI_ReactionTableHarness.actionlist" IsFullBody="true"/></SetReactionFragment>"#;
        let text = format!(
            "<ActionList><Actions>{}{}{}</Actions></ActionList>",
            action(
                "Intro",
                r#"<BlackboardCondition LeftOperand="%Communicator_ID%0" Operator="NotEqual" RightOperand="0"/><Not><IfHasStatusEffect StatusEffect="Sequence" OnlyCheckOwnedStatusEffects="false"/></Not>"#,
                "",
                r#"<EffectsToApplyOnEnter><EffectId EffectId="Sequence"/></EffectsToApplyOnEnter>"#
            ),
            action(
                "Consume_Death",
                r#"<IfHasStatusEffect StatusEffect="Consuming" OnlyCheckOwnedStatusEffects="false"/><Not><IfDead ServerOnly="true"/></Not>"#,
                REACTS,
                r#"<EffectsToRemoveOnEnter><EffectId EffectId="Consuming"/></EffectsToRemoveOnEnter>"#
            ),
            action(
                "Stunned",
                r#"<IfHasStatusEffect StatusEffect="Boss_Stun" OnlyCheckOwnedStatusEffects="false"/>"#,
                REACTS,
                r#"<EffectsToApplyOnEnter><EffectId EffectId="Other"/></EffectsToApplyOnEnter>"#
            ),
        );
        let parsed = list_actions(&text).expect("list");
        let own: Vec<(bool, BodyUse)> = parsed
            .actions
            .iter()
            .map(|action| (is_own_move(action), action.body))
            .collect();
        assert_eq!(
            own,
            [
                (true, BodyUse::Free),
                (true, BodyUse::Reacts),
                (false, BodyUse::Reacts)
            ]
        );
    }

    /// A change of the fact of a condition with `AutoPlan` starts a new plan, of another does not.
    #[test]
    fn only_a_condition_with_auto_plan_names_facts_that_start_a_plan() {
        use nw_ai::node::Gates;
        use nw_ai::value::ConditionGroup;
        let mut build = nw_ai::build::Build::default();
        let idle = build.idle("Idle");
        let far = build.gate("Target_Dist", CompareOp::GreaterThan, 1.0, idle);
        let caged = build.condition("SE_Cage", CompareOp::Equal, 0.0);
        let cage = caged.left.key.expect("a fact");
        let root = build.node(NodeKind::BlackboardCondition {
            child: Some(far),
            gates: Box::new(Gates {
                entry: ConditionGroup {
                    any: false,
                    conditions: vec![FactTest {
                        auto_plan: true,
                        ..caged
                    }],
                },
                ..Gates::default()
            }),
        });
        let data = build.finish(root);
        let kinds = tree_nodes(&data.nodes, &data.child_ids, root);
        assert_eq!(plan_facts(&kinds), BTreeSet::from([cage]));
        assert_eq!(tree_tasks(&kinds, &data.archetypes[0]).len(), 1);
    }

    /// `ExplosiveReaction` of `bomber_reaction.actionlist` (build 25810808), trimmed: a hit starts
    /// it and it kills. Without its `Death`, or with a test of a named hit volume alone, it is one
    /// of the reactions that the sim picks.
    #[test]
    fn a_move_that_a_hit_starts_and_that_kills_is_a_hit_move() {
        const PLAIN: &str = r#"<IfDamaged RequireDamageWasBlocked="false" RequireHitVolumeName="" RequireRanged="false"/>"#;
        const ON_BACK: &str = r#"<IfDamaged RequireHitVolumeName="Back" RequireRanged="true"/>"#;
        const DEATH: &str = r#"<Death><Default TriggerOption="OnEnter" SkipDeathsDoor="true" ClearContributors="false"/></Death>"#;
        let action = |name: &str, hit: &str, death: &str| {
            format!(
                r#"<Action Name="{name}" FragmentName="r_Explosive_B" ServerStarted="true">
  <ActivationCondition><And>{hit}<IfMannequinTag TagName="LitFuse"/><Not><IfGritValue RequireGritActive="true" ComparisonValue="0" ComparisonType="GreaterThan"/></Not></And></ActivationCondition>
  <DeactivationCondition><IfFragmentDone UseHostActionFragment="true" ExitOffsetSeconds="0.3"/></DeactivationCondition>
  <Activities><SetReactionFragment><Default ReactionTablePath="CAGE/EmptyReactionTableHarness.actionlist" IsFullBody="true"/></SetReactionFragment>{death}</Activities>
 </Action>"#
            )
        };
        let text = format!(
            "<ActionList><Actions>{}{}{}</Actions></ActionList>",
            action("ExplosiveReaction", PLAIN, DEATH),
            action("WithNoDeath", PLAIN, ""),
            action("OnBack", ON_BACK, DEATH)
        );
        let parsed = list_actions(&text).expect("list");
        let moves: Vec<(bool, bool)> = parsed
            .actions
            .iter()
            .map(|action| (is_hit_move(action), is_own_move(action)))
            .collect();
        assert_eq!(moves, [(true, false), (false, false), (false, false)]);
        let mut decoder = TreeDecoder::default();
        let lit = decoder.tag("LitFuse");
        let test = parsed.actions[0].activation.as_ref().expect("its tests");
        let test = cage_condition(&mut decoder, test);
        let starts = |hit_angle_deg| {
            test.holds_with(&nw_ai::data::MobCage {
                has_tag: &|tag| tag == lit,
                has_marker: &|_| false,
                effect_stacks: &|_| 0,
                has_category: &|_| false,
                plays_fragment: &|_| false,
                holds_test: &|_| false,
                hit: nw_ai::data::HitFacts::default(),
                health_share: None,
                holds_fact: &|_| false,
                hit_angle_deg,
            })
        };
        assert!(starts(Some(0.0)) && !starts(None), "only on a hit");
    }

    /// A cut of `evil_knights_longsword.grid` and `evil_knights_combat.actionlist` (build
    /// 25810808): the grid does not name the flamekeeper's move. It writes the other in another
    /// case, as `cryptkeeper.grid` does.
    #[test]
    fn a_grid_takes_only_the_own_moves_that_it_names() {
        const GRID: &str = r#"<Grid><ActionLists><ActionList Path="Knights.actionlist"><AliasMap><Action ActionName="empower" Alias="Reaction"/></AliasMap></ActionList></ActionLists></Grid>"#;
        let action = |name: &str| {
            format!(
                r#"<Action Name="{name}" FragmentName="{name}">
  <ActivationCondition><IfHealthPercentage Comparison="LessThanOrEqual" Percentage="0.66"/></ActivationCondition>
  <DeactivationCondition><IfFragmentDone UseHostActionFragment="true" ExitOffsetSeconds="0.2"/></DeactivationCondition>
  <Activities><SetReactionFragment><Default ReactionTablePath="CAGE/EmptyReactionTableHarness.actionlist" IsFullBody="true"/></SetReactionFragment></Activities>
 </Action>"#
            )
        };
        let text = format!(
            "<ActionList><Actions>{}{}</Actions></ActionList>",
            action("Flamekeeper_Phase_2_Transition"),
            action("Empower")
        );
        let lists = HashMap::from([(
            "knights.actionlist".to_owned(),
            list_actions(&text).expect("list"),
        )]);
        let (known, roots) = (lengths(&[]), root_clips());
        let mut builder = CageBuilder::new(&lists, &known, &roots);
        let mut decoder = TreeDecoder::default();
        let grid_lists = CageGrid::lists(GRID).expect("grid");
        let index = builder.grid(&mut decoder, &grid_lists, Animations::default());
        let names: Vec<&str> = index
            .actions
            .iter()
            .map(|(name, _)| decoder.name(*name))
            .collect();
        assert_eq!(names, ["Empower"]);
    }

    #[test]
    fn a_stagger_keeps_its_front_and_back_fragments_and_their_hit_sides() {
        // Retail `baseai_stagger.actionlist` (build 25810808), trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Reaction_Staggered" FragmentName="r_Stagger" ServerStarted="true">
  <ActivationCondition><IfStaminaValue ComparisonValue="0.0"/></ActivationCondition>
  <Activities><ChangeActionFragment ResetWhenReinstalled="true">
   <Default UseDefaultFragment="true" FragmentName=""/>
   <Conditional Name="damaged_front" UseDefaultFragment="false" FragmentName="r_Stagger_F"/>
   <Conditional Name="damaged_back" UseDefaultFragment="false" FragmentName="r_Stagger_B"/>
  </ChangeActionFragment></Activities>
 </Action>
</Actions><Conditions>
 <Or Name="damaged_front"><IfDamagedByAngle Max="90.000000" Min="0.000000" Tolerance="0.010000"/><IfDamagedByAngle Max="0.000000" Min="-90.000000" Tolerance="0.010000"/></Or>
 <Or Name="damaged_back"><IfDamagedByAngle Max="180.000000" Min="90.000000" Tolerance="0.010000"/><IfDamagedByAngle Max="-90.000000" Min="-180.000000" Tolerance="0.010000"/></Or>
</Conditions></ActionList>"#;
        let parsed = list_actions(text).expect("list");
        let [stagger] = &parsed.actions[..] else {
            panic!("one action: {:?}", parsed.actions);
        };
        let fragments: Vec<&str> = stagger
            .fragment_cases
            .iter()
            .map(|case| case.fragment.as_str())
            .collect();
        assert_eq!(fragments, ["r_Stagger_F", "r_Stagger_B"]);
        let mut decoder = TreeDecoder::default();
        let sides: Vec<CageCondition> = stagger
            .fragment_cases
            .iter()
            .map(|case| cage_condition(&mut decoder, &case.condition))
            .collect();
        let holds = |side: &CageCondition, angle: f32| {
            side.holds_with(&nw_ai::data::MobCage {
                has_tag: &|_| false,
                has_marker: &|_| false,
                effect_stacks: &|_| 0,
                has_category: &|_| false,
                plays_fragment: &|_| false,
                holds_test: &|_| false,
                hit: nw_ai::data::HitFacts::default(),
                health_share: None,
                holds_fact: &|_| false,
                hit_angle_deg: Some(angle),
            })
        };
        assert!(holds(&sides[0], -45.0) && !holds(&sides[1], -45.0));
        assert!(holds(&sides[1], 170.0) && !holds(&sides[0], 170.0));
    }

    /// The test skeleton's clips, `swing` (its root goes 1 m forward over 30 frames of 1/30 s)
    /// and `still` (the same frames, its root stays), on its skeleton of root `Xform`.
    fn root_clips() -> RootClips {
        let bodies = crate::melee_shapes::test_support::bodies();
        let swing = bodies.clips[crate::melee_shapes::test_support::SWING]
            .clone()
            .expect("the swing clip");
        let mut still = swing.clone();
        for track in still.tracks.values_mut() {
            track
                .positions
                .iter_mut()
                .for_each(|(_, at)| *at = [0.0; 3]);
        }
        let root = bodies.player.joints[0].controller_id;
        RootClips {
            clips: HashMap::from([
                (crate::melee_shapes::test_support::SWING.to_owned(), swing),
                (STILL_CLIP.to_owned(), still),
            ]),
            roots: HashMap::from([(root, bodies.player)]),
        }
    }

    /// A clip whose root stays where it starts.
    const STILL_CLIP: &str = "still";
    /// The test clip's length and the frame time of its root path.
    const SWING_S: f64 = 1.0;
    const SWING_STEP_MS: f32 = 1_000.0 / 30.0;

    #[test]
    fn a_moving_actions_entry_gets_the_root_motion_of_its_main_animation() {
        let parsed = list_actions(GORE_LIST).expect("list");
        let adb = AnimDatabase::parse(
            "<AnimDB><FragmentList>\
             <Attack_Gore><Fragment Tags=\"\"><AnimLayer><Blend ExitTime=\"0\"/>\
             <Animation name=\"swing\"/></AnimLayer></Fragment>\
             <Fragment Tags=\"Armadillo\"><AnimLayer><Blend ExitTime=\"0\"/>\
             <Animation name=\"still\"/></AnimLayer></Fragment>\
             <Fragment Tags=\"Loop\"><AnimLayer><Blend ExitTime=\"0\"/>\
             <Animation name=\"swing\" flags=\"Loop\"/></AnimLayer></Fragment>\
             <Fragment Tags=\"Chain\"><AnimLayer><Blend ExitTime=\"0\"/>\
             <Animation name=\"swing\"/><Blend ExitTime=\"-1\"/>\
             <Animation name=\"swing\"/></AnimLayer></Fragment></Attack_Gore>\
             <r_R2_F><Fragment Tags=\"\"><AnimLayer><Blend ExitTime=\"0\"/>\
             <Animation name=\"swing\"/></AnimLayer></Fragment></r_R2_F>\
             </FragmentList></AnimDB>",
        )
        .expect("adb");
        let known = lengths(&[
            (crate::melee_shapes::test_support::SWING, Ok(SWING_S)),
            (STILL_CLIP, Ok(SWING_S)),
        ]);
        let roots = root_clips();
        let lists = HashMap::new();
        let mut builder = CageBuilder::new(&lists, &known, &roots);
        let mut decoder = TreeDecoder::default();
        let list = decoder.intern("gore.actionlist");
        let database = Some(("gore.adb", &adb));
        let gore = builder.action(
            &mut decoder,
            list,
            &parsed.actions[0],
            &parsed.conditions,
            Animations {
                body: database,
                weapon: database,
                hit_body: None,
                beam_bones: &[],
            },
        );
        assert_eq!(gore.motion_multiplier, Some(1.0), "the multiplier is kept");
        let motion = gore.variants[0]
            .root_motion
            .as_ref()
            .expect("the swing moves");
        assert!(
            (motion.step_ms - SWING_STEP_MS).abs() < 1e-3,
            "{}",
            motion.step_ms
        );
        assert_eq!(motion.offsets.len(), 31, "an offset per frame, both ends");
        let end = motion.offsets.last().expect("an end");
        assert!(
            end[0].abs() < 1e-4 && (end[1] - 1.0).abs() < 1e-4,
            "{end:?}"
        );
        assert_eq!(gore.variants[1].root_motion, None, "a root that stays");
        assert_eq!(gore.variants[2].root_motion, None, "a loop");
        let chained = gore.variants[3].root_motion.as_ref().expect("it moves");
        let end = chained.offsets.last().expect("an end");
        assert!((end[1] - 2.0).abs() < 1e-3, "both animations: {end:?}");
        assert!(
            gore.weapon_variants
                .iter()
                .all(|variant| variant.root_motion.is_none()),
            "a weapon's entry moves no body"
        );
        let reaction = builder.action(
            &mut decoder,
            list,
            &parsed.actions[1],
            &parsed.conditions,
            Animations {
                body: database,
                ..Animations::default()
            },
        );
        assert_eq!(reaction.motion_multiplier, None);
        assert_eq!(
            reaction.variants[0].root_motion, None,
            "no multiplier: no root motion"
        );
    }

    #[test]
    fn an_action_list_gives_tasks_completion_motion_and_tags() {
        let parsed = list_actions(GORE_LIST).expect("list");
        let gore = &parsed.actions[0];
        let mut decoder = TreeDecoder::default();
        assert_eq!(gore.tasks, ["Attack_Gore_CAGE_Task"]);
        assert_eq!(
            gore.completion,
            Some((0.4, vec![("ChainAttack".to_owned(), 0.8)]))
        );
        assert_eq!(gore.motion_multiplier, Some(1.0));
        assert_eq!(gore.facing, Some(FacingMode::AngleToTarget));
        assert_eq!(parsed.actions[1].facing, None);
        assert_eq!(
            tag_activity(&mut decoder, &gore.tags[0]),
            TagActivity {
                condition: CageCondition::True,
                cases: vec![(
                    CageCondition::True,
                    TagCase {
                        tag: decoder.intern("Alerted"),
                        on_enter: TagEffect::Set,
                        on_exit: TagEffect::NoEffect,
                        delay_s: 0.1,
                    }
                )],
            }
        );
        assert!(
            parsed.actions[1].tasks.is_empty(),
            "the engine starts reactions"
        );
        assert_eq!(parsed.conditions[0].0, "ChainAttack");
        let condition = cage_condition(&mut decoder, &parsed.conditions[0].1);
        assert_eq!(condition, CageCondition::Tag(decoder.intern("ChainAttack")));
    }

    #[test]
    fn a_damage_table_of_a_slice_is_a_datasheet_in_the_paks() {
        assert_eq!(
            datasheet_path("sharedassets/datatables/javelindata_damagetable_boar.xml"),
            "sharedassets/datatables/javelindata_damagetable_boar.datasheet"
        );
        assert_eq!(datasheet_path("other.datasheet"), "other.datasheet");
    }

    /// The task each grid task of `lists` (action list paths and texts) resolves to under the
    /// grid `grid`, as the action's name.
    fn resolved_tasks(grid: &str, lists: &[(&str, &str)]) -> Vec<(String, String)> {
        let parsed: HashMap<String, ParsedList> = lists
            .iter()
            .map(|(path, text)| ((*path).to_owned(), list_actions(text).expect("list")))
            .collect();
        let known = lengths(&[]);
        let roots = root_clips();
        let mut builder = CageBuilder::new(&parsed, &known, &roots);
        let mut decoder = TreeDecoder::default();
        let grid_lists = CageGrid::lists(grid).expect("grid");
        let index = builder.grid(&mut decoder, &grid_lists, Animations::default());
        index
            .tasks
            .iter()
            .map(|(task, action)| {
                (
                    decoder.name(*task).to_owned(),
                    decoder
                        .name(builder.actions[*action as usize].action)
                        .to_owned(),
                )
            })
            .collect()
    }

    /// A grid in the form of the knife priest's (archetype 932): `damned_nav.actionlist` holds
    /// `Move_Combat_Blocking` for the run task before the list of `Move_Combat`, and the grid's
    /// `<AliasMap>` of it does not name `Move_Combat_Blocking`.
    const NAV_GRID: &str = r#"<Grid><ActionLists>
<ActionList Path="Damned_Nav.actionlist"><AliasMap><Action ActionName="Move_Combat_Walk" Alias="BehaviorTreeTask"/></AliasMap></ActionList>
<ActionList Path="BaseAI_Nav.actionlist"><AliasMap><Action ActionName="Move_Combat" Alias="BehaviorTreeTask"/></AliasMap></ActionList>
</ActionLists></Grid>"#;
    const DAMNED_NAV: &str = r#"<ActionList><Actions>
<Action Name="Move_Combat_Blocking" FragmentName="Move_Combat"><ActivationCondition><IfBehaviorTreeTask ActionName="Move_Combat_CAGE_Task"/></ActivationCondition></Action>
<Action Name="Move_Combat_Walk" FragmentName="Move_Combat_Walk"><ActivationCondition><IfBehaviorTreeTask ActionName="Move_Combat_Walk_CAGE_Task"/></ActivationCondition></Action>
<Action Name="WalkBack" FragmentName="WalkBack"><ActivationCondition><IfBehaviorTreeTask ActionName="WalkBack_CAGE_Task"/></ActivationCondition></Action>
</Actions></ActionList>"#;
    const BASE_NAV: &str = r#"<ActionList><Actions>
<Action Name="Move_Combat" FragmentName="Move_Combat"><ActivationCondition><IfBehaviorTreeTask ActionName="Move_Combat_CAGE_Task"/></ActivationCondition></Action>
</Actions></ActionList>"#;

    #[test]
    fn a_task_goes_to_the_action_the_grid_names_before_one_it_does_not() {
        let tasks = resolved_tasks(
            NAV_GRID,
            &[
                ("damned_nav.actionlist", DAMNED_NAV),
                ("baseai_nav.actionlist", BASE_NAV),
            ],
        );
        let action_of = |task: &str| {
            tasks
                .iter()
                .find(|(known, _)| known == task)
                .map(|(_, action)| action.as_str())
        };
        assert_eq!(action_of("Move_Combat_CAGE_Task"), Some("Move_Combat"));
        assert_eq!(
            action_of("Move_Combat_Walk_CAGE_Task"),
            Some("Move_Combat_Walk")
        );
        assert_eq!(action_of("WalkBack_CAGE_Task"), None, "no list names it");
    }

    /// The dryad soldier's far sword attack: retail never shows it.
    #[test]
    fn a_move_the_grid_does_not_name_gets_no_task() {
        const GRID: &str = r#"<Grid><ActionLists>
<ActionList Path="Dryad_Combat.actionlist"><AliasMap><Action ActionName="Close"/></AliasMap></ActionList>
</ActionLists></Grid>"#;
        const LIST: &str = r#"<ActionList><Actions>
<Action Name="Close" FragmentName="Close"><ActivationCondition><IfBehaviorTreeTask ActionName="Close_Task"/></ActivationCondition></Action>
<Action Name="Far" FragmentName="Close"><ActivationCondition><IfBehaviorTreeTask ActionName="Far_Task"/></ActivationCondition></Action>
</Actions></ActionList>"#;
        let tasks = resolved_tasks(GRID, &[("dryad_combat.actionlist", LIST)]);
        assert_eq!(tasks, [("Close_Task".to_owned(), "Close".to_owned())]);
    }

    #[test]
    fn a_grid_names_its_lists_and_aliases() {
        let grid = r#"<Grid><ActionLists>
<ActionList Path="SharedAssets\SpringboardEntitites\Characters\BaseAI\CAGE\BaseAI_Stun.actionlist"><AliasMap><Action ActionName="Stun" Alias="BehaviorTreeTask"/></AliasMap></ActionList>
<ActionList Path="SharedAssets/Boar_Reaction.actionlist"><AliasMap><Action ActionName="Reaction" Alias="Reaction"/></AliasMap></ActionList>
</ActionLists></Grid>"#;
        let lists = grid_lists(grid).expect("grid");
        assert_eq!(
            lists
                .lists
                .iter()
                .map(GridList::pak_path)
                .collect::<Vec<_>>(),
            [
                "sharedassets/springboardentitites/characters/baseai/cage/baseai_stun.actionlist",
                "sharedassets/boar_reaction.actionlist"
            ]
        );
        assert_eq!(
            lists.aliases[1],
            ("Reaction".to_owned(), "Reaction".to_owned())
        );
    }

    #[test]
    fn an_animation_database_gives_each_entry_its_base_layer_and_clips() {
        let adb = r#"<AnimDB><FragmentList><Attack_Gore>
<Fragment BlendOutDuration="0.2" Tags=""><AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.1"/><Animation name="boar_gore" speed="0.85000002"/></AnimLayer>
<ProcLayer><Blend ExitTime="0.69999999" StartTime="0" Duration="0"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="Attack_Gore"/></ProceduralParams></Procedural><Blend ExitTime="0.19999999"/><Procedural type=""/></ProcLayer>
</Fragment>
<Fragment Tags="Armadillo"><AnimLayer><Blend ExitTime="0"/><Animation name="armadillo_idle" flags="Loop"/></AnimLayer></Fragment>
</Attack_Gore></FragmentList></AnimDB>"#;
        let clips = AnimDatabase::parse(adb).expect("clips");
        assert_eq!(clips.fragments.len(), 2);
        let base = &clips.fragments[0].anim_layers[0][0];
        assert_eq!(base.name, "boar_gore");
        assert!((base.speed - GORE_SPEED).abs() < 1e-6);
        assert!(clips.fragments[1].anim_layers[0][0].looped);
        assert_eq!(clips.fragments[1].tags, ["Armadillo"]);
        let damage = &clips.fragments[0].clips[0];
        assert!((damage.start_s - 0.7).abs() < 1e-6);
        assert_eq!(damage.param("DamageTableRow"), Some("Attack_Gore"));
    }

    fn uuid_of(class: Class) -> [u8; 16] {
        CLASSES
            .iter()
            .find(|(known, _)| *known == class)
            .map(|(_, uuid)| *uuid)
            .expect("class")
    }

    fn typed(name: &str, class: Class, value: Vec<u8>, children: Vec<Element>) -> Element {
        Element {
            name_crc: Some(crc(name)),
            version: None,
            type_id: uuid_of(class),
            value,
            children,
        }
    }

    /// the facet that holds the tag `tag`, as a component of a slice has it
    pub(crate) fn tag_facet(tag: &str) -> Element {
        let tags = typed(NW_TAGS, Class::Node, Vec::new(), vec![text("element", tag)]);
        Element {
            type_id: NW_TAG_COMPONENT_TYPE,
            ..typed("m_serverFacetPtr", Class::Node, Vec::new(), vec![tags])
        }
    }

    fn float(name: &str, value: f32) -> Element {
        typed(name, Class::Float, value.to_be_bytes().to_vec(), Vec::new())
    }

    fn text(name: &str, value: &str) -> Element {
        typed(name, Class::String, value.as_bytes().to_vec(), Vec::new())
    }

    /// An `FxScriptComponent`'s lists as the bear slice holds them: the component's base class >
    /// `m_scriptDataContainer` > element > `m_scriptName`.
    fn fx_lists(names: &[&str]) -> Element {
        let entries = names
            .iter()
            .map(|name| {
                typed(
                    "element",
                    Class::Node,
                    Vec::new(),
                    vec![text(FX_SCRIPT_NAME, name)],
                )
            })
            .collect();
        typed(
            BASE_CLASS,
            Class::Node,
            Vec::new(),
            vec![typed(FX_SCRIPT_CONTAINER, Class::Node, Vec::new(), entries)],
        )
    }

    /// A slice whose FX lists are the plain status effect list and a kind's own (the Inquisitor
    /// warden's: `fxscriptlist_npc_statuseffects`, `fxscriptlist_npc`) is not a large body; one
    /// that also names the large list in a second component is.
    #[test]
    fn a_slice_is_a_large_body_only_when_an_fx_script_component_names_the_large_list() {
        let read = |components: Vec<Element>| {
            let root = typed("root", Class::Node, Vec::new(), components);
            SliceAi::read(&root, &mut TreeDecoder::default(), "warden")
                .expect("slice")
                .large_status_effects_fx
        };
        const PLAIN: &str = "fxscriptlist_npc_statuseffects";
        const OWN: &str = "fxscriptlist_npc";
        assert!(!read(vec![fx_lists(&[PLAIN, OWN])]));
        assert!(!read(Vec::new()), "no FX script component");
        assert!(read(vec![
            fx_lists(&[OWN]),
            fx_lists(&[PLAIN, LARGE_STATUS_EFFECTS_FX])
        ]));
    }

    fn asset(name: &str, hint: &str) -> Element {
        let mut value = vec![1; nw_ai::decode::ASSET_HINT_LEN_AT];
        value.extend_from_slice(&(hint.len() as u64).to_be_bytes());
        value.extend_from_slice(hint.as_bytes());
        typed(name, Class::Asset, value, Vec::new())
    }

    fn position(name: &str) -> Element {
        typed(
            name,
            Class::PositionType,
            Vec::new(),
            vec![typed(
                "PositionType",
                Class::Int,
                0_i32.to_be_bytes().to_vec(),
                Vec::new(),
            )],
        )
    }

    /// The boar's `RunToTarget` config (slice `boar.dynamicslice`).
    fn run_config() -> Element {
        let mut select = vec![position("Origin"), position("Anchor")];
        for name in [
            "Direction",
            "PositionSelectMode",
            "MaxAttempts",
            "MaxAttemptsParam",
        ] {
            select.push(typed(
                name,
                Class::Int,
                0_i32.to_be_bytes().to_vec(),
                Vec::new(),
            ));
        }
        for name in ["CheckPathToOrigin", "CheckPathToAnchor", "FavorMiddleAngle"] {
            select.push(typed(name, Class::Bool, vec![0], Vec::new()));
        }
        for name in [
            "StartAngle",
            "StopAngle",
            "RangeMin",
            "RangeMax",
            "DistanceFromWall",
            "QueryRadius",
            "StartAngleParam",
            "StopAngleParam",
            "RangeMinParam",
            "RangeMaxParam",
            "DistanceFromWallParam",
            "QueryRadiusParam",
            "GroupRange",
        ] {
            select.push(float(name, 1.5));
        }
        typed(
            "element",
            Class::Node,
            Vec::new(),
            vec![
                text(NAV_CONFIG_TYPE, "RunToTarget"),
                float(NAV_TURN_RATE, 120.0),
                float(NAV_ARRIVAL, 0.5),
                float(NAV_MIN_SPEED, 2.0),
                float(NAV_MAX_SPEED, 7.0),
                float(NAV_ACCELERATION, 30.0),
                float(NAV_DECELERATION, 30.0),
                float(NAV_REPATH, 0.5),
                typed(NAV_SELECT_POSITION, Class::Parameters, Vec::new(), select),
                typed(
                    NAV_ACTION_PARAMS,
                    Class::Node,
                    Vec::new(),
                    vec![float("m_agentRadius", 0.5)],
                ),
                typed(NAV_TELEPORT, Class::Bool, vec![0], Vec::new()),
                text(NAV_TURN_ACTION, "Combat_Turn_ToNav_CAGE_Task"),
                text(NAV_START_ACTION, ""),
                typed(
                    NAV_START_RULE,
                    Class::Int,
                    1_i32.to_be_bytes().to_vec(),
                    Vec::new(),
                ),
            ],
        )
    }

    #[test]
    fn a_slice_whose_navigation_has_no_swim_walks_only() {
        const WALK: u32 = 1;
        const STEEP: u32 = 4;
        let walks_only = |abilities: &[u32]| {
            let list = abilities
                .iter()
                .map(|ability| {
                    typed(
                        "element",
                        Class::Int,
                        ability.to_be_bytes().to_vec(),
                        Vec::new(),
                    )
                })
                .collect();
            let list = typed(NAV_ABILITIES, Class::Node, Vec::new(), list);
            let root = typed("root", Class::Node, Vec::new(), vec![list]);
            SliceAi::read(&root, &mut TreeDecoder::default(), "a creature")
                .expect("slice")
                .walks_only
        };
        assert!(walks_only(&[WALK]), "a rabbit");
        assert!(!walks_only(&[WALK, NAV_ABILITY_SWIM, STEEP]), "a wolf");
    }

    #[test]
    fn a_slice_gives_its_tree_config_navigation_and_files() {
        let any = |value: Element| typed(CONFIG_VALUE, Class::Any, Vec::new(), vec![value]);
        let config = typed(
            CONFIG_PARAMS,
            Class::Node,
            Vec::new(),
            vec![typed(
                "element",
                Class::Node,
                Vec::new(),
                vec![
                    text(CONFIG_NAME, "CombatLeashDistance"),
                    any(float("m_data", 70.0)),
                ],
            )],
        );
        let trees = typed(
            TREE_ASSETS,
            Class::Node,
            Vec::new(),
            vec![typed(
                "element",
                Class::Node,
                Vec::new(),
                vec![asset(
                    ASSET_REF,
                    "SharedAssets/AI/BehaviorTrees/Predator/Boar/Boar_Base.behaviortree",
                )],
            )],
        );
        let database = typed(
            ANIMATION_DATABASE,
            Class::Node,
            Vec::new(),
            vec![typed(
                "BaseClass1",
                Class::Node,
                Vec::new(),
                vec![text(
                    ASSET_PATH,
                    "Animations/Mannequin/ADB/NPC_Boar_Anims.adb",
                )],
            )],
        );
        let navigation = typed(NAV_CONFIGS, Class::Node, Vec::new(), vec![run_config()]);
        let root = typed(
            "root",
            Class::Node,
            Vec::new(),
            vec![
                config,
                trees,
                database,
                navigation,
                float(MAX_SLOPE, 70.0),
                asset(ACTION_GRID, "SharedAssets/Boar.grid"),
                // As the bear slice holds them: `m_initialStatusEffects` > element > text, and
                // the `GritComponent` flag.
                typed(
                    INITIAL_STATUS_EFFECTS,
                    Class::Node,
                    Vec::new(),
                    vec![typed(
                        "element",
                        Class::Node,
                        Vec::new(),
                        vec![text("m_statusEffectId", "AI_Enable_Stagger")],
                    )],
                ),
                // As the grave digger slice holds them: the id beside its CRC.
                typed(
                    INITIAL_ABILITIES,
                    Class::Node,
                    Vec::new(),
                    vec![typed(
                        "element",
                        Class::Node,
                        Vec::new(),
                        vec![
                            typed("m_abilityCrc", Class::Node, Vec::new(), Vec::new()),
                            text(ABILITY_ID, "AI_Gravedigger_SiphonLifeSteal"),
                        ],
                    )],
                ),
                tag_facet("Buck"),
                typed(GRIT_USES_STAMINA, Class::Bool, vec![1], Vec::new()),
                fx_lists(&[LARGE_STATUS_EFFECTS_FX]),
            ],
        );
        let mut decoder = TreeDecoder::default();
        let slice = SliceAi::read(&root, &mut decoder, "boar").expect("slice");
        assert_eq!(slice.initial_effects, ["AI_Enable_Stagger"]);
        assert_eq!(slice.abilities, ["AI_Gravedigger_SiphonLifeSteal"]);
        assert_eq!(slice.nw_tags, ["Buck"]);
        assert!(slice.grit_uses_stamina);
        assert!(slice.large_status_effects_fx);
        assert_eq!(
            slice.trees,
            ["sharedassets/ai/behaviortrees/predator/boar/boar_base.behaviortree"]
        );
        assert_eq!(
            slice.config,
            [("CombatLeashDistance".to_owned(), Value::Float(70.0))]
        );
        assert_eq!(
            slice.animation_database.as_deref(),
            Some("animations/mannequin/adb/npc_boar_anims.adb")
        );
        assert_eq!(slice.grid.as_deref(), Some("sharedassets/boar.grid"));
        assert_eq!(slice.max_slope_deg, Some(70.0));
        let run = &slice.nav_configs[0];
        assert_eq!(decoder.name(run.kind), "RunToTarget");
        assert_eq!(
            (run.max_speed, run.min_speed, run.turn_rate_deg),
            (7.0, 2.0, 120.0)
        );
        assert_eq!(
            run.turn_action
                .map(|task| decoder.name(task).to_owned())
                .as_deref(),
            Some("Combat_Turn_ToNav_CAGE_Task")
        );
        assert_eq!(run.start_action, None);
        assert_eq!(
            run.action_params,
            [(crc("m_agentRadius"), Value::Float(0.5))]
        );
        assert!(run.select_position.is_some());
    }

    /// A field of no class: its name and its value bytes.
    fn field_of(name: &str, value: Vec<u8>, children: Vec<Element>) -> Element {
        Element {
            name_crc: Some(crc(name)),
            version: None,
            type_id: [0; 16],
            value,
            children,
        }
    }

    /// Cuts of `boar.dynamicslice`, `desert_coyote.dynamicslice` and
    /// `corrupted_legion_signifer_male.dynamicslice`, with the filters they name of
    /// `default.collisionfilters` (build 25810808).
    #[test]
    fn a_call_reaches_the_classes_of_its_filter() {
        let filters = CollisionFilters::of(&crate::collision::filter_file(
            &[
                "AI",
                "Character",
                "Corrupted",
                "DungeonScripted",
                "Human",
                "Predator",
            ],
            &[
                (
                    "AICharacterCollider",
                    &[],
                    &["AI", "Character"],
                    &["Character"],
                ),
                (
                    "AICharacterCollider_Predator",
                    &["AICharacterCollider"],
                    &["Predator"],
                    &[],
                ),
                (
                    "AICharacterCollider_Corrupted",
                    &["AICharacterCollider"],
                    &["Corrupted"],
                    &[],
                ),
                ("AIAggroShareCast", &[], &[], &["AI"]),
                ("PredatorAggroShareCast", &[], &[], &["Predator"]),
                ("Empty", &[], &[], &[]),
            ],
        ));
        let mut decoder = TreeDecoder::default();
        let mut slice = |call: &str, body: &str| {
            let filter = |name: &str, filter: &str| field_of(name, filter.into(), Vec::new());
            let perception = field_of(
                "m_serverFacetPtr",
                Vec::new(),
                vec![filter(CALL_FILTER, call)],
            );
            let character = Element {
                type_id: CHARACTER_COMPONENT_TYPE,
                ..field_of("element", Vec::new(), vec![filter(BODY_FILTER, body)])
            };
            let root = field_of("root", Vec::new(), vec![perception, character]);
            SliceAi::read(&root, &mut decoder, "slice").expect("slice")
        };
        let boar = slice("Empty", "AICharacterCollider_Predator");
        let coyote = slice("PredatorAggroShareCast", "AICharacterCollider_Predator");
        let signifer = slice("AIAggroShareCast", "AICharacterCollider_Corrupted");
        let boss = slice("DungeonScripted", "Human");
        let hears = |caller: &SliceAi, other: &SliceAi| {
            !caller
                .call_classes(&filters)
                .is_disjoint(&other.classes(&filters))
        };
        assert!(!hears(&boar, &boar), "a boar calls nobody");
        assert!(hears(&coyote, &coyote) && hears(&coyote, &boar));
        assert!(!hears(&coyote, &signifer));
        assert!(hears(&signifer, &coyote) && hears(&signifer, &signifer));
        assert!(
            boss.call_classes(&filters).is_empty(),
            "a category's own filter collides with nothing"
        );
        assert_eq!(boss.classes(&filters), BTreeSet::from(["Human".to_owned()]));
    }

    /// A component of type `type_id` whose base class holds its replica index `replica`.
    fn component(type_id: [u8; 16], replica: u32, mut fields: Vec<Element>) -> Element {
        let index = Element {
            name_crc: Some(nw_world::level_script::REPLICA_INDEX_NAME),
            ..field_of("", replica.to_be_bytes().to_vec(), Vec::new())
        };
        fields.push(field_of(BASE_CLASS, Vec::new(), vec![index]));
        Element {
            type_id,
            ..field_of("element", Vec::new(), fields)
        }
    }

    /// A damage component as the grenadier bomb's explosion holds it: the radius under its
    /// server facet's `m_shape`, the row in `m_damageData`.
    fn damage_component(table: &str, row: &str, radius_m: f32) -> Element {
        let shape = field_of(
            DAMAGE_SHAPE,
            Vec::new(),
            vec![field_of(
                "element",
                Vec::new(),
                vec![float(SHAPE_RADIUS, radius_m)],
            )],
        );
        component(
            [7; 16],
            0,
            vec![
                field_of("m_serverFacetPtr", Vec::new(), vec![shape]),
                field_of(
                    DAMAGE_DATA,
                    Vec::new(),
                    vec![text(DAMAGE_DATA_TABLE, table), text(DAMAGE_DATA_ENTRY, row)],
                ),
            ],
        )
    }

    /// `drowned_miner_bomb_explosion.dynamicslice` as the paks hold it: ownership on 1, the
    /// position on 2, a delayed event of 5 s on 3, the damage component (not replicated) and an
    /// empty damage component.
    #[test]
    fn an_impact_slice_gives_its_damage_row_radius_and_replicated_states() {
        let root = field_of(
            "root",
            Vec::new(),
            vec![
                component(OWNERSHIP, 1, Vec::new()),
                component(NETWORK_POSITION_TYPE, 2, Vec::new()),
                component(DELAYED_EVENT_TYPE, 3, vec![float(DELAY_SECONDS, 5.0)]),
                damage_component("", "", 0.0),
                damage_component(
                    "UndeadGrenadierDamageTable",
                    "Drowned_Miner_Bomb_Explosion",
                    2.0,
                ),
            ],
        );
        let mut decoder = TreeDecoder::default();
        let impact = projectile_impact(&mut decoder, &root, [9; 16]).expect("an impact");
        assert_eq!(decoder.name(impact.table), "UndeadGrenadierDamageTable");
        assert_eq!(decoder.name(impact.row), "Drowned_Miner_Bomb_Explosion");
        assert_eq!(
            (
                impact.asset,
                impact.radius_m,
                impact.ownership_component,
                impact.position_component
            ),
            ([9; 16], 2.0, Some(1), Some(2))
        );
        assert_eq!(
            impact.delayed_events,
            [DelayedEvent {
                component: 3,
                delay_s: 5.0
            }]
        );
        let harmless = field_of("root", Vec::new(), vec![damage_component("", "", 0.0)]);
        assert!(projectile_impact(&mut decoder, &harmless, [9; 16]).is_none());
    }

    /// An asset reference as `m_spawnOnHitAsset` holds it (Observed in
    /// `drowned_miner_bomb.dynamicslice`): the GUID, then at byte 48 the length of the path hint.
    pub(crate) fn asset_value(name: &str, guid: [u8; 16], hint: &str) -> Element {
        const HINT_LENGTH_AT: usize = 48;
        let mut value = guid.to_vec();
        value.resize(HINT_LENGTH_AT, 0);
        value.extend((hint.len() as u64).to_be_bytes());
        value.extend(hint.as_bytes());
        field_of(name, value, Vec::new())
    }

    /// `drowned_miner_bomb.dynamicslice`: ownership on 1, the projectile on 2, its explosion
    /// named as an editor slice.
    #[test]
    fn a_projectile_slice_gives_its_components_and_its_impact_slice() {
        const EXPLOSION: [u8; 16] = [
            0xf0, 0x65, 0xc8, 0x6b, 0x55, 0xad, 0x5d, 0xd8, 0x87, 0xde, 0x67, 0x0c, 0xec, 0xd7,
            0x70, 0x3f,
        ];
        let root = field_of(
            "root",
            Vec::new(),
            vec![
                component(OWNERSHIP, 1, Vec::new()),
                component(
                    PROJECTILE_COMPONENT_TYPE,
                    2,
                    vec![
                        float(STUCK_LIFETIME, 0.7),
                        asset_value(
                            SPAWN_ON_HIT,
                            EXPLOSION,
                            "slices/items/weapons/drowned_miner_bomb_explosion.slice",
                        ),
                    ],
                ),
            ],
        );
        let (replica, stuck_s, impact) = projectile_component(&root).expect("a projectile");
        assert_eq!((replica, stuck_s), (2, 0.7));
        assert_eq!(replicated(&root, &OWNERSHIP), Some(1));
        assert_eq!(
            impact,
            Some(AssetRef {
                guid: EXPLOSION,
                path: "slices/items/weapons/drowned_miner_bomb_explosion.dynamicslice".to_owned(),
            })
        );
        let plain = field_of(
            "root",
            Vec::new(),
            vec![component(
                PROJECTILE_COMPONENT_TYPE,
                1,
                vec![float(STUCK_LIFETIME, 2.5)],
            )],
        );
        assert_eq!(projectile_component(&plain), Some((1, 2.5, None)));
        assert_eq!(replicated(&plain, &OWNERSHIP), None);
    }

    /// `AI_Undead/Grenadier_Bomb`'s arc settings in the ranged attack database; with
    /// `m_useArcTrajectories` off an attack has none.
    #[test]
    fn a_ranged_attack_arcs_only_with_its_arc_settings_on() {
        let data = |enabled: u8| {
            field_of(
                "value2",
                Vec::new(),
                vec![field_of(
                    ARC_SETTINGS,
                    Vec::new(),
                    vec![
                        field_of(ARC_ENABLED, vec![enabled], Vec::new()),
                        float(ARC_LOB_MIN, 0.0),
                        float(ARC_LOB_MAX, 0.4),
                        float(ARC_GRAVITY_MIN, 10.0),
                        float(ARC_GRAVITY_MAX, 15.0),
                        float(ARC_DISTANCE_MIN, 3.0),
                        float(ARC_DISTANCE_MAX, 4.0),
                    ],
                )],
            )
        };
        assert_eq!(
            arc_trajectory(&data(1)),
            Some(ArcTrajectory {
                lob_height_m: [0.0, 0.4],
                gravity_mps2: [10.0, 15.0],
                distance_m: [3.0, 4.0],
            })
        );
        assert_eq!(arc_trajectory(&data(0)), None);
    }

    #[test]
    fn a_damage_sheet_keeps_its_row_ids_in_sheet_order() {
        let sheet = Datasheet {
            type_name: "DamageData".to_owned(),
            unique_id: "FTUEDamageTableMiner".to_owned(),
            columns: vec![nw_formats::datasheet::Column {
                name: DAMAGE_ID_COLUMN.to_owned(),
                kind: nw_formats::datasheet::ColumnKind::String,
            }],
            rows: vec![
                vec!["Drowned_Miner_Bomb".to_owned()],
                vec!["Drowned_Miner_Bomb_Explosion".to_owned()],
            ],
        };
        let mut decoder = TreeDecoder::default();
        let rows = table_rows(&mut decoder, [DamageSheet::of(sheet)]);
        assert_eq!(rows.len(), 1);
        assert_eq!(decoder.name(rows[0].table), "FTUEDamageTableMiner");
        assert_eq!(
            rows[0]
                .rows
                .iter()
                .map(|row| decoder.name(*row))
                .collect::<Vec<_>>(),
            ["Drowned_Miner_Bomb", "Drowned_Miner_Bomb_Explosion"]
        );
    }
}
