// SPDX-License-Identifier: AGPL-3.0-or-later
//! The AI data file ([`AI_DATA`], written by `content-tool ai-data`): every Server.pak
//! behavior tree as one shared node arena, the AI part of every creature slice, and the CAGE task
//! resolution of every creature grid (behavior-tree study, section 5.1).
//!
//! The file is a content container (magic `NWAI`) with a postcard body, as the content bundle.

use std::path::PathBuf;
use std::sync::Arc;

use nw_content::container::{
    ContainerError, ContainerSpec, decode_value, encode_value, read_file, write_file,
};
use nw_content::layout::{AI_DATA, ContentLayout};
use nw_content::player_attacks::{AttackMotion, Flight, ShapePath};
use nw_formats::mannequin::{
    DeathActivity, ReviveActivity, StackTest, ValueCompare, holds_stacks,
};
use serde::{Deserialize, Serialize};

use crate::node::{Node, NodeId, SelectPositionParams};
use crate::targeting::TargetingProfile;
use crate::value::{Blackboard, Condition, KeyId, NameId, Value};

/// The container header of the file.
pub const AI_DATA_SPEC: ContainerSpec = ContainerSpec {
    magic: *b"NWAI",
    format_version: 1,
    schema_hash: SCHEMA_VERSION,
};
/// Raised when the body layout changes.
const SCHEMA_VERSION: u32 = 27;

/// One `.behaviortree` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeAsset {
    /// Its lower-case pak path.
    pub path: NameId,
    /// Its root node.
    pub root: Option<NodeId>,
    /// Nodes with every sub-tree copy counted (the client's inlined form).
    pub expanded_nodes: u32,
}

/// A tree a slice names, and the Server.pak tree when the pak has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeRef {
    /// The lower-case path in the slice.
    pub path: NameId,
    /// Index in [`AiData::trees`]; `None`: Server.pak has no such tree (study section 4.1).
    pub tree: Option<u32>,
}

/// A vision profile: cone angle and range.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vision {
    /// `m_visionAngle` (degrees; -1: none): the angle from the facing to each side of the cone,
    /// half its full width (Observed from the retail alert bearings: the sim's
    /// `MindState::perceive` notes).
    pub angle_deg: f32,
    /// `m_visionDistance` (metres; -1: none).
    pub distance_m: f32,
}

/// How far a creature hears a player that moves: the radii (`audioRadius`) of the noise list
/// that its perception component names (`m_AIAudioTriggerConfiguration`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Hearing {
    /// Of `Movement_Stand` (metres): a player who walks or runs upright.
    pub moving_m: f32,
    /// Of `Sprint_Stand` (metres).
    pub sprinting_m: f32,
}

/// One `m_navConfigs` entry of the slice navigation profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NavConfig {
    /// `m_navConfigType`.
    pub kind: NameId,
    /// `m_maxSpeed` (m/s).
    pub max_speed: f32,
    /// `m_minSpeed` (m/s).
    pub min_speed: f32,
    /// `m_turnRateDegs`.
    pub turn_rate_deg: f32,
    /// `m_linearAcceleration`.
    pub linear_acceleration: f32,
    /// `m_linearDeceleration`.
    pub linear_deceleration: f32,
    /// `m_arrivalThreshold` (metres).
    pub arrival_threshold: f32,
    /// `m_targetRepathDistance` (metres).
    pub target_repath_distance: f32,
    /// `m_selectPositionParams`: how the destination is picked around the goal (the boar's
    /// `RunToTarget`: a point 1.5 to 2 m from the target, 300 to 60 degrees).
    pub select_position: Option<SelectPositionParams>,
    /// `m_teleport`.
    pub teleport: bool,
    /// `m_turnActionName`: the CAGE task it turns with.
    pub turn_action: Option<NameId>,
    /// `m_startActionName`: the CAGE task it starts with.
    pub start_action: Option<NameId>,
    /// `m_navStartRule`.
    pub start_rule: i64,
    /// The fields of `m_navActionParams` and `m_strafeActionParams` (steering, avoidance,
    /// separation, strafe distances), by the lower-case CRC32 of the field name.
    pub action_params: Vec<(u32, Value)>,
}

/// what the tree of a creature does when it can not reach its target for some time
/// (`Time_Since_Target_Reachable`)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutOfReach {
    /// it starts no wipe
    #[default]
    NoWipe,
    /// it starts a move that ends the fight for all
    Wipe,
    /// the same, but it walks home first: the wipe comes only at its spawn
    WipeAtHome,
}

/// The AI of one creature slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Archetype {
    /// The slice (lower-case pak path).
    pub slice: NameId,
    /// `BehaviorTreeComponent.m_behaviorTreeAssets`.
    pub trees: Vec<TreeRef>,
    /// `m_configParams`: per-mob blackboard defaults.
    pub config: Vec<(KeyId, Value)>,
    /// The facts whose change starts a new plan: `m_autoEvaluateBlackboardVariables` and those of
    /// the conditions of its trees with `AutoPlan`.
    pub auto_evaluate: Vec<KeyId>,
    /// `m_autoEvaluationFrequency` (seconds).
    pub auto_evaluation_s: Option<f32>,
    /// `m_ambientVisionProfile`.
    pub ambient_vision: Option<Vision>,
    /// `m_combatVisionProfile`.
    pub combat_vision: Option<Vision>,
    /// Its noise list; `None` when the slice names none.
    pub hearing: Option<Hearing>,
    /// `m_groupAggroDistance` (metres).
    pub group_aggro_distance: Option<f32>,
    /// `m_groupAggroShareCap`.
    pub group_aggro_cap: Option<u32>,
    /// The collision categories that its call for help reaches: those that the filter
    /// `m_targetSelectionSharingFilter` collides with.
    pub call_classes: Vec<NameId>,
    /// The collision categories of its bodies: those of the filters of its `CharacterComponent`
    /// and its `DetectableObjectComponent`.
    pub classes: Vec<NameId>,
    /// `m_targetingProfile`: the asset GUID of its [`TargetingProfile`]. The sim does not pick a
    /// mob's own target by it (findings `2026-12-24-mob-target-choice.md`).
    pub targeting_profile: Option<[u8; 16]>,
    /// `m_aggroDelayOverrideSec` when `m_overrideAggroDelay` is set.
    pub aggro_delay_override_s: Option<f32>,
    /// `m_navConfigs`.
    pub nav_configs: Vec<NavConfig>,
    /// `m_maxSlope` (degrees).
    pub max_slope_deg: Option<f32>,
    /// Its `m_navAbilities` hold `SWIM`: deep water is no wall for it.
    pub swims: bool,
    /// The CAGE grid, by index in [`AiData::grids`].
    pub grid: Option<u32>,
    /// `m_animationDatabase` (`.adb`).
    pub animation_database: Option<NameId>,
    /// `m_damageTable`.
    pub damage_table: Option<NameId>,
    /// The unique id of that damage table's datasheet (its `#DamageData` header, for example
    /// `BoarDamageTable`): the name the combat rows know the table by.
    pub damage_table_id: Option<NameId>,
    /// The weapon item of the slice paperdoll: its main hand (`MAIN_HAND_OPTION_1`), else its
    /// mouth slot (a creature's natural weapon). Its weapon row gives a blocked hit's
    /// `BlockStaminaDamage` and the ranged profile its `CAGE-RangedAttack` clips fire from.
    pub weapon_item: Option<NameId>,
    /// The Mannequin tags the creature always has (slice default tags and main-hand weapon
    /// tags, as the creature animation table).
    pub default_tags: Vec<NameId>,
    /// The networked tags of the slice's `NWTagComponent` (`Tags`): the target filters of other
    /// mobs' trees name them.
    pub nw_tags: Vec<NameId>,
    /// The slice's `TriggerEntityComponent`s, in stream order.
    pub triggers: Vec<SliceTriggerRef>,
    /// `m_initialStatusEffects`: the status effects the creature holds from its spawn
    /// (Observed: 141 character slices hold `AI_Enable_Stagger` there, the effect the
    /// `ActivateGrit` and `Reaction_Staggered` actions of `baseai_stagger.actionlist` test).
    pub initial_effects: Vec<NameId>,
    /// `m_initialAbilities`: the abilities (`AbilityData`) the creature holds from its spawn (the
    /// grave digger: `AI_Gravedigger_SiphonLifeSteal`).
    pub abilities: Vec<NameId>,
    /// The slice's `GritComponent` has `m_useStaminaAsValue`: its grit value is its stamina, so
    /// a hit while its grit is on lowers the stamina (Observed: client reflection
    /// `FUN_1468e90f0`; set in the bear, brute, heavy, dragon and Seraphim slices).
    pub grit_uses_stamina: bool,
    /// The slice's `FxScriptComponent` names the FX list `fxscriptlist_npc_statuseffects_large`
    /// in `m_scriptDataContainer` (Observed in 248 slices: bears, alligators, dragons,
    /// chameleons, mammoths, ogres, cyclops, tendrils, brutes; the others name
    /// `fxscriptlist_npc_statuseffects` or a kind's own list): one half of the large body rule of
    /// its grit (`nw_content::combat::GritBody::of`).
    pub large_status_effects_fx: bool,
    /// what its tree does when its target is out of reach for some time
    pub out_of_reach: OutOfReach,
    /// The beams of the slice's `BeamAttackComponent`, in its order: `SetBeamAttackActive`
    /// switches them by name.
    pub beams: Vec<Beam>,
    /// What `SpawnProjectile` fires, for a slice with a `ProjectileSpawnerComponent`.
    pub launcher: Option<Launcher>,
    /// The launchers, and the things with a networked tag, that the slice sets up as the creature
    /// comes.
    pub own_launchers: Vec<OwnLauncher>,
}

/// A launcher that a creature's own area spawner sets up at one of its places, or a thing with a
/// networked tag that a spawner or a link of the creature's slice makes: the fire naga's vents, the
/// eyes on the leviathan's arms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnLauncher {
    /// Its slice (lower-case pak path).
    pub slice: NameId,
    /// Its place in the slice of the creature, metres.
    pub at: [f32; 3],
    /// Its facing there, radians.
    pub yaw_rad: f32,
    /// its size in that of the creature (`m_spawnsInheritParentScale`); `None` for one with a size
    /// of its own
    pub scale: Option<f32>,
    /// how it hangs on the creature; `None` for one that stands
    pub link: Option<OwnLink>,
    /// the slice asset of one that is a creature: the focus of the mammoth of First Light, the
    /// flower and the ooze of the hercyne broodmother
    pub creature: Option<[u8; 16]>,
}

/// How a thing hangs on a joint of the creature that brought it (`TransformLinkComponent`). its own
/// place is that of the creature.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OwnLink {
    /// its place among the links of the creature
    pub index: u32,
    /// where its body is in the space of the creature, metres
    pub body: [f32; 3],
    /// it stays on the dead body of the creature and goes with that (`m_destroySelfWithParentDeath`
    /// is off): the flower of the broodmother, not her ooze
    pub stays_on_body: bool,
}

/// Where one `TriggerEntityComponent` of an archetype's slice sits: what a 3135 to it needs
/// (`nw_messages::trigger_entity::TriggerAddress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceTriggerRef {
    /// `m_triggerName`.
    pub name: NameId,
    /// The XOR of the slice's main entity `Id` and the `Id` of the entity that owns it.
    pub child: u64,
    /// The component `Id`.
    pub component: u64,
}

impl Archetype {
    /// The slice triggers named `name` (`names` gives a name id's text; names compare without
    /// case, Inferred: the client's own compare is Unknown).
    pub fn triggers_named<'a>(
        &'a self,
        name: &'a str,
        names: impl Fn(NameId) -> &'a str + 'a,
    ) -> impl Iterator<Item = &'a SliceTriggerRef> + 'a {
        self.triggers
            .iter()
            .filter(move |trigger| names(trigger.name).eq_ignore_ascii_case(name))
    }
}

impl Archetype {
    /// Whether a call for help of this creature reaches `other`. Observed (retail captures,
    /// 10,000 first wakes): of the mobs in the group distance that could not see the player, 670
    /// of 977 that the caller's filter hits joined, and 4 of 46 that it does not hit; a boar
    /// (filter `Empty`) brought none of the 16 near it.
    pub fn calls(&self, other: &Self) -> bool {
        self.call_classes
            .iter()
            .any(|class| other.classes.contains(class))
    }

    /// The index of navigation config `kind` in [`Archetype::nav_configs`].
    pub fn nav_config(&self, kind: NameId) -> Option<usize> {
        self.nav_configs
            .iter()
            .position(|config| config.kind == kind)
    }

    /// The config default of `key`.
    pub fn config_value(&self, key: KeyId) -> Option<Value> {
        self.config
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, value)| *value)
    }
}

/// the facts that a creature has from its slice alone
impl Blackboard for Archetype {
    fn value(&self, key: KeyId) -> Option<Value> {
        self.config_value(key)
    }

    fn dynamic_scale(&self) -> Option<f64> {
        None
    }
}

/// The procedural clip of a fragment marker (`npc_damned_anims.adb`:
/// `<Procedural type="CAGE-Named"><ProceduralParams><Name value="DisableBlock"/>`).
pub const NAMED_CLIP: &str = "CAGE-Named";
/// The param of [`NAMED_CLIP`] with the marker's name.
pub const NAMED_CLIP_NAME: &str = "Name";

/// the clip that spawns a slice
pub const SPAWN_SLICE_CLIP: &str = "SpawnSlice";
/// its param with the slice
pub const SPAWN_SLICE_PARAM: &str = "SliceToSpawn";
/// its param with the number of the place in the area spawner of the creature
pub const SPAWN_SLICE_PLACE: &str = "SpawnLocationOverrideIndex";
/// its param that only the clients spawn it
pub const SPAWN_SLICE_ON_CLIENTS: &str = "SpawnOnClientsOnly";
/// its param that the area spawner brings it
pub const SPAWN_SLICE_AREA: &str = "UseAreaSpawner";
/// its param of how many come
pub const SPAWN_SLICE_COUNT: &str = "SpawnCount";
/// its param that the slice goes with the end of the clip
pub const SPAWN_SLICE_ENDS: &str = "DespawnOnExit";
/// its param with the key of the place to spawn at
pub const SPAWN_SLICE_TARGET: &str = "TargetPosBlackboardKey";
/// the move of the creature as its thing is broken
pub const SPAWN_SLICE_BREAKS: &str = "SliceDestructionCageAction";
/// Its parameter with the named condition it needs ([`AiData::clip_conditions`]).
pub const SPAWN_SLICE_CONDITION: &str = "Condition";

/// A CAGE action list condition (the action list's `<Conditions>` and `Conditional` names).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CageCondition {
    /// `<And>`.
    All(Vec<CageCondition>),
    /// `<Or>`.
    Any(Vec<CageCondition>),
    /// `<Not>`.
    Not(Box<CageCondition>),
    /// `<True/>`.
    True,
    /// `<IfMannequinTag>`.
    Tag(NameId),
    /// `<IfMannequinMarker>`.
    Marker(NameId),
    /// `<IfHasStatusEffect StatusEffect>`, with its stack test ([`holds_stacks`]).
    StatusEffect(NameId, Option<StackTest>),
    /// `<IfHasStatusEffect StatusEffectCategory>`: an effect of that category.
    StatusCategory(NameId),
    /// `<IfFragmentPlaying FragmentName>`: the mob plays that fragment (the stagger lists test
    /// `r_Stagger` with it).
    FragmentPlaying(NameId),
    /// `<IfDamaged>` that asks nothing of the hit.
    Damaged,
    /// `<IfDamagedByAngle Min Max>`: the last hit came from between these whole degrees of the
    /// mob's facing (0 ahead, positive to its right).
    DamagedByAngle {
        /// `Min`, degrees.
        min_deg: i32,
        /// `Max`, degrees.
        max_deg: i32,
    },
    /// `<IsStunned/>`: a status effect stuns the mob.
    Stunned,
    /// `<IfDamagedByPowerLevel Comparison Value>`: the power level of the hit it reacts to
    /// compares with `level` so.
    DamagedByPower {
        /// `Comparison`.
        compare: ValueCompare,
        /// `Value`.
        level: i32,
    },
    /// `<IfHealthPercentage Comparison Percentage>`: the mob's share of its health (0 to 1)
    /// compares with `share` so.
    HealthShare {
        /// `Comparison`.
        compare: ValueCompare,
        /// `Percentage`, a share (0 to 1).
        share: f32,
    },
    /// `<BlackboardCondition LeftOperand Operator RightOperand>`: a test of the mob's blackboard.
    Fact(Condition),
    /// Any other test, by element name: the mob says whether it holds
    /// ([`MobCage::holds_test`]; the runtime holds no input or ability state).
    Other(NameId),
}

impl CageCondition {
    /// Whether it holds for a mob that has the tags `has_tag` says it has, with no marker, no
    /// status effect and no other test that holds.
    pub fn holds(&self, has_tag: &impl Fn(NameId) -> bool) -> bool {
        self.holds_marked(has_tag, &|_| false)
    }

    /// [`Self::holds`] while the mob's fragment sets the markers `has_marker` says it sets.
    pub fn holds_marked(
        &self,
        has_tag: &impl Fn(NameId) -> bool,
        has_marker: &impl Fn(NameId) -> bool,
    ) -> bool {
        self.holds_in(has_tag, has_marker, HitFacts::default())
    }

    /// [`Self::holds`] in the reaction to a hit with the facts `hit`.
    pub fn holds_hit(&self, has_tag: &impl Fn(NameId) -> bool, hit: HitFacts) -> bool {
        self.holds_in(has_tag, &|_| false, hit)
    }

    fn holds_in(
        &self,
        has_tag: &impl Fn(NameId) -> bool,
        has_marker: &impl Fn(NameId) -> bool,
        hit: HitFacts,
    ) -> bool {
        self.holds_with(&MobCage {
            has_tag,
            has_marker,
            effect_stacks: &|_| 0,
            has_category: &|_| false,
            plays_fragment: &|_| false,
            holds_test: &|_| false,
            hit,
            health_share: None,
            holds_fact: &|_| false,
            hit_angle_deg: None,
        })
    }

    /// Whether a part of it asks if the mob is stunned.
    pub fn reads_stun(&self) -> bool {
        match self {
            Self::All(parts) | Self::Any(parts) => parts.iter().any(Self::reads_stun),
            Self::Not(part) => part.reads_stun(),
            Self::Stunned => true,
            _ => false,
        }
    }

    /// Whether it holds for the mob `mob` tells of.
    pub fn holds_with(&self, mob: &MobCage<'_>) -> bool {
        match self {
            Self::All(parts) => parts.iter().all(|part| part.holds_with(mob)),
            Self::Any(parts) => parts.iter().any(|part| part.holds_with(mob)),
            Self::Not(part) => !part.holds_with(mob),
            Self::True => true,
            Self::Tag(tag) => (mob.has_tag)(*tag),
            Self::Marker(marker) => (mob.has_marker)(*marker),
            Self::StatusEffect(effect, test) => holds_stacks(*test, (mob.effect_stacks)(*effect)),
            Self::StatusCategory(category) => (mob.has_category)(*category),
            Self::FragmentPlaying(fragment) => (mob.plays_fragment)(*fragment),
            Self::Damaged => mob.hit_angle_deg.is_some(),
            Self::DamagedByAngle { min_deg, max_deg } => mob.hit_angle_deg.is_some_and(|angle| {
                // The whole degrees are a few hundred at most.
                #[allow(clippy::cast_precision_loss, reason = "whole degrees")]
                let (min, max) = (*min_deg as f32, *max_deg as f32);
                (min - ANGLE_TOLERANCE_DEG..=max + ANGLE_TOLERANCE_DEG).contains(&angle)
            }),
            Self::Stunned => mob.hit.stunned,
            Self::DamagedByPower { compare, level } => mob
                .hit
                .power_level
                .is_some_and(|own| compare.holds(own, *level)),
            Self::HealthShare { compare, share } => mob
                .health_share
                .is_some_and(|own| compare.holds_value(own, *share)),
            Self::Fact(condition) => (mob.holds_fact)(condition),
            Self::Other(test) => (mob.holds_test)(*test),
        }
    }
}

/// What the conditions of a mob's reaction read of its hit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HitFacts {
    /// A status effect stuns the mob.
    pub stunned: bool,
    /// The power level of the hit; `None` when no hit is tested.
    pub power_level: Option<i32>,
}

/// A marker that a fragment sets, in seconds after the fragment's start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerWindow {
    /// The marker's name.
    pub marker: NameId,
    /// Its start.
    pub start_s: f32,
    /// Its end; `None`: to the fragment's end.
    pub end_s: Option<f32>,
}

/// The markers that the fragment entry of `action` for a mob with the tags `has_tag` sets: its
/// procedural clips of kind `named.0` ([`NAMED_CLIP`]), named by their param `named.1`
/// ([`NAMED_CLIP_NAME`]).
pub fn markers_of(
    action: &CageAction,
    has_tag: &impl Fn(NameId) -> bool,
    named: (NameId, NameId),
) -> impl Iterator<Item = MarkerWindow> {
    action
        .variant(has_tag)
        .into_iter()
        .flat_map(move |variant| variant.markers(named))
}

impl FragmentVariant {
    /// The markers that this entry sets ([`markers_of`]).
    pub fn markers(&self, named: (NameId, NameId)) -> impl Iterator<Item = MarkerWindow> {
        self.windows
            .iter()
            .filter(move |window| window.kind == named.0)
            .flat_map(move |window| {
                window
                    .params
                    .iter()
                    .filter(move |(param, _)| *param == named.1)
                    .map(|(_, marker)| MarkerWindow {
                        marker: *marker,
                        start_s: window.start_s,
                        end_s: window.end_s,
                    })
            })
    }
}

/// What a mob's CAGE conditions read: its Mannequin tags, the markers its playing fragment sets
/// now and its status effects (by `StatusID` and category).
pub struct MobCage<'a> {
    /// Whether it has the tag.
    pub has_tag: &'a dyn Fn(NameId) -> bool,
    /// Whether its fragment sets the marker now.
    pub has_marker: &'a dyn Fn(NameId) -> bool,
    /// How many stacks of the status effect it holds; 0 without the effect.
    pub effect_stacks: &'a dyn Fn(NameId) -> u32,
    /// Whether it holds a status effect of the category.
    pub has_category: &'a dyn Fn(NameId) -> bool,
    /// Whether it plays the fragment now.
    pub plays_fragment: &'a dyn Fn(NameId) -> bool,
    /// Whether the test of that element name holds for it (a test with no variant of its own,
    /// such as `IfHasAttackTarget`); false for a test it does not know.
    pub holds_test: &'a dyn Fn(NameId) -> bool,
    /// Its stun and the hit it reacts to.
    pub hit: HitFacts,
    /// Its share of its health, 0 to 1; `None`: Unknown here, and no health test holds.
    pub health_share: Option<f32>,
    /// Whether the test of its blackboard holds.
    pub holds_fact: &'a dyn Fn(&Condition) -> bool,
    /// The side the hit that is tested came from, degrees from its facing (-180 to 180, positive
    /// to its right); `None` when no hit is tested.
    pub hit_angle_deg: Option<f32>,
}

/// The `Tolerance` of every retail `IfDamagedByAngle` (0.01 degrees; Observed in the action
/// lists).
const ANGLE_TOLERANCE_DEG: f32 = 0.01;

/// When a CAGE action tells the tree that it is done: `HTNPlanDoneActivity` or
/// `BehaviorTreeTask` `CompletionFragmentOffset` (study section 3.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Completion {
    /// `Default CompletionFragmentOffset`: seconds before the fragment's end.
    pub default_offset_s: f32,
    /// `Conditional` entries: the named condition and its offset, in file order.
    pub conditional: Vec<(CageCondition, f32)>,
}

/// A `TriggerEntity` activity of a CAGE action: it runs when the action starts and its branch
/// conditions hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityTrigger {
    /// `TriggerName`.
    pub trigger: NameId,
    /// The conditions of the branches it is in; `True` for none.
    pub condition: CageCondition,
}

/// A `SetMannequinTag` activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagActivity {
    /// The conditions of the branches (`IfThenElse`) it is in; `True` for none: while they
    /// hold, the activity is on.
    pub condition: CageCondition,
    /// Its `Conditional` cases in file order, then its `Default` (which always holds).
    pub cases: Vec<(CageCondition, TagCase)>,
}

impl TagActivity {
    /// The first case whose condition `holds`.
    pub fn case(&self, holds: impl Fn(&CageCondition) -> bool) -> Option<&TagCase> {
        self.cases
            .iter()
            .find(|(condition, _)| holds(condition))
            .map(|(_, case)| case)
    }
}

/// One case of a `SetMannequinTag` activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagCase {
    /// `TagName`.
    pub tag: NameId,
    /// `OnEnter`.
    pub on_enter: TagEffect,
    /// `OnExit`.
    pub on_exit: TagEffect,
    /// `DelayTimer` (seconds).
    pub delay_s: f32,
}

/// `OnEnter` / `OnExit` of a `SetMannequinTag` activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TagEffect {
    /// `Set`.
    Set,
    /// `Clear`.
    Clear,
    /// `NoEffect`.
    NoEffect,
}

impl TagEffect {
    /// Whether it sets the tag (`true`) or clears it; `None`: it leaves the tag.
    pub const fn sets(self) -> Option<bool> {
        match self {
            Self::Set => Some(true),
            Self::Clear => Some(false),
            Self::NoEffect => None,
        }
    }
}

/// What an `ActivateBlock` activity does to a mob's block when it starts or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockEffect {
    /// The block rises (`ActivateOffHandWeapon`, `ActivateMainHandWeapon`).
    Raise,
    /// The block falls (`Deactivate`).
    Lower,
    /// The block stays as it is.
    Keep,
}

/// An `ActivateBlock` activity of a mob action (Observed: `damned_block.actionlist`
/// `Block_On` and `Block`, `baseai_block.actionlist`): its block is up while the activity is on
/// and its start raises it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockActivity {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: CageCondition,
    /// `OnEnter`.
    pub on_enter: BlockEffect,
    /// `OnExit`.
    pub on_exit: BlockEffect,
}

/// `SetDesiredFacingBlendParam` `FacingMode` (Observed values in the client action lists:
/// `AngleToTarget` 93 times, `AngleToDestination` 2 times).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FacingMode {
    /// `AngleToTarget`: toward the target (the turn in place, `baseai_turninplace.actionlist`).
    AngleToTarget,
    /// `AngleToDestination`: toward where it moves.
    AngleToDestination,
}

impl FacingMode {
    /// The mode of a `FacingMode` attribute.
    pub fn of(text: &str) -> Option<Self> {
        match text {
            "AngleToTarget" => Some(Self::AngleToTarget),
            "AngleToDestination" => Some(Self::AngleToDestination),
            _ => None,
        }
    }
}

/// The facing of a mob that turns to nothing: the `DesiredFacing` blend parameter stays 0
/// (Inferred: `SetDesiredFacingBlendParam` is the only activity that sets it).
pub const NO_FACING_RAD: f32 = 0.0;

/// One example clip of a `DesiredFacing` blend space: how long the entry plays when the mob
/// turns by `facing_rad`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FacingLength {
    /// The example's `SetPara0`: the signed turn, radians (the `_l` blend space holds 0 to pi,
    /// the `_r` one -pi to 0).
    pub facing_rad: f32,
    /// How long the entry plays with this example alone, seconds.
    pub seconds: f32,
}

/// How long a fragment entry plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FragmentLength {
    /// It ends after this many seconds.
    Seconds(f32),
    /// Its last clip loops: it has no end of its own.
    Loops,
    /// Unknown: a clip whose length could not be read (the reason is in the build report).
    Unknown,
    /// Its last clip is a blend space on `DesiredFacing` whose example clips differ in length:
    /// the examples, sorted by facing (Observed: `mc_broken_combat_turn_blend_comb.comb`, the
    /// skeletons' `Alert_Turn` and `Combat_Turn`, blends `mc_broken_combat_idle_76` at 0 with
    /// the 90 and 180 degree turn clips of each side).
    ByFacing(Vec<FacingLength>),
}

impl FragmentLength {
    /// The seconds it plays for a mob that turns by `facing_rad`; `None` when it loops or is
    /// Unknown. A blend space plays the blend of its two examples around the facing, each by
    /// its weight, and a facing past its last example plays that example (Inferred: the
    /// `VGrid` weights of the blend space files are linear in the parameter, and the engine
    /// blends the example durations by the same weights; Observed fit: the retail boar
    /// `Combat_Turn`, a blend space of clips of one length, plays that length).
    pub fn seconds_at(&self, facing_rad: f32) -> Option<f32> {
        match self {
            Self::Seconds(seconds) => Some(*seconds),
            Self::Loops | Self::Unknown => None,
            Self::ByFacing(examples) => {
                let after = examples
                    .iter()
                    .position(|example| example.facing_rad >= facing_rad);
                match after {
                    None => examples.last().map(|example| example.seconds),
                    Some(0) => examples.first().map(|example| example.seconds),
                    Some(index) => {
                        let (low, high) = (examples[index - 1], examples[index]);
                        let share =
                            (facing_rad - low.facing_rad) / (high.facing_rad - low.facing_rad);
                        Some(low.seconds + (high.seconds - low.seconds) * share)
                    }
                }
            }
        }
    }
}

/// The kind of the [`ProcWindow`] that holds the path of a beam's bone over an entry of a
/// creature whose beam hangs on one, and the parameter with the beam's name. Our own: the
/// animation databases have no such clip.
pub const BEAM_BONE_CLIP: &str = "BeamBone";
/// See [`BEAM_BONE_CLIP`].
pub const BEAM_NAME: &str = "BeamName";

/// The `ProjectileSpawnerComponent` of a slice: how it shoots at a place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Launcher {
    /// The XOR of the slice's main entity `Id` and that of the entity of the component.
    pub child: u64,
    /// The component `Id`.
    pub component: u64,
    /// Where its shots leave, in the slice, metres.
    pub muzzle: [f32; 3],
    /// How far a shot is raised as it leaves (`m_defaultFireAngleDeg`).
    pub angle_deg: f32,
    /// The gravity its speed is worked out with (`m_projectileGravity`).
    pub gravity_mps2: f32,
    /// How far from its aim point a shot may go (`m_accuracyRadius`), metres.
    pub accuracy_m: f32,
    /// Where it aims from the place of its target (`m_targetOffset`), metres.
    pub target_offset: [f32; 3],
    /// Its shot.
    pub shot: LauncherShot,
}

/// The shot of a [`Launcher`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherShot {
    /// The asset GUID of its slice (sub id 2).
    pub asset: [u8; 16],
    /// The component of its projectile state.
    pub component: u64,
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// How it falls (`m_accel`), m/s².
    pub fall_mps2: f32,
    /// How long it flies at most (`m_flyingLifetime`), seconds.
    pub flying_s: f32,
    /// How long it stays where it hit (`m_stuckLifetime`), seconds.
    pub stuck_s: f32,
    /// The ranged attack that its state names, by its index in the database.
    pub ranged_attack: u64,
    /// How thick it is (`m_projectileRadius`), metres.
    pub radius_m: f32,
    /// The damage table that its state names, by its unique id.
    pub table: NameId,
    /// The row of it that its hit has.
    pub row: NameId,
    /// The row's place in the table.
    pub row_index: u16,
    /// `m_doNotKillOnDeathsDoor`: its hit does not end a downed player
    pub spares_downed: bool,
    /// What it spawns where it hits.
    pub impact: Option<LauncherImpact>,
}

/// What the shot of a [`Launcher`] spawns where it lands (`m_spawnOnHitAsset`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherImpact {
    /// The asset GUID of its slice (sub id 2).
    pub asset: [u8; 16],
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// The component of its position state, when it has one.
    pub position_component: Option<u64>,
    /// Its delayed events, in component order; one that waits for a trigger has no delay.
    pub delayed_events: Vec<DelayedEvent>,
    /// How long it stands, seconds.
    pub lasts_s: f32,
    /// What hurts there.
    pub hits: Vec<LauncherHit>,
    /// What gives status effects there.
    pub fields: Vec<LauncherField>,
}

/// A status effect area of a [`LauncherImpact`] (`AreaStatusEffectComponent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherField {
    /// `m_addStatusEffects`.
    pub effects: Vec<NameId>,
    /// The radius of its sphere, metres.
    pub radius_m: f32,
    /// `m_removeOnExit`: who leaves loses the effects.
    pub remove_on_exit: bool,
    /// `m_initialDelaySeconds`, in ms: from the entry to the first effects.
    pub initial_delay_ms: u64,
    /// `m_reapplicationDelaySeconds`, in ms: from one to the next; 0: once per entry.
    pub reapply_ms: u64,
    /// When it comes on, seconds from the landing.
    pub from_s: f32,
    /// When it goes off.
    pub until_s: f32,
}

/// A damage volume of a [`LauncherImpact`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherHit {
    /// `m_damageDataTable`.
    pub table: NameId,
    /// `m_damageDataEntry`.
    pub row: NameId,
    /// `m_baseDamage`; `None`: the launcher's own (`m_inheritVitalsBaseDamage`).
    pub base_damage: Option<u32>,
    /// The radius of its sphere, metres.
    pub radius_m: f32,
    /// `m_damageRate`: the seconds between two hits; `None`: it hits once.
    pub every_s: Option<f32>,
    /// When it comes on, seconds from the landing.
    pub from_s: f32,
    /// When it goes off.
    pub until_s: f32,
    /// Its collision filter meets the structures of a fort too.
    pub structures: bool,
    /// `m_doNotKillOnDeathsDoor`: it does not end a downed player
    pub spares_downed: bool,
}

/// A beam of a creature (`BeamAttackData`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Beam {
    /// `m_name`.
    pub name: NameId,
    /// Its place in the component's list, by which its replicated state names it.
    pub index: u32,
    /// Where it starts while no action of the creature moves its bone.
    pub source: BeamSource,
    /// `m_maxLength`.
    pub length_m: f32,
    /// `m_radius`.
    pub radius_m: f32,
    /// `m_beamSpeed`: how fast its end walks after its target or along its line.
    pub speed_mps: f32,
    /// `m_lineStartPointOffset` and `m_lineDestinationPointOffset`: where its end walks from and
    /// to, metres to the side and along the way from the caster to the beam.
    pub line_m: [[f32; 2]; 2],
    /// `m_startDelayMs`.
    pub delay_ms: u32,
    /// Its collision filter meets the walls and the ground.
    pub stopped_by_walls: bool,
    /// What it does to a player it touches; `None`: it does not hurt.
    pub hit: Option<BeamHit>,
}

/// Where a beam starts, in the creature's root space at model scale 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct BeamSource {
    /// The place, metres.
    pub at: [f32; 3],
    /// The way straight ahead of the thing it starts from; its length is that thing's scale.
    pub ahead: [f32; 3],
}

/// The hit of a beam (`OffenseDamageData`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BeamHit {
    /// `m_damageDataTable`.
    pub table: NameId,
    /// `m_damageDataEntry`.
    pub row: NameId,
    /// `m_damageRate`: the seconds between two hits on one that stays in it.
    pub every_s: f32,
    /// `m_blockStaminaDamage`.
    pub block_stamina: f32,
    /// `m_doNotKillOnDeathsDoor`: it does not end a downed player
    pub spares_downed: bool,
}

/// A procedural clip of a fragment entry (`CAGE-Damage`, `Homing`): when it runs (seconds after
/// the fragment starts) and its parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcWindow {
    /// The clip type.
    pub kind: NameId,
    /// Its start.
    pub start_s: f32,
    /// Its end; `None`: to the fragment's end.
    pub end_s: Option<f32>,
    /// `<ProceduralParams>` element names and values.
    pub params: Vec<(NameId, NameId)>,
    /// The path of a `CAGE-Damage` clip's hit shape in the creature's root space, model scale 1.
    /// A clip of the creature's own database has one path. A clip of its weapon's database hangs
    /// on the hand that the body's entry moves: one path per entry of
    /// [`CageAction::variants`], in its order (one, in the bind pose, when the body has none).
    /// `None`: a clip without a shape, or one whose attachment the creature does not have. Empty
    /// for any other clip.
    #[serde(with = "shape_paths_form")]
    pub shapes: Vec<Option<Arc<ShapePath>>>,
}

/// How the file holds the shape paths: postcard has no field names, so the shape's kind, which
/// [`nw_content::player_attacks::ShapeKind`] writes as a tag, is an enum here.
mod shape_paths_form {
    use std::sync::Arc;

    use nw_content::player_attacks::{ShapeKind, ShapePath};
    use nw_formats::rigid::Rigid;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "ShapeKind")]
    enum Kind {
        Sphere { radius_m: f32 },
        Capsule { radius_m: f32, half_height_m: f32 },
        Box { half_extents_m: [f32; 3] },
        Cylinder { radius_m: f32, half_height_m: f32 },
    }

    #[derive(Serialize, Deserialize)]
    struct Path {
        #[serde(with = "Kind")]
        shape: ShapeKind,
        step_ms: f32,
        poses: Vec<Rigid>,
    }

    pub fn serialize<S: Serializer>(
        paths: &[Option<Arc<ShapePath>>],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        paths
            .iter()
            .map(|path| {
                path.as_ref().map(|path| Path {
                    shape: path.shape,
                    step_ms: path.step_ms,
                    poses: path.poses.clone(),
                })
            })
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Option<Arc<ShapePath>>>, D::Error> {
        let paths: Vec<Option<Path>> = Deserialize::deserialize(deserializer)?;
        Ok(paths
            .into_iter()
            .map(|path| {
                path.map(|path| {
                    Arc::new(ShapePath {
                        shape: path.shape,
                        step_ms: path.step_ms,
                        poses: path.poses,
                    })
                })
            })
            .collect())
    }
}

/// One entry of a fragment in the creature's animation database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FragmentVariant {
    /// `Tags`: Mannequin chooses the entry whose tags the mob has, the most tags first.
    pub tags: Vec<NameId>,
    /// `FragTags`.
    pub frag_tags: Vec<NameId>,
    /// How long it plays.
    pub length: FragmentLength,
    /// Its procedural clips (`CAGE-Damage`, `CAGE-RangedAttack`, `Homing`, ...).
    pub windows: Vec<ProcWindow>,
    /// The root motion of its animations over its length (the skeleton root's ground-plane
    /// offset from its place at the start, in the mob's frame then: right, forward; no
    /// multiplier), for an entry of an action with a [`CageAction::motion_multiplier`] whose
    /// root moves; `None` else.
    #[serde(with = "root_motion_form")]
    pub root_motion: Option<AttackMotion>,
}

/// How the file holds a root motion: its step and its offsets. A mob's root keeps no velocity,
/// and the postcard body has no field names, so the fields that [`AttackMotion`] leaves out of
/// its JSON when unset cannot be left out here.
mod root_motion_form {
    use nw_content::player_attacks::AttackMotion;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// A root motion's step (ms) and offsets.
    type Form<'a> = (f32, &'a [[f32; 2]]);

    pub fn serialize<S: Serializer>(
        motion: &Option<AttackMotion>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        motion
            .as_ref()
            .map(|motion| -> Form<'_> { (motion.step_ms, &motion.offsets) })
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<AttackMotion>, D::Error> {
        let form: Option<(f32, Vec<[f32; 2]>)> = Deserialize::deserialize(deserializer)?;
        Ok(form.map(|(step_ms, offsets)| AttackMotion {
            step_ms,
            offsets,
            inherit_velocity: false,
            inherit_max_mps: None,
            decel_mps2: [0.0; 2],
        }))
    }
}

/// One CAGE action: the grid action list `Action` whose `IfHTNCAGEAction` or
/// `IfBehaviorTreeTask` names a task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CageAction {
    /// The action list (lower-case pak path).
    pub list: NameId,
    /// `Name`.
    pub action: NameId,
    /// `FragmentName`.
    pub fragment: NameId,
    /// Its completion; `None`: the action has no `HTNPlanDoneActivity` or `BehaviorTreeTask`.
    pub completion: Option<Completion>,
    /// Its `SetMannequinTag` activities.
    pub tags: Vec<TagActivity>,
    /// Its `TriggerEntity` activities, in file order.
    pub triggers: Vec<EntityTrigger>,
    /// `AnimationDrivenMotion Default MotionMultiplier`.
    pub motion_multiplier: Option<f32>,
    /// `SetDesiredFacingBlendParam Default FacingMode`: where the action turns the body.
    pub facing: Option<FacingMode>,
    /// The fragment's entries in the creature's animation database.
    pub variants: Vec<FragmentVariant>,
    /// The fragment's entries in its main-hand weapon's animation database, which the weapon's
    /// `WeaponContext` scope plays beside the body (Observed: the `CAGE-Damage` clips of the
    /// damned axe attacks are only in `npc_damned_2h_axeanims.adb`, the weapon rows'
    /// `AnimDbPath`).
    pub weapon_variants: Vec<FragmentVariant>,
    /// Its `<ActivationCondition>` when the engine starts it by itself: an action without a
    /// task whose condition tests something (`Block`, `BlockBroken`, `Attack_Cooldown` of the
    /// mob block lists); `None` for the others.
    pub activation: Option<CageCondition>,
    /// Its `<DeactivationCondition>`; `None` when it is empty: an engine action then ends when
    /// its activation stops holding (Inferred: `BlockBroken` has none, and its `ResetStamina`
    /// runs on its end).
    pub deactivation: Option<CageCondition>,
    /// It ends by itself this many seconds before its fragment does (the `ExitOffsetSeconds` of
    /// the `IfFragmentDone` in its `<DeactivationCondition>`); `None`: it names no such end.
    pub end_offset_s: Option<f32>,
    /// It is a move of the mob's own: the engine starts it by [`CageAction::activation`], with no
    /// task of the tree, and it takes the whole body until its end. Observed (the action lists of
    /// build 25810808): its `SetReactionFragment` names an empty reaction table with
    /// `IsFullBody="true"`, which the lists' own comment gives as the way "to prevent behavior
    /// evaluations while in this action"; retail mobs started these moves at the health share
    /// their conditions name (`Kneeling_Start` 11 times at 0.498 to 0.507 for 0.5, the jesters'
    /// `PhaseChange` at 0.9, 0.7, 0.3 and 0.1).
    ///
    /// An action whose own effects shut its tests as it starts is one too, whatever part of the
    /// body it keeps: the two moves of a called meatbag (`Meatbag_Consume_Intro`,
    /// `Consume_Death`).
    pub own_move: bool,
    /// A move of its own that leaves the body free: it cuts the tree's action, and the next one of
    /// the tree takes its place at once. Observed (retail, 35 `Meatbag_Consume_Intro`): the next
    /// action came 0.01 to 0.23 s later in 33 of them.
    pub gives_way: bool,
    /// It starts on a hit and kills the mob: no other move that a hit starts has a `Death`
    /// activity (the reactions, which the sim picks by the hit). Observed (retail, 96 plays of
    /// `ExplosiveReaction`): a bomber with its fuse lit blows up on a hit from behind.
    pub hit_move: bool,
    /// Its `Death` activity: it kills the mob. Observed: 64 of 65 retail plays of `Despawn` and
    /// 186 of 199 of `Minion_Despawn` end with a dead mob, most of the others out of sight.
    pub death: Option<DeathActivity>,
    /// Its `ReviveFromDeathsDoor` activity: it stands the mob up from death's door.
    pub revive: Option<ReviveActivity>,
    /// The orders of its `AIAssignOrder` activities to those the mob called, as CRC32, each while
    /// its branch holds. Observed: `Despawn` as a caller resets, leashes or dies; its called mobs
    /// then play `Minion_Despawn`.
    pub orders: Vec<(CageCondition, u32)>,
    /// Its `ModifyStatusEffects` activities, in file order.
    pub effects: Vec<EffectActivity>,
    /// Its `ActivateBlock` activities.
    pub blocks: Vec<BlockActivity>,
    /// `DisableStaminaRegen`: no stamina regen while this branch condition holds.
    pub regen_off: Option<CageCondition>,
    /// `ResetStamina` on its end, in this branch condition.
    pub stamina_reset: Option<CageCondition>,
    /// `ActivateGrit` with `OnEnter="Activate"`, in this branch condition: the mob's grit is on
    /// while it runs (the `ActivateGrit` action of the `*_stagger` lists).
    pub grit_on: Option<CageCondition>,
    /// Its `ChangeActionFragment` cases, in file order: the first whose condition holds as it
    /// starts plays in place of its fragment.
    pub fragment_cases: Vec<FragmentCase>,
}

/// A `ModifyStatusEffects` activity: the effects the mob takes on and loses as it starts and
/// ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectActivity {
    /// The condition of the branches it is in; `True` for none.
    pub condition: CageCondition,
    /// The changes on its start, the removals first: the effect and whether it goes on.
    pub on_enter: Vec<(NameId, bool)>,
    /// The changes on its end, in the same form.
    pub on_exit: Vec<(NameId, bool)>,
    /// How its removals take an effect off.
    pub removal: EffectRemoval,
}

/// How a removal takes an effect off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectRemoval {
    /// `OnlyRemoveOneStack`: one stack comes off.
    pub one_stack: bool,
    /// `OnlyRemoveOwnedStatusEffects`: only an effect that the mob put on itself.
    pub owned_only: bool,
}

impl EffectRemoval {
    /// The whole effect comes off, whoever put it on.
    pub const WHOLE: Self = Self {
        one_stack: false,
        owned_only: false,
    };
}

/// A `ChangeActionFragment` case of a CAGE action: while its condition holds as the action
/// starts, `fragment` plays (its entries `variants`) in place of the action's (Observed:
/// `Reaction_Staggered` plays `r_Stagger_F` for a hit from ahead, `r_Stagger_B` for one from
/// behind; retail Blind Seraph cards played `r_Stagger_F`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FragmentCase {
    /// The case's named condition.
    pub condition: CageCondition,
    /// `FragmentName`.
    pub fragment: NameId,
    /// The fragment's entries in the creature's animation database.
    pub variants: Vec<FragmentVariant>,
}

/// The entry of `variants` Mannequin plays for a mob with the tags `has_tag` says it has: of the
/// entries without fragment tags whose every tag the mob has, the one with the most tags (as
/// `nw_formats::mannequin::AnimDatabase::best`); on a tie the first whose length is known, else
/// the first. Entries with the same tags are options of one fragment (Inferred: which option
/// Mannequin plays is Unknown). Observed: the `1H_Melee` `Alert_Turn` of the undead
/// berserker's database holds an option of Unknown length before one of 1 s, so the
/// Quartermaster of "A Most Mysterious Tablet" (archetype 662) turned to a player behind it and
/// never finished the turn: it did not attack (sim test, 2026-11-12).
fn best_variant<'a>(
    variants: &'a [FragmentVariant],
    has_tag: &impl Fn(NameId) -> bool,
) -> Option<&'a FragmentVariant> {
    let known = |variant: &FragmentVariant| !matches!(variant.length, FragmentLength::Unknown);
    variants
        .iter()
        .filter(|variant| variant.frag_tags.is_empty() && variant.tags.iter().all(|t| has_tag(*t)))
        .fold(None, |best: Option<&FragmentVariant>, variant| match best {
            Some(best)
                if best.tags.len() > variant.tags.len()
                    || (best.tags.len() == variant.tags.len()
                        && (known(best) || !known(variant))) =>
            {
                Some(best)
            }
            _ => Some(variant),
        })
}

impl CageAction {
    /// The entry of the creature's database Mannequin plays for a mob with the tags `has_tag`
    /// says it has ([`best_variant`]).
    pub fn variant(&self, has_tag: &impl Fn(NameId) -> bool) -> Option<&FragmentVariant> {
        best_variant(&self.variants, has_tag)
    }

    /// The options of that entry: the entries with its tags. Mannequin plays one of them.
    pub fn options(&self, has_tag: &impl Fn(NameId) -> bool) -> Vec<&FragmentVariant> {
        let Some(best) = self.variant(has_tag) else {
            return Vec::new();
        };
        self.variants
            .iter()
            .filter(|variant| variant.frag_tags.is_empty() && variant.tags == best.tags)
            .collect()
    }

    /// Whether it raises a block for the mob `mob` tells of while it plays: an `ActivateBlock`
    /// that raises on its start and whose branch holds.
    pub fn raises_block(&self, mob: &MobCage<'_>) -> bool {
        self.blocks
            .iter()
            .any(|block| block.on_enter == BlockEffect::Raise && block.condition.holds_with(mob))
    }

    /// Whether it acts on the mob itself or on those it called while it plays: its status effects,
    /// its death or its orders.
    pub fn acts_on_own(&self) -> bool {
        !self.effects.is_empty()
            || self.death.is_some()
            || self.revive.is_some()
            || !self.orders.is_empty()
    }

    /// It is the stun of its creature: its `ChangeActionFragment` waits for the stun's end
    /// (`Stun` of `baseai_stun.actionlist`: `r_Stun_Loop`, then `r_Stun_End`).
    pub fn is_stun(&self) -> bool {
        self.fragment_cases
            .iter()
            .any(|case| case.condition.reads_stun())
    }

    /// The fragment it plays as it starts for the mob `mob` tells of, with that fragment's
    /// entries: the first of its [`CageAction::fragment_cases`] whose condition holds, else its
    /// own fragment.
    pub fn starting_fragment(&self, mob: &MobCage<'_>) -> (NameId, &[FragmentVariant]) {
        self.fragment_cases
            .iter()
            .find(|case| case.condition.holds_with(mob))
            .map_or((self.fragment, self.variants.as_slice()), |case| {
                (case.fragment, case.variants.as_slice())
            })
    }

    /// The entry of `variants` Mannequin plays for a mob with the tags `has_tag` says it has
    /// ([`best_variant`]).
    pub fn variant_of<'a>(
        variants: &'a [FragmentVariant],
        has_tag: &impl Fn(NameId) -> bool,
    ) -> Option<&'a FragmentVariant> {
        best_variant(variants, has_tag)
    }

    /// The entry of the weapon's database its `WeaponContext` scope plays ([`best_variant`]).
    pub fn weapon_variant(&self, has_tag: &impl Fn(NameId) -> bool) -> Option<&FragmentVariant> {
        best_variant(&self.weapon_variants, has_tag)
    }

    /// Seconds from the start until the tree is told the action is done: the fragment length
    /// minus the completion offset of the first conditional entry that holds, else the default
    /// (Inferred: retail boar `Attack_Gore` entries lasted 1,465 and 1,498 ms; 46 frames at 30
    /// fps / 0.85 speed - 0.4 s offset = 1,404 ms, plus one or two 33 ms server ticks). An
    /// action without a completion is done at its fragment's end (Inferred: the action ends with
    /// its fragment; the undead berserker's `Berserker_Sword_Swing_Straight_Close` has none, and
    /// without an end the Quartermaster of "A Most Mysterious Tablet" stabbed once and then stood
    /// in its stab, sim test 2026-11-12, while the retail one hit a player beside it eight times
    /// in 21 s, `12a_msq_08_destroyrune` ledger 108,777 to 130,076 ms). It is over at the earlier
    /// of that time and its own end (`end_offset_s`; Observed: of 83 retail moves whose own end
    /// comes first 73 have that length, 9 the other; a lynx hop 0.57 s, not 0.8 s). `None` when the fragment
    /// loops or its length is Unknown. `facing_rad` is the turn the action plays its
    /// `DesiredFacing` blend space with ([`FragmentLength::seconds_at`]).
    pub fn done_after_s(&self, has_tag: &impl Fn(NameId) -> bool, facing_rad: f32) -> Option<f32> {
        let length = self.variant(has_tag)?.length.seconds_at(facing_rad)?;
        let offset = self.completion.as_ref().map_or(0.0, |completion| {
            completion
                .conditional
                .iter()
                .find(|(condition, _)| condition.holds(has_tag))
                .map_or(completion.default_offset_s, |(_, offset)| *offset)
        });
        let offset = self.end_offset_s.map_or(offset, |end| end.max(offset));
        Some((length - offset).max(0.0))
    }
}

/// A CAGE grid with the animation database its creatures play it with: its tasks, sorted by
/// task name id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grid {
    /// The grid (lower-case pak path).
    pub path: NameId,
    /// The animation database (lower-case pak path) its fragments come from.
    pub animation_database: Option<NameId>,
    /// Task name and index in [`AiData::cage_actions`], sorted by task.
    pub tasks: Vec<(NameId, u32)>,
    /// Every action of its action lists, with or without a task (the engine starts the
    /// task-less ones itself: `Reaction`, `Death`, ...), by action name, sorted by name.
    pub actions: Vec<(NameId, u32)>,
    /// The grid alias of each action name (`<AliasMap><Action ActionName Alias>`: `Reaction`,
    /// `Death`, `BehaviorTreeTask`, `Idle_No_Task`, ...), sorted by action name.
    pub aliases: Vec<(NameId, NameId)>,
}

impl Grid {
    /// The action of `task`.
    pub fn action(&self, task: NameId) -> Option<u32> {
        self.tasks
            .binary_search_by_key(&task, |(known, _)| *known)
            .ok()
            .map(|index| self.tasks[index].1)
    }

    /// The grid alias of action `name`.
    pub fn alias(&self, name: NameId) -> Option<NameId> {
        self.aliases
            .binary_search_by_key(&name, |(known, _)| *known)
            .ok()
            .map(|index| self.aliases[index].1)
    }

    /// The action named `name` (the first list that has it).
    pub fn named(&self, name: NameId) -> Option<u32> {
        self.actions
            .binary_search_by_key(&name, |(known, _)| *known)
            .ok()
            .map(|index| self.actions[index].1)
    }
}

/// One attack of the ranged attack database (`rangedattackdatabase.radb`): a `CAGE-RangedAttack`
/// clip's `RangedAttackName` in the ranged profile of the mob's weapon
/// ([`Archetype::weapon_item`]'s `RangedAttackProfile`; Observed: `Corrupted_First_Mate_2hAnchor`
/// is `AI_Undead`, whose `Officer_Anchor` Janszoon's toss names; `Ghost_Shipwrecked_Weapon` is
/// `AI_Ghost`, whose `LightningBolt` is a 16 m hit scan).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RangedAttack {
    /// The profile.
    pub profile: NameId,
    /// The attack name.
    pub attack: NameId,
    /// `m_maxRange`.
    pub range_m: f32,
    /// `m_projectileRadius`.
    pub radius_m: f32,
    /// `m_isHitScan`.
    pub hit_scan: bool,
}

/// How the projectile of a slice a mob's `CAGE-RangedAttack` clip names (`SliceOverride`) flies.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectileSlice {
    /// The slice (lower-case pak path).
    pub slice: NameId,
    /// Its projectile component.
    pub flight: Flight,
}

/// The `m_arcTrajectorySettings` of a ranged attack whose `m_useArcTrajectories` is set: its
/// lob height and its gravity grow from their least to their most as the target's distance
/// grows from the least to the most lerp distance (Observed: `AI_Undead/Grenadier_Bomb` lob
/// 0 to 0.4 m, gravity 10 to 15 m/s², over 3 to 4 m; every retail grenadier bomb thrown from
/// 5 m or more sent `gravityOverride` 15, and 9 of 12 an upward speed of 3.46 m/s, the speed
/// that rises 0.4 m under 15 m/s²: newchar-retail-2026-09-18 802.637 s, `12a_msq_22` 135.581 s).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArcTrajectory {
    /// `m_lobHeightMin`, `m_lobHeightMax`: how high the arc rises, m.
    pub lob_height_m: [f32; 2],
    /// `m_gravityOverrideMin`, `m_gravityOverrideMax`: the gravity of the projectile, m/s².
    pub gravity_mps2: [f32; 2],
    /// `m_distanceLerpMin`, `m_distanceLerpMax`: the target distances of the least and the most.
    pub distance_m: [f32; 2],
}

impl ArcTrajectory {
    /// The lob height (m) and the gravity (m/s²) of a throw at a target `distance_m` away.
    pub fn at(&self, distance_m: f32) -> (f32, f32) {
        let [near, far] = self.distance_m;
        let share = if far > near {
            ((distance_m - near) / (far - near)).clamp(0.0, 1.0)
        } else if distance_m >= far {
            1.0
        } else {
            0.0
        };
        let lerp = |[least, most]: [f32; 2]| least + (most - least) * share;
        (lerp(self.lob_height_m), lerp(self.gravity_mps2))
    }
}

/// Where an attack of the ranged attack database sits in it and how its projectile arcs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RangedAttackStream {
    /// The profile.
    pub profile: NameId,
    /// The attack name.
    pub attack: NameId,
    /// The attack's flat index over all profiles in stream order, the projectile state's
    /// `rangedAttackIndex` (Observed: 198 `AI_Undead/Grenadier_Bomb` in the grenadier bombs of
    /// newchar-retail-2026-09-18 802.637 s, 204 `AI_Undead/Officer_Anchor` in the first mate's
    /// anchor at 1247.540 s).
    pub index: u64,
    /// Its arc, when `m_useArcTrajectories` is set.
    pub arc: Option<ArcTrajectory>,
}

/// A `DelayedEventComponent` of a slice: its replicated component and `m_timeDelaySeconds`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DelayedEvent {
    /// Its component number (`m_replicationIndex`).
    pub component: u64,
    /// `m_timeDelaySeconds`.
    pub delay_s: f32,
}

/// The slice a projectile spawns where it hits (`m_spawnOnHitAsset`) and the area hit it lands
/// there: its damage component's `m_damageData` row on everyone in its shape's radius.
/// Observed: the grenadier bomb's explosion (`Drowned_Miner_Bomb_Explosion` of
/// `UndeadGrenadierDamageTable`, radius 2 m) and the first mate's anchor impact
/// (`Anchor_Toss_Impact` of `DamnedFirstMateDamageTable`, radius 1.5 m).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectileImpact {
    /// The impact slice's asset GUID (sub id 2, its dynamic slice).
    pub asset: [u8; 16],
    /// `m_damageDataTable`: the unique id of the damage table of its hit.
    pub table: NameId,
    /// `m_damageDataEntry`: the row of its hit.
    pub row: NameId,
    /// The `m_radius` of its damage shape, m.
    pub radius_m: f32,
    /// `m_doNotKillOnDeathsDoor`: it does not end a downed player
    pub spares_downed: bool,
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// The component of its position state, when it has one.
    pub position_component: Option<u64>,
    /// Its delayed events, in component order.
    pub delayed_events: Vec<DelayedEvent>,
}

/// The replicated entity of a projectile slice that a mob's ranged clip names: its asset, the
/// components of its states (each `m_replicationIndex`) and what it spawns where it hits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectileEntity {
    /// The slice (lower-case pak path).
    pub slice: NameId,
    /// Its asset GUID (sub id 2).
    pub asset: [u8; 16],
    /// The component of its projectile state (class 16).
    pub projectile_component: u64,
    /// `m_stuckLifetime`: how long it stays after a hit, s.
    pub stuck_lifetime_s: f32,
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// What it spawns and hits with where it hits, when it names a slice with a damage area.
    pub impact: Option<ProjectileImpact>,
    /// what stands where it lands
    pub lands: Option<Landing>,
}

/// what a shot leaves where it lands: a thing of [`nw_content::tree_things::BROUGHT_THINGS`] or a
/// creature
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Landing {
    /// its slice asset
    pub asset: [u8; 16],
    /// it goes with the entity of the shot
    pub goes_with_shot: bool,
}

/// what the [`SPAWN_SLICE_CLIP`] clips of a creature bring: the things of
/// [`nw_content::tree_things::BROUGHT_THINGS`] and the creatures of its area spawner
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BroughtThings {
    /// its place in [`AiData::archetypes`]
    pub archetype: u32,
    /// the slice asset of each [`SPAWN_SLICE_PARAM`]
    pub slices: Vec<(NameId, [u8; 16])>,
    /// the places of its area spawner, by the number of [`SPAWN_SLICE_PLACE`]
    pub places: Vec<BroughtPlace>,
}

/// a place in the slice of a creature
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BroughtPlace {
    /// from the creature at size 1, m
    pub at: [f32; 3],
    /// its turn, radians
    pub yaw_rad: f32,
}

/// where a creature has the ammo of a shot
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AmmoPlace {
    /// in its hand: the weapon that it throws (javelins, axes, the ball of a blight fiend)
    Hand,
    /// in the paperdoll slot of this `AmmoSlot`
    Slot(NameId),
}

/// the ammo of a creature: a ranged clip shoots the slice of its ammo, `SliceOverride` replaces it
/// (the client's own words: "Override AmmoSlot slice"). Observed (retail): the skeleton archer of
/// recording 970 sent `basic_ai_arrow` and `arcane_ai_arrow`, no clip of it names one
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureAmmo {
    /// the slice of the creature
    pub creature: NameId,
    /// where it has the ammo
    pub place: AmmoPlace,
    /// the item
    pub item: NameId,
    /// `AmmoPrefabPath`: the projectile slice of the item (lower-case pak path)
    pub slice: NameId,
}

/// The row ids of a damage table in sheet order: a row's index is its projectile state's
/// `damageTableRowIndex` (Observed: `Drowned_Miner_Bomb` is row 0 of `FTUEDamageTableMiner`,
/// sent by newchar-retail-2026-09-18 at 802.637 s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DamageTableRows {
    /// The table's unique id.
    pub table: NameId,
    /// Its rows' `DamageID`s.
    pub rows: Vec<NameId>,
}

/// A creature slice asset and its archetype.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Creature {
    /// The slice asset GUID (the spawn card's asset id).
    pub asset: [u8; 16],
    /// Index in [`AiData::archetypes`].
    pub archetype: u32,
}

/// The whole AI data file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AiData {
    /// Every string the data names.
    pub names: Vec<String>,
    /// The blackboard keys: key `k` is named `names[keys[k]]`.
    pub keys: Vec<NameId>,
    /// The shared node arena (identical sub-trees are stored once).
    pub nodes: Vec<Node>,
    /// The child lists of the composites.
    pub child_ids: Vec<NodeId>,
    /// Every Server.pak tree, sorted by path.
    pub trees: Vec<TreeAsset>,
    /// Every creature slice of the mob prefab table.
    pub archetypes: Vec<Archetype>,
    /// Every CAGE grid the archetypes use.
    pub grids: Vec<Grid>,
    /// Every resolved CAGE action.
    pub cage_actions: Vec<CageAction>,
    /// Creature slice assets, sorted by asset.
    pub creatures: Vec<Creature>,
    /// Every attack of the ranged attack database.
    pub ranged_attacks: Vec<RangedAttack>,
    /// The projectiles of the slices the creatures' ranged clips and their ammo name.
    pub projectile_slices: Vec<ProjectileSlice>,
    /// The stream place and arc of every attack of the ranged attack database.
    pub ranged_attack_streams: Vec<RangedAttackStream>,
    /// The replicated entities of the projectile slices the creatures' ranged clips and their ammo
    /// name.
    pub projectile_entities: Vec<ProjectileEntity>,
    /// the ammo of the creatures, sorted by creature and place
    pub ammo: Vec<CreatureAmmo>,
    /// The rows of the archetypes' damage tables.
    pub damage_table_rows: Vec<DamageTableRows>,
    /// The targeting profiles that the trees and the archetypes name.
    pub targeting_profiles: Vec<TargetingProfile>,
    /// what the moves of the creatures bring
    pub brought_things: Vec<BroughtThings>,
    /// the named conditions of [`SPAWN_SLICE_CONDITION`]
    pub clip_conditions: Vec<(NameId, CageCondition)>,
}

impl AiData {
    /// The string `id`.
    pub fn name(&self, id: NameId) -> &str {
        self.names.get(id as usize).map_or("", String::as_str)
    }

    /// The id of name `text`; the data takes the name when it does not hold it.
    ///
    /// # Panics
    ///
    /// Panics when the data holds more names than a [`NameId`] counts.
    pub fn intern(&mut self, text: &str) -> NameId {
        self.name_id(text).unwrap_or_else(|| {
            self.names.push(text.to_owned());
            NameId::try_from(self.names.len() - 1).expect("fewer names than NameId counts")
        })
    }

    /// The id of name `text`, when the data holds it.
    pub fn name_id(&self, text: &str) -> Option<NameId> {
        self.names
            .iter()
            .position(|known| known == text)
            .and_then(|index| NameId::try_from(index).ok())
    }

    /// Whether the fragment entry of `action` that a mob with the tags `has_tag` plays sets
    /// marker `marker` `elapsed_s` after its start (any case: the lists write `Block`, the
    /// fragments `block`, `npc_damned_anims.adb`).
    pub fn sets_marker(
        &self,
        action: &CageAction,
        has_tag: &impl Fn(NameId) -> bool,
        (elapsed_s, marker): (f32, NameId),
        named: (NameId, NameId),
    ) -> bool {
        self.sets_marker_between(action, has_tag, ([elapsed_s; 2], marker), named)
    }

    /// [`Self::sets_marker`] at any time from `from_s` to `to_s` after its start
    pub fn sets_marker_between(
        &self,
        action: &CageAction,
        has_tag: &impl Fn(NameId) -> bool,
        ([from_s, to_s], marker): ([f32; 2], NameId),
        named: (NameId, NameId),
    ) -> bool {
        markers_of(action, has_tag, named).any(|window| {
            window.start_s <= to_s
                && window.end_s.is_none_or(|end| from_s < end)
                && self.same_text(window.marker, marker)
        })
    }

    /// Whether names `a` and `b` are the same text in any letter case.
    pub fn same_text(&self, a: NameId, b: NameId) -> bool {
        self.name(a).eq_ignore_ascii_case(self.name(b))
    }

    /// The key named `text`, when the data has it.
    pub fn key(&self, text: &str) -> Option<KeyId> {
        self.keys
            .iter()
            .position(|known| self.name(*known) == text)
            .and_then(|index| KeyId::try_from(index).ok())
    }

    /// The name of key `key`.
    pub fn key_name(&self, key: KeyId) -> &str {
        self.keys
            .get(usize::from(key))
            .map_or("", |name| self.name(*name))
    }

    /// Node `id`.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// The children of composite `id`.
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.node(id).kind.children().map_or(&[], |children| {
            let first = children.first as usize;
            &self.child_ids[first..first + children.count as usize]
        })
    }

    /// The tree at `path` (lower case).
    pub fn tree(&self, path: &str) -> Option<&TreeAsset> {
        let id = self.name_id(path)?;
        self.trees.iter().find(|tree| tree.path == id)
    }

    /// The archetype of the creature slice asset `asset`.
    pub fn creature(&self, asset: &[u8; 16]) -> Option<&Archetype> {
        let index = self
            .creatures
            .binary_search_by(|creature| creature.asset.cmp(asset))
            .ok()?;
        self.archetypes
            .get(self.creatures[index].archetype as usize)
    }

    /// The archetype of the slice `slice` (lower-case pak path).
    pub fn archetype(&self, slice: &str) -> Option<&Archetype> {
        let id = self.name_id(slice)?;
        self.archetypes
            .iter()
            .find(|archetype| archetype.slice == id)
    }

    /// The CAGE action of `task` in the grid of `archetype`.
    pub fn cage_action(&self, archetype: &Archetype, task: NameId) -> Option<&CageAction> {
        let grid = self.grids.get(archetype.grid? as usize)?;
        self.cage_actions.get(grid.action(task)? as usize)
    }

    /// The targeting profile of asset GUID `asset`.
    pub fn targeting_profile(&self, asset: &[u8; 16]) -> Option<&TargetingProfile> {
        self.targeting_profiles
            .iter()
            .find(|profile| profile.asset == *asset)
    }

    /// The attack `attack` of the ranged profile `profile`.
    pub fn ranged_attack(&self, profile: &str, attack: &str) -> Option<&RangedAttack> {
        self.ranged_attacks
            .iter()
            .find(|known| self.name(known.profile) == profile && self.name(known.attack) == attack)
    }

    /// How the projectile of the slice `slice` (lower-case pak path) flies.
    pub fn projectile_flight(&self, slice: &str) -> Option<Flight> {
        self.projectile_slices
            .iter()
            .find(|known| self.name(known.slice) == slice)
            .map(|known| known.flight)
    }

    /// The stream place and arc of the attack `attack` of the ranged profile `profile`.
    pub fn ranged_attack_stream(&self, profile: &str, attack: &str) -> Option<&RangedAttackStream> {
        self.ranged_attack_streams
            .iter()
            .find(|known| self.name(known.profile) == profile && self.name(known.attack) == attack)
    }

    /// The replicated entity of the projectile slice `slice` (lower-case pak path).
    pub fn projectile_entity(&self, slice: &str) -> Option<&ProjectileEntity> {
        self.projectile_entities
            .iter()
            .find(|known| self.name(known.slice) == slice)
    }

    /// the ammo that the creature of slice `creature` has at `place`
    pub fn ammo_of(&self, creature: NameId, place: AmmoPlace) -> Option<&CreatureAmmo> {
        let known = |ammo: &CreatureAmmo| (ammo.creature, ammo.place);
        let at = self.ammo.binary_search_by_key(&(creature, place), known);
        self.ammo.get(at.ok()?)
    }

    /// The index of row `row` in the damage table of unique id `table` (any case).
    pub fn damage_row_index(&self, table: &str, row: &str) -> Option<u16> {
        let rows = self
            .damage_table_rows
            .iter()
            .find(|known| self.name(known.table).eq_ignore_ascii_case(table))?;
        let index = rows
            .rows
            .iter()
            .position(|known| self.name(*known).eq_ignore_ascii_case(row))?;
        u16::try_from(index).ok()
    }

    /// Reads the file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`ContainerError`] when the file is missing, from another build or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, ContainerError> {
        let bytes = read_file(&layout.file(AI_DATA))?;
        decode_value(&AI_DATA_SPEC, &bytes, layout.client_build())
    }

    /// Writes the file of `layout` and returns its path.
    ///
    /// # Errors
    ///
    /// Returns [`ContainerError`] when the data cannot be encoded or the file written.
    pub fn save(&self, layout: &ContentLayout) -> Result<PathBuf, ContainerError> {
        let path = layout.file(AI_DATA);
        write_file(
            &path,
            &encode_value(&AI_DATA_SPEC, layout.client_build(), self)?,
        )?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{CompareOp, Param};

    const GORE_FRAMES_S: f32 = 46.0 / 30.0;
    const GORE_SPEED: f32 = 0.85;
    const GORE_OFFSET_S: f32 = 0.4;
    const CHAINED_OFFSET_S: f32 = 0.8;
    const CHAIN_TAG: NameId = 7;
    const ARMADILLO_TAG: NameId = 8;

    #[test]
    fn a_condition_reads_markers_status_effects_the_playing_fragment_and_a_marker_clip_any_case() {
        const BLOCK_TAG: NameId = 3;
        const DISABLE: NameId = 4;
        const RESET_AI: NameId = 5;
        const STAGGER_FRAGMENT: NameId = 6;
        const HAS_TARGET_TEST: NameId = 7;
        const UNKNOWN_TEST: NameId = 8;
        const HEAVY_LEVEL: i32 = 3;
        const SET_KEY: KeyId = 9;
        const HALF: f32 = 0.5;
        const STACKS: u32 = 3;
        const ROOT: NameId = 10;
        let mob = MobCage {
            has_tag: &|tag| tag == BLOCK_TAG,
            has_marker: &|marker| marker == DISABLE,
            effect_stacks: &|effect| if effect == RESET_AI { STACKS } else { 0 },
            has_category: &|category| category == ROOT,
            plays_fragment: &|fragment| fragment == STAGGER_FRAGMENT,
            holds_test: &|test| test == HAS_TARGET_TEST,
            hit: HitFacts {
                stunned: true,
                power_level: Some(HEAVY_LEVEL),
            },
            health_share: Some(HALF),
            holds_fact: &|condition| condition.left.key == Some(SET_KEY),
            hit_angle_deg: None,
        };
        assert!(!CageCondition::Not(Box::new(CageCondition::Marker(DISABLE))).holds_with(&mob));
        // A test by its element name holds when the mob says so (`IfHasAttackTarget`).
        assert!(CageCondition::Other(HAS_TARGET_TEST).holds_with(&mob));
        assert!(!CageCondition::Other(UNKNOWN_TEST).holds_with(&mob));
        // `StunBreakout` of `baseai_reaction.actionlist`: stunned by a hit over level 2.
        let over_level = |level| CageCondition::DamagedByPower {
            compare: ValueCompare::Above,
            level,
        };
        assert!(CageCondition::Stunned.holds_with(&mob));
        assert!(over_level(HEAVY_LEVEL - 1).holds_with(&mob));
        assert!(!over_level(HEAVY_LEVEL).holds_with(&mob));
        assert!(!CageCondition::Stunned.holds(&|_| true));
        assert!(!over_level(0).holds(&|_| true), "no hit is tested");
        // The mob's health and its blackboard (`Kneeling_Start`: at half its health, before
        // `Phase2`).
        let share = |compare, share| CageCondition::HealthShare { compare, share };
        assert!(share(ValueCompare::AtMost, HALF).holds_with(&mob));
        assert!(!share(ValueCompare::Below, HALF).holds_with(&mob));
        assert!(
            !share(ValueCompare::AtMost, HALF).holds(&|_| true),
            "no health test holds where the health is not known"
        );
        let fact = |key| {
            CageCondition::Fact(Condition {
                left: Param::of_key(key),
                op: CompareOp::Equal,
                right: Param::literal(Value::Bool(true)),
                auto_plan: false,
                allow_dynamic_scaling: false,
            })
        };
        assert!(fact(SET_KEY).holds_with(&mob));
        assert!(!fact(SET_KEY + 1).holds_with(&mob));
        assert!(CageCondition::FragmentPlaying(STAGGER_FRAGMENT).holds_with(&mob));
        assert!(
            !CageCondition::FragmentPlaying(BLOCK_TAG).holds_with(&mob),
            "another fragment plays not"
        );
        let held = |effect, test| CageCondition::StatusEffect(effect, test).holds_with(&mob);
        assert!(held(RESET_AI, None));
        assert!(held(RESET_AI, Some((ValueCompare::Equal, 3))));
        assert!(!held(RESET_AI, Some((ValueCompare::Equal, 2))));
        assert!(!held(ROOT, None) && CageCondition::StatusCategory(ROOT).holds_with(&mob));
        assert!(!CageCondition::StatusCategory(RESET_AI).holds_with(&mob));
        assert!(
            !CageCondition::Marker(DISABLE).holds(&|_| true),
            "no marker without a fragment"
        );
        let data = AiData {
            names: ["CAGE-Named", "Name", "block", "Block"]
                .map(str::to_owned)
                .to_vec(),
            ..AiData::default()
        };
        let cage = CageAction {
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length: FragmentLength::Seconds(1.0),
                windows: vec![ProcWindow {
                    kind: 0,
                    start_s: 0.2,
                    end_s: Some(0.6),
                    params: vec![(1, 2)],
                    shapes: Vec::new(),
                }],
                root_motion: None,
            }],
            ..gore()
        };
        let none = |_| false;
        assert!(
            data.sets_marker(&cage, &none, (0.3, 3), (0, 1)),
            "Block is block"
        );
        assert!(
            !data.sets_marker(&cage, &none, (0.7, 3), (0, 1)),
            "after its end"
        );
        // the looks of a tick can stand on both sides of a short marker
        let between = |span_s| data.sets_marker_between(&cage, &none, (span_s, 3), (0, 1));
        assert!(between([0.1, 0.7]));
        assert!(between([0.0, 0.2]) && between([0.5, 0.9]));
        assert!(!between([0.0, 0.1]) && !between([0.6, 0.9]));
    }

    #[test]
    fn an_action_starts_the_fragment_of_its_first_case_whose_hit_side_holds() {
        // `Reaction_Staggered`: `r_Stagger_F` for a hit from ahead, `r_Stagger_B` from behind.
        const FRONT_FRAGMENT: NameId = 20;
        const BACK_FRAGMENT: NameId = 21;
        const FRONT_S: f32 = 5.0;
        const BACK_S: f32 = 4.0;
        let side = |min_deg, max_deg| CageCondition::DamagedByAngle { min_deg, max_deg };
        let case = |sides, fragment, seconds| FragmentCase {
            condition: CageCondition::Any(sides),
            fragment,
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length: FragmentLength::Seconds(seconds),
                windows: Vec::new(),
                root_motion: None,
            }],
        };
        let stagger = CageAction {
            fragment_cases: vec![
                case(vec![side(0, 90), side(-90, 0)], FRONT_FRAGMENT, FRONT_S),
                case(vec![side(90, 180), side(-180, -90)], BACK_FRAGMENT, BACK_S),
            ],
            ..gore()
        };
        let hit_from = |angle: Option<f32>| {
            let (fragment, variants) = stagger.starting_fragment(&MobCage {
                has_tag: &|_| false,
                has_marker: &|_| false,
                effect_stacks: &|_| 0,
                has_category: &|_| false,
                plays_fragment: &|_| false,
                holds_test: &|_| false,
                hit: HitFacts::default(),
                health_share: None,
                holds_fact: &|_| false,
                hit_angle_deg: angle,
            });
            let length = CageAction::variant_of(variants, &|_| false).map(|v| v.length.clone());
            (fragment, length)
        };
        assert_eq!(
            hit_from(Some(30.0)),
            (FRONT_FRAGMENT, Some(FragmentLength::Seconds(FRONT_S)))
        );
        assert_eq!(hit_from(Some(-90.0)).0, FRONT_FRAGMENT, "the edge is ahead");
        assert_eq!(
            hit_from(Some(-150.0)),
            (BACK_FRAGMENT, Some(FragmentLength::Seconds(BACK_S)))
        );
        assert_eq!(
            hit_from(None).0,
            stagger.fragment,
            "no hit: its own fragment"
        );
    }

    fn gore() -> CageAction {
        CageAction {
            list: 0,
            action: 1,
            fragment: 1,
            completion: Some(Completion {
                default_offset_s: GORE_OFFSET_S,
                conditional: vec![(CageCondition::Tag(CHAIN_TAG), CHAINED_OFFSET_S)],
            }),
            tags: Vec::new(),
            triggers: Vec::new(),
            motion_multiplier: Some(1.0),
            facing: None,
            variants: vec![
                FragmentVariant {
                    tags: vec![ARMADILLO_TAG],
                    frag_tags: Vec::new(),
                    length: FragmentLength::Loops,
                    windows: Vec::new(),
                    root_motion: None,
                },
                FragmentVariant {
                    tags: Vec::new(),
                    frag_tags: Vec::new(),
                    length: FragmentLength::Seconds(GORE_FRAMES_S / GORE_SPEED),
                    windows: Vec::new(),
                    root_motion: None,
                },
            ],
            weapon_variants: Vec::new(),
            activation: None,
            deactivation: None,
            end_offset_s: None,
            own_move: false,
            gives_way: false,
            hit_move: false,
            death: None,
            revive: None,
            orders: Vec::new(),
            effects: Vec::new(),
            blocks: Vec::new(),
            regen_off: None,
            stamina_reset: None,
            grit_on: None,
            fragment_cases: Vec::new(),
        }
    }

    #[test]
    fn the_gore_is_done_its_offset_before_the_fragment_end() {
        let plain = gore()
            .done_after_s(&|_| false, NO_FACING_RAD)
            .expect("done");
        assert!((plain - (GORE_FRAMES_S / GORE_SPEED - GORE_OFFSET_S)).abs() < 1e-6);
        let chained = gore()
            .done_after_s(&|tag| tag == CHAIN_TAG, NO_FACING_RAD)
            .expect("done");
        assert!((chained - (GORE_FRAMES_S / GORE_SPEED - CHAINED_OFFSET_S)).abs() < 1e-6);
        assert_eq!(
            gore().done_after_s(&|tag| tag == ARMADILLO_TAG, NO_FACING_RAD),
            None,
            "loops"
        );
    }

    /// `Hop_Left` of `lion_attack.actionlist`: its own end comes 0.25 s before the time at which
    /// it tells the tree, and retail lions hop that long.
    #[test]
    fn a_move_is_over_at_its_own_end_when_that_comes_first() {
        const LATE_S: f32 = 0.8;
        let hop = |end_offset_s| CageAction {
            end_offset_s,
            ..gore()
        };
        let done = |end_offset_s| {
            hop(end_offset_s)
                .done_after_s(&|_| false, NO_FACING_RAD)
                .expect("done")
        };
        assert!((done(None) - done(Some(0.0))).abs() < f32::EPSILON);
        assert!(done(Some(LATE_S)) < done(None));
    }

    /// An action without a completion is done at its fragment's end (the undead berserker's
    /// `Berserker_Sword_Swing_Straight_Close`).
    #[test]
    fn an_action_without_a_completion_is_done_at_its_fragment_end() {
        let stab = CageAction {
            completion: None,
            ..gore()
        };
        let done = stab.done_after_s(&|_| false, NO_FACING_RAD).expect("done");
        assert!((done - GORE_FRAMES_S / GORE_SPEED).abs() < 1e-6, "{done}");
    }

    /// Of two options with the same tags, the one of known length plays (the undead berserker's
    /// `1H_Melee` `Alert_Turn`: Unknown, then 1 s).
    #[test]
    fn an_option_of_known_length_goes_before_one_of_unknown_length() {
        const TURN_S: f32 = 1.0;
        let option = |length| FragmentVariant {
            tags: Vec::new(),
            frag_tags: Vec::new(),
            length,
            windows: Vec::new(),
            root_motion: None,
        };
        let turn = CageAction {
            variants: vec![
                option(FragmentLength::Unknown),
                option(FragmentLength::Seconds(TURN_S)),
            ],
            ..gore()
        };
        assert_eq!(
            turn.variant(&|_| false).map(|variant| &variant.length),
            Some(&FragmentLength::Seconds(TURN_S))
        );
        let unknown = CageAction {
            variants: vec![option(FragmentLength::Unknown)],
            ..gore()
        };
        assert_eq!(
            unknown.done_after_s(&|_| false, NO_FACING_RAD),
            None,
            "no length, no end"
        );
    }

    /// A turn blend space plays the blend of its examples around the turn (the skeletons'
    /// `Alert_Turn`: an idle at 0, the 90 and 180 degree turns of each side).
    #[test]
    fn a_facing_blend_plays_the_blend_of_its_examples_around_the_turn() {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
        const IDLE_S: f32 = 2.5;
        const QUARTER_S: f32 = 1.5;
        const HALF_LEFT_S: f32 = 2.0;
        const HALF_RIGHT_S: f32 = 2.2;
        let example = |facing_rad, seconds| FacingLength {
            facing_rad,
            seconds,
        };
        let turn = CageAction {
            completion: None,
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length: FragmentLength::ByFacing(vec![
                    example(-PI, HALF_RIGHT_S),
                    example(-FRAC_PI_2, QUARTER_S),
                    example(NO_FACING_RAD, IDLE_S),
                    example(FRAC_PI_2, QUARTER_S),
                    example(PI, HALF_LEFT_S),
                ]),
                windows: Vec::new(),
                root_motion: None,
            }],
            ..gore()
        };
        let done = |facing_rad| turn.done_after_s(&|_| false, facing_rad).expect("done");
        assert!((done(NO_FACING_RAD) - IDLE_S).abs() < 1e-6);
        assert!((done(FRAC_PI_2) - QUARTER_S).abs() < 1e-6);
        assert!((done(FRAC_PI_4) - (IDLE_S + QUARTER_S) / 2.0).abs() < 1e-6);
        assert!((done(-3.0 * FRAC_PI_4) - (QUARTER_S + HALF_RIGHT_S) / 2.0).abs() < 1e-6);
        assert!((done(2.0 * PI) - HALF_LEFT_S).abs() < 1e-6, "past the last");
        assert!(
            (done(-2.0 * PI) - HALF_RIGHT_S).abs() < 1e-6,
            "before the first"
        );
    }

    #[test]
    fn conditions_hold_by_tags_only() {
        let has = |tag: NameId| tag == CHAIN_TAG;
        assert!(
            CageCondition::Any(vec![CageCondition::Other(0), CageCondition::Tag(CHAIN_TAG)])
                .holds(&has)
        );
        assert!(
            !CageCondition::All(vec![CageCondition::True, CageCondition::Marker(1)]).holds(&has)
        );
        assert!(CageCondition::Not(Box::new(CageCondition::Tag(ARMADILLO_TAG))).holds(&has));
    }

    #[test]
    fn a_creature_finds_its_archetype_grid_and_actions() {
        let gore_task = 1;
        let reaction = 2;
        let alias = 3;
        let data = AiData {
            names: vec![
                "slice".into(),
                "Gore_Task".into(),
                "Reaction".into(),
                "Reaction".into(),
            ],
            archetypes: vec![Archetype {
                slice: 0,
                trees: Vec::new(),
                config: vec![(0, Value::Float(70.0))],
                auto_evaluate: Vec::new(),
                auto_evaluation_s: None,
                ambient_vision: None,
                combat_vision: None,
                hearing: None,
                group_aggro_distance: None,
                group_aggro_cap: None,
                call_classes: Vec::new(),
                classes: Vec::new(),
                targeting_profile: None,
                aggro_delay_override_s: None,
                nav_configs: Vec::new(),
                max_slope_deg: None,
                swims: true,
                grid: Some(0),
                animation_database: None,
                damage_table: None,
                damage_table_id: None,
                weapon_item: None,
                default_tags: Vec::new(),
                nw_tags: Vec::new(),
                triggers: Vec::new(),
                initial_effects: Vec::new(),
                abilities: Vec::new(),
                grit_uses_stamina: false,
                large_status_effects_fx: false,
                out_of_reach: OutOfReach::NoWipe,
                beams: Vec::new(),
                launcher: None,
                own_launchers: Vec::new(),
            }],
            grids: vec![Grid {
                path: 0,
                animation_database: None,
                tasks: vec![(gore_task, 0)],
                actions: vec![(reaction, 0)],
                aliases: vec![(reaction, alias)],
            }],
            cage_actions: vec![gore()],
            creatures: vec![Creature {
                asset: [7; 16],
                archetype: 0,
            }],
            ..AiData::default()
        };
        let arch = data.creature(&[7; 16]).expect("creature");
        assert_eq!(data.archetype("slice"), Some(arch));
        assert!(data.creature(&[8; 16]).is_none());
        assert_eq!(
            data.cage_action(arch, gore_task),
            Some(&data.cage_actions[0])
        );
        assert_eq!(data.grids[0].named(reaction), Some(0));
        assert_eq!(data.grids[0].alias(reaction), Some(alias));
        assert_eq!(arch.config_value(0), Some(Value::Float(70.0)));
        assert_eq!(arch.nav_config(0), None);
    }

    #[test]
    fn the_file_round_trips() {
        /// A gore entry that moves its body 0.3 m forward over two 1/30 s steps.
        const STEP_MS: f32 = 1_000.0 / 30.0;
        const ROOT_OFFSETS: [[f32; 2]; 3] = [[0.0, 0.0], [0.0, 0.1], [0.05, 0.3]];
        let dir = tempfile::tempdir().expect("dir");
        let dir = dir.path();
        let mut moving = gore();
        moving.variants[1].root_motion = Some(AttackMotion {
            step_ms: STEP_MS,
            offsets: ROOT_OFFSETS.to_vec(),
            inherit_velocity: false,
            inherit_max_mps: None,
            decel_mps2: [0.0; 2],
        });
        let data = AiData {
            names: vec!["a".into(), "b".into()],
            keys: vec![1],
            cage_actions: vec![moving],
            grids: vec![Grid {
                path: 0,
                animation_database: None,
                tasks: vec![(1, 0)],
                actions: vec![(1, 0)],
                aliases: vec![(1, 0)],
            }],
            ..AiData::default()
        };
        let layout = ContentLayout::new(dir, "1");
        data.save(&layout).expect("save");
        assert_eq!(AiData::load(&layout).expect("load"), data);
        assert_eq!(data.key("b"), Some(0));
        assert_eq!(data.key_name(0), "b");
        let other = ContentLayout::new(dir, "2");
        std::fs::create_dir_all(other.file(AI_DATA).parent().expect("folder")).expect("dir");
        std::fs::copy(layout.file(AI_DATA), other.file(AI_DATA)).expect("copy");
        assert!(AiData::load(&other).is_err(), "other build");
    }

    /// `AI_Undead/Grenadier_Bomb`'s arc settings.
    const GRENADIER_ARC: ArcTrajectory = ArcTrajectory {
        lob_height_m: [0.0, 0.4],
        gravity_mps2: [10.0, 15.0],
        distance_m: [3.0, 4.0],
    };

    #[test]
    fn an_arc_grows_from_its_least_to_its_most_over_its_lerp_distances() {
        assert_eq!(GRENADIER_ARC.at(2.0), (0.0, 10.0));
        let (lob_m, gravity) = GRENADIER_ARC.at(3.5);
        assert!((lob_m - 0.2).abs() < 1e-6 && (gravity - 12.5).abs() < 1e-6);
        assert_eq!(GRENADIER_ARC.at(8.0), (0.4, 15.0));
        // `AI_Undead/Officer_Anchor`: 9.8 at every distance, lerp distances 0.
        let anchor = ArcTrajectory {
            lob_height_m: [0.0, 0.0],
            gravity_mps2: [9.8, 9.8],
            distance_m: [0.0, 0.0],
        };
        assert_eq!(anchor.at(5.0), (0.0, 9.8));
    }

    #[test]
    fn a_damage_row_index_is_its_place_in_its_table_and_a_slice_names_its_entity() {
        let data = AiData {
            names: [
                "FTUEDamageTableMiner",
                "Drowned_Miner_Bomb",
                "Drowned_Miner_Bomb_Explosion",
            ]
            .map(str::to_owned)
            .to_vec(),
            damage_table_rows: vec![DamageTableRows {
                table: 0,
                rows: vec![1, 2],
            }],
            projectile_entities: vec![ProjectileEntity {
                slice: 1,
                asset: [9; 16],
                projectile_component: 2,
                stuck_lifetime_s: 0.7,
                ownership_component: Some(1),
                impact: None,
                lands: None,
            }],
            ranged_attack_streams: vec![RangedAttackStream {
                profile: 0,
                attack: 1,
                index: 198,
                arc: Some(GRENADIER_ARC),
            }],
            ..AiData::default()
        };
        assert_eq!(
            data.damage_row_index("ftuedamagetableminer", "Drowned_Miner_Bomb"),
            Some(0)
        );
        assert_eq!(
            data.damage_row_index("FTUEDamageTableMiner", "drowned_miner_bomb_explosion"),
            Some(1)
        );
        assert_eq!(data.damage_row_index("FTUEDamageTableMiner", "Other"), None);
        assert_eq!(
            data.projectile_entity("Drowned_Miner_Bomb")
                .map(|entity| entity.asset),
            Some([9; 16])
        );
        assert!(data.projectile_entity("Other").is_none());
        assert_eq!(
            data.ranged_attack_stream("FTUEDamageTableMiner", "Drowned_Miner_Bomb")
                .map(|stream| stream.index),
            Some(198)
        );
    }
}
