// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Mannequin and CAGE files that number a creature's animations (creature-animation note,
//! 2026-09-18): the controller definitions (`*_controllerdefs.xml`: the fragments and scopes),
//! the tag definition (`*tags.xml`: the bits of the tag state) and the CAGE grid (`*.grid`: the
//! actions).
//!
//! A creature's replicated animation names a fragment by its index + 1 in `<FragmentDefs>`, an
//! action by its index + 1 among the grid's actions, and its tags as a 12-byte tag state.
//!
//! An animation database (`*.adb`, [`AnimDatabase`]) holds the fragments themselves: per fragment
//! name, one entry per tag set, each with procedural layers of timed clips (`CAGE-Damage`,
//! `Homing`, transitions, ...). An action list (`*.actionlist`, [`ActionList`]) names the fragment
//! of each action.

use std::collections::HashMap;

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

use crate::mannequin_motion::{BODY_MOTION_ELEMENTS, BodyMotion, body_motion};

mod compiled;

/// Bytes of a tag state (the client's bit assignment, `FUN_146d88770`, fills 12 bytes).
pub const TAG_STATE_LEN: usize = 12;
/// Bits in one byte of the tag state.
const BITS_PER_BYTE: u8 = 8;

const CONTROLLER_DEF: &str = "ControllerDef";
const TAGS_ELEMENT: &str = "Tags";
const FRAGMENT_DEFS: &str = "FragmentDefs";
const SCOPE_DEFS: &str = "ScopeDefs";
const SCOPES_ATTRIBUTE: &str = "scopes";
const OVERRIDE_ELEMENT: &str = "Override";
const OVERRIDE_TAGS_ATTRIBUTE: &str = "tags";
const SCOPE_TAGS_ATTRIBUTE: &str = "Tags";
/// The separator of the scopes of a fragment and of the tags of an override or a scope
/// (`UpperBody+Weapon`).
const DEF_SEPARATOR: char = '+';
const FILENAME_ATTRIBUTE: &str = "filename";
const TAG_DEFINITION: &str = "TagDefinition";
const GROUP_ELEMENT: &str = "Group";
const TAG_ELEMENT: &str = "Tag";
const NAME_ATTRIBUTE: &str = "name";
const ACTION_ELEMENT: &str = "Action";
const ACTION_NAME_ATTRIBUTE: &str = "ActionName";
const ALIAS_ATTRIBUTE: &str = "Alias";
const ACTION_LISTS_ELEMENT: &str = "ActionLists";
const IGNORED_BY_GRID_ATTRIBUTE: &str = "IsIgnoredByGrid";
const INPUT_REQUIREMENTS_ATTRIBUTE: &str = "InputRequirements";
const INPUT_BACK_TICKS_ATTRIBUTE: &str = "InputRequirementsBackTicks";
const ACTION_LIST_ELEMENT: &str = "ActionList";
const PATH_ATTRIBUTE: &str = "Path";
const FRAGMENT_LIST: &str = "FragmentList";
const FRAGMENT_ELEMENT: &str = "Fragment";
const FRAGMENT_TAGS_ATTRIBUTE: &str = "Tags";
const SUB_DATABASES: &str = "SubADBs";
const SUB_DATABASE: &str = "SubADB";
const SUB_DATABASE_FILE_ATTRIBUTE: &str = "File";
const FRAGMENT_FRAG_TAGS_ATTRIBUTE: &str = "FragTags";
const PROC_LAYER: &str = "ProcLayer";
const ANIM_LAYER: &str = "AnimLayer";
const ANIMATION_ELEMENT: &str = "Animation";
const START_TIME_ATTRIBUTE: &str = "StartTime";
const SPEED_ATTRIBUTE: &str = "speed";
const FLAGS_ATTRIBUTE: &str = "flags";
const WEIGHT_ATTRIBUTE: &str = "weight";
const LOOP_FLAG: &str = "Loop";
/// The speed and weight of an animation clip that does not write them.
const DEFAULT_SPEED: f64 = 1.0;
const DEFAULT_WEIGHT: f64 = 1.0;
const BLEND_ELEMENT: &str = "Blend";
const EXIT_TIME_ATTRIBUTE: &str = "ExitTime";
const PROCEDURAL_ELEMENT: &str = "Procedural";
const TYPE_ATTRIBUTE: &str = "type";
/// what parts the values of a parameter that is a list
pub const PARAM_LIST_SEPARATOR: &str = ",";
const PROCEDURAL_PARAMS: &str = "ProceduralParams";
const VALUE_ATTRIBUTE: &str = "value";
const ACTION_LIST_NAME_ATTRIBUTE: &str = "Name";
/// A free text note on an element; no test reads it.
const COMMENT_ATTRIBUTE: &str = "Comment";
const FRAGMENT_NAME_ATTRIBUTE: &str = "FragmentName";
const ACTION_PRIORITY_ATTRIBUTE: &str = "Priority";
const CONDITIONS_ELEMENT: &str = "Conditions";
const AND_ELEMENT: &str = "And";
/// A `<Group>` of tests: every one of them holds (Observed: the reaction table's `r_R0` rows wrap
/// their `Stagger_Resisted` test in one, `playerreactiontableharness.actionlist`; Inferred: a
/// group holds as an `And` does).
const TEST_GROUP_ELEMENT: &str = "Group";
const OR_ELEMENT: &str = "Or";
const NOT_ELEMENT: &str = "Not";
const TRUE_ELEMENT: &str = "True";
const TAG_TEST_ELEMENT: &str = "IfMannequinTag";
const TAG_NAME_ATTRIBUTE: &str = "TagName";
const MARKER_TEST_ELEMENT: &str = "IfMannequinMarker";
const MARKER_NAME_ATTRIBUTE: &str = "MarkerName";
const IF_THEN_ELSE_ELEMENT: &str = "IfThenElse";
const IF_CONDITION_ELEMENT: &str = "IfCondition";
const THEN_ACTIVITY_ELEMENT: &str = "ThenActivity";
const CAST_SPELL_ELEMENT: &str = "CastSpell";
/// The activity that runs a `TriggerEntityComponent` of the character's slice.
const TRIGGER_ENTITY_ELEMENT: &str = "TriggerEntity";
/// The activity that kills its character (`DeathAction`, read by `FUN_142ad8240`).
const DEATH_ELEMENT: &str = "Death";
const TRIGGER_OPTION_ATTRIBUTE: &str = "TriggerOption";
/// The `TriggerOption` that waits for the end of the action.
const ON_EXIT_VALUE: &str = "OnExit";
/// The activity that gives an order to those that its character called.
const ASSIGN_ORDER_ELEMENT: &str = "AIAssignOrder";
const ORDER_ATTRIBUTE: &str = "Order";
const DEATH_DELAY_ATTRIBUTE: &str = "DelayTime";
const CLEAR_CONTRIBUTORS_ATTRIBUTE: &str = "ClearContributors";
/// The activity that stands its character up from death's door (`ReviveFromDeathsDoor`, read by
/// `FUN_142b69c60`).
const REVIVE_ELEMENT: &str = "ReviveFromDeathsDoor";
/// The one delay the client reads: the `DelayTime` that 2 lists write is no field of it.
const REVIVE_DELAY_ATTRIBUTE: &str = "DelayTimeSeconds";
const REVIVE_HEALTH_ATTRIBUTE: &str = "HealthPercent";
/// The trigger name of its `<Default>`.
const TRIGGER_NAME_ATTRIBUTE: &str = "TriggerName";
const CAST_RAYCAST_ELEMENT: &str = "CastSpellRaycast";
const CAST_TARGETING_ELEMENT: &str = "CastSpellTargeting";
const CAST_CHANNEL_ELEMENT: &str = "ChannelSpell";
const ELSE_ACTIVITY_ELEMENT: &str = "ElseActivity";
const WEAPON_REQUIREMENTS_ATTRIBUTE: &str = "WeaponRequirements";
/// The separator of a grid list's weapon classes (`Musket+Blunderbuss`).
const WEAPON_CLASS_SEPARATOR: char = '+';
const INPUT_TEST_ELEMENT: &str = "IfInput";
const INPUT_NAME_ATTRIBUTE: &str = "InputName";
const EXTERNAL_TEST_ELEMENT: &str = "IfExternalCondition";
const ACTION_STATUS_TEST_ELEMENT: &str = "IfActionStatus";
const STATUS_ATTRIBUTE: &str = "Status";
/// `IfActionStatus Status` of a running action.
const INSTALLED_STATUS: &str = "Installed";
const FRAGMENT_PLAYING_TEST_ELEMENT: &str = "IfFragmentPlaying";
const FRAGMENT_DONE_TEST_ELEMENT: &str = "IfFragmentDone";
const USE_HOST_FRAGMENT_ATTRIBUTE: &str = "UseHostActionFragment";
const EXIT_OFFSET_ATTRIBUTE: &str = "ExitOffsetSeconds";
/// The offset of an `IfFragmentDone` that names no `ExitOffsetSeconds`, ms. Observed (client build
/// 25810808): the test's maker `FUN_142c120c0` sets its offset (`+0x28`) to 0.2 s; its loader
/// `FUN_142c19520` writes `ExitOffsetSeconds` over it only when the attribute is there; the test
/// (`0x142c17e30`) gives `+0x28` to `FUN_142a63d40` as the offset. Retail: `Nav_Stop` (no
/// attribute) goes on 200 ms before the end of its clip, `Unsheathe_UpperBody` (`"0"`) at it.
pub const DEFAULT_EXIT_OFFSET_MS: u32 = 200;
const ABILITY_ACTIVE_TEST_ELEMENT: &str = "IfAbilityActive";
const ITEM_IN_SLOT_TEST_ELEMENT: &str = "IfItemInSlot";
const SLOT_ALIAS_ATTRIBUTE: &str = "SlotToCheckAlias";
const TAG_IN_SLOT_TEST_ELEMENT: &str = "IfMannequinTagInItemSlot";
const CONFIG_VAR_TEST_ELEMENT: &str = "IfStackConfigVar";
/// The equipment test and its children: `<ActionConditionHasRequiredEquipment>` holds
/// `<RequiredItemClasses>` with one `<RequiredClass RequiredClass>` per item class (Observed:
/// `playeractions_ability_flail.actionlist`, `Slam_Upgrade_KiteShield_Stagger`).
const REQUIRED_EQUIPMENT_TEST_ELEMENT: &str = "HasRequiredEquipment";
/// The name [`Condition::test_element`] gives the compiled target lock test
/// ([`Condition::TargetLock`]); no action list element has it.
const TARGET_LOCK_TEST: &str = "TargetLock";
/// The class-name prefix of a test. The client knows each test class by its name and by its
/// name without this prefix, in any case (Observed: `FUN_142a543e0` keys each `ActionCondition`
/// class under both names, and its key `FUN_1412f49b0` is a CRC-32 of the name with `A`-`Z` made
/// lower case). So `ActionConditionIfTransmogOpen` is `IfTransmogOpen` and `ifInput` is
/// `IfInput`; the player lists write both forms (Observed: `playeractions_inventory`,
/// `playeractions_attack`).
const TEST_CLASS_PREFIX: &str = "ActionCondition";
/// The test elements the reader reads by kind ([`test_name`]).
const KNOWN_TEST_ELEMENTS: [&str; 25] = [
    AND_ELEMENT,
    TEST_GROUP_ELEMENT,
    OR_ELEMENT,
    NOT_ELEMENT,
    TRUE_ELEMENT,
    TAG_TEST_ELEMENT,
    MARKER_TEST_ELEMENT,
    INPUT_TEST_ELEMENT,
    EXTERNAL_TEST_ELEMENT,
    ACTION_STATUS_TEST_ELEMENT,
    FRAGMENT_PLAYING_TEST_ELEMENT,
    FRAGMENT_DONE_TEST_ELEMENT,
    ABILITY_MOVE_TEST_ELEMENT,
    COOLDOWN_TEST_ELEMENT,
    MOVE_SPEED_TEST_ELEMENT,
    ANALOG_TEST_ELEMENT,
    MANA_COST_TEST_ELEMENT,
    CHARGE_TEST_ELEMENT,
    STATUS_EFFECT_TEST_ELEMENT,
    DAMAGED_BY_ANGLE_TEST_ELEMENT,
    ABILITY_ACTIVE_TEST_ELEMENT,
    ITEM_IN_SLOT_TEST_ELEMENT,
    TAG_IN_SLOT_TEST_ELEMENT,
    CONFIG_VAR_TEST_ELEMENT,
    REQUIRED_EQUIPMENT_TEST_ELEMENT,
];

/// The name the client knows test element `name` by: without the class prefix
/// ([`TEST_CLASS_PREFIX`]), and as the reader writes a known test in any other case. Another
/// test keeps its own case: the player lists write each one in one case (Observed: a scan of
/// every element name of the player and AI lists).
fn test_name(name: &str) -> &str {
    let short = name
        .get(..TEST_CLASS_PREFIX.len())
        .filter(|head| head.eq_ignore_ascii_case(TEST_CLASS_PREFIX))
        .map_or(name, |_| &name[TEST_CLASS_PREFIX.len()..]);
    KNOWN_TEST_ELEMENTS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(short))
        .unwrap_or(short)
}
const REQUIRED_CLASS_ELEMENT: &str = "RequiredClass";
const REQUIRED_CLASS_ATTRIBUTE: &str = "RequiredClass";
const STACK_VAR_ATTRIBUTE: &str = "StackVar";
const CONDITION_NAME_ATTRIBUTE: &str = "ConditionName";
const ABILITY_MOVE_TEST_ELEMENT: &str = "IfActiveAbilityMoveName";
const ABILITY_NAME_ATTRIBUTE: &str = "AbilityName";
const BACK_TICKS_ATTRIBUTE: &str = "BackTicks";
const MANA_COST_TEST_ELEMENT: &str = "IfManaCost";
const COMPARISON_ATTRIBUTE: &str = "ComparisonType";
/// `<MoveSpeed Value Comparison|ComparisonType UseOutputVelocity>`: the character's move speed
/// test (`playeractions_nav`'s `Run_Speed` and `Sprint_Speed`).
const MOVE_SPEED_TEST_ELEMENT: &str = "MoveSpeed";
const SPEED_VALUE_ATTRIBUTE: &str = "Value";
/// The other spelling of the comparison attribute (`MoveSpeed` writes both).
const SHORT_COMPARISON_ATTRIBUTE: &str = "Comparison";
const OUTPUT_VELOCITY_ATTRIBUTE: &str = "UseOutputVelocity";
/// `<IfAnalogInput>`: the move stick test, or the four move keys read as one stick
/// (`playeractions_nav.actionlist`: `Nav`, `Nav_Stop`, the move direction tags).
const ANALOG_TEST_ELEMENT: &str = "IfAnalogInput";
/// An activity's (or a branch's) `ResetWhenReinstalled`: a reinstall of the running action ends
/// the activity and starts it again.
const RESET_ON_REINSTALL_ATTRIBUTE: &str = "ResetWhenReinstalled";
const ANALOG_INPUT_ATTRIBUTE: &str = "AnalogInput";
/// `AnalogInput="None"`: the test reads its four digital inputs as the stick. The lists name
/// only `None`, `LeftAnalog` and `Left Analog` (the fall list); Inferred: every value but `None`
/// reads the left stick.
const NO_ANALOG_VALUE: &str = "None";
const DIGITAL_FORWARD_ATTRIBUTE: &str = "DigitalForwardInput";
const DIGITAL_BACK_ATTRIBUTE: &str = "DigitalBackInput";
const DIGITAL_LEFT_ATTRIBUTE: &str = "DigitalLeftInput";
const DIGITAL_RIGHT_ATTRIBUTE: &str = "DigitalRightInput";
const MIN_MAGNITUDE_ATTRIBUTE: &str = "MinInputMagnitude";
const MAX_MAGNITUDE_ATTRIBUTE: &str = "MaxInputMagnitude";
const ANGLE_MATCH_ATTRIBUTE: &str = "RequireTargetAngleMatch";
const CHARACTER_RELATIVE_ATTRIBUTE: &str = "UseCharacterRelativeAngle";
const TARGET_ANGLE_ATTRIBUTE: &str = "TargetAngle";
const ANGLE_TOLERANCE_ATTRIBUTE: &str = "TargetAngleTolerance";
/// Hundredths in one: an `IfAnalogInput` keeps its magnitudes in hundredths.
const HUNDREDTHS_PER_UNIT: f64 = 100.0;
/// `MaxInputMagnitude` when a test has none: the full stick, in hundredths.
const FULL_MAGNITUDE_HUNDREDTHS: u32 = 100;
/// Degrees in a full turn.
const FULL_TURN_DEG: f32 = 360.0;
const GREATER_THAN: &str = "GreaterThan";
const GREATER_THAN_OR_EQUAL: &str = "GreaterThanOrEqual";
/// Hundredths of a metre a second in one metre a second.
const CENTI_PER_UNIT: f64 = 100.0;
const LESS_THAN: &str = "LessThan";
const LESS_THAN_OR_EQUAL: &str = "LessThanOrEqual";
const EQUAL: &str = "Equal";
/// `<IfChargeAmount ComparisonType ComparisonValue>`: the heart rune charge test.
const CHARGE_TEST_ELEMENT: &str = "IfChargeAmount";
const COMPARISON_VALUE_ATTRIBUTE: &str = "ComparisonValue";
/// `<ConsumeCharge><Default OnEnter="Take" ChargeToConsume>`: the action takes heart rune charge.
const CONSUME_CHARGE_ELEMENT: &str = "ConsumeCharge";
const CHARGE_TO_CONSUME_ATTRIBUTE: &str = "ChargeToConsume";
const TAKE_VALUE: &str = "Take";
/// `<ClearActiveAbilityMoveInput><Default AbilityName OnEnter OnExit>`: the action clears an
/// ability key press ([`MoveClear`]).
const CLEAR_MOVE_ELEMENT: &str = "ClearActiveAbilityMoveInput";
/// `<SetWeaponAccuracyBonus><Default StanceBonus MovementBonus>`: the weapon accuracy bonus of
/// the stance and the movement while the action runs ([`AccuracyActivity`]).
const WEAPON_ACCURACY_ELEMENT: &str = "SetWeaponAccuracyBonus";
const STANCE_BONUS_ATTRIBUTE: &str = "StanceBonus";
const MOVEMENT_BONUS_ATTRIBUTE: &str = "MovementBonus";
/// `<ClearMannequinTagGroup><Default TagGroupName OnEnter OnExit>`: the action clears every tag
/// of a Mannequin tag group ([`GroupClear`]).
const CLEAR_TAG_GROUP_ELEMENT: &str = "ClearMannequinTagGroup";
const TAG_GROUP_NAME_ATTRIBUTE: &str = "TagGroupName";
const CLEAR_VALUE: &str = "Clear";
const COST_ID_ATTRIBUTE: &str = "CostID";
const COOLDOWN_TEST_ELEMENT: &str = "IfCooldownTimer";
const ABILITY_ID_ATTRIBUTE: &str = "AbilityID";
const PERFORM_ABILITY_ELEMENT: &str = "PerformActiveAbility";
const SET_COOLDOWN_ELEMENT: &str = "SetCooldownTimer";
/// `SetCooldownTimer IndefiniteCooldown`: the cooldown it sets has no end.
const INDEFINITE_COOLDOWN_ATTRIBUTE: &str = "IndefiniteCooldown";
/// The `SetCooldownTimerOptions` name that sets no cooldown (`FUN_1400f6550`: `Enable` 0,
/// `NoEffect` 2).
const NO_EFFECT_VALUE: &str = "NoEffect";
/// Milliseconds in a second: a `SetCooldownTimer` time is in seconds.
const MS_PER_S: f32 = 1_000.0;
const MODIFY_STATUS_EFFECTS_ELEMENT: &str = "ModifyStatusEffects";
const APPLY_ON_ENTER_ELEMENT: &str = "EffectsToApplyOnEnter";
const REMOVE_ON_ENTER_ELEMENT: &str = "EffectsToRemoveOnEnter";
const APPLY_ON_EXIT_ELEMENT: &str = "EffectsToApplyOnExit";
const REMOVE_ON_EXIT_ELEMENT: &str = "EffectsToRemoveOnExit";
const ONLY_ONE_STACK_ATTRIBUTE: &str = "OnlyRemoveOneStack";
const ONLY_OWNED_ATTRIBUTE: &str = "OnlyRemoveOwnedStatusEffects";
const EFFECT_ID_ELEMENT: &str = "EffectId";
const EFFECT_ID_ATTRIBUTE: &str = "EffectId";
/// Milliseconds per second.
const MS_PER_SECOND: f64 = 1_000.0;
/// A row of a reaction table (`*.actionlist` `<Reactions>`), its power level and the fragment it
/// plays.
const REACTION_ROW_ELEMENT: &str = "ReactionTableData";
const POWER_LEVEL_ATTRIBUTE: &str = "PowerLevel";
const REACTION_ATTRIBUTE: &str = "Reaction";
const ALIGN_ATTRIBUTE: &str = "AlignToDirection";
const ALIGN_OFFSET_ATTRIBUTE: &str = "AlignOffsetAngle";
/// The power level of a row for every hit.
const ANY_POWER_LEVEL: &str = "*";
/// How deep named conditions may name others (a named condition that names itself stops there).
const MAX_EXTERNAL_DEPTH: usize = 8;

/// Whether the condition names `a` and `b` name one named condition: the engine keys the named
/// conditions by the CRC-32 of the lowercased name, so the case does not count (Observed, client
/// build 25810808: `FUN_1412f49b0` lowercases `A`-`Z` before the CRC; the table of named
/// conditions, `FUN_144834680`, and the clips' lookups use it; the fire staff's
/// `Passive_Firestaff_FireMage_DmgNoDmg_Inactive` names the list's `..._InActive`).
#[must_use]
pub fn same_condition_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}
const DEFAULT_ELEMENT: &str = "Default";
const SPELL_NAME_ATTRIBUTE: &str = "SpellName";
const STATUS_EFFECT_TEST_ELEMENT: &str = "IfHasStatusEffect";
/// The test of the side a hit came from (`baseai_stagger.actionlist`: `damaged_front`,
/// `damaged_back`).
const DAMAGED_BY_ANGLE_TEST_ELEMENT: &str = "IfDamagedByAngle";
const ANGLE_MIN_ATTRIBUTE: &str = "Min";
const ANGLE_MAX_ATTRIBUTE: &str = "Max";
/// The activity that plays another fragment in the action's place.
const CHANGE_FRAGMENT_ELEMENT: &str = "ChangeActionFragment";
const USE_DEFAULT_FRAGMENT_ATTRIBUTE: &str = "UseDefaultFragment";
const FALSE_VALUE: &str = "false";
const STATUS_EFFECT_ATTRIBUTE: &str = "StatusEffect";
/// `IfHasStatusEffect StatusEffectCategory`: an effect of the category (72 tests of the player
/// lists, build 25810808: `Stun`, `Frozen`, `Uninterruptible`, `Petrified`, `Sleep`, ...).
const STATUS_CATEGORY_ATTRIBUTE: &str = "StatusEffectCategory";
/// `IfHasStatusEffect StackSize ComparisonType`: the effect's stack count compares so.
const STACK_SIZE_ATTRIBUTE: &str = "StackSize";
/// `IfHasStatusEffect OnlyCheckOwnedStatusEffects`: only effects the character applied count.
const OWNED_EFFECTS_ATTRIBUTE: &str = "OnlyCheckOwnedStatusEffects";
/// `IfHasStatusEffect CheckForPredictedStatusEffects`.
const PREDICTED_EFFECTS_ATTRIBUTE: &str = "CheckForPredictedStatusEffects";
/// `IfInput BackTickCancelInput`: an input whose newer press cancels the back-tick search.
const BACK_TICK_CANCEL_ATTRIBUTE: &str = "BackTickCancelInput";
/// `IfInput IgnoreSlowdown`.
const IGNORE_SLOWDOWN_ATTRIBUTE: &str = "IgnoreSlowdown";
/// `IfActionStatus ActiveTime ActiveTimeComparisonType`, seconds (the lists write `0.1f`).
const ACTIVE_TIME_ATTRIBUTE: &str = "ActiveTime";
const ACTIVE_TIME_COMPARISON_ATTRIBUTE: &str = "ActiveTimeComparisonType";
/// `IfFragmentPlaying FragmentTime FragmentTimeComparisonType`, seconds.
const FRAGMENT_TIME_ATTRIBUTE: &str = "FragmentTime";
const FRAGMENT_TIME_COMPARISON_ATTRIBUTE: &str = "FragmentTimeComparisonType";
/// `IfItemInSlot RequireSlotValid RequireSlotActive`.
const REQUIRE_SLOT_VALID_ATTRIBUTE: &str = "RequireSlotValid";
const REQUIRE_SLOT_ACTIVE_ATTRIBUTE: &str = "RequireSlotActive";
/// `IfCooldownTimer IsInfinite`.
const INFINITE_COOLDOWN_ATTRIBUTE: &str = "IsInfinite";
/// `IfActiveAbilityMoveName NumTicksToHoldFor`.
const HOLD_TICKS_ATTRIBUTE: &str = "NumTicksToHoldFor";
/// `IfDamagedByAngle Tolerance`, degrees.
const ANGLE_TOLERANCE_TEST_ATTRIBUTE: &str = "Tolerance";
/// The float suffix some list values carry (`ActiveTime="0.1f"`).
const FLOAT_SUFFIX: char = 'f';
/// The names of `IAction::EStatus` (Observed: the client registers the enum in `FUN_142be7b50`:
/// value 0, whose name the dump shows only as a data reference and the lists write `None`, then
/// `Pending` 1, `Installed` 2, `Exiting` 3 and `Finished` 4).
const PENDING_STATUS: &str = "Pending";
const EXITING_STATUS: &str = "Exiting";
const FINISHED_STATUS: &str = "Finished";
const ACTIVATION_CONDITION_ELEMENT: &str = "ActivationCondition";
const DEACTIVATION_CONDITION_ELEMENT: &str = "DeactivationCondition";
const SET_TAG_ELEMENT: &str = "SetMannequinTag";
/// The state activities ([`StateCase`]) and their attributes.
const SOURCE_TAGS_ELEMENT: &str = "SetMannequinTagFromSource";
const TAG_SOURCE_ATTRIBUTE: &str = "TagSource";
const SOURCE_SLOT_ATTRIBUTE: &str = "SourceSlot";
const SHEATHE_ELEMENT: &str = "SheatheWeapon";
const SHEATHE_OPTION_ATTRIBUTE: &str = "SheatheOption";
const SHEATHE_VALUE: &str = "Sheathe";
const SLOT_TO_SHEATHE_ATTRIBUTE: &str = "SlotToSheathe";
const CLEAR_INPUT_ELEMENT: &str = "ClearInput";
const TOGGLE_INPUT_ELEMENT: &str = "SetToggleInput";
const TOGGLE_OFF_VALUE: &str = "ToggleOff";
const ACTIVE_WEAPON_ELEMENT: &str = "SetActiveWeapon";
const WEAPON_OPTION_ATTRIBUTE: &str = "WeaponOption";
/// `SetReactionFragment ReactionTablePath`: the action plays the reaction table's row for the hit.
const REACTION_FRAGMENT_ELEMENT: &str = "SetReactionFragment";
const REACTION_TABLE_PATH_ATTRIBUTE: &str = "ReactionTablePath";
/// `ClearDamaged`: an activity with no settings (no `<Default>`); the hit is gone.
const CLEAR_DAMAGED_ELEMENT: &str = "ClearDamaged";
/// `PlayerEmoteController`: an activity with no settings; its action plays the emote of the
/// input record ([`StateCase::EmoteController`]).
const EMOTE_CONTROLLER_ELEMENT: &str = "PlayerEmoteController";
/// `BlockEmotes`: an activity with no settings; no emote plays while it is on
/// ([`StateCase::BlockEmotes`]).
const BLOCK_EMOTES_ELEMENT: &str = "BlockEmotes";
/// The activities with no settings: each is its own single case.
const ENTRYLESS_ELEMENTS: [&str; 3] = [
    CLEAR_DAMAGED_ELEMENT,
    EMOTE_CONTROLLER_ELEMENT,
    BLOCK_EMOTES_ELEMENT,
];
/// `DisableInteractor` and `DisableInteractions`: both activities set the can-interact flag of
/// the character's interactor component (Observed: `NewWorld.exe` build 25810808, both classes'
/// enter and exit functions `FUN_142ae20c0` and `FUN_142ae2280` call its method 0x108,
/// `FUN_144917c90`, which writes the flag at `+0xb0` that `CanInteract` reads).
const INTERACTOR_ELEMENTS: [&str; 2] = ["DisableInteractor", "DisableInteractions"];
/// The `DisableInteractorOptions` value that clears the flag (Observed: value 0 in its enum
/// registration `FUN_142ada460`, at `0x142ada55a`).
const INTERACTOR_DISABLE_VALUE: &str = "Disable";
/// The `DisableInteractorOptions` value that sets the flag (value 1). `NoEffect` (value 2)
/// leaves it.
const INTERACTOR_ENABLE_VALUE: &str = "Enable";
const UNSET_VALUE: &str = "Unset";
/// `SetLoadedAmmo`: the shots loaded in the weapon in the hand are set
/// ([`StateCase::LoadedAmmo`]).
const LOADED_AMMO_ELEMENT: &str = "SetLoadedAmmo";
/// `AmmoCount` of a `SetLoadedAmmo` case: the shots it loads.
const AMMO_COUNT_ATTRIBUTE: &str = "AmmoCount";
/// `FullReload="true"` of a `SetLoadedAmmo` case: it loads the weapon full.
const FULL_RELOAD_ATTRIBUTE: &str = "FullReload";
/// The `DelayTimer` of a tag case: seconds before its `OnEnter` change (Observed in the mob
/// lists: `BlockBroken` unsets 8 s after its action starts, `damned_block.actionlist`).
const DELAY_ATTRIBUTE: &str = "DelayTimer";
/// The block activity of a mob action: `OnEnter` raises the block with the off-hand or main-hand
/// weapon, `OnExit` lowers it (Observed: `damned_block.actionlist`, `baseai_block.actionlist`).
const ACTIVATE_BLOCK_ELEMENT: &str = "ActivateBlock";
/// The values of an `ActivateBlock` that raise the block.
const BLOCK_RAISE_VALUES: [&str; 2] = ["ActivateOffHandWeapon", "ActivateMainHandWeapon"];
/// The value of an `ActivateBlock` that lowers it.
const BLOCK_LOWER_VALUE: &str = "Deactivate";
/// `DisableStaminaRegen`: `OnEnter="Disable"` stops the stamina regen until `OnExit="Enable"`.
const DISABLE_REGEN_ELEMENT: &str = "DisableStaminaRegen";
const REGEN_OFF_VALUE: &str = "Disable";
/// `ResetStamina`: `OnExit="Reset"` fills the stamina again.
const RESET_STAMINA_ELEMENT: &str = "ResetStamina";
const STAMINA_RESET_VALUE: &str = "Reset";
/// `ActivateGrit`: `OnEnter="Activate"` turns the character's grit on until `OnExit`.
const ACTIVATE_GRIT_ELEMENT: &str = "ActivateGrit";
const GRIT_ON_VALUE: &str = "Activate";
const ON_ENTER_ATTRIBUTE: &str = "OnEnter";
const ON_EXIT_ATTRIBUTE: &str = "OnExit";
const CASE_NAME_ATTRIBUTE: &str = "Name";
/// The `OnEnter` and `OnExit` values that set and unset a tag (the player lists spell unset two
/// ways: 1,171 `Unset`, 17 `UnSet`; every other value leaves the tag as it is).
const SET_VALUE: &str = "Set";
const UNSET_VALUES: [&str; 2] = ["Unset", "UnSet"];
const ACTIVITIES_ELEMENT: &str = "Activities";
const DRIVEN_MOTION_ELEMENT: &str = "AnimationDrivenMotion";
const CONDITIONAL_ELEMENT: &str = "Conditional";
const MOTION_MULTIPLIER_ATTRIBUTE: &str = "MotionMultiplier";
const DECEL_ATTRIBUTE: &str = "Decel";
const INHERIT_VELOCITY_ATTRIBUTE: &str = "InheritVelocity";
const INHERIT_MAX_SPEED_ATTRIBUTE: &str = "InheritVelocityMaxSpeed";
const TRUE_VALUE: &str = "true";
/// The separator of a vector attribute's parts (`Decel="9,9,9"`).
const VECTOR_SEPARATOR: char = ',';
/// The separator of a fragment's tags (`1H_Melee+Sword`).
const TAG_SEPARATOR: char = '+';

/// A Mannequin or CAGE file that cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum MannequinError {
    /// The XML is not well formed.
    #[error("mannequin XML: {0}")]
    Xml(#[from] quick_xml::Error),
    /// An attribute cannot be read.
    #[error("mannequin XML attribute: {0}")]
    Attribute(#[from] quick_xml::events::attributes::AttrError),
    /// The root or a needed element is missing.
    #[error("mannequin XML has no <{0}>")]
    Missing(&'static str),
    /// A needed attribute is missing.
    #[error("mannequin XML <{element}> has no {attribute}")]
    MissingAttribute {
        /// The element.
        element: &'static str,
        /// The attribute.
        attribute: &'static str,
    },
    /// A tag definition needs more bits than a tag state holds.
    #[error("tag definition needs more than {TAG_STATE_LEN} bytes")]
    TooManyTags,
    /// A grid names an action list (pak path) that is not given.
    #[error("grid action list {0} is missing")]
    MissingActionList(String),
}

/// One element of a small XML file: its name, attributes and child elements in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// The element name.
    pub name: String,
    /// The attributes, name and value, in file order.
    pub attributes: Vec<(String, String)>,
    /// The child elements, in file order.
    pub children: Vec<Node>,
}

impl Node {
    /// The value of attribute `key`; `None` when the element has none.
    pub fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    /// The value of attribute `key` in any case; `None` when the element has none. The action
    /// lists name some conditions `name` and most `Name` (the flail's `CanAttack_Flail_Slam`,
    /// build 25810808), and the client finds both: it chains the flail's abilities on them.
    pub fn attribute_any_case(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }

    /// The first child element `name`.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError::Missing`] when it has none.
    pub fn child(&self, name: &'static str) -> Result<&Self, MannequinError> {
        self.children
            .iter()
            .find(|child| child.name == name)
            .ok_or(MannequinError::Missing(name))
    }

    /// Every element below it with name `name`, in document order.
    pub fn descendants<'a>(&'a self, name: &'a str, found: &mut Vec<&'a Self>) {
        for child in &self.children {
            if child.name == name {
                found.push(child);
            }
            child.descendants(name, found);
        }
    }
}

fn node_of(start: &BytesStart<'_>) -> Result<Node, MannequinError> {
    let attributes = start
        .attributes()
        .map(|attribute| {
            let attribute = attribute?;
            let key = attribute.key.as_ref().to_owned();
            let value = attribute.normalized_value(XmlVersion::Implicit1_0)?;
            Ok((key, value.into_owned()))
        })
        .collect::<Result<Vec<_>, MannequinError>>()?;
    Ok(Node {
        name: start.name().as_ref().to_owned(),
        attributes,
        children: Vec::new(),
    })
}

/// The root element of `text`, with its element tree (text and comments are left out).
///
/// # Errors
///
/// Returns [`MannequinError`] when the XML is not well formed or has no root element.
pub fn parse_tree(text: &str) -> Result<Node, MannequinError> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut stack: Vec<Node> = vec![Node::default()];
    loop {
        match reader.read_event()? {
            Event::Start(start) => stack.push(node_of(&start)?),
            Event::Empty(start) => {
                let node = node_of(&start)?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::End(_) => {
                let Some(node) = stack.pop() else {
                    break;
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    stack
        .pop()
        .and_then(|document| document.children.into_iter().next())
        .ok_or(MannequinError::Missing("root"))
}

/// The root element of a character's animation list file (`.chrparams`).
const PARAMS_ROOT: &str = "Params";
/// The list of a `.chrparams` file.
const ANIMATION_LIST: &str = "AnimationList";
/// One entry of an animation list.
const ANIMATION_ENTRY: &str = "Animation";
const ENTRY_NAME: &str = "name";
const ENTRY_PATH: &str = "path";
/// The entry name that makes the folder of the wildcard entries after it.
const FOLDER_ENTRY: &str = "#filepath";
/// The element of a `.chrparams` file with the character's directional poses, and the word of a
/// pose's name in one of its entries.
const DIRECTIONAL_BLENDS: &str = "DirectionalBlends";
const POSE_TOKEN: &str = "AnimToken";
/// The entry name that takes in another animation list.
const INCLUDE_ENTRY: &str = "$Include";

/// One entry of a character's animation list that says where its clips are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnimationSource {
    /// `$Include`: the entries of another `.chrparams` file, at this place in the list.
    Include(String),
    /// `#filepath`: a folder whose clips the wildcard entries after it take in.
    Folder(String),
}

/// A character's animation list (`<AnimationList>` of its `.chrparams` file): where the
/// animation names of its databases find their clips. Observed (build 25810808): the player's
/// `player_male.chrparams` takes in `player_shared.chrparams` first, whose first folder is
/// `animations/Gameplay/Character/Npc/SuperNatural/Archetypes` (the clips of the heart rune's
/// beast form, `archetype_beast_combat_taunt_01`), then the player's own weapon folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnimationList {
    /// Its `$Include` and `#filepath` entries, in file order; the other entries (wildcards,
    /// event databases) are left out.
    pub sources: Vec<AnimationSource>,
    /// The words that make a clip of the character an aim or look pose when its name has one
    /// (`<DirectionalBlends>`: `aim_poses` and `Look_Poses` for the player), in file order.
    pub pose_tokens: Vec<String>,
}

impl AnimationList {
    /// Reads a `.chrparams` file.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML is not well formed or is not a `<Params>` file.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        if root.name != PARAMS_ROOT {
            return Err(MannequinError::Missing(PARAMS_ROOT));
        }
        let sources = root
            .children
            .iter()
            .filter(|list| list.name == ANIMATION_LIST)
            .flat_map(|list| &list.children)
            .filter(|entry| entry.name == ANIMATION_ENTRY)
            .filter_map(|entry| {
                let path = entry.attribute(ENTRY_PATH)?.to_owned();
                match entry.attribute(ENTRY_NAME)? {
                    INCLUDE_ENTRY => Some(AnimationSource::Include(path)),
                    FOLDER_ENTRY => Some(AnimationSource::Folder(path)),
                    _ => None,
                }
            })
            .collect();
        let mut pose_tokens = Vec::new();
        let mut nodes: Vec<&Node> = root.children.iter().rev().collect();
        while let Some(node) = nodes.pop() {
            if node.name == DIRECTIONAL_BLENDS {
                pose_tokens.extend(
                    node.children
                        .iter()
                        .filter_map(|entry| entry.attribute(POSE_TOKEN))
                        .map(str::to_owned),
                );
            }
            nodes.extend(node.children.iter().rev());
        }
        Ok(Self {
            sources,
            pose_tokens,
        })
    }
}

/// A creature's Mannequin controller definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerDef {
    /// The tag definition file (`<Tags filename>`), as written (any case).
    pub tags_file: String,
    /// The fragment names, in `<FragmentDefs>` order: fragment `n` is at `n - 1`.
    pub fragments: Vec<String>,
    /// The scope names, in `<ScopeDefs>` order: a scope's bit in `scopeData` is its index.
    pub scopes: Vec<String>,
    /// The scopes each fragment plays on, in `<FragmentDefs>` order.
    pub fragment_scopes: Vec<FragmentScopes>,
    /// The own tags of each scope (`Tags`), in `<ScopeDefs>` order ([`ControllerDef::scope_tags`]).
    scope_tags: Vec<Vec<String>>,
}

/// The scopes one fragment plays on (`<Name scopes="FullBody"><Override tags="MagicStaff+Heal"
/// scopes="UpperBody+Weapon"/></Name>`). A fragment that starts on a scope takes it from the
/// fragment that played there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FragmentScopes {
    /// The fragment's name.
    pub name: String,
    /// Its scopes without an override.
    pub scopes: Vec<String>,
    /// Its overrides, in file order: the tags that pick one, and its scopes.
    pub overrides: Vec<(Vec<String>, Vec<String>)>,
}

impl FragmentScopes {
    /// Its scopes for the tag state `tags` (any case): those of the first override whose every
    /// tag is in `tags`, else its own.
    pub fn for_tags(&self, tags: &[&str]) -> &[String] {
        let has = |tag: &String| tags.iter().any(|own| own.eq_ignore_ascii_case(tag));
        self.overrides
            .iter()
            .find(|(wanted, _)| wanted.iter().all(has))
            .map_or(&self.scopes, |(_, scopes)| scopes)
    }
}

impl ControllerDef {
    /// Reads `*_controllerdefs.xml`.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML or a needed element is missing.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        if root.name != CONTROLLER_DEF {
            return Err(MannequinError::Missing(CONTROLLER_DEF));
        }
        let tags_file = root
            .child(TAGS_ELEMENT)?
            .attribute(FILENAME_ATTRIBUTE)
            .ok_or(MannequinError::MissingAttribute {
                element: TAGS_ELEMENT,
                attribute: FILENAME_ATTRIBUTE,
            })?
            .to_owned();
        let names = |element| -> Result<Vec<String>, MannequinError> {
            Ok(root
                .child(element)?
                .children
                .iter()
                .map(|child| child.name.clone())
                .collect())
        };
        let parts = |node: &Node, key: &str| -> Vec<String> {
            node.attribute(key)
                .into_iter()
                .flat_map(|text| text.split(DEF_SEPARATOR))
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let fragment_scopes = root
            .child(FRAGMENT_DEFS)?
            .children
            .iter()
            .map(|fragment| FragmentScopes {
                name: fragment.name.clone(),
                scopes: parts(fragment, SCOPES_ATTRIBUTE),
                overrides: fragment
                    .children
                    .iter()
                    .filter(|child| child.name == OVERRIDE_ELEMENT)
                    .map(|child| {
                        (
                            parts(child, OVERRIDE_TAGS_ATTRIBUTE),
                            parts(child, SCOPES_ATTRIBUTE),
                        )
                    })
                    .collect(),
            })
            .collect();
        let scope_tags = root
            .child(SCOPE_DEFS)?
            .children
            .iter()
            .map(|scope| parts(scope, SCOPE_TAGS_ATTRIBUTE))
            .collect();
        Ok(Self {
            tags_file,
            fragments: names(FRAGMENT_DEFS)?,
            scopes: names(SCOPE_DEFS)?,
            fragment_scopes,
            scope_tags,
        })
    }

    /// The own tags of scope `scope` (`<ScopeDefs><Offhand layer="8" Tags="Offhand"/>`): the
    /// scope adds them to the tag state when it looks up a fragment's entry, for itself only;
    /// empty for a scope without tags or one the definitions do not name. Observed (research
    /// notes `2026-12-01-server-led-movement-rules.md`, sections 21 and 22): with this rule the
    /// player databases give the sequence the client played for 22 of 22 fragments in the
    /// client traces of 2026-12-02; with `Offhand` in the state itself, every scope would take
    /// the shield entry.
    pub fn scope_tags(&self, scope: &str) -> &[String] {
        self.scopes
            .iter()
            .position(|own| own == scope)
            .and_then(|index| self.scope_tags.get(index))
            .map_or(&[], Vec::as_slice)
    }

    /// The scopes fragment `fragment` (any case) plays on for the tag state `tags`; empty for a
    /// fragment the definitions do not name.
    pub fn scopes_of(&self, fragment: &str, tags: &[&str]) -> &[String] {
        self.fragment_scopes
            .iter()
            .find(|own| own.name.eq_ignore_ascii_case(fragment))
            .map_or(&[], |own| own.for_tags(tags))
    }
}

/// Where one tag's value goes in the tag state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagBits {
    /// The byte of the tag state.
    pub byte: u8,
    /// The first bit of its group (or of the tag) in that byte.
    pub shift: u8,
    /// The tag's value in its group: its index + 1 (1 for a tag without a group).
    pub value: u8,
}

/// A Mannequin tag definition: the bits of each tag. The tags of a group (`<Group name>`) share
/// the bits of one value in the tag state, so at most one of them is on at a time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagDefinition {
    tags: HashMap<String, TagBits>,
    /// Every tag, in file order (a group's tags where the group stands).
    file_order: Vec<String>,
}

impl TagDefinition {
    /// Reads `*tags.xml` and gives each tag its bits as the client does (`FUN_146d88770`, after
    /// the load in `FUN_146e4a9a0`): byte by byte, first every group not yet placed that still
    /// fits in the byte, in file order (a group of `n` tags takes the bits of the number `n`,
    /// its tags the values 1 to `n`), then single tags in the bits left, in file order.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML or `<Tags>` is missing, or the tags need more
    /// than [`TAG_STATE_LEN`] bytes.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        if root.name != TAG_DEFINITION {
            return Err(MannequinError::Missing(TAG_DEFINITION));
        }
        let entries = &root.child(TAGS_ELEMENT)?.children;
        let name_of = |node: &Node| node.attribute(NAME_ATTRIBUTE).map(str::to_owned);
        let groups: Vec<Vec<String>> = entries
            .iter()
            .filter(|node| node.name == GROUP_ELEMENT)
            .map(|group| group.children.iter().filter_map(name_of).collect())
            .collect();
        let singles: Vec<String> = entries
            .iter()
            .filter(|node| node.name == TAG_ELEMENT)
            .filter_map(name_of)
            .collect();
        let file_order: Vec<String> = entries
            .iter()
            .flat_map(|node| std::iter::once(node).chain(node.children.iter()))
            .filter(|node| node.name == TAG_ELEMENT)
            .filter_map(name_of)
            .collect();
        let mut tags = HashMap::new();
        let mut groups_left = groups;
        let mut singles_left = singles.iter();
        let mut byte: u8 = 0;
        while !groups_left.is_empty() || singles_left.len() > 0 {
            if usize::from(byte) >= TAG_STATE_LEN {
                return Err(MannequinError::TooManyTags);
            }
            let mut used: u8 = 0;
            groups_left.retain(|group| {
                // A group of `n` tags holds the values 1 to `n`: the bits of `n`.
                let width =
                    u8::try_from(usize::BITS - group.len().leading_zeros()).unwrap_or(u8::MAX);
                if used + width > BITS_PER_BYTE {
                    return true;
                }
                for (index, name) in group.iter().enumerate() {
                    let value = u8::try_from(index + 1).unwrap_or(u8::MAX);
                    tags.insert(
                        name.clone(),
                        TagBits {
                            byte,
                            shift: used,
                            value,
                        },
                    );
                }
                used += width;
                false
            });
            while used < BITS_PER_BYTE {
                let Some(name) = singles_left.next() else {
                    break;
                };
                tags.insert(
                    name.clone(),
                    TagBits {
                        byte,
                        shift: used,
                        value: 1,
                    },
                );
                used += 1;
            }
            byte += 1;
        }
        Ok(Self { tags, file_order })
    }

    /// Every tag, in file order: a group's tags where the group stands.
    pub fn file_order(&self) -> &[String] {
        &self.file_order
    }

    /// Every tag with its bits.
    pub fn iter(&self) -> impl Iterator<Item = (&String, TagBits)> {
        self.tags.iter().map(|(name, bits)| (name, *bits))
    }

    /// Whether the definition has tag `name`.
    pub fn has(&self, name: &str) -> bool {
        self.tags.contains_key(name)
    }

    /// The tag state that sets `names`; a name the definition does not have sets nothing.
    pub fn state<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> [u8; TAG_STATE_LEN] {
        let mut state = [0; TAG_STATE_LEN];
        for bits in names.into_iter().filter_map(|name| self.tags.get(name)) {
            state[usize::from(bits.byte)] |= bits.value << bits.shift;
        }
        state
    }

    /// whether tag `name` (any case) is on in `state`
    pub fn is_on(&self, state: &[u8; TAG_STATE_LEN], name: &str) -> bool {
        let Some(bits) = self
            .tags
            .iter()
            .find(|(own, _)| own.eq_ignore_ascii_case(name))
            .map(|(_, bits)| *bits)
        else {
            return false;
        };
        // the bits of its group: those of the greatest value there
        let greatest = self
            .tags
            .values()
            .filter(|own| (own.byte, own.shift) == (bits.byte, bits.shift))
            .map(|own| own.value)
            .fold(bits.value, u8::max);
        let mask = u8::MAX >> greatest.leading_zeros();
        (state[usize::from(bits.byte)] >> bits.shift) & mask == bits.value
    }
}

impl FromIterator<(String, TagBits)> for TagDefinition {
    /// The definition of tags whose bits were given before (a stored table).
    fn from_iter<T: IntoIterator<Item = (String, TagBits)>>(tags: T) -> Self {
        Self {
            tags: tags.into_iter().collect(),
            file_order: Vec::new(),
        }
    }
}

/// A creature's CAGE grid: its actions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CageGrid {
    /// The action names, in the client's order: action `n` is at `n - 1`.
    pub actions: Vec<String>,
}

/// One action of a grid action list's `<AliasMap>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GridAction {
    /// `ActionName`: the name of an action of the list.
    pub name: String,
    /// `Alias`; `None` when the entry has none (retail: the swarmer's `Equip`).
    pub alias: Option<String>,
    /// `IsIgnoredByGrid`: the grid's transition rules do not hold the action back.
    pub ignored_by_grid: bool,
    /// `InputRequirements`, split at `+`: the inputs that must be on for it to start.
    pub input_requirements: Vec<String>,
    /// `InputRequirementsBackTicks`: the frames back a required input may have come.
    pub input_back_ticks: Option<u32>,
}

/// One `<ActionList>` of a grid's `<ActionLists>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridList {
    /// `Path`, as the grid writes it.
    pub path: String,
    /// Its `<AliasMap>` entries, in file order.
    pub aliased: Vec<GridAction>,
    /// `WeaponRequirements`, split at `+`: the list is on while the weapon in hand has one of
    /// these item classes (player grid: `LifeStaff`, `Musket+Blunderbuss`); empty when the
    /// list has none.
    pub weapon_classes: Vec<String>,
}

impl GridList {
    /// Its path as the paks name it, [`pak_path`].
    pub fn pak_path(&self) -> String {
        pak_path(&self.path)
    }

    /// Whether its `<AliasMap>` names action `name`, in the same case. `FUN_142a4f6c0` compares
    /// without case (`_stricmp`), but only to check the file. Inferred (retail captures): the
    /// numbering compares with case, since `cryptkeeper.grid` writes 5 names `Gravedigger_*`
    /// where its list has `GraveDigger_*`, and retail's numbers do not count them. No other grid
    /// of build 25810808 writes a name in another case than its list.
    pub fn names(&self, name: &str) -> bool {
        self.aliased.iter().any(|action| action.name == name)
    }

    /// Whether the creature may play action `name`: its `<AliasMap>` names it in any case, as
    /// `FUN_142a4f6c0` compares. Observed (retail): the cryptkeepers played
    /// `GraveDigger_WalkBackFar` 29 times, which their grid writes `Gravedigger_WalkBackFar`.
    pub fn plays(&self, name: &str) -> bool {
        self.aliased
            .iter()
            .any(|action| action.name.eq_ignore_ascii_case(name))
    }
}

/// The names of `list`, split at `separator`, trimmed, the empty ones left out.
fn split_names(list: &str, separator: char) -> Vec<String> {
    list.split(separator)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `path` as the paks name it: lower case with forward slashes (some grids write backslashes,
/// for example `SharedAssets\SpringboardEntitites\Characters\BaseAI\CAGE\BaseAI_Stun.actionlist`).
pub fn pak_path(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

impl CageGrid {
    /// The action lists of `*.grid`, in file order: the `<ActionList>`s of its `<ActionLists>`
    /// (the `<ReactionTables>` lists name no actions). `legionsignifer.grid` writes two of its
    /// entries `Actionname`, and retail's numbers count both (Observed, retail captures).
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML is not well formed.
    pub fn lists(text: &str) -> Result<Vec<GridList>, MannequinError> {
        let root = parse_tree(text)?;
        Ok(root
            .children
            .iter()
            .filter(|child| child.name == ACTION_LISTS_ELEMENT)
            .flat_map(|lists| &lists.children)
            .filter(|list| list.name == ACTION_LIST_ELEMENT)
            .filter_map(|list| {
                let mut aliased = Vec::new();
                list.descendants(ACTION_ELEMENT, &mut aliased);
                Some(GridList {
                    path: list.attribute(PATH_ATTRIBUTE)?.to_owned(),
                    weapon_classes: list
                        .attribute(WEAPON_REQUIREMENTS_ATTRIBUTE)
                        .map(|classes| {
                            classes
                                .split(WEAPON_CLASS_SEPARATOR)
                                .map(str::trim)
                                .filter(|class| !class.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    aliased: aliased
                        .into_iter()
                        .filter_map(|action| {
                            Some(GridAction {
                                name: action.attribute_any_case(ACTION_NAME_ATTRIBUTE)?.to_owned(),
                                alias: action.attribute(ALIAS_ATTRIBUTE).map(str::to_owned),
                                ignored_by_grid: action
                                    .attribute(IGNORED_BY_GRID_ATTRIBUTE)
                                    .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
                                input_requirements: action
                                    .attribute(INPUT_REQUIREMENTS_ATTRIBUTE)
                                    .map(|inputs| split_names(inputs, WEAPON_CLASS_SEPARATOR))
                                    .unwrap_or_default(),
                                input_back_ticks: action
                                    .attribute(INPUT_BACK_TICKS_ATTRIBUTE)
                                    .and_then(|ticks| ticks.parse().ok()),
                            })
                        })
                        .collect(),
                })
            })
            .collect())
    }

    /// Numbers the actions of the grid `lists`: list by list in grid order, the actions of the
    /// list file (`list_of`, by [`GridList::pak_path`]) in the file's order, each one that the
    /// grid's `<AliasMap>` names, with or without an `Alias`. The `<AliasMap>`'s own order does
    /// not count.
    ///
    /// Observed (retail capture `newchar-retail-2026-09-18`): with this numbering every
    /// full-body scope entry of the 13 creatures in it (boars, tutorial sailors, miner,
    /// legionnaire, signifier, swarmer, risen, Thorpe, beach first mate) names an action that
    /// plays the entry's fragment; numbered in the `<AliasMap>`'s order, Thorpe's attacks are 1
    /// to 2 lower than retail (`Thorpe_Combat.actionlist` has `Invasion_Special` second, its
    /// grid names it last) and the swarmer counts `Equip` (no `Alias`) where retail does.
    /// Inferred (client `FUN_142a4f6c0`): the client keeps an `<AliasMap>` as a tree keyed by
    /// name and finds each entry in the list's action array, so the array (file order) holds
    /// the numbers.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError::MissingActionList`] when `list_of` has no list of the grid:
    /// the numbers after it are then Unknown.
    pub fn number<'a>(
        lists: &[GridList],
        list_of: impl Fn(&str) -> Option<&'a ActionList>,
    ) -> Result<Self, MannequinError> {
        let mut actions = Vec::new();
        for list in lists {
            let path = list.pak_path();
            let file = list_of(&path).ok_or(MannequinError::MissingActionList(path))?;
            actions.extend(
                file.actions
                    .iter()
                    .filter(|action| list.names(&action.name))
                    .map(|action| action.name.clone()),
            );
        }
        Ok(Self { actions })
    }
}

/// One clip of a procedural layer: its type, when it starts and ends (seconds after the fragment
/// starts) and its parameters. A clip lasts until the next clip of its layer starts (an empty
/// clip of type `""` ends the one before it); the last clip of a layer lasts to the fragment's
/// end, `end_s` `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcClip {
    /// The clip type (`CAGE-Damage`, `Homing`, `CAGE-TransitionInstant`, ...).
    pub kind: String,
    /// Its start: the sum of the layer's blend exit times up to it.
    pub start_s: f64,
    /// Its end: the next clip's start; `None` for the last clip of its layer.
    pub end_s: Option<f64>,
    /// Its `<ProceduralParams>`, element name and `value`, in file order.
    pub params: Vec<(String, String)>,
    /// The index of its layer among the fragment's procedural layers.
    pub layer: usize,
}

/// One clip of an animation layer: the animation it plays from when, at which point of the
/// animation and how fast. A clip plays until the next clip of its layer starts (an empty
/// `<Animation name="">` ends the one before it), else to the animation's end.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimClip {
    /// The animation name (`grtswrd_prim_c1`).
    pub name: String,
    /// When it starts: the sum of the layer's blend exit times up to it, seconds after the
    /// fragment starts.
    pub start_s: f64,
    /// The blend's `StartTime`: how much of its play it leaves out at its start, seconds at its own
    /// speed ([`Self::anim_start_s`]).
    pub start_time_s: f64,
    /// How fast it plays (`speed`, 1 when not written).
    pub speed: f64,
    /// Whether it loops (`flags` has `Loop`).
    pub looped: bool,
    /// Its weight (`weight`, 1 when not written); a clip of weight 0 shows nothing.
    pub weight: f64,
    /// When the next clip of its layer starts; `None` for the last.
    pub end_s: Option<f64>,
    /// Whether it starts when the clip before it in its layer ends: its blend's `ExitTime` is
    /// negative (Observed: `-1` in 3,052 chained clips of the 88 game databases read, for
    /// example the knockdown `r_R4_F`, `unarmed_r4_f` then `unarmed_prn_idle_to_idle`). Its
    /// `start_s` is that end only once [`Fragment::time_chained_clips`] had the length of the
    /// clip before; until then it is the start of the clip before. A first clip with a negative
    /// exit time is not chained: it starts with the fragment (Inferred: the exit time then waits
    /// for the fragment before, which is not part of this fragment's own time line); nor is one
    /// after an empty clip, which ends at once.
    pub after_previous: bool,
    /// The empty clip after it starts when it ends (that clip's blend has a negative
    /// `ExitTime`): it plays to its animation's end, and the later clips of its layer count
    /// their exit times from that end (Observed: 1,728 such empty clips in the game databases,
    /// for example the damned axe's `Attack_Primary_Close` `mc_melee2h_damned_swipel_stepf`;
    /// three of them are followed by a named clip, in `npc_damned_anims.adb`,
    /// `npc_damned_rse_anims.adb` and `npc_upyr_thrall_anims.adb`). Its `end_s` is that end only
    /// once [`Fragment::time_chained_clips`] had its length; until then it is `None`.
    pub chained_end: bool,
}

impl AnimClip {
    /// The point of the animation it starts at, seconds: its `StartTime` times its speed, and its
    /// `StartTime` for a clip that stands still (Observed: client build 25810808 `FUN_146da8960`).
    pub fn anim_start_s(&self) -> f64 {
        if self.speed == 0.0 {
            self.start_time_s
        } else {
            self.start_time_s * self.speed
        }
    }

    /// Where it ends when it plays its animation of `length_s` seconds to the end: its start
    /// plus the whole animation at its speed, less its `StartTime`, in f32 as the game times
    /// clips (Observed: client build 25810808 `FUN_146d86ce0`, where a clip that stands still has
    /// no length; and: the elk's `POI_Graze` of three chained clips, 0.6 + 9.366667 +
    /// 1.1 s in f32, is 11.066668 s, the database's own `ExitTime` after it and past tick 332,
    /// where 111 retail plays of the reindeer and 4 of the spring stag stopped (none at 331;
    /// `11-elysian-wilds-8330a50b70ad5744/09a_m2_findoakes-...` 354.229 s the first); the f64 sum,
    /// 11.0666668 s, rounds to f32 11.066667, a tick short).
    pub fn natural_end_s(&self, length_s: f64) -> f64 {
        // Lengths and times of seconds, as the game holds them.
        #[allow(clippy::cast_possible_truncation, reason = "the game's f32 times")]
        let (start, length, start_time, speed) = (
            self.start_s as f32,
            length_s as f32,
            self.start_time_s as f32,
            self.speed as f32,
        );
        let plays = if speed > 0.0 {
            length / speed - start_time
        } else {
            0.0
        };
        f64::from(start + plays.max(0.0))
    }
}

impl ProcClip {
    /// The value of parameter `key`, a list joined by [`PARAM_LIST_SEPARATOR`]; `None` when the clip
    /// has none.
    pub fn param(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

/// One entry of a fragment: the tags it plays for and its procedural clips.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    /// The fragment name (`Attack_Primary`).
    pub name: String,
    /// The tags of the entry (`Tags`, split at `+`); empty for the default entry.
    pub tags: Vec<String>,
    /// The fragment tags of the entry (`FragTags`); empty for most.
    pub frag_tags: Vec<String>,
    /// The clips of every procedural layer, layer by layer; empty clips left out.
    pub clips: Vec<ProcClip>,
    /// The clips of every animation layer, one list per layer, in file order.
    pub anim_layers: Vec<Vec<AnimClip>>,
    /// For each animation layer, in the order of [`Fragment::anim_layers`]: when its last
    /// `<Animation>` is an empty clip (`name=""`), that clip's start, where the layer ends (on
    /// the timed line once [`Fragment::time_chained_clips`] ran); `None` when its last
    /// `<Animation>` names a clip or it has none (Observed: the Imhotep `Outro` of
    /// `npc_adiana_anims.adb` ends its looping clip with an empty clip at 10.33 s and a second
    /// at 17.17 s; `<AnimLayer/>` in `npc_damned_subadb_undead_anims.adb` `Navigator_Dash_R`).
    pub layer_ends_s: Vec<Option<f64>>,
    /// Whether a clip that starts after the one before it ([`AnimClip::after_previous`]) has no
    /// start yet: the database was not timed ([`AnimDatabase::time_chained_clips`]), or the
    /// length of the clip before is not known, or the clip before loops. The
    /// clip times of such an entry are not the game's.
    pub awaits_clip_lengths: bool,
}

impl Fragment {
    /// Whether this is an entry of fragment `name`, in any case.
    ///
    /// The game's files spell some fragments in two ways: `skeleton.grid` and its action list say
    /// `Attack_2H_Whirlwind`, the animation database `Attack_2h_Whirlwind`. Retail skeletons play
    /// it (Observed, 140 times); no database holds two spellings of one name.
    pub fn is_named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    /// The body's animation: the first clip of the animation layers with a weight above 0, else
    /// the first clip (Inferred: the dagger's attacks and the rapier's third have only clips of
    /// weight 0, and they swing the weapon in the game, so the clip is played all the same).
    pub fn main_animation(&self) -> Option<&AnimClip> {
        let clips = || self.anim_layers.iter().flatten();
        clips()
            .find(|clip| clip.weight > 0.0)
            .or_else(|| clips().next())
    }

    /// Times the clips that start after the one before them ([`AnimClip::after_previous`]) and
    /// the clips an empty clip ends when they end ([`AnimClip::chained_end`]): such a clip ends
    /// `length / speed - StartTime` after its start, the chained clip starts there, and the
    /// later clips of its layer move with it (their exit times count from it). `length_s` gives
    /// an animation's length in seconds; `None` when it is not known. Without a length, or for
    /// a looping clip, the entry keeps [`Fragment::awaits_clip_lengths`] set. Timing twice
    /// changes nothing.
    pub fn time_chained_clips(&mut self, length_s: &dyn Fn(&str) -> Option<f64>) {
        let natural_end_s = |clip: &AnimClip| {
            (!clip.looped)
                .then(|| length_s(&clip.name))
                .flatten()
                .map(|length| clip.natural_end_s(length))
        };
        let mut timed = true;
        self.layer_ends_s.resize(self.anim_layers.len(), None);
        for (layer, layer_end_s) in self.anim_layers.iter_mut().zip(&mut self.layer_ends_s) {
            for index in 0..layer.len() {
                if index > 0 && layer[index].after_previous {
                    let (before, after) = layer.split_at_mut(index);
                    let previous = &mut before[index - 1];
                    match natural_end_s(previous) {
                        Some(previous_end_s) => {
                            let shift_s = previous_end_s - after[0].start_s;
                            previous.end_s = Some(previous_end_s);
                            shift(after, layer_end_s, shift_s);
                        }
                        None => timed = false,
                    }
                }
                if layer[index].chained_end && layer[index].end_s.is_none() {
                    let (upto, after) = layer.split_at_mut(index + 1);
                    let clip = &mut upto[index];
                    match natural_end_s(clip) {
                        Some(end_s) => {
                            let shift_s = end_s - clip.start_s;
                            clip.end_s = Some(end_s);
                            shift(after, layer_end_s, shift_s);
                        }
                        None => timed = false,
                    }
                }
            }
        }
        self.awaits_clip_lengths = !timed;
    }

    /// The clips of type `kind`, in layer order.
    pub fn clips_of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a ProcClip> {
        self.clips.iter().filter(move |clip| clip.kind == kind)
    }
}

/// Moves the clips `clips` and the end `layer_end_s` of their layer `shift_s` seconds later.
fn shift(clips: &mut [AnimClip], layer_end_s: &mut Option<f64>, shift_s: f64) {
    for clip in clips {
        clip.start_s += shift_s;
        clip.end_s = clip.end_s.map(|end| end + shift_s);
    }
    *layer_end_s = layer_end_s.map(|end| end + shift_s);
}

fn split_tags(text: Option<&str>) -> Vec<String> {
    text.unwrap_or_default()
        .split(TAG_SEPARATOR)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A blend's `ExitTime`.
fn exit_time(blend: &Node) -> Result<f64, MannequinError> {
    blend
        .attribute(EXIT_TIME_ATTRIBUTE)
        .and_then(|text| text.trim().parse::<f64>().ok())
        .ok_or(MannequinError::MissingAttribute {
            element: BLEND_ELEMENT,
            attribute: EXIT_TIME_ATTRIBUTE,
        })
}

/// A number attribute `key` of `node`, `default` when it is not written or not a number.
fn number_or(node: &Node, key: &str, default: f64) -> f64 {
    node.attribute(key)
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(default)
}

/// The clips of one `<AnimLayer>`: start times are the running sum of the blend exit times; a
/// negative exit time after a clip chains the next clip to that clip's end
/// ([`AnimClip::after_previous`]), which adds nothing to the sum until the clips are timed; after
/// an empty clip (which lasts no time) or as the first exit time it adds nothing. It also gives
/// the start of the layer's last `<Animation>` when that one is empty
/// ([`Fragment::layer_ends_s`]).
fn anim_clips(layer: &Node) -> Result<(Vec<AnimClip>, Option<f64>), MannequinError> {
    let mut time_s = 0.0;
    let mut blend: Option<&Node> = None;
    let mut after_previous = false;
    // Whether the last `<Animation>` named a clip (`None` before the first).
    let mut previous_named: Option<bool> = None;
    let mut clips: Vec<AnimClip> = Vec::new();
    let mut layer_end_s = None;
    for node in &layer.children {
        match node.name.as_str() {
            BLEND_ELEMENT => {
                let exit_s = exit_time(node)?;
                after_previous = exit_s < 0.0 && previous_named == Some(true);
                time_s += exit_s.max(0.0);
                blend = Some(node);
            }
            ANIMATION_ELEMENT => {
                let name = node.attribute(NAME_ATTRIBUTE).unwrap_or_default();
                if let Some(last) = clips
                    .last_mut()
                    .filter(|last| last.end_s.is_none() && !last.chained_end)
                {
                    if name.is_empty() && after_previous {
                        last.chained_end = true;
                    } else {
                        last.end_s = Some(time_s);
                    }
                }
                previous_named = Some(!name.is_empty());
                layer_end_s = name.is_empty().then_some(time_s);
                if name.is_empty() {
                    continue;
                }
                clips.push(AnimClip {
                    name: name.to_owned(),
                    start_s: time_s,
                    start_time_s: blend
                        .map_or(0.0, |blend| number_or(blend, START_TIME_ATTRIBUTE, 0.0)),
                    speed: number_or(node, SPEED_ATTRIBUTE, DEFAULT_SPEED),
                    looped: node
                        .attribute(FLAGS_ATTRIBUTE)
                        .is_some_and(|flags| flags.split('+').any(|flag| flag.trim() == LOOP_FLAG)),
                    weight: number_or(node, WEIGHT_ATTRIBUTE, DEFAULT_WEIGHT),
                    end_s: None,
                    after_previous,
                    chained_end: false,
                });
            }
            _ => {}
        }
    }
    Ok((clips, layer_end_s))
}

/// the value of the clip parameter `param`; the values of a list (`AITargetOffsetInMeters`), joined
fn param_value(param: &Node) -> String {
    let own = param.attribute(VALUE_ATTRIBUTE).map(str::to_owned);
    own.unwrap_or_else(|| {
        let values = param.children.iter();
        let values: Vec<&str> = values
            .filter_map(|element| element.attribute(VALUE_ATTRIBUTE))
            .collect();
        values.join(PARAM_LIST_SEPARATOR)
    })
}

/// The clips of one `<ProcLayer>`: start times are the running sum of the blend exit times.
fn layer_clips(layer: &Node, index: usize) -> Result<Vec<ProcClip>, MannequinError> {
    let mut time_s = 0.0;
    let mut clips: Vec<ProcClip> = Vec::new();
    for node in &layer.children {
        match node.name.as_str() {
            BLEND_ELEMENT => time_s += exit_time(node)?,
            PROCEDURAL_ELEMENT => {
                if let Some(last) = clips.last_mut().filter(|last| last.end_s.is_none()) {
                    last.end_s = Some(time_s);
                }
                let kind = node.attribute(TYPE_ATTRIBUTE).unwrap_or_default();
                if kind.is_empty() {
                    continue;
                }
                let params = node
                    .children
                    .iter()
                    .filter(|child| child.name == PROCEDURAL_PARAMS)
                    .flat_map(|params| &params.children)
                    .map(|param| (param.name.clone(), param_value(param)))
                    .collect();
                clips.push(ProcClip {
                    kind: kind.to_owned(),
                    start_s: time_s,
                    end_s: None,
                    params,
                    layer: index,
                });
            }
            _ => {}
        }
    }
    Ok(clips)
}

/// A sub database of an animation database (`<SubADB Tags="Undead" File="..."/>`): Mannequin
/// plays its fragments for a tag state that holds its tags (the damned database keeps the
/// fragments of its undead, dryad and inquisitor creatures in three of them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubDatabase {
    /// The tags that pick it.
    pub tags: Vec<String>,
    /// Its file as the paks name it ([`pak_path`]).
    pub file: String,
}

/// A Mannequin animation database (`*.adb`): its fragments.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimDatabase {
    /// Every fragment entry, in file order.
    pub fragments: Vec<Fragment>,
}

impl AnimDatabase {
    /// Reads `*.adb`: every `<Fragment>` of every fragment name in its `<FragmentList>`.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML, its `<FragmentList>` or a blend's exit time is
    /// missing.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        let mut fragments = Vec::new();
        for named in &root.child(FRAGMENT_LIST)?.children {
            for entry in named
                .children
                .iter()
                .filter(|entry| entry.name == FRAGMENT_ELEMENT)
            {
                let mut clips = Vec::new();
                for (index, layer) in entry
                    .children
                    .iter()
                    .filter(|layer| layer.name == PROC_LAYER)
                    .enumerate()
                {
                    clips.extend(layer_clips(layer, index)?);
                }
                let (anim_layers, layer_ends_s): (Vec<Vec<AnimClip>>, Vec<Option<f64>>) = entry
                    .children
                    .iter()
                    .filter(|layer| layer.name == ANIM_LAYER)
                    .map(anim_clips)
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .unzip();
                let awaits_clip_lengths = anim_layers
                    .iter()
                    .flatten()
                    .any(|clip| clip.after_previous || clip.chained_end);
                fragments.push(Fragment {
                    name: named.name.clone(),
                    tags: split_tags(entry.attribute(FRAGMENT_TAGS_ATTRIBUTE)),
                    frag_tags: split_tags(entry.attribute(FRAGMENT_FRAG_TAGS_ATTRIBUTE)),
                    clips,
                    anim_layers,
                    layer_ends_s,
                    awaits_clip_lengths,
                });
            }
        }
        Ok(Self { fragments })
    }

    /// The sub databases `*.adb` names in its `<SubADBs>`, in file order; none for a database
    /// without that element.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML is not well formed.
    pub fn sub_databases(text: &str) -> Result<Vec<SubDatabase>, MannequinError> {
        let root = parse_tree(text)?;
        Ok(root
            .children
            .iter()
            .filter(|child| child.name == SUB_DATABASES)
            .flat_map(|list| &list.children)
            .filter(|child| child.name == SUB_DATABASE)
            .filter_map(|child| {
                Some(SubDatabase {
                    tags: split_tags(child.attribute(FRAGMENT_TAGS_ATTRIBUTE)),
                    file: pak_path(child.attribute(SUB_DATABASE_FILE_ATTRIBUTE)?),
                })
            })
            .collect())
    }

    /// Times the chained clips of every entry ([`Fragment::time_chained_clips`]) with the
    /// animation lengths `length_s` gives.
    pub fn time_chained_clips(&mut self, length_s: &dyn Fn(&str) -> Option<f64>) {
        for fragment in &mut self.fragments {
            fragment.time_chained_clips(length_s);
        }
    }

    /// Takes the fragments of the sub database `sub` that `tags` pick: each one also needs
    /// `tags`, so it wins over this database's entry of fewer tags for a tag state with them.
    pub fn adopt(&mut self, sub: Self, tags: &[String]) {
        self.fragments
            .extend(sub.fragments.into_iter().map(|mut fragment| {
                for tag in tags {
                    if !fragment
                        .tags
                        .iter()
                        .any(|own| own.eq_ignore_ascii_case(tag))
                    {
                        fragment.tags.push(tag.clone());
                    }
                }
                fragment
            }));
    }

    /// The entries of fragment `name` without fragment tags, for any tag state, in file order.
    pub fn entries<'a, 'n>(
        &'a self,
        name: &'n str,
    ) -> impl Iterator<Item = &'a Fragment> + use<'a, 'n> {
        self.fragments
            .iter()
            .filter(move |fragment| fragment.is_named(name) && fragment.frag_tags.is_empty())
    }

    /// The entry of fragment `name` that Mannequin plays for the tag state `tags`: the first of
    /// its [`AnimDatabase::options`]; `None` when no entry fits.
    pub fn best(&self, name: &str, tags: &[&str]) -> Option<&Fragment> {
        self.options(name, tags).into_iter().next()
    }

    /// The entries of fragment `name` that Mannequin picks among for the tag state `tags` (its
    /// options): of the entries without fragment tags whose every tag is in `tags` (any case),
    /// those with the most tags, in file order.
    pub fn options(&self, name: &str, tags: &[&str]) -> Vec<&Fragment> {
        let has = |tag: &String| tags.iter().any(|wanted| wanted.eq_ignore_ascii_case(tag));
        let fitting: Vec<&Fragment> = self
            .entries(name)
            .filter(|fragment| fragment.tags.iter().all(has))
            .collect();
        let most = fitting.iter().map(|fragment| fragment.tags.len()).max();
        fitting
            .into_iter()
            .filter(|fragment| Some(fragment.tags.len()) == most)
            .collect()
    }
}

/// A CAGE action list condition, as far as a character's tags, the markers of its fragment and
/// its inputs decide it: the logic elements, `True`, a Mannequin tag, a fragment marker, an
/// input and a named condition of the list; any other test (a status effect, an ability, a
/// lock, ...) is [`Condition::Other`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Condition {
    /// `<And>`: every part holds.
    All(Vec<Condition>),
    /// `<Or>`: a part holds.
    Any(Vec<Condition>),
    /// `<Not>`: its part does not hold.
    Not(Box<Condition>),
    /// `<True/>`.
    True,
    /// `<IfMannequinTag TagName>`: the character has the tag.
    Tag(String),
    /// `<IfMannequinMarker MarkerName>`: a clip of the playing fragment sets the marker.
    Marker(String),
    /// `<IfInput InputName BackTicks BackTickCancelInput IgnoreSlowdown>`: the input is on (a key
    /// press, a held key or a virtual input), in this record or up to `BackTicks` records before.
    Input(InputTest),
    /// `<IfExternalCondition ConditionName>` of a condition the list does not name (a named one
    /// is put in its place, [`ActionList::parse`]).
    External(String),
    /// `<IfActionStatus ActionName Status ActiveTime ActiveTimeComparisonType>`: the action is in
    /// this status, for a time that compares so when the test names one.
    ActionStatus {
        /// The action.
        action: String,
        /// `Status`.
        status: ActionPhase,
        /// `ActiveTime` with its comparison: the time in the status.
        time: Option<TimeTest>,
    },
    /// `<IfFragmentPlaying FragmentName FragmentTime FragmentTimeComparisonType>`: the fragment
    /// plays (`None`: the action's own, `UseHostActionFragment`), for a time that compares so
    /// when the test names one.
    FragmentPlaying {
        /// The fragment; `None`: the action's own.
        fragment: Option<String>,
        /// `FragmentTime` with its comparison: the time since the fragment started.
        time: Option<TimeTest>,
    },
    /// `<IfFragmentDone FragmentName ExitOffsetSeconds>`: the fragment is done, this long
    /// before its end; `None`: the action's own.
    FragmentDone {
        /// The fragment.
        fragment: Option<String>,
        /// `ExitOffsetSeconds`, ms; [`DEFAULT_EXIT_OFFSET_MS`] when the test names none.
        exit_offset_ms: u32,
    },
    /// `<IfActiveAbilityMoveName AbilityName BackTicks>`: the key of this mapped ability was
    /// pressed this client frame or up to `BackTicks` frames before. Without the attribute the
    /// count is 0 (Observed: the client's maker of the test, `FUN_142bec920`, fills the new test
    /// with zeros before `FUN_142beef00` reads the attributes).
    AbilityMove {
        /// `AbilityName`.
        ability: String,
        /// `BackTicks`.
        back_ticks: u32,
        /// `NumTicksToHoldFor`: the key held for at least this many records (0: a press).
        hold_ticks: u32,
    },
    /// `<IfCooldownTimer AbilityID SlotToCheckAlias CheckAllSlots IsInfinite>`: the ability's
    /// cooldown runs.
    Cooldown(CooldownTest),
    /// `<MoveSpeed>`: the character's speed, in hundredths of a metre a second, compares with
    /// `centi_mps` as `compare` says; `output`: the speed the movement asks for
    /// (`UseOutputVelocity`), else the speed it moves at.
    MoveSpeed {
        /// `Value`, in hundredths of a metre a second.
        centi_mps: i32,
        /// `Comparison` (or `ComparisonType`).
        compare: ValueCompare,
        /// `UseOutputVelocity="true"`.
        output: bool,
    },
    /// `<IfAnalogInput>`: the move stick, or the four move keys as one stick.
    AnalogInput(AnalogTest),
    /// `<IfManaCost CostID ComparisonType>`: the mana compares with the cost so.
    ManaCost {
        /// `CostID`.
        cost: String,
        /// `ComparisonType`.
        compare: ManaCompare,
    },
    /// `<IfChargeAmount ComparisonType ComparisonValue>`: the heart rune charge (0 to 100)
    /// compares with the value so (the rune list: `Equal` `100`, a full charge).
    ChargeAmount {
        /// `ComparisonType`.
        compare: ManaCompare,
        /// `ComparisonValue`, charge points.
        value: u32,
    },
    /// `<IfHasStatusEffect>`: the character has the effect, or an effect of the category.
    StatusEffect(StatusTest),
    /// `<IfDamagedByAngle Min Max>`: the last hit came from this side, in whole degrees from
    /// the character's facing (Observed in the action lists: 0 to 90 and -90 to 0 are
    /// `damaged_front`, 90 to 180 and -180 to -90 `damaged_back`, 45 to 135 `damaged_right`,
    /// -135 to -45 `damaged_left`; every `Min` and `Max` of the retail lists is whole).
    DamagedByAngle {
        /// `Min`, degrees.
        min_deg: i32,
        /// `Max`, degrees.
        max_deg: i32,
        /// `Tolerance`, hundredths of a degree (every retail value is 0.01).
        tolerance_centi_deg: i32,
    },
    /// `<IfAbilityActive AbilityName>`: the passive ability (an upgrade perk) is on.
    AbilityActive(String),
    /// `<IfItemInSlot SlotToCheckAlias RequireSlotValid RequireSlotActive>`: the slot holds an
    /// item (`RequireSlotValid`) and is the active weapon slot (`RequireSlotActive`), as the test
    /// asks.
    ItemInSlot(SlotTest),
    /// `<IfMannequinTagInItemSlot TagName SlotToCheckAlias>`: the item in the slot has the
    /// Mannequin tag (`Flail` in `ACTIVE_MAIN_HAND_WEAPON`: a flail is out).
    TagInSlot {
        /// `TagName`.
        tag: String,
        /// `SlotToCheckAlias`.
        slot: String,
    },
    /// `<IfStackConfigVar StackVar>`: the client setting is on.
    ConfigVar(String),
    /// `<ActionConditionHasRequiredEquipment>`: an equipped item has one of these item classes
    /// (its `RequiredItemClasses`; Inferred: any one of them, as the lists name one class).
    RequiredEquipment(Vec<String>),
    /// The compiled target lock test. No action list element has it: client build 25810808
    /// tests it only in compiled named conditions (the blunderbuss shots, [`compiled`]). It holds
    /// when the input record's flags have bit 8 (a camera lock) and bit 35 on and bit 34 off
    /// (Observed: the character method at `+0x1158`, `FUN_1448969f0`, reads the record that
    /// `FUN_14483c4a0` gives). The record builder `FUN_142a24660` sets bits 34 and 35 only with
    /// bit 8: bit 34 from the camera lock component (`FUN_142ca2df0`), bit 35 from a question to
    /// the lock target (`FUN_140fdd450`). What each of the two means is Unknown.
    TargetLock,
    /// Any other test: an engine test, by element name, with its settings.
    Other(EngineTest),
}

/// An `<IfInput>` test.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InputTest {
    /// `InputName`.
    pub name: String,
    /// `BackTicks`: how many records before this one the input may have been on in (0: this
    /// record only; Observed: the client reads it as a whole number, `FUN_142c2a870`).
    pub back_ticks: u32,
    /// `BackTickCancelInput`: the input whose press, newer than the tested input's, makes the
    /// back-tick search fail. Inferred from its 8 uses (`playeractions_sheathe.actionlist`): each
    /// pairs one weapon slot key with the other slot's key, so only the newest of two weapon keys
    /// counts.
    pub cancel: Option<String>,
    /// `IgnoreSlowdown="true"`. What the client's slowdown is: Unknown; the server has no such
    /// state, so the test reads the same with or without it.
    pub ignore_slowdown: bool,
}

impl InputTest {
    /// The test of input `name` in this record only.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            back_ticks: 0,
            cancel: None,
            ignore_slowdown: false,
        }
    }
}

/// An action's status as `IfActionStatus` names it (`IAction::EStatus`, [`PENDING_STATUS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ActionPhase {
    /// Value 0: neither waiting, running nor leaving. A name the enum does not hold also gives
    /// this one (Inferred: the client's reader leaves the zeroed default on an unknown name,
    /// `FUN_142be9260`; the lists write `Uninstalled` 3 times).
    None,
    /// `Pending`: it asked to start and waits.
    Pending,
    /// `Installed`: it runs.
    Installed,
    /// `Exiting`: it stopped in this record.
    Exiting,
    /// `Finished`.
    Finished,
}

impl ActionPhase {
    /// The status a `Status` value names.
    #[must_use]
    pub fn of(value: Option<&str>) -> Self {
        match value {
            Some(PENDING_STATUS) => Self::Pending,
            Some(INSTALLED_STATUS) => Self::Installed,
            Some(EXITING_STATUS) => Self::Exiting,
            Some(FINISHED_STATUS) => Self::Finished,
            _ => Self::None,
        }
    }
}

/// A time a test compares with: `ActiveTime`, `FragmentTime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimeTest {
    /// The comparison.
    pub compare: ValueCompare,
    /// The time, ms.
    pub ms: i32,
}

impl TimeTest {
    /// The time test of attributes `value` and `comparison` of `node`; `None` without the value.
    fn of(node: &Node, value: &str, comparison: &str) -> Option<Self> {
        Self::parse(node.attribute(value), node.attribute(comparison))
    }

    /// The time test of a time value in seconds (`0.8f`) and its comparison name; `None`
    /// without a time.
    #[must_use]
    pub fn parse(seconds: Option<&str>, comparison: Option<&str>) -> Option<Self> {
        let seconds = seconds?
            .trim()
            .trim_end_matches(FLOAT_SUFFIX)
            .parse::<f64>()
            .ok()?;
        Some(Self {
            compare: ValueCompare::of(comparison),
            // A few seconds at most.
            ms: (seconds * MS_PER_SECOND).round() as i32,
        })
    }

    /// Whether `elapsed_ms` compares so.
    #[must_use]
    pub fn holds(self, elapsed_ms: u64) -> bool {
        self.compare
            .holds(i32::try_from(elapsed_ms).unwrap_or(i32::MAX), self.ms)
    }
}

/// An `<IfCooldownTimer>` test. Its `SlotToCheckAlias` and `CheckAllSlots` name nothing more
/// than the ability: retail keeps one cooldown per ability id, in one map per ability key and no
/// weapon slot (Observed: `CooldownTimersComponentReplicatedState`, `nw_messages::cooldowns`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CooldownTest {
    /// `AbilityID`.
    pub ability: String,
    /// `IsInfinite="true"`: only a cooldown with no end counts (`SetCooldownTimer`
    /// `IndefiniteCooldown`).
    pub infinite: bool,
}

impl CooldownTest {
    /// Whether the test holds at `now_ms` with the cooldowns `running` (the CRC-32 of the
    /// lowercase ability id and the end, ms of the same clock; `u64::MAX`: no end): the cooldown
    /// of its ability runs; with `IsInfinite`, only a cooldown with no end counts (Observed: the
    /// client's test `FUN_142c02090` asks for the end value `u64::MAX`).
    pub fn holds(&self, now_ms: u64, running: impl IntoIterator<Item = (u32, u64)>) -> bool {
        let ability = crate::objectstream::lowercase_crc32(&self.ability);
        running.into_iter().any(|(own, end_ms)| {
            own == ability
                && if self.infinite {
                    end_ms == u64::MAX
                } else {
                    end_ms > now_ms
                }
        })
    }
}

/// An `<IfHasStatusEffect>` test.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StatusTest {
    /// `StatusEffect`: the effect's id.
    pub effect: Option<String>,
    /// `StatusEffectCategory`: any effect of the category.
    pub category: Option<String>,
    /// `ComparisonType` and `StackSize` ([`holds_stacks`]).
    pub stack: Option<StackTest>,
    /// `OnlyCheckOwnedStatusEffects="true"`: only effects the character applied count.
    pub owned_only: bool,
    /// `CheckForPredictedStatusEffects="true"`: effects the client predicts count too. A server
    /// predicts nothing: its own effects are the ones that count.
    pub predicted: bool,
}

/// The `ComparisonType` and the `StackSize` of an `<IfHasStatusEffect>` test.
pub type StackTest = (ValueCompare, i32);

/// The stack test of an `<IfHasStatusEffect>`. Observed (client): its parser `FUN_142c1f2b0`
/// leaves a comparison word it does not know at `Equal` (`GreatherThanOrEqual`, 13 times in the
/// creature lists, and `GreaterThenOrEqual`, 9 times), and a `StackSize` of 0 is no stack test
/// (`FUN_142c1de30`).
fn stack_test(compare: Option<&str>, size: Option<&str>) -> Option<StackTest> {
    let size = size?.trim().parse().ok().filter(|size| *size != 0)?;
    let compare = compare
        .and_then(ValueCompare::named)
        .unwrap_or(ValueCompare::Equal);
    Some((compare, size))
}

/// Whether `stacks` stacks of an effect pass the test `test`: no stack never does, and any does
/// without a stack size. Observed (client, `FUN_142c1de30` and its machine code): the size stands
/// left of the word, so `LessThanOrEqual` 1 holds for one stack and more, and
/// `GreaterThanOrEqual` 1 for one stack alone. Observed (retail): the moves that ask for 2, 3 and
/// 4 stacks of `AI_PalatineGuards_NearbyCheck` gave 23, 23 and 21 guards their own effects.
#[must_use]
pub fn holds_stacks(test: Option<StackTest>, stacks: u32) -> bool {
    stacks > 0
        && test.is_none_or(|(compare, size)| {
            compare.holds(size, i32::try_from(stacks).unwrap_or(i32::MAX))
        })
}

/// An `<IfItemInSlot>` test.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SlotTest {
    /// `SlotToCheckAlias`.
    pub slot: String,
    /// `RequireSlotValid="true"`: the slot holds an item.
    pub valid: bool,
    /// `RequireSlotActive="true"`: the slot is the active weapon slot (Inferred from the uses:
    /// `MAIN_HAND_OPTION_1` with it and not `RequireSlotValid` is tested next to the slot's key).
    pub active: bool,
}

/// The start of the slot aliases that name the slot in use (`ACTIVE_MAIN_HAND_WEAPON`,
/// `ACTIVE_OFF_HAND_WEAPON`): such a slot is the active one by its name.
const ACTIVE_SLOT_PREFIX: &str = "ACTIVE_";

impl SlotTest {
    /// Whether the slot holds an item when the test asks for one (`holds_item`), and is the
    /// active slot when the test asks for that: an `ACTIVE_` alias names the active slot itself;
    /// for another slot `is_active` answers.
    pub fn holds(
        &self,
        holds_item: impl FnOnce() -> bool,
        is_active: impl FnOnce() -> bool,
    ) -> bool {
        (!self.valid || holds_item()) && (!self.active || self.names_active_slot() || is_active())
    }

    /// The alias names the slot in use ([`ACTIVE_SLOT_PREFIX`], any case).
    fn names_active_slot(&self) -> bool {
        self.slot
            .get(..ACTIVE_SLOT_PREFIX.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(ACTIVE_SLOT_PREFIX))
    }
}

/// A test the engine answers (`IfAliasStatus`, `IfPlayerSetting`, `IfItemSheathed`,
/// `HeightToGround`, ...): its element name and its attributes in file order, then those of its
/// child elements, depth first in file order, without the `Name` of a named condition and
/// without `Comment`. A child element holds a list of the test: `IsRequestingInteraction` lists
/// its kinds as `<Interactions><Interaction InteractionId="..."/></Interactions>`, one
/// `InteractionId` pair each (the only engine test with child elements in the client's action
/// lists of build 25810808).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EngineTest {
    /// The element name.
    pub name: String,
    /// The attributes: name and value.
    pub attributes: Vec<(String, String)>,
}

impl EngineTest {
    /// The test `name` with no attributes.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            attributes: Vec::new(),
        }
    }

    /// The value of attribute `key` (any case).
    #[must_use]
    pub fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(own, _)| own.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }

    fn of(node: &Node) -> Self {
        let mut attributes = Vec::new();
        Self::collect_attributes(node, &mut attributes);
        Self {
            name: test_name(&node.name).to_owned(),
            attributes,
        }
    }

    /// Adds the attributes of `node` and of its child elements, depth first in file order, to
    /// `attributes`.
    fn collect_attributes(node: &Node, attributes: &mut Vec<(String, String)>) {
        attributes.extend(
            node.attributes
                .iter()
                .filter(|(key, _)| key != ACTION_LIST_NAME_ATTRIBUTE && key != COMMENT_ATTRIBUTE)
                .cloned(),
        );
        for child in &node.children {
            Self::collect_attributes(child, attributes);
        }
    }
}

/// How a `MoveSpeed` test compares the character's speed with its value (`Comparison` or
/// `ComparisonType`; the player lists use `GreaterThan`, `GreaterThanOrEqual`, `LessThan` and
/// `LessThanOrEqual`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ValueCompare {
    /// `GreaterThan`.
    Above,
    /// `GreaterThanOrEqual` (and no comparison).
    AtLeast,
    /// `LessThan`.
    Below,
    /// `LessThanOrEqual`.
    AtMost,
    /// `Equal`.
    Equal,
}

impl ValueCompare {
    /// The comparison a `Comparison` (or `ComparisonType`) value names; an unknown one and none
    /// compare as at least.
    #[must_use]
    pub fn of(value: Option<&str>) -> Self {
        value.and_then(Self::named).unwrap_or(Self::AtLeast)
    }

    /// The comparison that `name` names.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            GREATER_THAN => Self::Above,
            GREATER_THAN_OR_EQUAL => Self::AtLeast,
            LESS_THAN => Self::Below,
            LESS_THAN_OR_EQUAL => Self::AtMost,
            EQUAL => Self::Equal,
            _ => return None,
        })
    }

    /// Whether `value` compares with `limit` so.
    #[must_use]
    pub const fn holds(self, value: i32, limit: i32) -> bool {
        match self {
            Self::Above => value > limit,
            Self::AtLeast => value >= limit,
            Self::Below => value < limit,
            Self::AtMost => value <= limit,
            Self::Equal => value == limit,
        }
    }

    /// Whether `value` compares with `limit` so in the client's value tests. Observed (slot 18
    /// of each test's vtable: `IfStaminaValue` `FUN_142c4d6c0`, `IfManaValue` `FUN_142c36250`,
    /// `IfHealthPercentage` `FUN_142c24650`, `IfOnRoad` `FUN_142c41000`, `IfMountStamina`
    /// `FUN_142c3b070`, `IfGritValue` `FUN_142c1daf0`): each compares in `f32` within
    /// [`f32::EPSILON`] (`DAT_147f41070`): `Equal` is `|value - number| <= eps`, `LessThan`
    /// `value < number - eps`, `LessThanOrEqual` `value < number + eps`, `GreaterThan`
    /// `number + eps < value`, `GreaterThanOrEqual` `number - eps < value` (the `Equal` of
    /// `IfHealthPercentage` leaves out its two bounds: no other value differs). So a stamina
    /// share of 0.999999 is not `Equal 1.00`, and a share of 0.004 is not
    /// `LessThanOrEqual 0.00`. `IfAmmoLoaded` (`FUN_142bed070`) compares whole counts, which
    /// this rule compares the same.
    #[must_use]
    pub fn holds_value(self, value: f32, limit: f32) -> bool {
        match self {
            Self::Equal => (value - limit).abs() <= f32::EPSILON,
            Self::Below => value < limit - f32::EPSILON,
            Self::AtMost => value < limit + f32::EPSILON,
            Self::Above => limit + f32::EPSILON < value,
            Self::AtLeast => limit - f32::EPSILON < value,
        }
    }
}

/// What an `IfAnalogInput` reads as its stick.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AnalogSource {
    /// The left stick of a game pad (`AnalogInput="LeftAnalog"`).
    LeftStick,
    /// `AnalogInput="None"`: the four inputs as one stick, each a full step of its axis.
    Keys {
        /// `DigitalForwardInput`.
        forward: String,
        /// `DigitalBackInput`.
        back: String,
        /// `DigitalLeftInput`.
        left: String,
        /// `DigitalRightInput`.
        right: String,
    },
}

/// An `IfAnalogInput` test: the stick's length is between `min` and `max` and, when `angle` is
/// set, the stick points within the tolerance of the target angle. Angles are degrees clockwise
/// from forward (Observed in `playeractions_nav.actionlist`: `ForwardNav` goes with `0`,
/// `moveback` with `180`, `moveleft` with `270`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnalogTest {
    /// What it reads as the stick.
    pub source: AnalogSource,
    /// `MinInputMagnitude`, hundredths.
    pub min_hundredths: u32,
    /// `MaxInputMagnitude`, hundredths (the full stick when not set).
    pub max_hundredths: u32,
    /// `TargetAngle` and `TargetAngleTolerance`, whole degrees, when
    /// `RequireTargetAngleMatch="true"`.
    pub angle: Option<(i32, i32)>,
    /// `UseCharacterRelativeAngle="true"`: the angle is read from the character's facing, else
    /// from the camera's.
    pub character_relative: bool,
}

impl AnalogTest {
    fn of(node: &Node) -> Self {
        let text = |key| node.attribute(key).unwrap_or_default().to_owned();
        let number = |key| {
            node.attribute(key)
                .and_then(|value| value.trim().parse::<f64>().ok())
        };
        let flag = |key| {
            node.attribute(key)
                .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE))
        };
        // A stick length of 0 to 1, in hundredths.
        let hundredths = |value: f64| (value.max(0.0) * HUNDREDTHS_PER_UNIT).round() as u32;
        let degrees = |key| number(key).map_or(0, |value| value.round() as i32);
        Self {
            source: if node.attribute(ANALOG_INPUT_ATTRIBUTE) == Some(NO_ANALOG_VALUE) {
                AnalogSource::Keys {
                    forward: text(DIGITAL_FORWARD_ATTRIBUTE),
                    back: text(DIGITAL_BACK_ATTRIBUTE),
                    left: text(DIGITAL_LEFT_ATTRIBUTE),
                    right: text(DIGITAL_RIGHT_ATTRIBUTE),
                }
            } else {
                AnalogSource::LeftStick
            },
            min_hundredths: number(MIN_MAGNITUDE_ATTRIBUTE).map_or(0, hundredths),
            max_hundredths: number(MAX_MAGNITUDE_ATTRIBUTE)
                .map_or(FULL_MAGNITUDE_HUNDREDTHS, hundredths),
            angle: flag(ANGLE_MATCH_ATTRIBUTE).then(|| {
                (
                    degrees(TARGET_ANGLE_ATTRIBUTE),
                    degrees(ANGLE_TOLERANCE_ATTRIBUTE),
                )
            }),
            character_relative: flag(CHARACTER_RELATIVE_ATTRIBUTE),
        }
    }

    /// Whether it holds with the inputs that `input` says are on, the left stick `stick` (right
    /// and forward, each -1 to 1, as the camera sees it; `None` at rest) and a body turned
    /// `body_turn_deg` degrees clockwise of the camera. The keys make a stick of length 1 in
    /// their direction: two keys of one axis cancel out, and two keys of two axes make a
    /// diagonal of length 1 (Inferred: `MaxInputMagnitude="1.00"` with the comment "A
    /// combination of WAD is pressed").
    pub fn holds(
        &self,
        input: &dyn Fn(&str) -> bool,
        stick: Option<[f32; 2]>,
        body_turn_deg: f32,
    ) -> bool {
        let [right, forward] = match &self.source {
            AnalogSource::LeftStick => stick.unwrap_or_default(),
            AnalogSource::Keys {
                forward,
                back,
                left,
                right,
            } => {
                let axis = |plus: &str, minus: &str| {
                    let on = |name: &str| !name.is_empty() && input(name);
                    f32::from(u8::from(on(plus))) - f32::from(u8::from(on(minus)))
                };
                let [x, y] = [axis(right, left), axis(forward, back)];
                let length = x.hypot(y);
                if length > 0.0 {
                    [x / length, y / length]
                } else {
                    [0.0, 0.0]
                }
            }
        };
        let length = right.hypot(forward).min(1.0);
        let hundredths = (f64::from(length) * HUNDREDTHS_PER_UNIT).round() as u32;
        if hundredths == 0 || hundredths < self.min_hundredths || hundredths > self.max_hundredths {
            return false;
        }
        self.angle.is_none_or(|(target, tolerance)| {
            let mut angle = right.atan2(forward).to_degrees();
            if self.character_relative {
                angle -= body_turn_deg;
            }
            let off = (angle - target as f32).rem_euclid(FULL_TURN_DEG);
            off.min(FULL_TURN_DEG - off) <= tolerance as f32 + f32::EPSILON
        })
    }
}

/// How an `IfManaCost` compares the mana with the cost, or an `IfChargeAmount` the charge with
/// its value (`ComparisonType`; the retail mana tests use 83 `GreaterThanOrEqual`, 8 `LessThan`
/// and 5 `LessThanOrEqual`, the heart rune tests `Equal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ManaCompare {
    /// `GreaterThanOrEqual`: the mana covers the cost.
    AtLeast,
    /// `LessThan`.
    Below,
    /// `LessThanOrEqual`.
    AtMost,
    /// `Equal`.
    Equal,
}

impl ManaCompare {
    /// Whether `mana` compares with `cost` so.
    pub fn holds(self, mana: f32, cost: f32) -> bool {
        match self {
            Self::AtLeast => mana >= cost,
            Self::Below => mana < cost,
            Self::AtMost => mana <= cost,
            Self::Equal => (mana - cost).abs() < f32::EPSILON,
        }
    }
}

/// The emote an input record asks the character to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmoteRequest {
    /// The emote id of the record: the CRC-32 of the emote's lowercase `UniqueTagID`.
    pub id: u32,
    /// The emote's `FragmentName`; `None` when the character may not play it (no enabled emote
    /// has the id, or its account holds no entitlement for it).
    pub fragment: Option<String>,
}

/// What the tests of an action list read from a character. A test this world does not know is
/// false.
pub trait CageWorld {
    /// It has Mannequin tag `tag` (any case).
    fn tag(&self, tag: &str) -> bool;
    /// Its playing fragment sets `marker`.
    fn marker(&self, marker: &str) -> bool;
    /// Its input `input` is on in this record.
    fn input(&self, input: &str) -> bool;
    /// Its input passes `test`: on in this record or up to its back ticks before, with no newer
    /// press of its cancel input. A world with no input history reads this record only.
    fn input_test(&self, test: &InputTest) -> bool {
        self.input(&test.name)
    }
    /// Action `action` is in `status`, for a time that passes `time` when the test names one.
    fn action_status(&self, _action: &str, _status: ActionPhase, _time: Option<TimeTest>) -> bool {
        false
    }
    /// Fragment `fragment` plays (`None`: the testing action's own), for a time that passes
    /// `time` when the test names one.
    fn fragment_playing(&self, _fragment: Option<&str>, _time: Option<TimeTest>) -> bool {
        false
    }
    /// The last hit on it came from between `min_deg` and `max_deg` degrees of its facing,
    /// within `tolerance_centi_deg` hundredths of a degree.
    fn damaged_by_angle(&self, _min_deg: i32, _max_deg: i32, _tolerance_centi_deg: i32) -> bool {
        false
    }
    /// Fragment `fragment` is done, `exit_offset_ms` before its end (`None`: the testing
    /// action's own).
    fn fragment_done(&self, _fragment: Option<&str>, _exit_offset_ms: u32) -> bool {
        false
    }
    /// The key of mapped ability `ability` was pressed this frame or up to `back_ticks` frames
    /// before, and held for at least `hold_ticks` frames.
    fn ability_move(&self, _ability: &str, _back_ticks: u32, _hold_ticks: u32) -> bool {
        false
    }
    /// The cooldown `test` names runs.
    fn cooldown(&self, _test: &CooldownTest) -> bool {
        false
    }
    /// Its move speed (`output`: the speed its movement asks for), in hundredths of a metre a
    /// second, compares with `centi_mps` as `compare` says.
    fn move_speed(&self, _centi_mps: i32, _compare: ValueCompare, _output: bool) -> bool {
        false
    }
    /// Its move stick (or move keys as one stick) passes `test`.
    fn analog_input(&self, _test: &AnalogTest) -> bool {
        false
    }
    /// The emote the input record asks for; `None` when it asks for none.
    fn emote(&self) -> Option<EmoteRequest> {
        None
    }
    /// The mana compares with cost `cost` as `compare` says.
    fn mana_cost(&self, _cost: &str, _compare: ManaCompare) -> bool {
        false
    }
    /// Its heart rune charge compares with `value` so.
    fn charge_amount(&self, _compare: ManaCompare, _value: u32) -> bool {
        false
    }
    /// It has the status effect `test` names, or one of its category.
    fn status_effect(&self, _test: &StatusTest) -> bool {
        false
    }
    /// Passive ability `ability` is on.
    fn ability_active(&self, _ability: &str) -> bool {
        false
    }
    /// The free cooldowns each use of the cooldown of `ability` has: the sum of the
    /// `NumFreeCooldownsPerUse` of the held abilities that give them to it.
    fn free_cooldowns(&self, _ability: &str) -> u32 {
        0
    }
    /// Slot `test.slot` holds an item and is the active weapon slot, as `test` asks.
    fn item_in_slot(&self, _test: &SlotTest) -> bool {
        false
    }
    /// The item in slot `slot` has Mannequin tag `tag`.
    fn tag_in_slot(&self, _tag: &str, _slot: &str) -> bool {
        false
    }
    /// Client setting `variable` is on.
    fn config_var(&self, _variable: &str) -> bool {
        false
    }
    /// An equipped item has one of the item classes `classes`.
    fn required_equipment(&self, _classes: &[String]) -> bool {
        false
    }
    /// The input record has the compiled target lock ([`Condition::TargetLock`]).
    fn target_lock(&self) -> bool {
        false
    }
    /// An engine test.
    fn other(&self, _test: &EngineTest) -> bool {
        false
    }
    /// The external condition `name` that no named condition of the list resolves holds: a
    /// state the engine sets, such as the hit facts of a reaction table (`blocked`,
    /// `damaged_front`, `GRIT_Broken`).
    fn external(&self, _name: &str) -> bool {
        false
    }
}

/// What the tests of an action list read from a character: its Mannequin tags (any case), the
/// markers its playing fragment sets and its inputs that are on; no other state.
#[derive(Debug, Clone, Copy, Default)]
pub struct CageState<'a> {
    /// Its tags.
    pub tags: &'a [&'a str],
    /// The markers of its fragment.
    pub markers: &'a [&'a str],
    /// Its inputs that are on.
    pub inputs: &'a [&'a str],
}

impl CageWorld for CageState<'_> {
    fn tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|own| own.eq_ignore_ascii_case(tag))
    }

    fn marker(&self, marker: &str) -> bool {
        self.markers
            .iter()
            .any(|own| own.eq_ignore_ascii_case(marker))
    }

    fn input(&self, input: &str) -> bool {
        self.inputs.contains(&input)
    }
}

/// The item classes an equipment test names: the `RequiredClass` of each `RequiredClass` element
/// under it, at any depth.
fn required_classes(node: &Node) -> Vec<String> {
    let mut classes = Vec::new();
    let mut open: Vec<&Node> = node.children.iter().collect();
    while let Some(child) = open.pop() {
        if child.name == REQUIRED_CLASS_ELEMENT
            && let Some(class) = child.attribute(REQUIRED_CLASS_ATTRIBUTE)
        {
            classes.push(class.to_owned());
        }
        open.extend(child.children.iter());
    }
    classes.sort();
    classes
}

impl Condition {
    /// `True`: the condition of an activity in no branch.
    #[must_use]
    pub const fn always() -> Self {
        Self::True
    }

    /// Whether it reads more of the character than its tags and markers (an input, an ability,
    /// an effect, a slot, an equipment or another test): it holds or not only at run time.
    pub fn reads_state(&self) -> bool {
        match self {
            Self::All(parts) | Self::Any(parts) => parts.iter().any(Self::reads_state),
            Self::Not(part) => part.reads_state(),
            other => other.test_element().is_some(),
        }
    }

    fn of(node: &Node) -> Self {
        let parts = || node.children.iter().map(Self::of).collect();
        let attribute = |key| node.attribute(key).unwrap_or_default().to_owned();
        let flag = |key| {
            node.attribute(key)
                .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE))
        };
        let whole = |key| {
            node.attribute(key)
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or_default()
        };
        // The action's own fragment, or the one it names.
        let fragment = || {
            (node.attribute(USE_HOST_FRAGMENT_ATTRIBUTE) != Some(TRUE_VALUE))
                .then(|| node.attribute(FRAGMENT_NAME_ATTRIBUTE))
                .flatten()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        };
        match test_name(&node.name) {
            AND_ELEMENT | TEST_GROUP_ELEMENT => Self::All(parts()),
            OR_ELEMENT => Self::Any(parts()),
            NOT_ELEMENT => Self::Not(Box::new(Self::All(parts()))),
            TRUE_ELEMENT => Self::True,
            TAG_TEST_ELEMENT => Self::Tag(
                node.attribute(TAG_NAME_ATTRIBUTE)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            MARKER_TEST_ELEMENT => Self::Marker(
                node.attribute(MARKER_NAME_ATTRIBUTE)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            INPUT_TEST_ELEMENT => Self::Input(InputTest {
                name: attribute(INPUT_NAME_ATTRIBUTE),
                back_ticks: whole(BACK_TICKS_ATTRIBUTE),
                cancel: node
                    .attribute(BACK_TICK_CANCEL_ATTRIBUTE)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                ignore_slowdown: flag(IGNORE_SLOWDOWN_ATTRIBUTE),
            }),
            EXTERNAL_TEST_ELEMENT => Self::External(attribute(CONDITION_NAME_ATTRIBUTE)),
            ACTION_STATUS_TEST_ELEMENT => Self::ActionStatus {
                action: attribute(ACTION_NAME_ATTRIBUTE),
                status: ActionPhase::of(node.attribute(STATUS_ATTRIBUTE)),
                time: TimeTest::of(
                    node,
                    ACTIVE_TIME_ATTRIBUTE,
                    ACTIVE_TIME_COMPARISON_ATTRIBUTE,
                ),
            },
            FRAGMENT_PLAYING_TEST_ELEMENT => Self::FragmentPlaying {
                fragment: fragment(),
                time: TimeTest::of(
                    node,
                    FRAGMENT_TIME_ATTRIBUTE,
                    FRAGMENT_TIME_COMPARISON_ATTRIBUTE,
                ),
            },
            FRAGMENT_DONE_TEST_ELEMENT => Self::FragmentDone {
                fragment: fragment(),
                exit_offset_ms: node
                    .attribute(EXIT_OFFSET_ATTRIBUTE)
                    .and_then(|offset| offset.parse::<f64>().ok())
                    // A fraction of a fragment's length.
                    .map_or(DEFAULT_EXIT_OFFSET_MS, |seconds| {
                        (seconds * MS_PER_SECOND).round() as u32
                    }),
            },
            ABILITY_MOVE_TEST_ELEMENT => Self::AbilityMove {
                ability: attribute(ABILITY_NAME_ATTRIBUTE),
                back_ticks: whole(BACK_TICKS_ATTRIBUTE),
                hold_ticks: whole(HOLD_TICKS_ATTRIBUTE),
            },
            COOLDOWN_TEST_ELEMENT => Self::Cooldown(CooldownTest {
                ability: attribute(ABILITY_ID_ATTRIBUTE),
                infinite: flag(INFINITE_COOLDOWN_ATTRIBUTE),
            }),
            MOVE_SPEED_TEST_ELEMENT => Self::MoveSpeed {
                centi_mps: node
                    .attribute(SPEED_VALUE_ATTRIBUTE)
                    .and_then(|value| value.trim().parse::<f64>().ok())
                    .map_or(0, |value| (value * CENTI_PER_UNIT).round() as i32),
                compare: ValueCompare::of(
                    node.attribute(SHORT_COMPARISON_ATTRIBUTE)
                        .or_else(|| node.attribute(COMPARISON_ATTRIBUTE)),
                ),
                output: node
                    .attribute(OUTPUT_VELOCITY_ATTRIBUTE)
                    .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
            },
            ANALOG_TEST_ELEMENT => Self::AnalogInput(AnalogTest::of(node)),
            MANA_COST_TEST_ELEMENT => Self::ManaCost {
                cost: attribute(COST_ID_ATTRIBUTE),
                compare: compare_of(node.attribute(COMPARISON_ATTRIBUTE)),
            },
            CHARGE_TEST_ELEMENT => Self::ChargeAmount {
                compare: compare_of(node.attribute(COMPARISON_ATTRIBUTE)),
                value: node
                    .attribute(COMPARISON_VALUE_ATTRIBUTE)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_default(),
            },
            STATUS_EFFECT_TEST_ELEMENT => {
                let named = |key| {
                    node.attribute(key)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                };
                Self::StatusEffect(StatusTest {
                    effect: named(STATUS_EFFECT_ATTRIBUTE),
                    category: named(STATUS_CATEGORY_ATTRIBUTE),
                    stack: stack_test(
                        node.attribute(COMPARISON_ATTRIBUTE),
                        node.attribute(STACK_SIZE_ATTRIBUTE),
                    ),
                    owned_only: flag(OWNED_EFFECTS_ATTRIBUTE),
                    predicted: flag(PREDICTED_EFFECTS_ATTRIBUTE),
                })
            }
            DAMAGED_BY_ANGLE_TEST_ELEMENT => {
                let degrees = |name: &str| {
                    node.attribute(name)
                        .and_then(|value| value.trim().parse::<f64>().ok())
                        // Whole degrees between -180 and 180.
                        .map_or(0, |value| value.round() as i32)
                };
                Self::DamagedByAngle {
                    min_deg: degrees(ANGLE_MIN_ATTRIBUTE),
                    max_deg: degrees(ANGLE_MAX_ATTRIBUTE),
                    tolerance_centi_deg: node
                        .attribute(ANGLE_TOLERANCE_TEST_ATTRIBUTE)
                        .and_then(|value| value.trim().parse::<f64>().ok())
                        // A tolerance of a few hundredths of a degree.
                        .map_or(0, |value| (value * HUNDREDTHS_PER_UNIT).round() as i32),
                }
            }
            ABILITY_ACTIVE_TEST_ELEMENT => Self::AbilityActive(attribute(ABILITY_NAME_ATTRIBUTE)),
            ITEM_IN_SLOT_TEST_ELEMENT => Self::ItemInSlot(SlotTest {
                slot: attribute(SLOT_ALIAS_ATTRIBUTE),
                // Every retail test writes both; without them the test asks for an item.
                valid: node
                    .attribute(REQUIRE_SLOT_VALID_ATTRIBUTE)
                    .is_none_or(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
                active: flag(REQUIRE_SLOT_ACTIVE_ATTRIBUTE),
            }),
            TAG_IN_SLOT_TEST_ELEMENT => Self::TagInSlot {
                tag: attribute(TAG_NAME_ATTRIBUTE),
                slot: attribute(SLOT_ALIAS_ATTRIBUTE),
            },
            CONFIG_VAR_TEST_ELEMENT => Self::ConfigVar(attribute(STACK_VAR_ATTRIBUTE)),
            REQUIRED_EQUIPMENT_TEST_ELEMENT => Self::RequiredEquipment(required_classes(node)),
            _ => Self::Other(EngineTest::of(node)),
        }
    }

    /// Whether it holds for a character with the tags `tags` (any case) whose fragment sets the
    /// markers `markers`, and no other state: no input, status effect, active ability or lock,
    /// so [`Condition::Other`] is false.
    pub fn holds(&self, tags: &[&str], markers: &[&str]) -> bool {
        self.holds_in(&CageState {
            tags,
            markers,
            inputs: &[],
        })
    }

    /// Whether it holds for a character in `world`; an unnamed [`Condition::External`] is
    /// false.
    pub fn holds_in(&self, world: &dyn CageWorld) -> bool {
        match self {
            Self::All(parts) => parts.iter().all(|part| part.holds_in(world)),
            Self::Any(parts) => parts.iter().any(|part| part.holds_in(world)),
            Self::Not(part) => !part.holds_in(world),
            Self::True => true,
            Self::Tag(tag) => world.tag(tag),
            Self::Marker(marker) => world.marker(marker),
            Self::Input(test) => world.input_test(test),
            Self::External(name) => world.external(name),
            Self::ActionStatus {
                action,
                status,
                time,
            } => world.action_status(action, *status, *time),
            Self::FragmentPlaying { fragment, time } => {
                world.fragment_playing(fragment.as_deref(), *time)
            }
            Self::FragmentDone {
                fragment,
                exit_offset_ms,
            } => world.fragment_done(fragment.as_deref(), *exit_offset_ms),
            Self::AbilityMove {
                ability,
                back_ticks,
                hold_ticks,
            } => world.ability_move(ability, *back_ticks, *hold_ticks),
            Self::Cooldown(test) => world.cooldown(test),
            Self::MoveSpeed {
                centi_mps,
                compare,
                output,
            } => world.move_speed(*centi_mps, *compare, *output),
            Self::AnalogInput(test) => world.analog_input(test),
            Self::ManaCost { cost, compare } => world.mana_cost(cost, *compare),
            Self::ChargeAmount { compare, value } => world.charge_amount(*compare, *value),
            Self::StatusEffect(test) => world.status_effect(test),
            Self::DamagedByAngle {
                min_deg,
                max_deg,
                tolerance_centi_deg,
            } => world.damaged_by_angle(*min_deg, *max_deg, *tolerance_centi_deg),
            Self::AbilityActive(ability) => world.ability_active(ability),
            Self::ItemInSlot(test) => world.item_in_slot(test),
            Self::TagInSlot { tag, slot } => world.tag_in_slot(tag, slot),
            Self::ConfigVar(variable) => world.config_var(variable),
            Self::RequiredEquipment(classes) => world.required_equipment(classes),
            Self::TargetLock => world.target_lock(),
            Self::Other(test) => world.other(test),
        }
    }

    /// The condition with each [`Condition::External`] put in its place, itself resolved, down
    /// to [`MAX_EXTERNAL_DEPTH`] names deep: the compiled body of the name where the client runs
    /// one ([`compiled::condition`]), else the condition `named` names so.
    fn resolved(self, named: &[(String, Condition)], depth: usize) -> Self {
        let parts = |parts: Vec<Self>| {
            parts
                .into_iter()
                .map(|part| part.resolved(named, depth))
                .collect()
        };
        match self {
            Self::All(list) => Self::All(parts(list)),
            Self::Any(list) => Self::Any(parts(list)),
            Self::Not(part) => Self::Not(Box::new(part.resolved(named, depth))),
            Self::External(name) if depth < MAX_EXTERNAL_DEPTH => compiled::condition(&name)
                .or_else(|| {
                    named
                        .iter()
                        .find(|(own, _)| same_condition_name(own, &name))
                        .map(|(_, condition)| condition)
                })
                .map_or(Self::External(name), |condition| {
                    condition.clone().resolved(named, depth + 1)
                }),
            other => other,
        }
    }

    /// The element name of a test that reads more than tags and markers (an input, a named
    /// condition, an action, a fragment, an ability, a cooldown, mana, an effect, a slot or
    /// another test); `None` for the logic elements, `True`, a tag and a marker.
    pub fn test_element(&self) -> Option<&str> {
        Some(match self {
            Self::All(_)
            | Self::Any(_)
            | Self::Not(_)
            | Self::True
            | Self::Tag(_)
            | Self::Marker(_) => {
                return None;
            }
            Self::Input(_) => INPUT_TEST_ELEMENT,
            Self::External(_) => EXTERNAL_TEST_ELEMENT,
            Self::ActionStatus { .. } => ACTION_STATUS_TEST_ELEMENT,
            Self::FragmentPlaying { .. } => FRAGMENT_PLAYING_TEST_ELEMENT,
            Self::FragmentDone { .. } => FRAGMENT_DONE_TEST_ELEMENT,
            Self::AbilityMove { .. } => ABILITY_MOVE_TEST_ELEMENT,
            Self::Cooldown(_) => COOLDOWN_TEST_ELEMENT,
            Self::MoveSpeed { .. } => MOVE_SPEED_TEST_ELEMENT,
            Self::AnalogInput(_) => ANALOG_TEST_ELEMENT,
            Self::ManaCost { .. } => MANA_COST_TEST_ELEMENT,
            Self::ChargeAmount { .. } => CHARGE_TEST_ELEMENT,
            Self::StatusEffect(_) => STATUS_EFFECT_TEST_ELEMENT,
            Self::DamagedByAngle { .. } => DAMAGED_BY_ANGLE_TEST_ELEMENT,
            Self::AbilityActive(_) => ABILITY_ACTIVE_TEST_ELEMENT,
            Self::ItemInSlot(_) => ITEM_IN_SLOT_TEST_ELEMENT,
            Self::TagInSlot { .. } => TAG_IN_SLOT_TEST_ELEMENT,
            Self::ConfigVar(_) => CONFIG_VAR_TEST_ELEMENT,
            Self::RequiredEquipment(_) => REQUIRED_EQUIPMENT_TEST_ELEMENT,
            Self::TargetLock => TARGET_LOCK_TEST,
            Self::Other(test) => &test.name,
        })
    }

    /// Whether a part of it is the test of element name `element` ([`Self::test_element`]).
    pub fn tests(&self, element: &str) -> bool {
        match self {
            Self::All(parts) | Self::Any(parts) => parts.iter().any(|part| part.tests(element)),
            Self::Not(part) => part.tests(element),
            other => other.test_element() == Some(element),
        }
    }

    /// The markers it tests, in order.
    pub fn markers(&self) -> Vec<&str> {
        match self {
            Self::All(parts) | Self::Any(parts) => parts.iter().flat_map(Self::markers).collect(),
            Self::Not(part) => part.markers(),
            Self::Marker(marker) => vec![marker.as_str()],
            _ => Vec::new(),
        }
    }

    /// The parts that keep it from holding in `world`: through each `All`, the parts that do
    /// not hold; any other part that does not hold is itself one. Empty when it holds.
    pub fn failing_parts<'a>(&'a self, world: &dyn CageWorld) -> Vec<&'a Self> {
        match self {
            Self::All(parts) => parts
                .iter()
                .flat_map(|part| part.failing_parts(world))
                .collect(),
            other if other.holds_in(world) => Vec::new(),
            other => vec![other],
        }
    }
}

/// One row of an `AnimationDrivenMotion` activity: what it sets, each `None` where the row
/// leaves it out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MotionRow {
    /// `MotionMultiplier`: the factor on the animation's root motion.
    pub multiplier: Option<f32>,
    /// `Decel` on the ground plane (the character's x and y), m/s².
    pub decel_mps2: Option<[f32; 2]>,
    /// `InheritVelocity`: the motion keeps the character's velocity at the start.
    pub inherit_velocity: Option<bool>,
    /// `InheritVelocityMaxSpeed`, m/s.
    pub inherit_max_mps: Option<f32>,
}

impl MotionRow {
    fn of(node: &Node) -> Self {
        let number = |key| node.attribute(key)?.trim().parse::<f32>().ok();
        Self {
            multiplier: number(MOTION_MULTIPLIER_ATTRIBUTE),
            decel_mps2: node.attribute(DECEL_ATTRIBUTE).and_then(|text| {
                let mut parts = text
                    .split(VECTOR_SEPARATOR)
                    .map(|part| part.trim().parse().ok());
                Some([parts.next()??, parts.next()??])
            }),
            inherit_velocity: node
                .attribute(INHERIT_VELOCITY_ATTRIBUTE)
                .map(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
            inherit_max_mps: number(INHERIT_MAX_SPEED_ATTRIBUTE),
        }
    }

    /// The row with each value it leaves out taken from `base`.
    #[must_use]
    pub fn or(self, base: Self) -> Self {
        Self {
            multiplier: self.multiplier.or(base.multiplier),
            decel_mps2: self.decel_mps2.or(base.decel_mps2),
            inherit_velocity: self.inherit_velocity.or(base.inherit_velocity),
            inherit_max_mps: self.inherit_max_mps.or(base.inherit_max_mps),
        }
    }
}

/// An action's `AnimationDrivenMotion` activity: the animation's root motion moves the
/// character, not its movement input.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrivenMotion {
    /// The `Default` row.
    pub default: MotionRow,
    /// The `Conditional` rows: the named condition and the row, in file order.
    pub conditionals: Vec<(String, MotionRow)>,
}

impl DrivenMotion {
    fn of(node: &Node) -> Self {
        let mut motion = Self::default();
        for row in &node.children {
            if row.name == DEFAULT_ELEMENT {
                motion.default = MotionRow::of(row);
            } else if row.name == CONDITIONAL_ELEMENT
                && let Some(name) = row.attribute(ACTION_LIST_NAME_ATTRIBUTE)
            {
                motion
                    .conditionals
                    .push((name.to_owned(), MotionRow::of(row)));
            }
        }
        motion
    }

    /// The row for a character with the tags `tags` whose fragment sets the markers `markers`:
    /// the first conditional whose condition (by `condition`) holds, its left-out values the
    /// default's, else the default (Inferred: the rows of the build's attacks read in file
    /// order).
    pub fn row<'a>(
        &self,
        condition: impl Fn(&str) -> Option<&'a Condition>,
        tags: &[&str],
        markers: &[&str],
    ) -> MotionRow {
        self.conditionals
            .iter()
            .find(|(name, _)| condition(name).is_some_and(|test| test.holds(tags, markers)))
            .map_or(self.default, |(_, row)| row.or(self.default))
    }
}

/// One action of an action list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Action {
    /// `Name`.
    pub name: String,
    /// `FragmentName`.
    pub fragment: String,
    /// `Priority` (0 when it names none): the client's action queue starts the higher first
    /// (findings `2026-12-03-cage-engine.md` of the research repository, section 6; 3 player
    /// actions name one).
    pub priority: i32,
    /// The spells its activities cast, in file order.
    pub casts: Vec<SpellCast>,
    /// The slice triggers its `TriggerEntity` activities run, in file order.
    pub triggers: Vec<EntityTrigger>,
    /// Its `Death` activity, when one is among its activities (no mob list has one under a branch).
    pub death: Option<DeathActivity>,
    /// Its `ReviveFromDeathsDoor` activity, when one is directly among its activities.
    pub revive: Option<ReviveActivity>,
    /// The orders of its `AIAssignOrder` activities to those that its character called, each with
    /// the conditions of the branches it is in; `True` for an unconditional one.
    pub orders: Vec<(Condition, String)>,
    /// Its activation on a status effect: an `<ActivationCondition>` whose `And` holds one test
    /// `<IfHasStatusEffect>` (not under a `Not`), the effect and the rest of the `And`.
    pub on_status_effect: Option<(String, Condition)>,
    /// The Mannequin tags its `SetMannequinTag` activities name, in file order (any `OnEnter`
    /// and `OnExit`, in any branch).
    pub sets_tags: Vec<String>,
    /// Its `SetMannequinTag` activities, in file order, with the branches they are in.
    pub tag_activities: Vec<TagActivity>,
    /// Its `AnimationDrivenMotion` activity, when one is among its activities (not under a
    /// branch).
    pub driven_motion: Option<DrivenMotion>,
    /// Its `<ActivationCondition>`: it starts while this holds; `None` when it has none (it
    /// does not start by itself).
    pub activation: Option<Condition>,
    /// Its `<DeactivationCondition>`: it stops when this holds; `None` when it has none.
    pub deactivation: Option<Condition>,
    /// Its active ability parts; `None` for an action that tests and performs no ability.
    pub ability: Option<AbilityUse>,
    /// Its `ActivateBlock` activities (mob lists), in file order.
    pub block_activities: Vec<BlockActivity>,
    /// Its stamina activities (mob lists).
    pub stamina: StaminaActivities,
    /// The heart rune charge it takes when it starts.
    pub charge_take: Option<ChargeTake>,
    /// Its `ClearActiveAbilityMoveInput` activities, in file order, in any branch.
    pub move_clears: Vec<MoveClear>,
    /// Its `ClearMannequinTagGroup` activities, in file order, in any branch.
    pub group_clears: Vec<GroupClear>,
    /// The `<Conditional>` cases of its `ChangeActionFragment` activities that play another
    /// fragment in its place (`UseDefaultFragment="false"` with a `FragmentName`), in file
    /// order: the first whose condition holds plays (`baseai_stagger.actionlist`:
    /// `Reaction_Staggered` plays `r_Stagger_F` for `damaged_front`, `r_Stagger_B` for
    /// `damaged_back`, else its own `r_Stagger`).
    pub fragment_cases: Vec<FragmentCase>,
    /// Its state activities (weapon tags from a slot, sheathing, input clears and toggles, the
    /// weapon option in use, status effects), in file order, with the branches they are in.
    pub state_activities: Vec<StateActivity>,
    /// Its body motion activities (`CameraRelativeFacing`, `InputRelativeFacing`,
    /// `AnimationDrivenMotion`), in file order, with the branches they are in.
    pub motion_activities: Vec<MotionActivity>,
    /// Its `SetWeaponAccuracyBonus` activities, in file order, with the branches they are in.
    pub accuracy_activities: Vec<AccuracyActivity>,
}

/// A body motion activity ([`BodyMotion`]): the body turns or moves by its entry, the first
/// `<Conditional>` whose named condition holds, else its `<Default>` (Observed: the entry pick
/// of `InputRelativeFacing` `FUN_142a731f0` and `CameraRelativeFacing` `FUN_142a730e0`). Each
/// entry has the constructor's values where it leaves a value out, not its `<Default>`'s, and
/// an entry whose value does not read is not kept ([`crate::mannequin_motion`]).
pub type MotionActivity = CasedActivity<BodyMotion>;

/// An activity whose entry is the first `<Conditional>` whose named condition holds, else its
/// `<Default>` ([`MotionActivity`], [`AccuracyActivity`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CasedActivity<C> {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: Condition,
    /// A reinstall of its action ends it and starts it again.
    #[serde(default)]
    pub resets: bool,
    /// Its `<Conditional>` entries, in file order: the named condition (resolved) and the entry.
    pub cases: Vec<(Condition, C)>,
    /// Its `<Default>` entry.
    pub default: Option<C>,
}

impl<C> CasedActivity<C> {
    /// The entry it uses in `world`: the first `<Conditional>` whose condition holds, else its
    /// `<Default>`.
    pub fn case_in(&self, world: &dyn CageWorld) -> Option<&C> {
        self.cases
            .iter()
            .find(|(condition, _)| condition.holds_in(world))
            .map(|(_, case)| case)
            .or(self.default.as_ref())
    }

    /// This activity with its conditions resolved from the list's own `conditions`.
    fn resolved(self, conditions: &[(String, Condition)]) -> Self {
        Self {
            condition: self.condition.resolved(conditions, 0),
            cases: self
                .cases
                .into_iter()
                .map(|(condition, case)| (condition.resolved(conditions, 0), case))
                .collect(),
            ..self
        }
    }

    /// Each of its conditions passed through `resolve`.
    fn resolve_each(&mut self, resolve: impl Fn(&mut Condition)) {
        resolve(&mut self.condition);
        self.cases
            .iter_mut()
            .for_each(|(condition, _)| resolve(condition));
    }
}

/// A `SetWeaponAccuracyBonus` activity: the weapon accuracy bonus of the character's stance and
/// movement while it runs ([`AccuracyBonus`]).
pub type AccuracyActivity = CasedActivity<AccuracyBonus>;

/// One entry of a `SetWeaponAccuracyBonus` activity: `StanceBonus` and `MovementBonus`, each
/// `None` where the entry leaves it out. The client's entry reader (`FUN_142bb85b0`) reads the
/// two attributes into the entry at `+0x8` and `+0xc` and leaves an absent one at the entry's
/// constructor value (Unknown: that value; the constructor of `MovementAccuracyBonus` sets the
/// none value -101, `DAT_14811ba40`). Inferred: an absent bonus leaves the component's value as
/// it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AccuracyBonus {
    /// `StanceBonus`.
    pub stance: Option<f32>,
    /// `MovementBonus`.
    pub movement: Option<f32>,
}

impl AccuracyBonus {
    /// The entry `entry`; `None` when it sets neither bonus.
    fn of(entry: &Node) -> Option<Self> {
        let read = |key| entry.attribute(key).and_then(|value| value.parse().ok());
        let bonus = Self {
            stance: read(STANCE_BONUS_ATTRIBUTE),
            movement: read(MOVEMENT_BONUS_ATTRIBUTE),
        };
        (bonus != Self::default()).then_some(bonus)
    }
}

/// A `<Conditional>` case of a `ChangeActionFragment` activity: while its named condition holds
/// as the action starts, the action plays `fragment`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FragmentCase {
    /// The named condition of the case, and those of the branches the activity is in.
    pub condition: Condition,
    /// `FragmentName`.
    pub fragment: String,
}

/// A `ConsumeCharge` activity: the heart rune charge an action takes as it starts, when its
/// condition holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChargeTake {
    /// `ChargeToConsume`, charge points (0 to 100).
    pub amount: u32,
    /// The condition of its `IfThenElse` branch.
    pub condition: Condition,
}

/// A `ClearActiveAbilityMoveInput` activity: the newest key press of the mapped ability
/// `ability` stops counting for the `IfActiveAbilityMoveName` tests as the action starts
/// (`OnEnter="Clear"`) or as it stops (`OnExit="Clear"`). Observed
/// (`playeractions_ability_bow.actionlist`, build 25810808): `Bow_Penetrating_Ready` clears
/// `Ability_Bow_PenetratingShot` as it starts and `Bow_Penetrating_Aim_SubState` as it stops, so
/// the press that readied the shot does not fire it through the aim's `Shoot_Bow_PenetratingShot`
/// test (`IfActiveAbilityMoveName BackTicks="15"`, or a click).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MoveClear {
    /// `AbilityName`.
    pub ability: String,
    /// `OnEnter="Clear"`.
    pub on_enter: bool,
    /// `OnExit="Clear"`.
    pub on_exit: bool,
}

/// A `ClearMannequinTagGroup` activity: every tag of the Mannequin tag group `group` goes off as
/// the action starts (`OnEnter="Clear"`) or as it stops (`OnExit="Clear"`). Observed (`playeractions_ability_bow.actionlist`, build 25810808):
/// `Bow_Penetrating_Aim_SubState`, `Bow_Smoke_Aim_SubState` and `Bow_RainOfArrows_AimSubState`
/// clear the `Aiming` group (`PenetratingAim`, `SmokeAim`, `HeavyAim`, `Aim`, ...) as they stop:
/// an aim that another ability ends leaves no aim tag behind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupClear {
    /// The conditions of the branches it is in; `True` for none (Observed:
    /// `playeractions_nav.actionlist`'s `Nav_Stop` clears `NavigationType` in the branch "Reset
    /// Nav Tags after settling", once its `PreventNav` and `ResumeNav` markers are over).
    #[serde(default = "Condition::always")]
    pub condition: Condition,
    /// A reinstall of its action ends it and starts it again (`ResetWhenReinstalled="true"` on
    /// it or on a branch it is in).
    #[serde(default)]
    pub resets: bool,
    /// `TagGroupName`.
    pub group: String,
    /// `OnEnter="Clear"`.
    pub on_enter: bool,
    /// `OnExit="Clear"`.
    pub on_exit: bool,
}

/// How a cast activity aims its spell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CastKind {
    /// `CastSpell`: from the caster, as its spell row says.
    Plain,
    /// `CastSpellRaycast`: where the caster's aim ray meets something.
    Raycast,
    /// `CastSpellTargeting`: at the point the player picks with its targeting slice.
    Targeting,
    /// `ChannelSpell`: from the caster while the action runs (Observed: the fire staff's
    /// `Ability_Fire_Staff_FlameThrower` channels `FireStaff_FlameThrower`, its only damage
    /// spell; `playeractions_ability_firemagic.actionlist`, build 25810808).
    Channel,
}

/// What a tag activity does to its tag when it starts or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TagChange {
    /// `Set`.
    Set,
    /// `Unset` (or `UnSet`).
    Unset,
    /// Any other value (`NoEffect`, none): the tag stays as it is.
    Keep,
}

impl TagChange {
    fn of(value: Option<&str>) -> Self {
        match value {
            Some(SET_VALUE) => Self::Set,
            Some(value) if UNSET_VALUES.contains(&value) => Self::Unset,
            _ => Self::Keep,
        }
    }
}

/// One case of a tag activity: its tag and what its start and end do to it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TagCase {
    /// `TagName`.
    pub tag: String,
    /// `OnEnter`.
    pub on_enter: TagChange,
    /// `OnExit`.
    pub on_exit: TagChange,
    /// `DelayTimer`, ms: the `OnEnter` change comes this long after the start.
    pub delay_ms: u32,
}

/// What an `ActivateBlock` activity does to the block when it starts or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BlockChange {
    /// `ActivateOffHandWeapon` or `ActivateMainHandWeapon`: the block rises.
    Raise,
    /// `Deactivate`: the block falls.
    Lower,
    /// Any other value: the block stays as it is.
    Keep,
}

impl BlockChange {
    fn of(value: Option<&str>) -> Self {
        match value {
            Some(value) if BLOCK_RAISE_VALUES.contains(&value) => Self::Raise,
            Some(BLOCK_LOWER_VALUE) => Self::Lower,
            _ => Self::Keep,
        }
    }
}

/// An `ActivateBlock` activity: while the conditions of the branches it is in hold, it is on;
/// its `<Default>` raises or lowers the block when it starts and ends (the `<Conditional>` cases
/// only choose the weapon hand, which the server does not need).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlockActivity {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: Condition,
    /// `OnEnter`.
    pub on_enter: BlockChange,
    /// `OnExit`.
    pub on_exit: BlockChange,
}

/// The stamina activities of an action, each with the conditions of the branches it is in.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StaminaActivities {
    /// `DisableStaminaRegen` with `OnEnter="Disable"`: no regen while it is on.
    pub regen_off: Option<Condition>,
    /// `ResetStamina` with `OnExit="Reset"`: the stamina is full again when it ends.
    pub reset_on_exit: Option<Condition>,
    /// `ActivateGrit` with `OnEnter="Activate"`: the grit is on while it runs (the
    /// `ActivateGrit` action of `baseai_stagger.actionlist`: "This allows the character to
    /// always take Stamina damage").
    pub grit_on: Option<Condition>,
}

/// A `SetMannequinTag` activity: while the conditions of the branches it is in hold, it is on;
/// it starts with the case of its first `<Conditional Name>` whose named condition holds, else
/// with its `<Default>`, and that case's `OnEnter` and `OnExit` change the tag when it starts
/// and ends (Inferred from the lists: the `Default` and `Conditional` names, and tags set with
/// `OnExit="NoEffect"` that a later action unsets, as the musket's `ReloadRequired`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TagActivity {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: Condition,
    /// A reinstall of its action ends it and starts it again with the case that holds then
    /// (`ResetWhenReinstalled="true"` on it or on a branch it is in; 131 of the 2,258 player
    /// `SetMannequinTag` activities, such as `Nav`'s speed tag `Walk`, `Run` or `Sprint`).
    #[serde(default)]
    pub resets: bool,
    /// Its `<Conditional>` cases: the named condition (resolved) and the case.
    pub cases: Vec<(Condition, TagCase)>,
    /// Its `<Default>` case; `None` without a tag name.
    pub default: Option<TagCase>,
}

impl TagActivity {
    /// The case it starts with in `world`.
    pub fn case_in(&self, world: &dyn CageWorld) -> Option<&TagCase> {
        self.cases
            .iter()
            .find(|(condition, _)| condition.holds_in(world))
            .map(|(_, case)| case)
            .or(self.default.as_ref())
    }
}

/// What a case of a state activity changes: the state of the character that the action lists
/// test and that the server keeps for the runner of the player's lists.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StateCase {
    /// `SetMannequinTagFromSource TagSource SourceSlot`: the Mannequin tags of the item in a
    /// slot (`TagSource="PaperdollSlot"`: the paper doll slot `SourceSlot`, such as
    /// `ACTIVE_MAIN_HAND_WEAPON`) go on or off.
    SourceTags {
        /// `TagSource`.
        source: String,
        /// `SourceSlot`.
        slot: String,
        /// `OnEnter`.
        on_enter: TagChange,
        /// `OnExit`.
        on_exit: TagChange,
    },
    /// `SheatheWeapon SheatheOption SlotToSheathe`: the item in the slot is sheathed
    /// (`Sheathe`) or drawn (`UnSheathe`); `Set` does so, `Unset` does the other.
    Sheathe {
        /// `SlotToSheathe`.
        slot: String,
        /// `SheatheOption="Sheathe"`, else draw.
        sheathe: bool,
        /// `OnEnter`.
        on_enter: TagChange,
        /// `OnExit`.
        on_exit: TagChange,
    },
    /// `ClearInput InputName`: the input reads off until it is let go and pressed again
    /// (`Clear`).
    ClearInput {
        /// `InputName`.
        input: String,
        /// `OnEnter="Clear"`.
        on_enter: bool,
        /// `OnExit="Clear"`.
        on_exit: bool,
    },
    /// `SetToggleInput InputName OnEnter="ToggleOff"` (the only value of the player lists):
    /// the toggled input (such as `block`) goes off as the action starts.
    ToggleOff {
        /// `InputName`.
        input: String,
    },
    /// `SetActiveWeapon WeaponOption`: the weapon option in use (such as `heart-gem-slot`)
    /// is set as the action starts and, with `OnExit="Unset"`, put back as it ends.
    ActiveWeapon {
        /// `WeaponOption`.
        option: String,
        /// `OnExit="Unset"`.
        unset_on_exit: bool,
    },
    /// `ModifyStatusEffects`: status effects go on and come off the character.
    StatusEffects(StatusEffectChange),
    /// `SetReactionFragment ReactionTablePath`: as the activity comes on, its action plays the
    /// fragment of the first row of the reaction table whose power level and tests hold for the
    /// hit the character took (the player lists name one table,
    /// `PlayerReactionTableHarness.sbs`; Observed comment of `playeractions_reaction`: "This needs
    /// to be after any tag changes").
    ReactionFragment {
        /// `ReactionTablePath`.
        table: String,
    },
    /// `ClearDamaged`: as the activity comes on, the hit the character took is gone, so the
    /// damage tests read no hit (Observed comment of `playeractions_reaction`: "This needs to be
    /// after SetReactionFragment").
    ClearDamaged,
    /// `PlayerEmoteController` (`playeractions_social.actionlist`, action `Emote`): as the
    /// activity comes on, its action plays the fragment of the emote the input record names, in
    /// place of its own. Observed (`NewWorld.exe` build 25810808): the activity's enter
    /// `FUN_142b495f0` (slot 12 of its vtable `0x148114be8`) reads the emote id at `+0x474` of
    /// the current input record (context slot 0x70), takes the emote's fragment name from the
    /// static emote data (`FUN_1430396a0`) and gives the action that fragment (action slot
    /// 0x108) when the action's fragment table holds its CRC-32; its exit `FUN_142b491c0` ends
    /// the emote on the character's emote controller (`FUN_143042040`).
    EmoteController,
    /// `BlockEmotes` (`playeractions_interact.actionlist`, action `AzothStaff_Barrier`): while
    /// the activity is on, the character plays no emote. Observed (`NewWorld.exe` build
    /// 25810808, class registered at `FUN_142a8d9d0`, vtable `0x1481075d0`): its enter
    /// `FUN_142a926d0` calls `FUN_14304e590(controller, 1)`, which ends the playing emote and
    /// sets the controller's block flag (`+0xde`); its exit `FUN_142a92080` clears the flag. The
    /// `IsEmoteEnabled` test (`FUN_142c5c4e0`) is false while the flag is set.
    BlockEmotes,
    /// `SetLoadedAmmo`: the shots loaded in the weapon in the hand are set as the activity
    /// comes on (`OnEnter="Set"`) or goes off (`OnExit="Set"`); `None` is `NoEffect`. Observed
    /// (`playeractions_ability_blunderbuss.actionlist`, build 25810808): the Mortar Shot loads 3
    /// shots at its `MortarChargeComplete` marker (4 under `MobileOverload`) and
    /// `Ability_Blunderbuss_MortarShot_Active` empties the weapon as it ends; the blunderbuss's
    /// reload loads it full at its `WeaponReloaded` marker (`playeractions_firearms`).
    LoadedAmmo {
        /// `OnEnter="Set"`.
        on_enter: Option<AmmoLoad>,
        /// `OnExit="Set"`.
        on_exit: Option<AmmoLoad>,
    },
    /// `DisableInteractor` or `DisableInteractions`: the character can interact (`Enable`) or
    /// cannot (`Disable`) from the change on, until another change; `None` is `NoEffect`.
    Interactor {
        /// `OnEnter`.
        on_enter: Option<bool>,
        /// `OnExit`.
        on_exit: Option<bool>,
    },
}

/// The shots a `SetLoadedAmmo` case loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AmmoLoad {
    /// `FullReload="true"`: as many as the weapon holds.
    Full,
    /// `AmmoCount`: that many.
    Count(u8),
}

impl AmmoLoad {
    /// The load of a `<Default>` or `<Conditional>` entry of a `SetLoadedAmmo`: a full reload,
    /// else its `AmmoCount`; `None` with neither.
    fn of(entry: &Node) -> Option<Self> {
        if entry
            .attribute(FULL_RELOAD_ATTRIBUTE)
            .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE))
        {
            return Some(Self::Full);
        }
        entry
            .attribute(AMMO_COUNT_ATTRIBUTE)
            .and_then(|count| count.trim().parse().ok())
            .map(Self::Count)
    }
}

/// A case of a `ModifyStatusEffects` activity: the status effects (`EffectId`s, in file order)
/// it puts on and takes off the character as its activity comes on and goes off. Its rows are
/// read whole, an empty case too: a `<Conditional>` case with no row changes nothing while its
/// condition holds (895 activities in the player lists of build 25810808, 499 of them in an
/// `IfThenElse` branch, such as the ranged attacks' `Sprint_Delay_Timer` under
/// `Not IsMelee`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StatusEffectChange {
    /// `EffectsToApplyOnEnter`.
    pub apply_on_enter: Vec<String>,
    /// `EffectsToRemoveOnEnter`.
    pub remove_on_enter: Vec<String>,
    /// `EffectsToApplyOnExit`.
    pub apply_on_exit: Vec<String>,
    /// `EffectsToRemoveOnExit`.
    pub remove_on_exit: Vec<String>,
    /// `OnlyRemoveOneStack="true"`: a removal takes one stack off.
    pub one_stack: bool,
    /// `OnlyRemoveOwnedStatusEffects="true"`: a removal takes off only an effect the character
    /// applied itself.
    pub owned_only: bool,
}

impl StatusEffectChange {
    /// Reads the `<Default>` or `<Conditional>` entry `entry` of a `ModifyStatusEffects`.
    fn of(entry: &Node) -> Self {
        let ids = |element: &str| -> Vec<String> {
            entry
                .children
                .iter()
                .filter(|rows| rows.name == element)
                .flat_map(|rows| &rows.children)
                .filter(|child| child.name == EFFECT_ID_ELEMENT)
                .filter_map(|child| child.attribute(EFFECT_ID_ATTRIBUTE))
                .map(str::to_owned)
                .collect()
        };
        let on = |key: &str| {
            entry
                .attribute(key)
                .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE))
        };
        Self {
            apply_on_enter: ids(APPLY_ON_ENTER_ELEMENT),
            remove_on_enter: ids(REMOVE_ON_ENTER_ELEMENT),
            apply_on_exit: ids(APPLY_ON_EXIT_ELEMENT),
            remove_on_exit: ids(REMOVE_ON_EXIT_ELEMENT),
            one_stack: on(ONLY_ONE_STACK_ATTRIBUTE),
            owned_only: on(ONLY_OWNED_ATTRIBUTE),
        }
    }
}

/// A state activity (see [`StateCase`]), with its `<Conditional>` cases and its `<Default>`, as
/// a [`TagActivity`] has them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StateActivity {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: Condition,
    /// A reinstall of its action ends it and starts it again.
    pub resets: bool,
    /// Its `<Conditional>` cases: the named condition (resolved) and the case.
    pub cases: Vec<(Condition, StateCase)>,
    /// Its `<Default>` case.
    pub default: Option<StateCase>,
}

impl StateActivity {
    /// The case it starts with in `world`: the first `<Conditional>` whose condition holds, else
    /// its `<Default>`.
    pub fn case_in(&self, world: &dyn CageWorld) -> Option<&StateCase> {
        self.cases
            .iter()
            .find(|(condition, _)| condition.holds_in(world))
            .map(|(_, case)| case)
            .or(self.default.as_ref())
    }
}

/// One spell an action casts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpellCast {
    /// The conditions of the branches it is in; `True` for an unconditional cast.
    pub condition: Condition,
    /// The `SpellData` id.
    pub spell: String,
    /// How it aims.
    pub kind: CastKind,
}

/// One `TriggerEntity` activity: the client runs the slice's `TriggerEntityComponent` of that
/// name (type 3135).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntityTrigger {
    /// The conditions of the branches it is in; `True` for an unconditional one.
    pub condition: Condition,
    /// `Default TriggerName`.
    pub name: String,
}

/// A `ReviveFromDeathsDoor` activity: the action stands its character up.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReviveActivity {
    /// How long after the start of the action, s; `None` for `TriggerOption="OnExit"`: at its
    /// end.
    pub after_s: Option<f32>,
    /// `HealthPercent`: the share of its max health it has then.
    pub health_share: f32,
}

/// A `Death` activity: the action kills its character.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DeathActivity {
    /// How long after the start of the action, s; `None` for `TriggerOption="OnExit"`: at its
    /// end. Observed: with no `TriggerOption` it comes on the start (`Minion_Despawn`: 186 of 199
    /// retail plays, most within 70 ms).
    pub after_s: Option<f32>,
    /// `ClearContributors="true"`: no player gets credit for it.
    pub clears_credit: bool,
}

/// The active ability parts of an action (the `playeractions_ability_*` lists).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AbilityUse {
    /// `IfActiveAbilityMoveName AbilityName` of its activation (not under a `Not`): the mapped
    /// ability whose key starts it.
    pub move_name: Option<String>,
    /// `IfManaCost CostID` of its activation (not under a `Not`): the cost the mana must cover.
    pub mana_cost: Option<String>,
    /// `IfCooldownTimer AbilityID` of its activation under a `Not`: the cooldowns that must be
    /// over.
    pub needs_ready: Vec<String>,
    /// `PerformActiveAbility AbilityName` activities, in file order, once each.
    pub performs: Vec<String>,
    /// `SetCooldownTimer` activities, in file order, but the
    /// [`AbilityUse::fragment_cooldowns`]: each starts its cooldown as its branches come to hold
    /// or stop holding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cooldowns: Vec<CooldownActivity>,
    /// `SetCooldownTimer AbilityID` activities under a branch whose only test is that a named
    /// fragment plays (`IfFragmentPlaying FragmentName`, no `FragmentTime`), in file order, once
    /// each: the cooldown starts as that fragment starts to play, not as the action starts.
    /// Observed (build 25810808, the 123 `SetCooldownTimer` of the 63 player lists, all in
    /// `Activities`): one, `Firearm_AimShoot_SubState`'s `Ability_Musket_StoppingPower` under
    /// `IfFragmentPlaying Firearm_Shoot_Primary_Upperbody_StoppingPower`, the aim's shot that
    /// Stopping Power's key plays; the aim's own shot is the musket's aimed shot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fragment_cooldowns: Vec<FragmentCooldown>,
}

/// One `SetCooldownTimer` activity ([`AbilityUse::cooldowns`]). The client reads `OnEnter` and
/// `OnExit` each as a time first, else as a `SetCooldownTimerOptions` name (Observed:
/// `FUN_142b7e820` parses the float, and the name only while the float keeps its unset `-1.0`;
/// with a time the option is `Enable`). Inferred from the player lists (build 25810808): with no
/// `OnEnter` the cooldown starts as the activity comes on (the 86 ability actions that set their
/// cooldown under `Not Ability_Startup` give no `OnEnter`), and with no `OnExit` it does nothing
/// as it goes off (`Hatchet_Berserk_Cooldown` sets the endless cooldown with no `OnExit` and the
/// real one in a second activity with `OnEnter="NoEffect" OnExit="Enable"`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CooldownActivity {
    /// The conditions of the branches it is in; `True` for none.
    pub condition: Condition,
    /// A reinstall of its action ends it and starts it again (`ResetWhenReinstalled="true"` on
    /// it or on a branch it is in).
    #[serde(default)]
    pub resets: bool,
    /// `AbilityID`.
    pub ability: String,
    /// `IndefiniteCooldown="true"`: the cooldown has no end until a later activity sets it.
    #[serde(default)]
    pub indefinite: bool,
    /// What it does as it comes on.
    pub on_enter: CooldownStart,
    /// What it does as it goes off.
    pub on_exit: CooldownStart,
}

impl CooldownActivity {
    /// The length of the cooldown that `start` (its [`Self::on_enter`] or [`Self::on_exit`])
    /// starts; `None` when it starts none. An endless one stays endless with a time (no list
    /// gives both).
    pub const fn length(&self, start: CooldownStart) -> Option<CooldownLength> {
        match start {
            CooldownStart::NoEffect => None,
            _ if self.indefinite => Some(CooldownLength::Endless),
            CooldownStart::Enable => Some(CooldownLength::Table),
            CooldownStart::Time { ms } => Some(CooldownLength::Fixed { ms }),
        }
    }
}

/// What a `SetCooldownTimer` activity does as it comes on or goes off
/// ([`CooldownActivity::on_enter`], [`CooldownActivity::on_exit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CooldownStart {
    /// `Enable`: it starts the ability's cooldown of the `Cooldowns_Player` table.
    Enable,
    /// `NoEffect`: nothing.
    NoEffect,
    /// A time (`OnEnter="1.0"`, seconds): it starts a cooldown of that length. Observed in the
    /// lists: `PowerLoadResets` sets 0.1 on a teleport, `Musket_PowerShot_Upperbody` 1.0 on a
    /// loaded Powder Burn, `FireStaff_FlameThrower_Stagger_CD` 2.5, the spear's artifact
    /// javelin 20.
    Time {
        /// The time, ms.
        ms: u32,
    },
}

impl CooldownStart {
    /// The value `value` of an `OnEnter` or `OnExit` attribute; `default` without one.
    fn of(value: Option<&str>, default: Self) -> Self {
        let Some(value) = value.map(str::trim) else {
            return default;
        };
        if let Ok(seconds) = value.parse::<f32>() {
            // A time of some seconds.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a time of a few seconds"
            )]
            return Self::Time {
                ms: (seconds * MS_PER_S).round().max(0.0) as u32,
            };
        }
        if value.eq_ignore_ascii_case(NO_EFFECT_VALUE) {
            Self::NoEffect
        } else {
            Self::Enable
        }
    }
}

/// How long a cooldown that a `SetCooldownTimer` activity starts runs
/// ([`CooldownActivity::length`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CooldownLength {
    /// The ability's time in the `Cooldowns_Player` table.
    Table,
    /// The activity's own time, ms.
    Fixed {
        /// The time, ms.
        ms: u32,
    },
    /// No end (`IndefiniteCooldown`): only the `IsInfinite` cooldown test sees it as endless.
    Endless,
}

/// A cooldown that a fragment of an action starts as it starts to play
/// ([`AbilityUse::fragment_cooldowns`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FragmentCooldown {
    /// `IfFragmentPlaying FragmentName`.
    pub fragment: String,
    /// `SetCooldownTimer AbilityID`.
    pub ability: String,
}

/// The child `element` of `action` (`<ActivationCondition>`, ...) as one condition: all its parts.
/// The condition of `action`'s `element`; `None` without one, and for an empty element: an
/// action with `<ActivationCondition/>` does not start by itself (`playeractions_attack`'s
/// `Attack_Sprint`, which a sprint fragment's transition clip starts; the intro's `IslandStart`;
/// the server-started `Stun`).
fn condition_of(action: &Node, element: &str) -> Option<Condition> {
    action
        .children
        .iter()
        .find(|child| child.name == element)
        .filter(|test| !test.children.is_empty())
        .map(|test| Condition::All(test.children.iter().map(Condition::of).collect()))
}

/// The tests named `element` of `node` and below, split by whether a `Not` holds them.
fn tests<'a>(node: &'a Node, element: &str, negated: bool, found: &mut Vec<(&'a Node, bool)>) {
    for child in &node.children {
        if child.name == element {
            found.push((child, negated));
        }
        tests(child, element, negated ^ (child.name == NOT_ELEMENT), found);
    }
}

/// The values of attribute `key` of the elements `element` below `node`, once each, in order.
fn attribute_values(node: &Node, element: &str, key: &str) -> Vec<String> {
    let mut nodes = Vec::new();
    node.descendants(element, &mut nodes);
    let mut values: Vec<String> = Vec::new();
    for value in nodes
        .into_iter()
        .flat_map(|found| std::iter::once(found).chain(&found.children))
        .filter_map(|found| found.attribute(key))
    {
        if !values.iter().any(|own| own == value) {
            values.push(value.to_owned());
        }
    }
    values
}

fn ability_use(action: &Node) -> Option<AbilityUse> {
    let activation = action
        .children
        .iter()
        .find(|child| child.name == ACTIVATION_CONDITION_ELEMENT);
    let found = |element: &str| {
        let mut found = Vec::new();
        if let Some(activation) = activation {
            tests(activation, element, false, &mut found);
        }
        found
    };
    let first_positive = |element: &str, key: &str| {
        found(element)
            .into_iter()
            .find(|(_, negated)| !negated)
            .and_then(|(test, _)| test.attribute(key).map(str::to_owned))
    };
    let (fragment_cooldowns, cooldowns) = cooldowns(action);
    let ability = AbilityUse {
        move_name: first_positive(ABILITY_MOVE_TEST_ELEMENT, ABILITY_NAME_ATTRIBUTE),
        mana_cost: first_positive(MANA_COST_TEST_ELEMENT, COST_ID_ATTRIBUTE),
        needs_ready: found(COOLDOWN_TEST_ELEMENT)
            .into_iter()
            .filter(|(_, negated)| *negated)
            .filter_map(|(test, _)| test.attribute(ABILITY_ID_ATTRIBUTE).map(str::to_owned))
            .collect(),
        performs: attribute_values(action, PERFORM_ABILITY_ELEMENT, ABILITY_NAME_ATTRIBUTE),
        cooldowns,
        fragment_cooldowns,
    };
    (ability.move_name.is_some()
        || !ability.performs.is_empty()
        || !ability.cooldowns.is_empty()
        || !ability.fragment_cooldowns.is_empty())
    .then_some(ability)
}

/// The `SetCooldownTimer` activities of `action`, in file order: those of a branch whose only
/// test is that a named fragment plays, once each ([`AbilityUse::fragment_cooldowns`]), and the
/// others with their branches ([`AbilityUse::cooldowns`]).
fn cooldowns(action: &Node) -> (Vec<FragmentCooldown>, Vec<CooldownActivity>) {
    let mut of_fragments: Vec<FragmentCooldown> = Vec::new();
    let mut with_branches: Vec<CooldownActivity> = Vec::new();
    walk_activities(action, &mut |node, condition, resets| {
        if node.name != SET_COOLDOWN_ELEMENT {
            return false;
        }
        let cases: Vec<Condition> = node
            .children
            .iter()
            .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
            .filter_map(|entry| entry.attribute(CASE_NAME_ATTRIBUTE))
            .map(|name| Condition::External(name.to_owned()))
            .collect();
        for (entry, ability) in std::iter::once(node)
            .chain(&node.children)
            .filter_map(|own| Some((own, own.attribute(ABILITY_ID_ATTRIBUTE)?)))
        {
            let condition = cooldown_entry_condition(entry, &condition, &cases);
            match lone_fragment_test(&condition) {
                Some(fragment) => {
                    let cooldown = FragmentCooldown {
                        fragment: fragment.to_owned(),
                        ability: ability.to_owned(),
                    };
                    if !of_fragments.contains(&cooldown) {
                        of_fragments.push(cooldown);
                    }
                }
                None => with_branches.push(CooldownActivity {
                    condition: condition.clone(),
                    resets,
                    ability: ability.to_owned(),
                    indefinite: entry
                        .attribute(INDEFINITE_COOLDOWN_ATTRIBUTE)
                        .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
                    on_enter: CooldownStart::of(
                        entry.attribute(ON_ENTER_ATTRIBUTE),
                        CooldownStart::Enable,
                    ),
                    on_exit: CooldownStart::of(
                        entry.attribute(ON_EXIT_ATTRIBUTE),
                        CooldownStart::NoEffect,
                    ),
                }),
            }
        }
        true
    });
    (of_fragments, with_branches)
}

/// The condition under which entry `entry` of a `SetCooldownTimer` activity in branches
/// `branch` is on: a `<Conditional Name>` entry only while its named condition holds too, and a
/// `<Default>` beside the named `cases` only while none of them holds. Inferred from the one
/// player `Conditional` cooldown entry (build 25810808, `Ability_Blunderbuss_MortarShot_Active`):
/// its `Default` does nothing and its `MortarChargeHasBeenFired` case starts Mortar Shot's
/// cooldown as the action ends, so the cooldown starts after a fired mortar only; when the
/// client picks the case is Unknown.
fn cooldown_entry_condition(entry: &Node, branch: &Condition, cases: &[Condition]) -> Condition {
    let own = match entry.name.as_str() {
        CONDITIONAL_ELEMENT => entry
            .attribute(CASE_NAME_ATTRIBUTE)
            .map(|name| Condition::External(name.to_owned())),
        DEFAULT_ELEMENT if !cases.is_empty() => {
            Some(Condition::Not(Box::new(Condition::Any(cases.to_vec()))))
        }
        _ => None,
    };
    own.map_or_else(
        || branch.clone(),
        |own| Condition::All(vec![branch.clone(), own]),
    )
}

/// The fragment that branch condition `condition` ([`walk_activities`]) only tests the play of:
/// one `IfFragmentPlaying` of a named fragment with no time, under no other test.
fn lone_fragment_test(condition: &Condition) -> Option<&str> {
    match condition {
        Condition::All(parts) if parts.len() == 1 => lone_fragment_test(&parts[0]),
        Condition::FragmentPlaying {
            fragment: Some(fragment),
            time: None,
        } => Some(fragment),
        _ => None,
    }
}

fn driven_motion(action: &Node) -> Option<DrivenMotion> {
    action
        .children
        .iter()
        .filter(|child| child.name == ACTIVITIES_ELEMENT)
        .flat_map(|activities| &activities.children)
        .find(|activity| activity.name == DRIVEN_MOTION_ELEMENT)
        .map(DrivenMotion::of)
}

/// The parts of the `And` elements from `node` down, `And` inside `And` flattened.
fn and_parts<'a>(node: &'a Node, parts: &mut Vec<&'a Node>) {
    for child in &node.children {
        if child.name == AND_ELEMENT {
            and_parts(child, parts);
        } else {
            parts.push(child);
        }
    }
}

fn on_status_effect(action: &Node) -> Option<(String, Condition)> {
    let test = action
        .children
        .iter()
        .find(|child| child.name == ACTIVATION_CONDITION_ELEMENT)?;
    let mut parts = Vec::new();
    and_parts(test, &mut parts);
    let (effects, rest): (Vec<&Node>, Vec<&Node>) = parts
        .into_iter()
        .partition(|part| part.name == STATUS_EFFECT_TEST_ELEMENT);
    let [effect] = effects.as_slice() else {
        return None;
    };
    Some((
        effect.attribute(STATUS_EFFECT_ATTRIBUTE)?.to_owned(),
        Condition::All(rest.into_iter().map(Condition::of).collect()),
    ))
}

fn sets_tags(action: &Node) -> Vec<String> {
    let mut found = Vec::new();
    action.descendants(SET_TAG_ELEMENT, &mut found);
    found
        .into_iter()
        .flat_map(|set| &set.children)
        .filter(|child| child.name == DEFAULT_ELEMENT)
        .filter_map(|default| default.attribute(TAG_NAME_ATTRIBUTE).map(str::to_owned))
        .collect()
}

/// The spells its activities cast, each with the conditions of the branches it is in (`True`
/// for an unconditional cast), in file order.
fn casts(action: &Node) -> Vec<SpellCast> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, _| {
        let Some((spell, kind)) = spell_of(activity) else {
            return false;
        };
        found.push(SpellCast {
            condition,
            spell: spell.to_owned(),
            kind,
        });
        true
    });
    found
}

/// What the `Default` of each `element` activity of `action` names in `attribute`, with the
/// conditions of the branches it is in, in file order.
fn named_in_branches(action: &Node, element: &str, attribute: &str) -> Vec<(Condition, String)> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, _| {
        if activity.name != element {
            return false;
        }
        if let Some(name) = activity
            .children
            .iter()
            .find(|child| child.name == DEFAULT_ELEMENT)
            .and_then(|default| default.attribute(attribute))
        {
            found.push((condition, name.to_owned()));
        }
        true
    });
    found
}

/// The `Default` of the activity `element` directly among the activities of `action`.
fn activity_default<'a>(action: &'a Node, element: &str) -> Option<&'a Node> {
    action
        .children
        .iter()
        .filter(|child| child.name == ACTIVITIES_ELEMENT)
        .flat_map(|activities| &activities.children)
        .find(|activity| activity.name == element)?
        .children
        .iter()
        .find(|child| child.name == DEFAULT_ELEMENT)
}

/// The `ReviveFromDeathsDoor` activity of `action`; `None` also for one without a health share,
/// whose share the client's default gives.
fn revive_activity(action: &Node) -> Option<ReviveActivity> {
    let default = activity_default(action, REVIVE_ELEMENT)?;
    let at_end = default.attribute(TRIGGER_OPTION_ATTRIBUTE) == Some(ON_EXIT_VALUE);
    let number = |name| default.attribute(name)?.trim().parse::<f32>().ok();
    Some(ReviveActivity {
        after_s: (!at_end).then_some(number(REVIVE_DELAY_ATTRIBUTE).unwrap_or_default()),
        health_share: number(REVIVE_HEALTH_ATTRIBUTE)?,
    })
}

/// The `Death` activity directly among the activities of `action`.
fn death_activity(action: &Node) -> Option<DeathActivity> {
    let default = activity_default(action, DEATH_ELEMENT)?;
    let at_end = default.attribute(TRIGGER_OPTION_ATTRIBUTE) == Some(ON_EXIT_VALUE);
    let delay_s = default
        .attribute(DEATH_DELAY_ATTRIBUTE)
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or_default();
    Some(DeathActivity {
        after_s: (!at_end).then_some(delay_s),
        clears_credit: default
            .attribute(CLEAR_CONTRIBUTORS_ATTRIBUTE)
            .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE)),
    })
}

/// The spell an activity casts and how: `<CastSpell><Default SpellName>`, or a raycast,
/// targeting or channel cast that names it.
fn spell_of(activity: &Node) -> Option<(&str, CastKind)> {
    match activity.name.as_str() {
        CAST_SPELL_ELEMENT => Some((
            activity
                .children
                .iter()
                .find(|child| child.name == DEFAULT_ELEMENT)?
                .attribute(SPELL_NAME_ATTRIBUTE)?,
            CastKind::Plain,
        )),
        CAST_RAYCAST_ELEMENT => {
            Some((activity.attribute(SPELL_NAME_ATTRIBUTE)?, CastKind::Raycast))
        }
        CAST_TARGETING_ELEMENT => Some((
            activity.attribute(SPELL_NAME_ATTRIBUTE)?,
            CastKind::Targeting,
        )),
        CAST_CHANNEL_ELEMENT => {
            Some((activity.attribute(SPELL_NAME_ATTRIBUTE)?, CastKind::Channel))
        }
        _ => None,
    }
}

/// The `SetMannequinTag` activities of `action` (named cases unresolved), each with the
/// conditions of the branches it is in, in file order. A `SetMannequinTag` with several
/// `<Default>` entries gives one activity per entry, each on the same branches: the first with
/// the `<Conditional>` cases (Observed: `Nav_Stop` of `playeractions_nav.actionlist` unsets
/// `ForwardNav`, `BackNav`, `LeftNav` and `RightNav` as it ends with four `<Default>` entries
/// in one activity, the only such activity of the 64 player lists; none has cases).
fn tag_activities(action: &Node) -> Vec<TagActivity> {
    let case = |entry: &Node| {
        Some(TagCase {
            tag: entry.attribute(TAG_NAME_ATTRIBUTE)?.to_owned(),
            on_enter: TagChange::of(entry.attribute(ON_ENTER_ATTRIBUTE)),
            on_exit: TagChange::of(entry.attribute(ON_EXIT_ATTRIBUTE)),
            // A delay of a few seconds.
            delay_ms: entry
                .attribute(DELAY_ATTRIBUTE)
                .and_then(|delay| delay.trim().parse::<f64>().ok())
                .map_or(0, |delay| (delay.max(0.0) * MS_PER_SECOND).round() as u32),
        })
    };
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, resets| {
        if activity.name != SET_TAG_ELEMENT {
            return false;
        }
        let mut defaults = activity
            .children
            .iter()
            .filter(|entry| entry.name == DEFAULT_ELEMENT)
            .map(case);
        found.push(TagActivity {
            condition: condition.clone(),
            resets,
            cases: activity
                .children
                .iter()
                .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
                .filter_map(|entry| {
                    let name = entry.attribute(CASE_NAME_ATTRIBUTE)?;
                    Some((Condition::External(name.to_owned()), case(entry)?))
                })
                .collect(),
            default: defaults.next().flatten(),
        });
        found.extend(defaults.flatten().map(|default| TagActivity {
            condition: condition.clone(),
            resets,
            cases: Vec::new(),
            default: Some(default),
        }));
        true
    });
    found
}

/// The body motion activities of `action` (named entries unresolved, [`MotionActivity`]), each
/// with the conditions of the branches it is in, in file order. The client finds an entry's
/// `Name` in any case ([`crate::mannequin_motion`]).
fn motion_activities(action: &Node) -> Vec<MotionActivity> {
    cased_activities(action, &BODY_MOTION_ELEMENTS, body_motion)
}

/// The `SetWeaponAccuracyBonus` activities of `action` (named conditions not resolved yet), with
/// the branches they are in, in file order.
fn accuracy_activities(action: &Node) -> Vec<AccuracyActivity> {
    cased_activities(action, &[WEAPON_ACCURACY_ELEMENT], |_, entry| {
        AccuracyBonus::of(entry)
    })
}

/// The activities of `action` named in `kinds` (named conditions not resolved yet), with the
/// branches they are in, in file order; `read` reads an entry of an activity of a kind.
fn cased_activities<C>(
    action: &Node,
    kinds: &[&str],
    read: impl Fn(&str, &Node) -> Option<C>,
) -> Vec<CasedActivity<C>> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, resets| {
        let kind = activity.name.as_str();
        if !kinds.contains(&kind) {
            return false;
        }
        found.push(CasedActivity {
            condition,
            resets,
            cases: activity
                .children
                .iter()
                .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
                .filter_map(|entry| {
                    let name = entry.attribute_any_case(CASE_NAME_ATTRIBUTE)?;
                    Some((Condition::External(name.to_owned()), read(kind, entry)?))
                })
                .collect(),
            default: activity
                .children
                .iter()
                .find(|entry| entry.name == DEFAULT_ELEMENT)
                .and_then(|entry| read(kind, entry)),
        });
        true
    });
    found
}

/// The fragment cases of the `ChangeActionFragment` activities of `action` (named conditions
/// not resolved yet), in file order: each activity's `<Conditional>` cases, then its
/// `<Default>` when it names a fragment (`UseDefaultFragment="false"`; 34 player activities,
/// such as the great axe's `Ability_GreatAxe_Whirlwind_Upgrade` in the branch of its upgrade).
fn fragment_cases(action: &Node) -> Vec<FragmentCase> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, _| {
        if activity.name != CHANGE_FRAGMENT_ELEMENT {
            return false;
        }
        // The `<Conditional>` cases first, then the `<Default>`: the first that holds plays.
        let cases = activity
            .children
            .iter()
            .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
            .chain(
                activity
                    .children
                    .iter()
                    .filter(|entry| entry.name == DEFAULT_ELEMENT),
            );
        found.extend(cases.filter_map(|entry| {
            if entry.attribute(USE_DEFAULT_FRAGMENT_ATTRIBUTE) != Some(FALSE_VALUE) {
                return None;
            }
            let fragment = entry
                .attribute(FRAGMENT_NAME_ATTRIBUTE)
                .filter(|fragment| !fragment.is_empty())?;
            let mut parts = vec![condition.clone()];
            if entry.name == CONDITIONAL_ELEMENT {
                parts.push(Condition::External(
                    entry.attribute(CASE_NAME_ATTRIBUTE)?.to_owned(),
                ));
            }
            Some(FragmentCase {
                condition: Condition::All(parts),
                fragment: fragment.to_owned(),
            })
        }));
        true
    });
    found
}

/// The `ActivateBlock` activities of `action`, each with the conditions of the branches it is in,
/// in file order.
fn block_activities(action: &Node) -> Vec<BlockActivity> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, _| {
        if activity.name != ACTIVATE_BLOCK_ELEMENT {
            return false;
        }
        if let Some(default) = activity
            .children
            .iter()
            .find(|entry| entry.name == DEFAULT_ELEMENT)
        {
            found.push(BlockActivity {
                condition,
                on_enter: BlockChange::of(default.attribute(ON_ENTER_ATTRIBUTE)),
                on_exit: BlockChange::of(default.attribute(ON_EXIT_ATTRIBUTE)),
            });
        }
        true
    });
    found
}

/// A `ComparisonType` value as a comparison; `GreaterThanOrEqual` and an unknown one compare
/// as at least.
fn compare_of(value: Option<&str>) -> ManaCompare {
    match value {
        Some(LESS_THAN) => ManaCompare::Below,
        Some(LESS_THAN_OR_EQUAL) => ManaCompare::AtMost,
        Some(EQUAL) => ManaCompare::Equal,
        _ => ManaCompare::AtLeast,
    }
}

/// The heart rune charge `action` takes (`ConsumeCharge` with `OnEnter="Take"`), with the
/// condition of its `IfThenElse` branch (`True` outside one).
fn charge_take(action: &Node) -> Option<ChargeTake> {
    let mut found = None;
    walk_activities(action, &mut |activity, condition, _| {
        if activity.name != CONSUME_CHARGE_ELEMENT {
            return false;
        }
        let take = activity
            .children
            .iter()
            .find(|entry| entry.name == DEFAULT_ELEMENT)
            .filter(|entry| entry.attribute(ON_ENTER_ATTRIBUTE) == Some(TAKE_VALUE))
            .and_then(|entry| entry.attribute(CHARGE_TO_CONSUME_ATTRIBUTE))
            .and_then(|amount| amount.parse().ok());
        if let Some(amount) = take
            && found.is_none()
        {
            found = Some(ChargeTake { amount, condition });
        }
        true
    });
    found
}

/// The `ClearActiveAbilityMoveInput` activities of `action`, in file order, in any branch.
fn move_clears(action: &Node) -> Vec<MoveClear> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, _, _| {
        if activity.name != CLEAR_MOVE_ELEMENT {
            return false;
        }
        found.extend(
            activity
                .children
                .iter()
                .filter(|entry| entry.name == DEFAULT_ELEMENT)
                .filter_map(|entry| {
                    Some(MoveClear {
                        ability: entry.attribute(ABILITY_NAME_ATTRIBUTE)?.to_owned(),
                        on_enter: entry.attribute(ON_ENTER_ATTRIBUTE) == Some(CLEAR_VALUE),
                        on_exit: entry.attribute(ON_EXIT_ATTRIBUTE) == Some(CLEAR_VALUE),
                    })
                }),
        );
        true
    });
    found
}

/// The `ClearMannequinTagGroup` activities of `action`, each with the conditions of the
/// branches it is in, in file order.
fn group_clears(action: &Node) -> Vec<GroupClear> {
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, resets| {
        if activity.name != CLEAR_TAG_GROUP_ELEMENT {
            return false;
        }
        found.extend(
            activity
                .children
                .iter()
                .filter(|entry| entry.name == DEFAULT_ELEMENT)
                .filter_map(|entry| {
                    Some(GroupClear {
                        condition: condition.clone(),
                        resets,
                        group: entry.attribute(TAG_GROUP_NAME_ATTRIBUTE)?.to_owned(),
                        on_enter: entry.attribute(ON_ENTER_ATTRIBUTE) == Some(CLEAR_VALUE),
                        on_exit: entry.attribute(ON_EXIT_ATTRIBUTE) == Some(CLEAR_VALUE),
                    })
                }),
        );
        true
    });
    found
}

/// The state activities of `action` (named cases unresolved: [`StateCase`], status effects
/// too), each with the conditions of the branches it is in, in file order. An activity with several `<Default>` entries gives one
/// activity per entry, the first with the `<Conditional>` cases (as [`tag_activities`]).
fn state_activities(action: &Node) -> Vec<StateActivity> {
    fn case(kind: &str, entry: &Node) -> Option<StateCase> {
        let text = |key| entry.attribute(key).unwrap_or_default().to_owned();
        let change = |key| TagChange::of(entry.attribute(key));
        let cleared = |key| entry.attribute(key) == Some(CLEAR_VALUE);
        Some(match kind {
            SOURCE_TAGS_ELEMENT => StateCase::SourceTags {
                source: text(TAG_SOURCE_ATTRIBUTE),
                slot: text(SOURCE_SLOT_ATTRIBUTE),
                on_enter: change(ON_ENTER_ATTRIBUTE),
                on_exit: change(ON_EXIT_ATTRIBUTE),
            },
            SHEATHE_ELEMENT => StateCase::Sheathe {
                slot: text(SLOT_TO_SHEATHE_ATTRIBUTE),
                sheathe: entry.attribute(SHEATHE_OPTION_ATTRIBUTE) == Some(SHEATHE_VALUE),
                on_enter: change(ON_ENTER_ATTRIBUTE),
                on_exit: change(ON_EXIT_ATTRIBUTE),
            },
            CLEAR_INPUT_ELEMENT => StateCase::ClearInput {
                input: entry.attribute(INPUT_NAME_ATTRIBUTE)?.to_owned(),
                on_enter: cleared(ON_ENTER_ATTRIBUTE),
                on_exit: cleared(ON_EXIT_ATTRIBUTE),
            },
            TOGGLE_INPUT_ELEMENT => {
                if entry.attribute(ON_ENTER_ATTRIBUTE) != Some(TOGGLE_OFF_VALUE) {
                    return None;
                }
                StateCase::ToggleOff {
                    input: entry.attribute(INPUT_NAME_ATTRIBUTE)?.to_owned(),
                }
            }
            ACTIVE_WEAPON_ELEMENT => StateCase::ActiveWeapon {
                option: entry.attribute(WEAPON_OPTION_ATTRIBUTE)?.to_owned(),
                unset_on_exit: entry.attribute(ON_EXIT_ATTRIBUTE) == Some(UNSET_VALUE),
            },
            MODIFY_STATUS_EFFECTS_ELEMENT => {
                StateCase::StatusEffects(StatusEffectChange::of(entry))
            }
            REACTION_FRAGMENT_ELEMENT => StateCase::ReactionFragment {
                table: entry.attribute(REACTION_TABLE_PATH_ATTRIBUTE)?.to_owned(),
            },
            CLEAR_DAMAGED_ELEMENT => StateCase::ClearDamaged,
            EMOTE_CONTROLLER_ELEMENT => StateCase::EmoteController,
            BLOCK_EMOTES_ELEMENT => StateCase::BlockEmotes,
            LOADED_AMMO_ELEMENT => {
                let load = AmmoLoad::of(entry)?;
                let set = |key| (entry.attribute(key) == Some(SET_VALUE)).then_some(load);
                StateCase::LoadedAmmo {
                    on_enter: set(ON_ENTER_ATTRIBUTE),
                    on_exit: set(ON_EXIT_ATTRIBUTE),
                }
            }
            _ if INTERACTOR_ELEMENTS.contains(&kind) => {
                let can_interact = |key| match entry.attribute(key) {
                    Some(INTERACTOR_DISABLE_VALUE) => Some(false),
                    Some(INTERACTOR_ENABLE_VALUE) => Some(true),
                    _ => None,
                };
                StateCase::Interactor {
                    on_enter: can_interact(ON_ENTER_ATTRIBUTE),
                    on_exit: can_interact(ON_EXIT_ATTRIBUTE),
                }
            }
            _ => return None,
        })
    }
    let mut found = Vec::new();
    walk_activities(action, &mut |activity, condition, resets| {
        let kind = activity.name.as_str();
        if ![
            SOURCE_TAGS_ELEMENT,
            SHEATHE_ELEMENT,
            CLEAR_INPUT_ELEMENT,
            TOGGLE_INPUT_ELEMENT,
            ACTIVE_WEAPON_ELEMENT,
            MODIFY_STATUS_EFFECTS_ELEMENT,
            REACTION_FRAGMENT_ELEMENT,
            LOADED_AMMO_ELEMENT,
        ]
        .contains(&kind)
            && !INTERACTOR_ELEMENTS.contains(&kind)
            && !ENTRYLESS_ELEMENTS.contains(&kind)
        {
            return false;
        }
        // An activity with no settings is its own single case (`<ClearDamaged/>`).
        let entryless = [activity];
        let mut defaults = activity
            .children
            .iter()
            .filter(|entry| entry.name == DEFAULT_ELEMENT)
            .chain(
                entryless
                    .into_iter()
                    .filter(|_| ENTRYLESS_ELEMENTS.contains(&kind)),
            )
            .map(|entry| case(kind, entry));
        found.push(StateActivity {
            condition: condition.clone(),
            resets,
            cases: activity
                .children
                .iter()
                .filter(|entry| entry.name == CONDITIONAL_ELEMENT)
                .filter_map(|entry| {
                    let name = entry.attribute(CASE_NAME_ATTRIBUTE)?;
                    Some((Condition::External(name.to_owned()), case(kind, entry)?))
                })
                .collect(),
            default: defaults.next().flatten(),
        });
        found.extend(defaults.flatten().map(|default| StateActivity {
            condition: condition.clone(),
            resets,
            cases: Vec::new(),
            default: Some(default),
        }));
        true
    });
    found
}

/// The stamina activities of `action` (the first of each kind).
fn stamina_activities(action: &Node) -> StaminaActivities {
    let mut found = StaminaActivities::default();
    walk_activities(action, &mut |activity, condition, _| {
        let default = activity
            .children
            .iter()
            .find(|entry| entry.name == DEFAULT_ELEMENT);
        match activity.name.as_str() {
            DISABLE_REGEN_ELEMENT => {
                if default.and_then(|entry| entry.attribute(ON_ENTER_ATTRIBUTE))
                    == Some(REGEN_OFF_VALUE)
                {
                    found.regen_off.get_or_insert(condition);
                }
                true
            }
            RESET_STAMINA_ELEMENT => {
                if default.and_then(|entry| entry.attribute(ON_EXIT_ATTRIBUTE))
                    == Some(STAMINA_RESET_VALUE)
                {
                    found.reset_on_exit.get_or_insert(condition);
                }
                true
            }
            ACTIVATE_GRIT_ELEMENT => {
                if default.and_then(|entry| entry.attribute(ON_ENTER_ATTRIBUTE))
                    == Some(GRIT_ON_VALUE)
                {
                    found.grit_on.get_or_insert(condition);
                }
                true
            }
            _ => false,
        }
    });
    found
}

/// Visits each activity under the `<Activities>` of `action` with the conditions of the
/// branches (`IfThenElse`) it is in (`True` for none) and whether a reinstall of the action
/// starts it again (`ResetWhenReinstalled="true"` on it or on a branch it is in), in file order;
/// `visit` tells whether it took the activity, else its children are visited.
fn walk_activities(action: &Node, visit: &mut dyn FnMut(&Node, Condition, bool) -> bool) {
    for activities in action
        .children
        .iter()
        .filter(|child| child.name == ACTIVITIES_ELEMENT)
    {
        walk_branches(activities, &[], false, visit);
    }
}

/// Whether `node` says `ResetWhenReinstalled="true"`. The six `ResetWhenInstalled` of the player
/// lists (a misspelling, on `IfThenElse` only) are not read (Inferred: the client reads the
/// attribute by its name).
fn resets_on_reinstall(node: &Node) -> bool {
    node.attribute(RESET_ON_REINSTALL_ATTRIBUTE)
        .is_some_and(|value| value.eq_ignore_ascii_case(TRUE_VALUE))
}

fn walk_branches(
    node: &Node,
    conditions: &[Condition],
    resets: bool,
    visit: &mut dyn FnMut(&Node, Condition, bool) -> bool,
) {
    for child in &node.children {
        let condition = if conditions.is_empty() {
            Condition::True
        } else {
            Condition::All(conditions.to_vec())
        };
        let resets = resets || resets_on_reinstall(child);
        if visit(child, condition, resets) {
            continue;
        }
        if child.name == IF_THEN_ELSE_ELEMENT {
            // A branch with no `IfCondition` runs its `ThenActivity`. Inferred: the client C
            // text shows only the `IfThenElse` reflection (`FUN_142b0fee0`, `FUN_142b1b3d0`), not
            // its runtime. Observed: retail `20261010-122623-479` at 387.958 s and 415.724 s,
            // `Musket_Pass_DodgeReloadSpamPrevention` went on and `Musket_ReloadStartComplete`
            // came off 65 ms later, as the clear of `Musket_Dodge_Reload`'s branch with no test
            // ("Clear ReloadRequired Tag") took `ReloadRequired` off.
            let test = child
                .children
                .iter()
                .find(|part| part.name == IF_CONDITION_ELEMENT)
                .map_or(Condition::True, |test| {
                    Condition::All(test.children.iter().map(Condition::of).collect())
                });
            for (branch, holds) in [
                (THEN_ACTIVITY_ELEMENT, true),
                (ELSE_ACTIVITY_ELEMENT, false),
            ] {
                if let Some(activity) = child.children.iter().find(|part| part.name == branch) {
                    let mut inner = conditions.to_vec();
                    inner.push(if holds {
                        test.clone()
                    } else {
                        Condition::Not(Box::new(test.clone()))
                    });
                    walk_branches(activity, &inner, resets, visit);
                }
            }
        } else {
            walk_branches(child, conditions, resets, visit);
        }
    }
}

/// A CAGE action list (`*.actionlist`): its actions and its named conditions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionList {
    /// Every `<Action>` with a `Name`, in file order (an action without a `FragmentName`, such
    /// as one that only sets a tag, has an empty fragment).
    pub actions: Vec<Action>,
    /// The named conditions of its `<Conditions>`, in file order, as the list writes them (the
    /// lookups, [`Self::condition`], give the compiled body where the client runs one).
    pub conditions: Vec<(String, Condition)>,
}

/// The named conditions of every list of `lists`, the first of each name: the client holds one
/// table of named conditions for all the lists of a character, and a list's
/// `<IfExternalCondition>` names a condition of another list in 1,092 of the player grid's
/// 1,492 uses (Observed, findings `2026-12-03-cage-engine.md` of the research repository,
/// section 4). Which of two lists' conditions of one name the client keeps is Unknown: here the
/// first in `lists` order.
pub fn shared_conditions(lists: &[ActionList]) -> Vec<(String, Condition)> {
    let mut shared: Vec<(String, Condition)> = Vec::new();
    for (name, condition) in lists.iter().flat_map(|list| &list.conditions) {
        if !shared.iter().any(|(own, _)| same_condition_name(own, name)) {
            shared.push((name.clone(), condition.clone()));
        }
    }
    shared
}

/// The named condition `name` of the character, with the names it reads put in place: the
/// compiled body where the client runs one ([`compiled::condition`]), else the one of the
/// character's one table `shared` ([`shared_conditions`]); `None` when neither has it. A fragment
/// transition's `Condition` reads its name so (Observed: the transition clip's start,
/// `FUN_14257db00`, looks the name up through the component's one table).
#[must_use]
pub fn shared_condition(shared: &[(String, Condition)], name: &str) -> Option<Condition> {
    compiled::condition(name)
        .or_else(|| {
            shared
                .iter()
                .find(|(known, _)| same_condition_name(known, name))
                .map(|(_, condition)| condition)
        })
        .map(|condition| condition.clone().resolved(shared, 1))
}

impl ActionList {
    /// This list with each [`Condition::External`] its own conditions left open put in place from
    /// `shared` ([`shared_conditions`]), in its actions and in its own named conditions (a
    /// fragment transition's `Condition` reads one of those by name, [`Self::resolved_condition`]:
    /// the weapon lists' `CanAttack_*` name `Exhausted` of `playeractions_global` and
    /// `Trigger_From_Sheathed` of `playeractions_attack`).
    #[must_use]
    pub fn resolved_with(mut self, shared: &[(String, Condition)]) -> Self {
        let resolve = |condition: &mut Condition| {
            *condition = condition.clone().resolved(shared, 0);
        };
        let own = self.conditions.clone();
        for (_, condition) in &mut self.conditions {
            *condition = condition.clone().resolved(&own, 0).resolved(shared, 0);
        }
        for action in &mut self.actions {
            action
                .casts
                .iter_mut()
                .for_each(|cast| resolve(&mut cast.condition));
            action
                .triggers
                .iter_mut()
                .for_each(|trigger| resolve(&mut trigger.condition));
            if let Some((_, rest)) = action.on_status_effect.as_mut() {
                resolve(rest);
            }
            for activity in &mut action.tag_activities {
                resolve(&mut activity.condition);
                activity
                    .cases
                    .iter_mut()
                    .for_each(|(condition, _)| resolve(condition));
            }
            action.activation.iter_mut().for_each(resolve);
            action.deactivation.iter_mut().for_each(resolve);
            action
                .block_activities
                .iter_mut()
                .for_each(|activity| resolve(&mut activity.condition));
            action
                .group_clears
                .iter_mut()
                .for_each(|clear| resolve(&mut clear.condition));
            for activity in &mut action.state_activities {
                resolve(&mut activity.condition);
                activity
                    .cases
                    .iter_mut()
                    .for_each(|(condition, _)| resolve(condition));
            }
            for activity in &mut action.motion_activities {
                activity.resolve_each(resolve);
            }
            for activity in &mut action.accuracy_activities {
                activity.resolve_each(resolve);
            }
            action
                .fragment_cases
                .iter_mut()
                .for_each(|case| resolve(&mut case.condition));
            if let Some(take) = action.charge_take.as_mut() {
                resolve(&mut take.condition);
            }
        }
        self
    }

    /// Reads `*.actionlist`.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML is not well formed.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        let mut actions = Vec::new();
        root.descendants(ACTION_ELEMENT, &mut actions);
        let conditions = named_conditions(&root);
        Ok(Self {
            actions: actions
                .into_iter()
                .filter_map(|action| {
                    Some(Action {
                        name: action.attribute(ACTION_LIST_NAME_ATTRIBUTE)?.to_owned(),
                        fragment: action
                            .attribute(FRAGMENT_NAME_ATTRIBUTE)
                            .unwrap_or_default()
                            .to_owned(),
                        priority: action
                            .attribute(ACTION_PRIORITY_ATTRIBUTE)
                            .and_then(|value| value.trim().parse().ok())
                            .unwrap_or_default(),
                        casts: casts(action)
                            .into_iter()
                            .map(|cast| SpellCast {
                                condition: cast.condition.resolved(&conditions, 0),
                                ..cast
                            })
                            .collect(),
                        triggers: named_in_branches(
                            action,
                            TRIGGER_ENTITY_ELEMENT,
                            TRIGGER_NAME_ATTRIBUTE,
                        )
                        .into_iter()
                        .map(|(condition, name)| EntityTrigger {
                            condition: condition.resolved(&conditions, 0),
                            name,
                        })
                        .collect(),
                        death: death_activity(action),
                        revive: revive_activity(action),
                        orders: named_in_branches(action, ASSIGN_ORDER_ELEMENT, ORDER_ATTRIBUTE)
                            .into_iter()
                            .map(|(condition, order)| (condition.resolved(&conditions, 0), order))
                            .collect(),
                        on_status_effect: on_status_effect(action)
                            .map(|(effect, rest)| (effect, rest.resolved(&conditions, 0))),
                        sets_tags: sets_tags(action),
                        tag_activities: tag_activities(action)
                            .into_iter()
                            .map(|activity| TagActivity {
                                condition: activity.condition.resolved(&conditions, 0),
                                cases: activity
                                    .cases
                                    .into_iter()
                                    .map(|(condition, case)| {
                                        (condition.resolved(&conditions, 0), case)
                                    })
                                    .collect(),
                                ..activity
                            })
                            .collect(),
                        driven_motion: driven_motion(action),
                        activation: condition_of(action, ACTIVATION_CONDITION_ELEMENT)
                            .map(|condition| condition.resolved(&conditions, 0)),
                        deactivation: condition_of(action, DEACTIVATION_CONDITION_ELEMENT)
                            .map(|condition| condition.resolved(&conditions, 0)),
                        ability: ability_use(action).map(|ability| AbilityUse {
                            cooldowns: ability
                                .cooldowns
                                .into_iter()
                                .map(|cooldown| CooldownActivity {
                                    condition: cooldown.condition.resolved(&conditions, 0),
                                    ..cooldown
                                })
                                .collect(),
                            ..ability
                        }),
                        block_activities: block_activities(action)
                            .into_iter()
                            .map(|activity| BlockActivity {
                                condition: activity.condition.resolved(&conditions, 0),
                                ..activity
                            })
                            .collect(),
                        fragment_cases: fragment_cases(action)
                            .into_iter()
                            .map(|case| FragmentCase {
                                condition: case.condition.resolved(&conditions, 0),
                                ..case
                            })
                            .collect(),
                        state_activities: state_activities(action)
                            .into_iter()
                            .map(|activity| StateActivity {
                                condition: activity.condition.resolved(&conditions, 0),
                                cases: activity
                                    .cases
                                    .into_iter()
                                    .map(|(condition, case)| {
                                        (condition.resolved(&conditions, 0), case)
                                    })
                                    .collect(),
                                ..activity
                            })
                            .collect(),
                        motion_activities: motion_activities(action)
                            .into_iter()
                            .map(|activity| activity.resolved(&conditions))
                            .collect(),
                        accuracy_activities: accuracy_activities(action)
                            .into_iter()
                            .map(|activity| activity.resolved(&conditions))
                            .collect(),
                        charge_take: charge_take(action).map(|take| ChargeTake {
                            condition: take.condition.resolved(&conditions, 0),
                            ..take
                        }),
                        move_clears: move_clears(action),
                        group_clears: group_clears(action)
                            .into_iter()
                            .map(|clear| GroupClear {
                                condition: clear.condition.resolved(&conditions, 0),
                                ..clear
                            })
                            .collect(),
                        stamina: {
                            let found = stamina_activities(action);
                            StaminaActivities {
                                regen_off: found
                                    .regen_off
                                    .map(|condition| condition.resolved(&conditions, 0)),
                                reset_on_exit: found
                                    .reset_on_exit
                                    .map(|condition| condition.resolved(&conditions, 0)),
                                grit_on: found
                                    .grit_on
                                    .map(|condition| condition.resolved(&conditions, 0)),
                            }
                        },
                    })
                })
                .collect(),
            conditions,
        })
    }

    /// The action `name`.
    pub fn action(&self, name: &str) -> Option<&Action> {
        self.actions.iter().find(|action| action.name == name)
    }

    /// The fragment of action `name`; `None` for an action without one.
    pub fn fragment(&self, name: &str) -> Option<&str> {
        self.action(name)
            .map(|action| action.fragment.as_str())
            .filter(|fragment| !fragment.is_empty())
    }

    /// The named condition `name` with the named conditions it names put in their place.
    pub fn resolved_condition(&self, name: &str) -> Option<Condition> {
        self.condition(name)
            .map(|condition| condition.clone().resolved(&self.conditions, 1))
    }

    /// The named condition `name` (any case, [`same_condition_name`]): the compiled body where the
    /// client runs one ([`compiled::condition`]), else the list's own.
    pub fn condition(&self, name: &str) -> Option<&Condition> {
        compiled::condition(name).or_else(|| {
            self.conditions
                .iter()
                .find(|(known, _)| same_condition_name(known, name))
                .map(|(_, condition)| condition)
        })
    }
}

/// The named conditions of the `<Conditions>` of a list's root, in file order, unresolved.
fn named_conditions(root: &Node) -> Vec<(String, Condition)> {
    root.children
        .iter()
        .filter(|child| child.name == CONDITIONS_ELEMENT)
        .flat_map(|conditions| &conditions.children)
        .filter_map(|condition| {
            Some((
                condition
                    .attribute_any_case(ACTION_LIST_NAME_ATTRIBUTE)?
                    .to_owned(),
                Condition::of(condition),
            ))
        })
        .collect()
}

/// One row of a reaction table (`playerreactiontableharness.actionlist`): the engine plays the
/// fragment of the first row whose power level and tests hold for the hit (Inferred order: the
/// harness lists the guard break before the plain block, and power level 6's break before it).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReactionRow {
    /// `PowerLevel`: the hit's power level the row is for; `None` for `*`, every level.
    pub power_level: Option<u32>,
    /// `Reaction`: the fragment it plays (`r_R2_F`).
    pub fragment: String,
    /// `AlignOffsetAngle`, degrees, of a row with `AlignToDirection`: the body turns until the
    /// attacker is this far to its left; `None` for a row that does not turn it (Observed,
    /// `FUN_142ba0170`: it turns by the offset less the angle of the hit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_offset_deg: Option<i32>,
    /// Its tests, all of which must hold (`True` when it has none).
    pub condition: Condition,
}

/// Reads the rows of a reaction table, in file order, each named condition of its row tests put
/// in its place from the table's own `<Conditions>` (`blocked`: `IfDamaged
/// RequireDamageWasBlocked`); a name the table does not hold stays [`Condition::External`]. A row
/// without a fragment, or with a power level that is neither `*` nor a number, is left out.
///
/// # Errors
///
/// Returns [`MannequinError`] when the XML is not well formed.
pub fn reaction_table(text: &str) -> Result<Vec<ReactionRow>, MannequinError> {
    let root = parse_tree(text)?;
    let named = named_conditions(&root);
    let mut rows = Vec::new();
    root.descendants(REACTION_ROW_ELEMENT, &mut rows);
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let power_level = match row.attribute(POWER_LEVEL_ATTRIBUTE)? {
                ANY_POWER_LEVEL => None,
                level => Some(level.parse().ok()?),
            };
            let condition = if row.children.is_empty() {
                Condition::True
            } else {
                Condition::All(row.children.iter().map(Condition::of).collect()).resolved(&named, 0)
            };
            Some(ReactionRow {
                power_level,
                fragment: row.attribute(REACTION_ATTRIBUTE)?.to_owned(),
                align_offset_deg: row
                    .attribute(ALIGN_ATTRIBUTE)
                    .filter(|align| align.eq_ignore_ascii_case(TRUE_VALUE))
                    .and_then(|_| row.attribute(ALIGN_OFFSET_ATTRIBUTE)?.parse().ok()),
                condition,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boar's tag definition (`boar_tags.xml`, build 25810808).
    const BOAR_TAGS: &str = r#"<TagDefinition version="2">
 <Tags>
  <Group name="Variant"><Tag name="Pig"/><Tag name="Boar"/><Tag name="Strange"/><Tag name="Armadillo"/></Group>
  <Group name="WeaponType"><Tag name="CurledBall"/><Tag name="DummyWeapon"/></Group>
  <Tag name="Alerted"/><Tag name="DisableLookPose"/><Tag name="ChainAttack"/><Tag name="BreakoutWindow"/>
  <Tag name="Stunned"/><Tag name="Reaction"/><Tag name="Reset"/><Tag name="End_Loop"/>
  <Tag name="ReactionLimiter_Active"/>
 </Tags>
</TagDefinition>"#;

    /// The risen's tag definition: groups that do not fit move to the next byte, and single tags
    /// fill the bits left (`risen_tags.xml`).
    const RISEN_TAGS: &str = r#"<TagDefinition version="2"><Tags>
  <Group name="Arms"><Tag name="Left_Arm"/><Tag name="Right_Arm"/><Tag name="Both_Arms"/></Group>
  <Group name="Family"><Tag name="Withered"/><Tag name="CorruptionConstruct"/><Tag name="BlightFiend"/><Tag name="Undead"/><Tag name="Invasion"/><Tag name="Inquisitor"/><Tag name="AngryEarth"/><Tag name="Lost"/></Group>
  <Group name="Variant"><Tag name="Base"/><Tag name="Regurgitator"/><Tag name="Impaler"/><Tag name="Bomber"/><Tag name="SwampFiend"/><Tag name="Shivers"/><Tag name="Flamekeeper"/><Tag name="Feculent"/><Tag name="Blackpowder"/><Tag name="SulfurEntity"/><Tag name="FeralGhoul"/></Group>
  <Group name="DifficultyTier"><Tag name="DT1"/><Tag name="DT3"/><Tag name="DT5"/><Tag name="Unstable"/></Group>
  <Group name="RunVariant"><Tag name="Run_v2"/><Tag name="Run_v3"/><Tag name="Run_v4"/><Tag name="Run_v5"/></Group>
  <Tag name="LookPose"/><Tag name="End_Loop"/><Tag name="Alerted"/><Tag name="Reaction"/>
</Tags></TagDefinition>"#;

    fn state_hex(definition: &TagDefinition, names: &[&str]) -> Vec<u8> {
        definition.state(names.iter().copied()).to_vec()
    }

    #[test]
    fn a_sub_database_gives_its_fragments_with_its_tags() {
        // `npc_damned_anims.adb` (build 25810808), cut: the undead creatures' fragments are in
        // a sub database; its pistol shot names the undead damage row, the parent's the damned.
        const PARENT: &str = r#"<AnimDB><SubADBs>
 <SubADB Tags="Undead" File="Animations\Mannequin\ADB\Sub.adb"/>
</SubADBs><FragmentList>
 <Fire_Pistol><Fragment Tags="Pistol"><ProcLayer/></Fragment></Fire_Pistol>
</FragmentList></AnimDB>"#;
        const SUB: &str = r#"<AnimDB><FragmentList>
 <Fire_Pistol><Fragment Tags="Pistol+Shield_OH"><ProcLayer/></Fragment></Fire_Pistol>
</FragmentList></AnimDB>"#;
        let subs = AnimDatabase::sub_databases(PARENT).expect("subs");
        assert_eq!(
            subs,
            [SubDatabase {
                tags: vec!["Undead".to_owned()],
                file: "animations/mannequin/adb/sub.adb".to_owned(),
            }]
        );
        assert!(AnimDatabase::sub_databases(SUB).expect("none").is_empty());
        let mut database = AnimDatabase::parse(PARENT).expect("parent");
        database.adopt(AnimDatabase::parse(SUB).expect("sub"), &subs[0].tags);
        let undead = database
            .best("Fire_Pistol", &["Pistol", "Shield_OH", "Undead"])
            .expect("the undead entry");
        assert_eq!(undead.tags, ["Pistol", "Shield_OH", "Undead"]);
        let damned = database
            .best("Fire_Pistol", &["Pistol", "Damned"])
            .expect("the parent's entry");
        assert_eq!(damned.tags, ["Pistol"]);
    }

    #[test]
    fn the_boar_tags_are_the_retail_bytes() {
        let tags = TagDefinition::parse(BOAR_TAGS).expect("tags");
        // Retail calm boar `02 00..`, alerted `22 00..`, POI end `02 10`.
        assert_eq!(state_hex(&tags, &["Boar"])[..2], [0x02, 0x00]);
        assert_eq!(state_hex(&tags, &["Boar", "Alerted"])[..2], [0x22, 0x00]);
        assert_eq!(state_hex(&tags, &["Boar", "End_Loop"])[..2], [0x02, 0x10]);
        assert_eq!(
            state_hex(&tags, &["Boar", "NotATag"])[..1],
            [0x02],
            "unknown: nothing"
        );
    }

    #[test]
    fn a_group_that_does_not_fit_moves_to_the_next_byte() {
        let tags = TagDefinition::parse(RISEN_TAGS).expect("tags");
        // Retail risen calm `0b 31`, alerted `0b b1`.
        let calm = ["Both_Arms", "CorruptionConstruct", "Base", "DT5"];
        assert_eq!(state_hex(&tags, &calm)[..2], [0x0b, 0x31]);
        let alert: Vec<&str> = calm.iter().copied().chain(["Alerted"]).collect();
        assert_eq!(state_hex(&tags, &alert)[..2], [0x0b, 0xb1]);
    }

    #[test]
    fn the_controller_numbers_fragments_and_scopes_in_file_order() {
        let text = r#"<ControllerDef>
 <Tags filename="Animations/Mannequin/ADB/NPC_Monster/Boar_Family/Boar_Tags.xml"/>
 <FragmentDefs><Idle scopes="FullBody"><Override tags="A" scopes="FullBody"/></Idle><Move scopes="FullBody"/></FragmentDefs>
 <ScopeDefs><FullBody layer="0"/><Additive layer="3"/><LookPose layer="7"/></ScopeDefs>
</ControllerDef>"#;
        let def = ControllerDef::parse(text).expect("defs");
        assert_eq!(def.fragments, ["Idle", "Move"]);
        assert_eq!(def.scopes, ["FullBody", "Additive", "LookPose"]);
        assert_eq!(def.scopes_of("idle", &["a", "B"]), ["FullBody"]);
        assert_eq!(def.scopes_of("Move", &[]), ["FullBody"]);
        assert!(def.scopes_of("Jump", &[]).is_empty(), "not named");
        assert_eq!(
            def.tags_file,
            "Animations/Mannequin/ADB/NPC_Monster/Boar_Family/Boar_Tags.xml"
        );
    }

    /// The player's scopes, cut (`playermalecontrollerdefs.xml`, build 25810808): the two off
    /// hand scopes have the tag `Offhand`, the others none.
    #[test]
    fn a_scope_keeps_its_own_tags() {
        let text = r#"<ControllerDef>
 <Tags filename="Animations/Mannequin/ADB/Player/PlayerMaleTags.xml"/>
 <FragmentDefs><Ability_Musket_LoadChargeShot_UB scopes="OffhandTransition"/></FragmentDefs>
 <ScopeDefs>
  <UpperBody layer="4" numLayers="2" context="Char3P"/>
  <Offhand layer="8" numLayers="1" context="Char3P" Tags="Offhand"/>
  <OffhandTransition layer="9" numLayers="1" context="Char3P" Tags="Offhand"/>
 </ScopeDefs>
</ControllerDef>"#;
        let def = ControllerDef::parse(text).expect("defs");
        assert_eq!(def.scope_tags("Offhand"), ["Offhand"]);
        assert_eq!(def.scope_tags("OffhandTransition"), ["Offhand"]);
        assert!(def.scope_tags("UpperBody").is_empty(), "no tags");
        assert!(def.scope_tags("Weapon").is_empty(), "not named");
    }

    /// A cut of `ftue_thorpe.grid` (build 25810808): its `<AliasMap>` order is not the list
    /// files' order, one `<AliasMap>` entry has no `Alias` (as the swarmer's `Equip` in
    /// `broken.grid`) and its reaction tables name no actions.
    const THORPE_GRID: &str = r#"<Grid><ActionLists>
  <ActionList Path="SharedAssets\Thorpe\Thorpe_Combat.actionlist"><AliasMap>
    <Action ActionName="Combat_Tell" Alias="Attack"/>
    <Action ActionName="Invasion_Special" Alias="Attack"/>
  </AliasMap></ActionList>
  <ActionList Path="SharedAssets/Broken_Global.actionlist"><AliasMap>
    <Action ActionName="LookPose" Alias="LookPose"/>
    <Action ActionName="Equip" IsIgnoredByGrid="true"/>
  </AliasMap></ActionList>
</ActionLists><ReactionTables><ActionList Path="SharedAssets/Harness.actionlist"/></ReactionTables></Grid>"#;
    /// `Thorpe_Combat.actionlist` holds `Phase_Transition_1_to_2`, which this grid's
    /// `<AliasMap>` for it does not name.
    const THORPE_COMBAT: &str = r#"<ActionList><Actions>
  <Action Name="Invasion_Special" FragmentName="Invasion_Special"/>
  <Action Name="Combat_Tell" FragmentName="Combat_Tell"/>
  <Action Name="Phase_Transition_1_to_2" FragmentName="Phase_Transition_1_to_2"/>
</Actions></ActionList>"#;
    const BROKEN_GLOBAL: &str = r#"<ActionList><Actions>
  <Action Name="Equip" FragmentName=""/>
  <Action Name="LookPose" FragmentName="LookPose"/>
</Actions></ActionList>"#;
    const THORPE_COMBAT_PATH: &str = "sharedassets/thorpe/thorpe_combat.actionlist";
    const BROKEN_GLOBAL_PATH: &str = "sharedassets/broken_global.actionlist";

    #[test]
    fn a_grid_numbers_the_named_actions_in_list_file_order() {
        let lists = CageGrid::lists(THORPE_GRID).expect("grid");
        assert_eq!(
            lists.iter().map(GridList::pak_path).collect::<Vec<_>>(),
            [THORPE_COMBAT_PATH, BROKEN_GLOBAL_PATH]
        );
        assert_eq!(lists[1].aliased[1].alias, None);
        let files = HashMap::from([
            (
                THORPE_COMBAT_PATH,
                ActionList::parse(THORPE_COMBAT).expect("list"),
            ),
            (
                BROKEN_GLOBAL_PATH,
                ActionList::parse(BROKEN_GLOBAL).expect("list"),
            ),
        ]);
        let grid = CageGrid::number(&lists, |path| files.get(path)).expect("numbered");
        assert_eq!(
            grid.actions,
            ["Invasion_Special", "Combat_Tell", "Equip", "LookPose"]
        );
    }

    /// The numbers of the actions of `list` in `grid`, which has that one list.
    fn numbered(grid: &str, list: &str) -> Vec<String> {
        let lists = CageGrid::lists(grid).expect("grid");
        let list = ActionList::parse(list).expect("list");
        CageGrid::number(&lists, |_| Some(&list))
            .expect("numbered")
            .actions
    }

    /// `legionsignifer.grid` lines 77 and 78, cut: retail's numbers after `LookPose` are 2 higher
    /// than without the two `Actionname` entries.
    #[test]
    fn a_grid_entry_counts_with_its_attribute_in_another_case() {
        let grid = r#"<Grid><ActionLists><ActionList Path="x/Signifer.actionlist"><AliasMap>
  <Action ActionName="LookPose" Alias="LookPose"/>
  <Action Actionname="HeroOfLegion_Broken" Alias="Reaction" IsIgnoredByGrid="false"/>
  <Action ActionName="Idle" Alias="Idle"/>
</AliasMap></ActionList></ActionLists></Grid>"#;
        let list = r#"<ActionList><Actions>
  <Action Name="LookPose"/><Action Name="HeroOfLegion_Broken"/><Action Name="Idle"/>
</Actions></ActionList>"#;
        assert_eq!(
            numbered(grid, list),
            ["LookPose", "HeroOfLegion_Broken", "Idle"]
        );
    }

    /// `cryptkeeper.grid` lines 64 to 68, cut: retail's numbers do not count the names that the
    /// grid writes in another case than the list.
    #[test]
    fn a_grid_name_in_another_case_than_its_list_does_not_count() {
        let grid = r#"<Grid><ActionLists><ActionList Path="x/Gravedigger.actionlist"><AliasMap>
  <Action ActionName="GraveDigger_Slam" Alias="Attack"/>
  <Action ActionName="Gravedigger_WalkBack" Alias="Attack"/>
  <Action ActionName="Idle" Alias="Idle"/>
</AliasMap></ActionList></ActionLists></Grid>"#;
        let list = r#"<ActionList><Actions>
  <Action Name="GraveDigger_Slam"/><Action Name="GraveDigger_WalkBack"/><Action Name="Idle"/>
</Actions></ActionList>"#;
        assert_eq!(numbered(grid, list), ["GraveDigger_Slam", "Idle"]);
    }

    /// `player.grid`, cut: each of its 530 entries writes `ActionName` and the name in the case
    /// of its list, so each counts, in the list's order.
    #[test]
    fn a_player_grid_counts_each_action_it_names() {
        let grid = r#"<Grid><ActionLists><ActionList Path="x/PlayerActions_Use.actionlist"><AliasMap>
  <Action ActionName="Use_2" Alias="Use" IsIgnoredByGrid="false"/>
  <Action ActionName="Use_1" Alias="Use" IsIgnoredByGrid="false"/>
</AliasMap></ActionList></ActionLists></Grid>"#;
        let list = r#"<ActionList><Actions>
  <Action Name="Use_1"/><Action Name="Use_2"/><Action Name="Use_Not_In_Grid"/>
</Actions></ActionList>"#;
        assert_eq!(numbered(grid, list), ["Use_1", "Use_2"]);
    }

    #[test]
    fn a_player_grid_list_names_its_weapon_classes() {
        // `player.grid`.
        let grid = r#"<Grid><ActionLists>
  <ActionList WeaponRequirements="Musket+Blunderbuss" Path="SharedAssets/x/PlayerActions_Ability_Musket.actionlist"><AliasMap/></ActionList>
  <ActionList Path="SharedAssets/x/PlayerActions_Nav.actionlist"><AliasMap/></ActionList>
</ActionLists></Grid>"#;
        let lists = CageGrid::lists(grid).expect("grid");
        assert_eq!(lists[0].weapon_classes, ["Musket", "Blunderbuss"]);
        assert!(
            lists[1].weapon_classes.is_empty(),
            "a list for every weapon"
        );
    }

    #[test]
    fn a_player_grid_gives_its_alias_map_flags() {
        // `player.grid`: three alias map rows.
        let grid = r#"<Grid>
<ActionLists><ActionList Path="x/PlayerActions_Use.actionlist"><AliasMap>
  <Action ActionName="Use_1" InputRequirements="Use_Quickslot_1" InputRequirementsBackTicks="15" Alias="Use" IsIgnoredByGrid="false"/>
  <Action ActionName="Build_Up" InputRequirements="Placing_Building+shift_mod" IsIgnoredByGrid="true"/>
  <Action ActionName="Plain" Alias="Idle" IsIgnoredByGrid="false"/>
</AliasMap></ActionList></ActionLists></Grid>"#;
        let actions = &CageGrid::lists(grid).expect("lists")[0].aliased;
        assert_eq!(
            (
                actions[0].input_requirements.clone(),
                actions[0].input_back_ticks,
                actions[0].ignored_by_grid
            ),
            (vec!["Use_Quickslot_1".to_owned()], Some(15), false)
        );
        assert_eq!(
            (
                actions[1].alias.clone(),
                actions[1].input_requirements.len(),
                actions[1].ignored_by_grid
            ),
            (None, 2, true)
        );
        assert_eq!(actions[2].input_requirements, Vec::<String>::new());
    }

    #[test]
    fn a_grid_without_one_of_its_lists_has_no_numbers() {
        let lists = CageGrid::lists(THORPE_GRID).expect("grid");
        let only_combat = ActionList::parse(THORPE_COMBAT).expect("list");
        let missing = CageGrid::number(&lists, |path| {
            (path == THORPE_COMBAT_PATH).then_some(&only_combat)
        });
        assert!(
            matches!(missing, Err(MannequinError::MissingActionList(path)) if path == BROKEN_GLOBAL_PATH)
        );
    }

    /// A cut of `player_greatsword.adb` (build 25810808): the light attack's homing and the charge
    /// fragment's transitions, with an empty clip and an `Audio` clip between them.
    const GREATSWORD_ADB: &str = r#"<AnimDB FragDef="x" TagDef="y"><FragmentList>
 <Attack_Primary>
  <Fragment BlendOutDuration="0.2" Tags="2H_Melee+Greatsword+Offhand"><ProcLayer/></Fragment>
  <Fragment BlendOutDuration="0.2" Tags="2H_Melee+Greatsword">
   <AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="grtswrd_prim_c1"/></AnimLayer>
   <ProcLayer>
    <Blend ExitTime="0.26666668" StartTime="0" Duration="0"/>
    <Procedural type="Homing" contextType="HomingContext"><ProceduralParams>
     <Radius value="4.5"/><MaxAngle value="60"/><MoveToDistance value="1.2"/>
    </ProceduralParams></Procedural>
    <Blend ExitTime="0.2" StartTime="0" Duration="0"/>
    <Procedural type="" contextType=""/>
   </ProcLayer>
  </Fragment>
  <Fragment BlendOutDuration="0.2" Tags="2H_Melee+Greatsword" FragTags="Upperbody"><ProcLayer/></Fragment>
 </Attack_Primary>
 <Attack_Start_Charge>
  <Fragment BlendOutDuration="0.2" Tags="2H_Melee+Greatsword">
   <ProcLayer>
    <Blend ExitTime="0" StartTime="0" Duration="0"/>
    <Procedural type="CAGE-TransitionInstant" contextType="TransitionContext"><ProceduralParams>
     <Condition value="Attack_Heavy_NotHeld"/><NewAction value="Attack_Primary_C1"/>
    </ProceduralParams></Procedural>
    <Blend ExitTime="0.32901338" StartTime="0" Duration="0"/>
    <Procedural type="CAGE-TransitionInstant" contextType="TransitionContext"><ProceduralParams>
     <Condition value="Attack_Primary_Released"/><NewAction value="Attack_Heavy"/>
    </ProceduralParams></Procedural>
    <Blend ExitTime="0.33765331" StartTime="0" Duration="0"/>
    <Procedural type="CAGE-TransitionInstant" contextType="TransitionContext"><ProceduralParams>
     <Condition value="Test_AlwaysTrue"/><NewAction value="Attack_Heavy_Charged"/>
    </ProceduralParams></Procedural>
   </ProcLayer>
   <ProcLayer>
    <Blend ExitTime="0" StartTime="0" Duration="0"/>
    <Procedural type="Audio" contextType="AudioContext"><ProceduralParams><StartTrigger value="play"/></ProceduralParams></Procedural>
   </ProcLayer>
  </Fragment>
 </Attack_Start_Charge>
</FragmentList></AnimDB>"#;

    fn ms(seconds: f64) -> u64 {
        (seconds * MS_PER_SECOND).round() as u64
    }

    /// the clip of a boss that casts at its target: a list has one `Element` for each axis
    #[test]
    fn a_clip_parameter_that_is_a_list_keeps_all_its_values() {
        let adb = AnimDatabase::parse(
            r#"<AnimDB FragDef="x" TagDef="y"><FragmentList><Cast><Fragment BlendOutDuration="0.2" Tags="">
<ProcLayer><Blend ExitTime="0" StartTime="0" Duration="0"/>
<Procedural type="CAGE-CastSpell" contextType="CastSpellContext"><ProceduralParams>
<AimAtTarget value="1"/><AITargetOffsetInMeters><Element value="0"/><Element value="0"/><Element value="-1"/></AITargetOffsetInMeters><Empty/>
</ProceduralParams></Procedural></ProcLayer></Fragment></Cast></FragmentList></AnimDB>"#,
        )
        .expect("adb");
        let clip = &adb.fragments[0].clips[0];
        assert_eq!(clip.param("AimAtTarget"), Some("1"));
        assert_eq!(clip.param("AITargetOffsetInMeters"), Some("0,0,-1"));
        assert_eq!(clip.param("Empty"), Some(""));
    }

    #[test]
    fn a_fragment_entry_has_its_clips_at_the_sum_of_the_exit_times() {
        let adb = AnimDatabase::parse(GREATSWORD_ADB).expect("adb");
        assert_eq!(adb.fragments.len(), 4);
        let charge = adb
            .best("Attack_Start_Charge", &["2H_Melee", "GreatSword"])
            .expect("charge");
        let transitions: Vec<(u64, Option<u64>, &str)> = charge
            .clips_of("CAGE-TransitionInstant")
            .map(|clip| {
                (
                    ms(clip.start_s),
                    clip.end_s.map(ms),
                    clip.param("NewAction").unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            transitions,
            [
                (0, Some(329), "Attack_Primary_C1"),
                (329, Some(667), "Attack_Heavy"),
                (667, None, "Attack_Heavy_Charged"),
            ]
        );
        assert_eq!(charge.clips_of("Audio").count(), 1, "the other layer");
        let primary = adb
            .best("Attack_Primary", &["2H_Melee", "GreatSword"])
            .expect("primary");
        let homing = primary.clips_of("Homing").next().expect("homing");
        assert_eq!((ms(homing.start_s), homing.end_s.map(ms)), (267, Some(467)));
        assert_eq!(homing.param("Radius"), Some("4.5"));
        assert_eq!(homing.param("Height"), None);
    }

    /// The retail knockdown `r_R4_F` of `player.adb` (its two animation clips, the second
    /// chained with `ExitTime="-1"`), a first clip with a negative exit time, a chain after an
    /// empty clip and a chain after a loop.
    const CHAINED_ADB: &str = r#"<AnimDB><FragmentList><r_R4_F>
 <Fragment BlendOutDuration="0.2" Tags=""><AnimLayer>
  <Blend ExitTime="0" StartTime="0" Duration="0.033333335" CurveType="0"/><Animation name="unarmed_r4_f"/>
  <Blend ExitTime="-1" StartTime="0" Duration="0.2" CurveType="0"/><Animation name="unarmed_prn_idle_to_idle"/>
  <Blend ExitTime="0.25" StartTime="0" Duration="0.2" CurveType="0"/><Animation name="settle" speed="2"/>
 </AnimLayer></Fragment>
</r_R4_F><Land_Strafe>
 <Fragment Tags=""><AnimLayer>
  <Blend ExitTime="-1" StartTime="0.5" Duration="0.1"/><Animation name="land"/>
  <Blend ExitTime="0.3" StartTime="0" Duration="0.1"/><Animation name=""/>
  <Blend ExitTime="-1" StartTime="0" Duration="0.1"/><Animation name="after_empty"/>
 </AnimLayer></Fragment>
</Land_Strafe><Emote>
 <Fragment Tags=""><AnimLayer>
  <Blend ExitTime="0" StartTime="0"/><Animation name="dance_loop" flags="Loop"/>
  <Blend ExitTime="-1" StartTime="0"/><Animation name="dance_end"/>
 </AnimLayer></Fragment>
</Emote></FragmentList></AnimDB>"#;

    /// Made-up animation lengths for [`CHAINED_ADB`], seconds.
    fn chained_length_s(name: &str) -> Option<f64> {
        match name {
            "unarmed_r4_f" => Some(1.2),
            "unarmed_prn_idle_to_idle" => Some(0.8),
            "dance_loop" => Some(2.0),
            _ => None,
        }
    }

    /// An empty clip after a negative exit time ends the clip before at that clip's own end, and
    /// a later clip counts its exit time from there (the damned axe's `Attack_Primary_Close`
    /// shape, `npc_damned_anims.adb`).
    #[test]
    fn an_empty_clip_with_a_negative_exit_time_ends_the_clip_before_at_its_end() {
        const CHAINED_EMPTY_ADB: &str = r#"<AnimDB><FragmentList><Attack>
<Fragment Tags=""><AnimLayer>
 <Blend ExitTime="0"/><Animation name="unarmed_r4_f"/>
 <Blend ExitTime="-1"/><Animation name=""/>
</AnimLayer></Fragment>
<Fragment Tags=""><AnimLayer>
 <Blend ExitTime="0"/><Animation name="unarmed_r4_f"/>
 <Blend ExitTime="-1"/><Animation name=""/>
 <Blend ExitTime="0.25"/><Animation name="unarmed_prn_idle_to_idle"/>
</AnimLayer></Fragment>
<Fragment Tags=""><AnimLayer>
 <Blend ExitTime="0"/><Animation name="dance_loop" flags="Loop"/>
 <Blend ExitTime="-1"/><Animation name=""/>
</AnimLayer></Fragment>
</Attack></FragmentList></AnimDB>"#;
        let mut adb = AnimDatabase::parse(CHAINED_EMPTY_ADB).expect("adb");
        let swing = &adb.fragments[0].anim_layers[0][0];
        assert!(swing.chained_end && swing.end_s.is_none(), "{swing:?}");
        assert!(adb.fragments[0].awaits_clip_lengths, "not timed yet");
        adb.time_chained_clips(&chained_length_s);
        adb.time_chained_clips(&chained_length_s);
        let times = |fragment: &Fragment| -> Vec<(u64, Option<u64>)> {
            fragment.anim_layers[0]
                .iter()
                .map(|clip| (ms(clip.start_s), clip.end_s.map(ms)))
                .collect()
        };
        assert!(!adb.fragments[0].awaits_clip_lengths);
        assert_eq!(
            times(&adb.fragments[0]),
            vec![(0, Some(1200))],
            "its own end"
        );
        assert_eq!(
            times(&adb.fragments[1]),
            vec![(0, Some(1200)), (1450, None)],
            "the later clip 0.25 s after that end, timed twice"
        );
        assert!(
            adb.fragments[2].awaits_clip_lengths,
            "a loop has no end for the empty clip"
        );
        assert_eq!(adb.fragments[1].layer_ends_s, [None], "it ends with a clip");
        assert_eq!(
            adb.fragments[0].layer_ends_s,
            [Some(f64::from(1.2_f32))],
            "the empty clip at the clip's end, in the game's f32"
        );
    }

    /// A layer of only empty clips ends where its last empty clip starts; an `<AnimLayer/>` has
    /// no end.
    #[test]
    fn a_layer_of_only_empty_clips_ends_at_its_last_empty_clip() {
        const SILENT_ADB: &str = r#"<AnimDB><FragmentList><EmptyFragment>
<Fragment Tags=""><AnimLayer><Blend ExitTime="0.5"/><Animation name=""/></AnimLayer><AnimLayer/></Fragment>
</EmptyFragment></FragmentList></AnimDB>"#;
        let adb = AnimDatabase::parse(SILENT_ADB).expect("adb");
        let silent = &adb.fragments[0];
        assert_eq!(silent.anim_layers, [Vec::new(), Vec::new()]);
        assert_eq!(silent.layer_ends_s, [Some(0.5), None]);
    }

    #[test]
    fn a_negative_exit_time_chains_a_clip_to_the_end_of_the_clip_before() {
        let mut adb = AnimDatabase::parse(CHAINED_ADB).expect("adb");
        let knockdown = &adb.fragments[0];
        assert!(knockdown.awaits_clip_lengths, "not timed yet");
        let chained = &knockdown.anim_layers[0][1];
        assert!(chained.after_previous);
        assert!(
            chained.start_s >= 0.0,
            "the exit time -1 is no time back: {}",
            chained.start_s
        );
        adb.time_chained_clips(&chained_length_s);
        let starts = |fragment: &Fragment| -> Vec<(u64, Option<u64>)> {
            fragment.anim_layers[0]
                .iter()
                .map(|clip| (ms(clip.start_s), clip.end_s.map(ms)))
                .collect()
        };
        let knockdown = &adb.fragments[0];
        assert!(!knockdown.awaits_clip_lengths);
        assert_eq!(
            starts(knockdown),
            vec![(0, Some(1200)), (1200, Some(1450)), (1450, None)],
            "the second clip at the first one's end, the third 0.25 s after the second"
        );
        let land = &adb.fragments[1];
        assert!(!land.awaits_clip_lengths, "nothing to time");
        assert_eq!(
            starts(land),
            vec![(0, Some(300)), (300, None)],
            "a first exit time -1 starts with the fragment; after an empty clip it adds nothing"
        );
        assert!(!land.anim_layers[0][0].after_previous && !land.anim_layers[0][1].after_previous);
        let emote = &adb.fragments[2];
        assert!(emote.awaits_clip_lengths, "a loop has no end to chain to");
        adb.time_chained_clips(&chained_length_s);
        assert_eq!(
            starts(&adb.fragments[0])[1],
            (1200, Some(1450)),
            "timing twice changes nothing"
        );
        let mut unknown = AnimDatabase::parse(CHAINED_ADB).expect("adb");
        unknown.time_chained_clips(&|_| None);
        assert!(
            unknown.fragments[0].awaits_clip_lengths,
            "no length, no start"
        );
    }

    #[test]
    fn chained_clips_add_up_in_f32_as_the_game_times_them() {
        // The elk's `POI_Graze` (`npc_elk_anims.adb`): 18, 281 and 33 frames of the clips' f32
        // 1/30 s, chained; the database's own `ExitTime` after them is 11.066668.
        const SECONDS_PER_FRAME: f32 = 1.0 / 30.0;
        const GAME_END_S: f32 = 11.066_668;
        let text = r#"<AnimDB><FragmentList><POI_Graze><Fragment Tags=""><AnimLayer>
 <Blend ExitTime="0"/><Animation name="elk_grazing_start"/>
 <Blend ExitTime="-1"/><Animation name="elk_grazing_loop"/>
 <Blend ExitTime="-1"/><Animation name="elk_grazing_stop"/>
</AnimLayer></Fragment></POI_Graze></FragmentList></AnimDB>"#;
        let frames = |name: &str| match name {
            "elk_grazing_start" => Some(18.0_f32),
            "elk_grazing_loop" => Some(281.0),
            "elk_grazing_stop" => Some(33.0),
            _ => None,
        };
        let mut adb = AnimDatabase::parse(text).expect("adb");
        adb.time_chained_clips(&|name| frames(name).map(|n| f64::from(n * SECONDS_PER_FRAME)));
        let layer = &adb.fragments[0].anim_layers[0];
        let stop = layer.last().expect("the stop clip");
        let length = f64::from(33.0 * SECONDS_PER_FRAME);
        assert_eq!(stop.natural_end_s(length), f64::from(GAME_END_S));
        assert!(
            stop.natural_end_s(length) * 30.0 > 332.0,
            "past tick 332, where retail stopped"
        );
    }

    #[test]
    fn a_fragment_entry_has_its_animation_clips() {
        let text = r#"<AnimDB><FragmentList><Attack_Primary>
 <Fragment Tags="1H_Melee+Sword"><AnimLayer>
  <Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="rswrd_1h_lt_atk_01" weight="0"/>
 </AnimLayer><AnimLayer>
  <Blend ExitTime="0" StartTime="0.14480001" Duration="0.23751484"/><Animation name="grtswrd_prim_c1" speed="1.15"/>
  <Blend ExitTime="0.5" StartTime="0" Duration="0.1"/><Animation name="grtswrd_idle" flags="Loop"/>
  <Blend ExitTime="0.3" StartTime="0" Duration="0"/><Animation name=""/>
 </AnimLayer><ProcLayer/><ProcLayer>
  <Blend ExitTime="0.1"/><Procedural type="Homing"><ProceduralParams/></Procedural>
 </ProcLayer></Fragment>
</Attack_Primary></FragmentList></AnimDB>"#;
        let adb = AnimDatabase::parse(text).expect("adb");
        let entry = &adb.fragments[0];
        assert_eq!(entry.anim_layers.len(), 2);
        let main = entry.main_animation().expect("main");
        assert_eq!(main.name, "grtswrd_prim_c1", "not the clip of weight 0");
        let unweighted = Fragment {
            anim_layers: vec![entry.anim_layers[0].clone()],
            ..entry.clone()
        };
        assert_eq!(
            unweighted.main_animation().map(|clip| clip.name.as_str()),
            Some("rswrd_1h_lt_atk_01"),
            "only clips of weight 0: the first"
        );
        assert_eq!(
            (main.start_time_s, main.speed, main.looped),
            (0.144_800_01, 1.15, false)
        );
        assert!((main.anim_start_s() - 0.144_800_01 * 1.15).abs() < 1e-9);
        assert_eq!(main.natural_end_s(1.15), f64::from(1.0 - 0.144_8_f32));
        let still = AnimClip {
            speed: 0.0,
            ..main.clone()
        };
        assert_eq!(still.anim_start_s(), still.start_time_s);
        assert_eq!(still.natural_end_s(1.15), still.start_s);
        assert_eq!(main.end_s, Some(0.5));
        let idle = &entry.anim_layers[1][1];
        assert!(idle.looped && (idle.start_s - 0.5).abs() < 1e-9);
        assert_eq!(idle.end_s, Some(0.8), "the empty clip ends it");
        assert_eq!(entry.clips[0].layer, 1, "the second procedural layer");
    }

    #[test]
    fn a_clip_starts_at_its_start_time_times_its_speed() {
        // `player_warhammer.adb`, the Armor Breaker
        const START_TIME_S: f64 = 0.982_999_98;
        const SPEED: f64 = 1.1;
        const LENGTH_S: f64 = 2.2;
        let text = r#"<AnimDB><FragmentList><Ability_WarHammer_BlockBreaker>
 <Fragment BlendOutDuration="0.2" Tags="2H_Melee+Warhammer"><AnimLayer>
  <Blend ExitTime="0" StartTime="0.98299998" Duration="0.36715049" CurveType="0"/>
  <Animation name="warham_special_c3" speed="1.1"/>
 </AnimLayer></Fragment>
</Ability_WarHammer_BlockBreaker></FragmentList></AnimDB>"#;
        let adb = AnimDatabase::parse(text).expect("adb");
        let clip = adb.fragments[0].main_animation().expect("the swing");
        assert!((clip.anim_start_s() - START_TIME_S * SPEED).abs() < 1e-9);
        let plays_s = clip.natural_end_s(LENGTH_S);
        assert!((plays_s - (LENGTH_S / SPEED - START_TIME_S)).abs() < 1e-6);
        let reached_s = clip.anim_start_s() + plays_s * SPEED;
        assert!((reached_s - LENGTH_S).abs() < 1e-6, "it plays to its end");
    }

    #[test]
    fn the_options_are_the_entries_with_the_most_tags_in_file_order() {
        // `npc_risen_anims.adb`: two plain `r_Death` entries and tagged ones.
        let text = r#"<AnimDB><FragmentList><r_Death>
 <Fragment Tags="BlightFiend"><ProcLayer/></Fragment>
 <Fragment Tags=""><AnimLayer><Blend ExitTime="0"/><Animation name="first"/></AnimLayer></Fragment>
 <Fragment Tags=""><AnimLayer><Blend ExitTime="0"/><Animation name="second"/></AnimLayer></Fragment>
</r_Death></FragmentList></AnimDB>"#;
        let adb = AnimDatabase::parse(text).expect("adb");
        let names = |tags: &[&str]| -> Vec<String> {
            adb.options("r_Death", tags)
                .iter()
                .filter_map(|entry| Some(entry.main_animation()?.name.clone()))
                .collect()
        };
        assert_eq!(names(&["Base", "DT5"]), ["first", "second"]);
        assert_eq!(
            adb.options("r_Death", &["BlightFiend"]).len(),
            1,
            "only the tagged one: it has more tags"
        );
        assert_eq!(
            adb.options("r_death", &["Base"]).len(),
            2,
            "a grid may spell the fragment in another case"
        );
        assert_eq!(
            adb.best("r_Death", &["Base"])
                .and_then(Fragment::main_animation)
                .map(|clip| clip.name.as_str()),
            Some("first")
        );
    }

    #[test]
    fn the_best_entry_has_every_tag_and_no_fragment_tags() {
        let adb = AnimDatabase::parse(GREATSWORD_ADB).expect("adb");
        let tags = |wanted: &[&str]| {
            adb.best("Attack_Primary", wanted)
                .map(|fragment| fragment.tags.join("+"))
        };
        assert_eq!(
            tags(&["2H_Melee", "Greatsword"]).as_deref(),
            Some("2H_Melee+Greatsword"),
            "not the off-hand one, nor the upper-body one"
        );
        assert_eq!(
            tags(&["2H_Melee", "Greatsword", "Offhand"]).as_deref(),
            Some("2H_Melee+Greatsword+Offhand"),
            "the most tags"
        );
        assert_eq!(tags(&["1H_Melee", "Sword"]), None);
        let options = |wanted: &[&str]| adb.options("Attack_Primary", wanted).len();
        assert_eq!(options(&["2H_Melee", "Greatsword"]), 1);
        assert_eq!(options(&["1H_Melee", "Sword"]), 0);
    }

    #[test]
    fn a_rune_action_tests_a_full_charge_and_takes_it() {
        // The shape of the build's `Rune_Detonate` (playeractions_ability_runes.actionlist).
        let text = r#"<ActionList><Actions>
  <Action Name="Rune_Detonate">
    <ActivationCondition><And>
      <IfInput InputName="rune_ability" IgnoreSlowdown="true"/>
      <IfChargeAmount ComparisonType="Equal" ComparisonValue="100"/>
    </And></ActivationCondition>
    <Activities>
      <ConsumeCharge><Default OnEnter="Take" OnExit="NoEffect" ChargeToConsume="100"/></ConsumeCharge>
    </Activities>
  </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Rune_Detonate").expect("action");
        // The activation holds its children: here one `And`.
        let Some(Condition::All(outer)) = &action.activation else {
            panic!("an activation: {:?}", action.activation);
        };
        let [Condition::All(parts)] = outer.as_slice() else {
            panic!("an And: {outer:?}");
        };
        assert_eq!(
            parts[1],
            Condition::ChargeAmount {
                compare: ManaCompare::Equal,
                value: 100
            }
        );
        assert_eq!(
            action.charge_take,
            Some(ChargeTake {
                amount: 100,
                condition: Condition::True
            })
        );
        assert!(ManaCompare::Equal.holds(100.0, 100.0) && !ManaCompare::Equal.holds(99.0, 100.0));
    }

    /// A list's own named condition, and a name the client also compiles: the player's compiled
    /// script binds its handles to the compiled table (`FUN_1418194e0`, `FUN_146082360`; looked
    /// up by `FUN_146084910` in the map at script `+0x2a8`), and only the Mannequin lookup
    /// `FUN_14483a650` reads the lists' XML table (`FUN_144834680`), so the compiled body wins.
    #[test]
    fn an_action_list_names_each_action_fragment_and_a_compiled_name_wins() {
        let text = r#"<ActionList><Actions>
  <Action Name="Attack_Primary_C1" FragmentName="Attack_Primary" Predictive="true"><ActivationCondition/></Action>
  <Action Name="Dodge" FragmentName="Dodge_Roll"/>
</Actions><Conditions><And Name="CanAttack_Primary"/><And Name="Attack_Heavy_NotHeld"/></Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        assert_eq!(list.fragment("Attack_Primary_C1"), Some("Attack_Primary"));
        assert_eq!(list.fragment("Dodge"), Some("Dodge_Roll"));
        assert_eq!(list.fragment("CanAttack_Primary"), None);
        assert_eq!(
            list.condition("CanAttack_Primary"),
            Some(&Condition::All(Vec::new()))
        );
        // A name the client also compiles gives the compiled body, not the list's.
        let compiled = list.condition("Attack_Heavy_NotHeld").expect("compiled");
        assert_ne!(compiled, &Condition::All(Vec::new()));
        assert_eq!(
            shared_condition(&list.conditions, "attack_heavy_notheld").as_ref(),
            Some(compiled)
        );
    }

    #[test]
    fn an_attack_moves_by_its_animation_with_the_row_of_its_markers() {
        // `playeractions_attack.actionlist`: the light attack's motion rows.
        let text = r#"<ActionList><Actions>
 <Action Name="Attack_Primary_C1" FragmentName="Attack_Primary"><Activities>
  <IfThenElse><ThenActivity><AnimationDrivenMotion><Default MotionMultiplier="3.0"/></AnimationDrivenMotion></ThenActivity></IfThenElse>
  <AnimationDrivenMotion>
   <Default MotionMultiplier="1.00" Decel="9,9,9" InheritVelocity="false"/>
   <Conditional Name="Attack_Translation_Sword" MotionMultiplier="1.5" Decel="1.0,2.0,1.0"/>
   <Conditional Name="Attack_Translation_Sword_FirstAttack" InheritVelocity="true" InheritVelocityMaxSpeed="6"/>
  </AnimationDrivenMotion>
 </Activities></Action>
 <Action Name="Dodge" FragmentName="Dodge_Roll"/>
</Actions><Conditions>
 <And Name="Attack_Translation_Sword"><IfMannequinMarker MarkerName="Attack_Translation"/><IfMannequinTag TagName="Sword"/></And>
 <And Name="Attack_Translation_Sword_FirstAttack"><IfMannequinMarker MarkerName="Attack_Translation_FirstAttack"/><IfMannequinTag TagName="Sword"/></And>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let motion = list
            .action("Attack_Primary_C1")
            .and_then(|action| action.driven_motion.clone())
            .expect("the top activity, not the branch's");
        assert_eq!(list.action("Dodge").expect("dodge").driven_motion, None);
        let row = |tags: &[&str], markers: &[&str]| {
            motion.row(|name| list.condition(name), tags, markers)
        };
        let sword = ["1H_Melee", "Sword"];
        assert_eq!(
            row(&sword, &[]),
            MotionRow {
                multiplier: Some(1.0),
                decel_mps2: Some([9.0, 9.0]),
                inherit_velocity: Some(false),
                inherit_max_mps: None,
            }
        );
        let translation = row(&sword, &["Attack_Translation"]);
        assert_eq!(translation.multiplier, Some(1.5));
        assert_eq!(translation.decel_mps2, Some([1.0, 2.0]));
        let first = row(&sword, &["Attack_Translation_FirstAttack"]);
        assert_eq!(first.inherit_velocity, Some(true));
        assert_eq!(first.inherit_max_mps, Some(6.0));
        assert_eq!(first.multiplier, Some(1.0), "left out: the default's");
        assert_eq!(row(&["Axe"], &["Attack_Translation"]), row(&sword, &[]));
    }

    #[test]
    fn a_condition_holds_for_the_base_state_of_its_tags() {
        // `playeractions_ability_blunderbuss.actionlist` and `..._greataxe.actionlist`.
        let text = r#"<ActionList><Actions/><Conditions>
  <And Name="Blunderbuss_Basic_Hipfire"><And>
   <Not><IfHasStatusEffect StatusEffect="Blunderbuss_Nine"/></Not>
   <Not><IfMannequinTag TagName="AimDownSights"/></Not>
  </And></And>
  <And Name="Blunderbuss_Unload_Hipfire"><And>
   <IfHasStatusEffect StatusEffect="Blunderbuss_Nine"/>
   <Not><IfMannequinTag TagName="AimDownSights"/></Not>
  </And></And>
  <Or Name="Is_Blunderbuss"><IfMannequinTag TagName="blunderbuss"/><True/></Or>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let holds = |name: &str, tags: &[&str]| list.condition(name).expect(name).holds(tags, &[]);
        let tags = ["2H_Ranged", "Blunderbuss"];
        assert!(holds("Blunderbuss_Basic_Hipfire", &tags));
        assert!(
            !holds("Blunderbuss_Unload_Hipfire", &tags),
            "no status effect"
        );
        assert!(
            !holds("Blunderbuss_Basic_Hipfire", &["AimDownSights"]),
            "a tag the character has"
        );
        assert!(holds("Is_Blunderbuss", &[]));
    }

    #[test]
    fn an_action_sets_a_tag_while_its_status_effect_is_on() {
        // `playeractions_ability_greatsword.actionlist`.
        let text = r#"<ActionList><Actions>
 <Action Name="Greatsword_OffenseStance">
  <ActivationCondition><And>
   <IfHasStatusEffect StatusEffect="Greatsword_Stance_Offense"/><IfMannequinTag TagName="Greatsword"/>
  </And></ActivationCondition>
  <Activities><SetMannequinTag ResetWhenReinstalled="false"><Default TagName="GenericTagA" OnEnter="Set" OnExit="Unset"/></SetMannequinTag></Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Greatsword_OffenseStance").expect("action");
        assert_eq!(action.sets_tags, ["GenericTagA"]);
        assert_eq!(
            list.fragment("Greatsword_OffenseStance"),
            None,
            "no fragment"
        );
        let (effect, rest) = action.on_status_effect.as_ref().expect("on an effect");
        assert_eq!(effect, "Greatsword_Stance_Offense");
        assert!(
            rest.holds(&["2H_Melee", "GreatSword"], &[]),
            "the rest: the weapon's tag"
        );
        assert!(!rest.holds(&["1H_Melee"], &[]));
    }

    #[test]
    fn an_action_clears_an_ability_press_as_it_starts_or_stops() {
        // `playeractions_ability_bow.actionlist`, build 25810808, trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Bow_Penetrating_Ready" FragmentName="Bow_ReadyWeapon_UpperBody"><Activities>
  <ClearActiveAbilityMoveInput>
   <Default AbilityName="Ability_Bow_PenetratingShot" OnEnter="Clear" OnExit="NoEffect"/>
  </ClearActiveAbilityMoveInput>
 </Activities></Action>
 <Action Name="Bow_Penetrating_Aim_SubState" FragmentName="Bow_Aim_UpperBody"><Activities>
  <IfThenElse><IfCondition><IfMannequinTag TagName="Aim"/></IfCondition><ThenActivity>
   <ClearActiveAbilityMoveInput>
    <Default AbilityName="Ability_Bow_PenetratingShot" OnEnter="NoEffect" OnExit="Clear"/>
   </ClearActiveAbilityMoveInput>
  </ThenActivity></IfThenElse>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let clears = |action: &str| list.action(action).expect("action").move_clears.clone();
        let clear = |on_enter, on_exit| MoveClear {
            ability: "Ability_Bow_PenetratingShot".to_owned(),
            on_enter,
            on_exit,
        };
        assert_eq!(clears("Bow_Penetrating_Ready"), [clear(true, false)]);
        assert_eq!(
            clears("Bow_Penetrating_Aim_SubState"),
            [clear(false, true)],
            "in a branch too"
        );
    }

    #[test]
    fn an_action_clears_a_tag_group_as_it_stops() {
        // `playeractions_ability_bow.actionlist`, build 25810808, trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Bow_Penetrating_Aim_SubState" FragmentName="Bow_Aim_UpperBody"><Activities>
  <ClearMannequinTagGroup ResetWhenReinstalled="false">
   <Default TagGroupName="Aiming" OnEnter="NoEffect" OnExit="Clear"/>
  </ClearMannequinTagGroup>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Bow_Penetrating_Aim_SubState").expect("action");
        assert_eq!(
            action.group_clears,
            [GroupClear {
                condition: Condition::True,
                resets: false,
                group: "Aiming".to_owned(),
                on_enter: false,
                on_exit: true,
            }]
        );
    }

    #[test]
    fn a_group_clear_and_each_default_tag_keep_their_branch() {
        // `playeractions_nav.actionlist`, build 25810808, trimmed: `Nav_Stop`.
        let text = r#"<ActionList><Actions>
 <Action Name="Nav_Stop" FragmentName="Nav_Stop"><Activities>
  <SetMannequinTag ResetWhenReinstalled="false">
   <Default TagName="ForwardNav" OnEnter="NoEffect" OnExit="Unset" DelayTimer="0.0"/>
   <Default TagName="RightNav" OnEnter="NoEffect" OnExit="Unset" DelayTimer="0.0"/>
  </SetMannequinTag>
  <IfThenElse ResetWhenReinstalled="false" Comment="Reset Nav Tags after settling">
   <IfCondition><Not><Or><IfMannequinMarker MarkerName="PreventNav"/>
    <IfMannequinMarker MarkerName="ResumeNav"/></Or></Not></IfCondition>
   <ThenActivity><ClearMannequinTagGroup ResetWhenReinstalled="false">
    <Default TagGroupName="NavigationType" OnEnter="Clear" OnExit="Clear"/>
   </ClearMannequinTagGroup></ThenActivity>
   <ElseActivity/>
  </IfThenElse>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Nav_Stop").expect("action");
        let tags: Vec<(&str, TagChange)> = action
            .tag_activities
            .iter()
            .filter_map(|activity| activity.default.as_ref())
            .map(|case| (case.tag.as_str(), case.on_exit))
            .collect();
        assert_eq!(
            tags,
            [
                ("ForwardNav", TagChange::Unset),
                ("RightNav", TagChange::Unset)
            ]
        );
        let [clear] = action.group_clears.as_slice() else {
            panic!("one clear: {:?}", action.group_clears);
        };
        assert!((clear.on_enter, clear.on_exit) == (true, true));
        assert!(clear.condition.holds(&[], &[]), "settled");
        assert!(
            !clear.condition.holds(&[], &["ResumeNav"]),
            "still settling"
        );
    }

    /// `playeractions_ability_musket.actionlist`, build 25810808: `Musket_Dodge_Reload` as the
    /// game writes it. Its `IfThenElse` has no `IfCondition`, and its `ThenActivity` clears
    /// `WeaponStatus` (the group of `ReloadRequired`) as the action comes on.
    #[test]
    fn a_branch_with_no_test_runs_its_then_activity() {
        let text = r#"<ActionList><Actions>
		<Action Name="Musket_Dodge_Reload">
			<ActivationCondition>
				<And>
					<IfAbilityActive AbilityName="Passive_Musket_Trapper_DodgeReload"/>
					<IfMannequinTagInItemSlot TagName="Rifle" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/>
					<IfActionStatus ActionName="Dodge" Status="Installed"/>
					<IfMannequinTag TagName="ReloadRequired"/>
					<Not>
						<IfHasStatusEffect StatusEffect="Musket_Pass_DodgeReloadSpamPrevention"/>
					</Not>
				</And>
			</ActivationCondition>
			<DeactivationCondition>
				<Not>
					<And>
						<IfMannequinTagInItemSlot TagName="Rifle" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/>
						<IfActionStatus ActionName="Dodge" Status="Installed"/>
					</And>
				</Not>
			</DeactivationCondition>
			<Activities>
				<ModifyStatusEffects>
					<Default>
						<EffectsToApplyOnEnter>
							<EffectId EffectId="Musket_Pass_DodgeReloadSpamPrevention"/>
						</EffectsToApplyOnEnter>
					</Default>
				</ModifyStatusEffects>
				<IfThenElse ResetWhenReinstalled="false" Comment="Clear ReloadRequired Tag">
					<ThenActivity>
						<ClearMannequinTagGroup ResetWhenReinstalled="false">
							<Default TagGroupName="WeaponStatus" OnEnter="Clear" OnExit="NoEffect"/>
						</ClearMannequinTagGroup>
					</ThenActivity>
				</IfThenElse>
			</Activities>
		</Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Musket_Dodge_Reload").expect("action");
        let [clear] = action.group_clears.as_slice() else {
            panic!("one clear: {:?}", action.group_clears);
        };
        assert_eq!(clear.group, "WeaponStatus");
        assert!((clear.on_enter, clear.on_exit) == (true, false));
        assert!(clear.condition.holds(&[], &[]), "no test: it always holds");
    }

    /// `DisableInteractor` and `DisableInteractions` (`playeractions_fishing.actionlist`, build
    /// 25810808, trimmed, with the inventory case of the dodge lists): each reads as an
    /// interactor case; `NoEffect` changes nothing.
    #[test]
    fn the_interactor_activities_read_their_disable_and_enable() {
        let text = r#"<ActionList><Conditions>
 <And Name="IfInventoryActive"><IfMannequinTag TagName="Inventory"/></And>
</Conditions><Actions><Action Name="Fishing" FragmentName="Fishing"><Activities>
  <DisableInteractions><Default OnEnter="Disable" OnExit="Enable"/></DisableInteractions>
  <DisableInteractor>
   <Default OnEnter="Disable" OnExit="Enable"/>
   <Conditional Name="IfInventoryActive" OnEnter="NoEffect" OnExit="NoEffect"/>
  </DisableInteractor>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let activities = &list.action("Fishing").expect("action").state_activities;
        let disable = StateCase::Interactor {
            on_enter: Some(false),
            on_exit: Some(true),
        };
        let no_effect = StateCase::Interactor {
            on_enter: None,
            on_exit: None,
        };
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0].default, Some(disable.clone()));
        assert!(activities[0].cases.is_empty());
        assert_eq!(activities[1].default, Some(disable));
        assert_eq!(activities[1].cases.len(), 1);
        assert_eq!(activities[1].cases[0].1, no_effect);
    }

    /// The roll's `Rotation Logic` and translation (`playeractions_dodge.actionlist`, build
    /// 25810808, trimmed): each body motion activity keeps its branch, its `<Default>` and its
    /// `<Conditional>` entries in file order with their named conditions, and an entry starts
    /// from the constructor's values, not the `<Default>`'s.
    /// `SetWeaponAccuracyBonus` (`playeractions_idle.actionlist` and
    /// `playeractions_ability_blunderbuss.actionlist`, build 25810808, trimmed): the first
    /// `<Conditional>` whose named condition holds gives the stance bonus, else the `<Default>`;
    /// an entry keeps only the bonuses it names.
    #[test]
    fn accuracy_activities_pick_the_first_case_that_holds_else_the_default() {
        let text = r#"<ActionList><Conditions>
 <And Name="AimStandMusket"><IfMannequinTag TagName="Rifle"/><IfMannequinTag TagName="Stand"/><IfMannequinTag TagName="Aim"/></And>
 <And Name="Leviathon"><And><IfMannequinTag TagName="Blunderbuss"/><Not><IfMannequinTag TagName="Aim"/></Not></And></And>
 <And Name="AimStand"><IfMannequinTag TagName="Stand"/><Not><IfMannequinTag TagName="Rifle"/></Not><IfMannequinTag TagName="Aim"/></And>
 <And Name="Crouch"><IfMannequinTag TagName="Crouch"/></And>
</Conditions><Actions>
<Action Name="Idle" FragmentName="Idle"><Activities>
 <SetWeaponAccuracyBonus ResetWhenReinstalled="true">
  <Default StanceBonus="12.25"/>
  <Conditional Name="AimStandMusket" StanceBonus="13"/>
  <Conditional Name="Leviathon" StanceBonus="12.0"/>
  <Conditional Name="AimStand" StanceBonus="25.0"/>
  <Conditional Name="Crouch" StanceBonus="12.5"/>
 </SetWeaponAccuracyBonus>
</Activities></Action>
<Action Name="ClawShot" FragmentName="Ability_Blunderbuss_ClawShot"><Activities>
 <SetWeaponAccuracyBonus ResetWhenReinstalled="true"><Default StanceBonus="0.0" MovementBonus="75.0"/></SetWeaponAccuracyBonus>
</Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let idle = &list.action("Idle").expect("idle").accuracy_activities;
        let [idle] = idle.as_slice() else {
            panic!("one activity: {idle:?}");
        };
        assert!(idle.resets);
        let stance = |tags: &[&str]| {
            idle.case_in(&CageState {
                tags,
                ..CageState::default()
            })
            .and_then(|bonus| bonus.stance)
        };
        assert_eq!(stance(&["Stand"]), Some(12.25));
        assert_eq!(stance(&["Stand", "Rifle", "Aim"]), Some(13.0));
        assert_eq!(stance(&["Stand", "Blunderbuss"]), Some(12.0));
        assert_eq!(stance(&["Stand", "Bow", "Aim"]), Some(25.0));
        assert_eq!(stance(&["Crouch"]), Some(12.5));
        let claw = &list.action("ClawShot").expect("claw").accuracy_activities;
        assert_eq!(
            claw.first().and_then(|activity| activity.default),
            Some(AccuracyBonus {
                stance: Some(0.0),
                movement: Some(75.0),
            })
        );
    }

    #[test]
    fn motion_activities_keep_their_branch_default_and_conditionals_in_file_order() {
        use crate::mannequin_motion::AnalogStick;
        let text = r#"<ActionList><Conditions>
 <And Name="ApplyRotation"><IfMannequinMarker MarkerName="ApplyRotation"/></And>
 <And Name="ApplyRotation_Back"><IfMannequinMarker MarkerName="ApplyRotation"/><IfMannequinTag TagName="BackNav"/></And>
 <And Name="FastRoll_Translation"><IfMannequinMarker MarkerName="Dodge_Roll_Fast_Translation"/></And>
 <And Name="Roll_Translation"><IfMannequinMarker MarkerName="Dodge_Roll_Translation"/></And>
</Conditions><Actions><Action Name="Dodge" FragmentName="Dodge_Roll"><Activities>
  <IfThenElse Comment="Rotation Logic" ResetWhenReinstalled="true">
   <IfCondition><IfMannequinTag TagName="LeftNav"/></IfCondition>
   <ThenActivity><CameraRelativeFacing>
    <Default TurnRate="0.6" UseExponentialTurnRate="true"/>
    <Conditional Name="ApplyRotation" TurnRate="0.80" UseExponentialTurnRate="true"/>
   </CameraRelativeFacing></ThenActivity>
   <ElseActivity><InputRelativeFacing>
    <Default/>
    <Conditional Name="ApplyRotation_Back"/>
    <Conditional Name="ApplyRotation" TurnRate="0.80" UseExponentialTurnRate="true" RepeatInitialInput="true" ForwardInput="moveforward" BackwardInput="moveback" LeftInput="moveleft" RightInput="moveright" AnalogInputOverride="LeftAnalog"/>
   </InputRelativeFacing></ElseActivity>
  </IfThenElse>
  <AnimationDrivenMotion>
   <Default InheritVelocity="true" InheritVelocityMaxSpeed="6"/>
   <Conditional Name="FastRoll_Translation" MotionMultiplier="1.15" RotationMultiplier="0.00"/>
   <Conditional Name="Roll_Translation" MotionMultiplier="1.28" RotationMultiplier="0.00"/>
  </AnimationDrivenMotion>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let activities = &list.action("Dodge").expect("action").motion_activities;
        let [camera, input, driven] = activities.as_slice() else {
            panic!("three activities: {activities:?}");
        };
        let shown = |condition: &Condition| format!("{condition:?}");
        assert!(
            shown(&camera.condition).contains("LeftNav"),
            "the Then branch"
        );
        assert!(shown(&input.condition).contains("Not"), "the Else branch");
        assert!(camera.resets && input.resets);
        assert_eq!(driven.condition, Condition::True);
        let rate = |entry: Option<&BodyMotion>| match entry {
            Some(BodyMotion::CameraFacing(facing)) => facing.turn_rate,
            Some(BodyMotion::InputFacing(facing)) => facing.turn_rate,
            Some(BodyMotion::Driven(row)) => row.motion_multiplier,
            Some(BodyMotion::Keys(_)) | None => f32::NAN,
        };
        assert!((rate(camera.default.as_ref()) - 0.6).abs() < f32::EPSILON);
        assert_eq!(camera.cases.len(), 1);
        assert!(shown(&camera.cases[0].0).contains("\"ApplyRotation\""));
        let Some(BodyMotion::InputFacing(default)) = &input.default else {
            panic!("an input facing default: {:?}", input.default);
        };
        assert!(default.turn_rate.abs() < f32::EPSILON);
        let [back, apply] = input.cases.as_slice() else {
            panic!("two input cases: {:?}", input.cases);
        };
        assert!(shown(&back.0).contains("BackNav"), "file order");
        let BodyMotion::InputFacing(back_entry) = &back.1 else {
            panic!("{back:?}");
        };
        assert_eq!(back_entry, default, "the constructor's values");
        let BodyMotion::InputFacing(apply_entry) = &apply.1 else {
            panic!("{apply:?}");
        };
        assert!((apply_entry.turn_rate - 0.80).abs() < f32::EPSILON);
        assert!(apply_entry.exponential && apply_entry.repeat_initial_input);
        assert_eq!(apply_entry.stick, AnalogStick::Left);
        assert_eq!(apply_entry.inputs.backward, "moveback");
        let Some(BodyMotion::Driven(default_row)) = &driven.default else {
            panic!("a driven default: {:?}", driven.default);
        };
        assert!(default_row.inherit_velocity);
        assert!((default_row.motion_multiplier - 1.0).abs() < f32::EPSILON);
        let multipliers: Vec<f32> = driven
            .cases
            .iter()
            .map(|case| rate(Some(&case.1)))
            .collect();
        assert_eq!(multipliers, [1.15, 1.28]);
        let BodyMotion::Driven(fast) = &driven.cases[0].1 else {
            panic!("{:?}", driven.cases[0]);
        };
        assert!(
            !fast.inherit_velocity,
            "the constructor's, not the Default's"
        );
        assert!(shown(&driven.cases[0].0).contains("Dodge_Roll_Fast_Translation"));
    }

    #[test]
    fn state_activities_keep_their_slot_sheathe_input_and_weapon_cases() {
        // `playeractions_sheathe.actionlist`, build 25810808, trimmed: `Sheathe_MainHand_1_UB`
        // with a clear and a weapon option of other actions.
        let text = r#"<ActionList><Conditions>
 <And Name="Shield_OH"><IfMannequinTag TagName="Shield"/></And>
</Conditions><Actions><Action Name="Sheathe" FragmentName="Sheathe_UpperBody"><Activities>
  <IfThenElse ResetWhenReinstalled="false"><IfCondition><IfMannequinMarker MarkerName="sheathe_weapon"/></IfCondition>
   <ThenActivity><Group>
    <SheatheWeapon ResetWhenReinstalled="false"><Default SheatheOption="Sheathe" SlotToSheathe="MAIN_HAND_OPTION_1" OnEnter="Set" OnExit="NoEffect"/></SheatheWeapon>
    <SetToggleInput><Default InputName="block" OnEnter="ToggleOff" OnExit="NoEffect"/></SetToggleInput>
   </Group></ThenActivity>
  </IfThenElse>
  <SetMannequinTagFromSource ResetWhenReinstalled="false">
   <Default TagSource="PaperdollSlot" SourceSlot="MAIN_HAND_OPTION_1" OnEnter="Unset" OnExit="NoEffect"/>
   <Conditional Name="Shield_OH" TagSource="PaperdollSlot" SourceSlot="ACTIVE_OFF_HAND_WEAPON" OnEnter="Set" OnExit="NoEffect"/>
  </SetMannequinTagFromSource>
  <ClearInput><Default InputName="sheathe" OnEnter="Clear" OnExit="NoEffect"/><Default InputName="block" OnEnter="NoEffect" OnExit="Clear"/></ClearInput>
  <SetActiveWeapon ResetWhenReinstalled="true"><Default WeaponOption="heart-gem-slot" OnEnter="Set" OnExit="Unset"/></SetActiveWeapon>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let activities = &list.action("Sheathe").expect("action").state_activities;
        let marker = Condition::All(vec![Condition::All(vec![Condition::Marker(
            "sheathe_weapon".to_owned(),
        )])]);
        let cases: Vec<(&Condition, bool, usize, Option<&StateCase>)> = activities
            .iter()
            .map(|activity| {
                (
                    &activity.condition,
                    activity.resets,
                    activity.cases.len(),
                    activity.default.as_ref(),
                )
            })
            .collect();
        let sheathe = StateCase::Sheathe {
            slot: "MAIN_HAND_OPTION_1".to_owned(),
            sheathe: true,
            on_enter: TagChange::Set,
            on_exit: TagChange::Keep,
        };
        let toggle = StateCase::ToggleOff {
            input: "block".to_owned(),
        };
        let unset_tags = StateCase::SourceTags {
            source: "PaperdollSlot".to_owned(),
            slot: "MAIN_HAND_OPTION_1".to_owned(),
            on_enter: TagChange::Unset,
            on_exit: TagChange::Keep,
        };
        let clear_sheathe = StateCase::ClearInput {
            input: "sheathe".to_owned(),
            on_enter: true,
            on_exit: false,
        };
        let clear_block = StateCase::ClearInput {
            input: "block".to_owned(),
            on_enter: false,
            on_exit: true,
        };
        let weapon = StateCase::ActiveWeapon {
            option: "heart-gem-slot".to_owned(),
            unset_on_exit: true,
        };
        assert_eq!(
            cases,
            [
                (&marker, false, 0, Some(&sheathe)),
                (&marker, false, 0, Some(&toggle)),
                (&Condition::True, false, 1, Some(&unset_tags)),
                (&Condition::True, false, 0, Some(&clear_sheathe)),
                (&Condition::True, false, 0, Some(&clear_block)),
                (&Condition::True, true, 0, Some(&weapon)),
            ]
        );
        let shielded = CageState {
            tags: &["Shield"],
            ..CageState::default()
        };
        assert!(
            matches!(
                activities[2].case_in(&shielded),
                Some(StateCase::SourceTags {
                    on_enter: TagChange::Set,
                    ..
                })
            ),
            "the named case first"
        );
        assert_eq!(
            activities[2].case_in(&CageState::default()),
            Some(&unset_tags)
        );
    }

    #[test]
    fn a_default_fragment_change_in_a_branch_is_a_fragment_case() {
        // `playeractions_ability_greataxe.actionlist`, build 25810808, trimmed.
        let text = r#"<ActionList><Actions><Action Name="Whirlwind" FragmentName="Ability_GreatAxe_Whirlwind"><Activities>
  <IfThenElse><IfCondition><IfAbilityActive AbilityName="Upgrade"/></IfCondition>
   <ThenActivity><ChangeActionFragment><Default UseDefaultFragment="false" FragmentName="Ability_GreatAxe_Whirlwind_Upgrade"/></ChangeActionFragment></ThenActivity>
  </IfThenElse>
  <ChangeActionFragment><Default UseDefaultFragment="true"/></ChangeActionFragment>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let cases = &list.action("Whirlwind").expect("action").fragment_cases;
        assert_eq!(
            cases,
            &[FragmentCase {
                condition: Condition::All(vec![Condition::All(vec![Condition::All(vec![
                    Condition::AbilityActive("Upgrade".to_owned())
                ])])]),
                fragment: "Ability_GreatAxe_Whirlwind_Upgrade".to_owned(),
            }]
        );
    }

    #[test]
    fn an_analog_input_test_reads_the_stick_or_the_four_keys_by_length_and_angle() {
        // `playeractions_nav.actionlist`, build 25810808: the back and left direction tests,
        // and a key test of any direction but back.
        let text = r#"<ActionList><Actions><Action Name="A" FragmentName="F"><ActivationCondition><And>
 <IfAnalogInput AnalogInput="LeftAnalog" MinInputMagnitude="0.10" MaxInputMagnitude="1.00" RequireTargetAngleMatch="true" UseCharacterRelativeAngle="false" TargetAngle="180.00" TargetAngleTolerance="70.00"/>
 <IfAnalogInput AnalogInput="None" DigitalForwardInput="ForwardNav" DigitalBackInput="moveback" DigitalLeftInput="moveleft" DigitalRightInput="moveright" MinInputMagnitude="0.10" MaxInputMagnitude="1.00" RequireTargetAngleMatch="true" UseCharacterRelativeAngle="false" TargetAngle="0.00" TargetAngleTolerance="135"/>
 <IfAnalogInput AnalogInput="None" DigitalForwardInput="ForwardNav" DigitalBackInput="moveback" DigitalRightInput="moveright" DigitalLeftInput="moveleft" MinInputMagnitude="0.20" RequireTargetAngleMatch="true" TargetAngle="90.0" TargetAngleTolerance="45.0"/>
</And></ActivationCondition></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let Some(Condition::All(outer)) = &list.action("A").expect("action").activation else {
            panic!("the activation's And");
        };
        let [Condition::All(tests)] = outer.as_slice() else {
            panic!("the list's And: {outer:?}");
        };
        let analog: Vec<&AnalogTest> = tests
            .iter()
            .filter_map(|test| match test {
                Condition::AnalogInput(test) => Some(test),
                _ => None,
            })
            .collect();
        let [stick_back, keys_not_back, keys_right] = analog.as_slice() else {
            panic!("three tests: {tests:?}");
        };
        assert_eq!(stick_back.source, AnalogSource::LeftStick);
        assert_eq!(
            (
                stick_back.min_hundredths,
                stick_back.max_hundredths,
                stick_back.angle
            ),
            (10, 100, Some((180, 70)))
        );
        assert_eq!(keys_right.max_hundredths, 100, "no maximum: the full stick");
        let none = |_: &str| false;
        let keys = |held: &'static [&'static str]| move |input: &str| held.contains(&input);
        assert!(
            stick_back.holds(&none, Some([0.3, -0.9]), 0.0),
            "back and a bit right"
        );
        assert!(!stick_back.holds(&none, Some([0.9, -0.1]), 0.0), "right");
        assert!(
            !stick_back.holds(&none, Some([0.0, -0.05]), 0.0),
            "under the dead zone"
        );
        assert!(!stick_back.holds(&none, None, 0.0), "at rest");
        assert!(keys_not_back.holds(&keys(&["ForwardNav", "moveright"]), None, 0.0));
        assert!(
            keys_not_back.holds(&keys(&["moveleft"]), None, 0.0),
            "left: 270"
        );
        assert!(!keys_not_back.holds(&keys(&["moveback"]), None, 0.0));
        assert!(
            !keys_not_back.holds(&keys(&["ForwardNav", "moveback"]), None, 0.0),
            "two keys of one axis cancel out"
        );
        assert!(keys_right.holds(&keys(&["moveright"]), None, 0.0));
        assert!(
            keys_right.holds(&keys(&["moveright", "moveback"]), None, 0.0),
            "135"
        );
        assert!(!keys_right.holds(&keys(&["moveleft"]), None, 0.0));
    }

    #[test]
    fn a_character_relative_analog_test_reads_the_angle_from_the_body() {
        // `playeractions_nav.actionlist`, build 25810808: `180_Turn_Detected`'s key test.
        let test = AnalogTest {
            source: AnalogSource::Keys {
                forward: "ForwardNav".to_owned(),
                back: "moveback".to_owned(),
                left: "moveleft".to_owned(),
                right: "moveright".to_owned(),
            },
            min_hundredths: 20,
            max_hundredths: 100,
            angle: Some((180, 45)),
            character_relative: true,
        };
        let forward = |input: &str| input == "ForwardNav";
        assert!(
            !test.holds(&forward, None, 0.0),
            "the body faces the camera"
        );
        assert!(
            test.holds(&forward, None, 180.0),
            "the body faces the camera's back"
        );
        assert!(test.holds(&forward, None, -150.0));
    }

    #[test]
    fn a_tag_definition_keeps_the_file_order_of_its_tags() {
        // `playermaletags.xml`, build 25810808, trimmed.
        let text = r#"<TagDefinition version="2"><Tags>
 <Group name="Aiming"><Tag name="ChargedAim" priority="1"/><Tag name="Aim" priority="1"/>
  <Tag name="PenetratingAim"/></Group>
 <Tag name="Idle"/>
</Tags></TagDefinition>"#;
        let tags = TagDefinition::parse(text).expect("tags");
        assert!(tags.has("Aim") && tags.has("Idle"));
        assert_eq!(
            tags.file_order(),
            ["ChargedAim", "Aim", "PenetratingAim", "Idle"],
            "a group's tags where the group stands"
        );
    }

    /// A cooldown whose branch only tests that a named fragment plays is that fragment's
    /// (`playeractions_firearms.actionlist`, `Firearm_AimShoot_SubState`, build 25810808); a
    /// cooldown under another test keeps its branch (`PowerShotActive`'s, under a marker test,
    /// here in the same action): it starts as the marker comes, not as the action starts.
    #[test]
    fn a_cooldown_under_a_lone_fragment_test_is_that_fragment_s() {
        let text = r#"<ActionList><Actions>
 <Action Name="Firearm_AimShoot_SubState" FragmentName="Firearm_Aim_UpperBody">
  <ActivationCondition><IfMannequinTag TagName="Aim"/></ActivationCondition>
  <Activities>
   <IfThenElse ResetWhenReinstalled="false" Comment="Activate Stopping Power CoolDown if fired">
    <IfCondition><IfFragmentPlaying FragmentName="Firearm_Shoot_Primary_Upperbody_StoppingPower" UseHostActionFragment="false"/></IfCondition>
    <ThenActivity><SetCooldownTimer><Default AbilityID="Ability_Musket_StoppingPower" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/></SetCooldownTimer></ThenActivity>
   </IfThenElse>
   <IfThenElse ResetWhenReinstalled="false">
    <IfCondition><IfMannequinMarker MarkerName="DisableChargedShot"/></IfCondition>
    <ThenActivity><SetCooldownTimer><Default AbilityID="Ability_Musket_PowerShot" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/></SetCooldownTimer></ThenActivity>
   </IfThenElse>
  </Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let ability = list
            .action("Firearm_AimShoot_SubState")
            .and_then(|action| action.ability.as_ref())
            .expect("an ability action");
        let [marked] = ability.cooldowns.as_slice() else {
            panic!("one cooldown with its branch: {:?}", ability.cooldowns);
        };
        assert_eq!(marked.ability, "Ability_Musket_PowerShot");
        assert_eq!(marked.condition.markers(), ["DisableChargedShot"]);
        assert_eq!(
            marked.length(marked.on_enter),
            Some(CooldownLength::Table),
            "the table's cooldown as the marker comes"
        );
        assert_eq!(marked.length(marked.on_exit), None, "none as it goes");
        assert_eq!(
            ability.fragment_cooldowns,
            [FragmentCooldown {
                fragment: "Firearm_Shoot_Primary_Upperbody_StoppingPower".to_owned(),
                ability: "Ability_Musket_StoppingPower".to_owned(),
            }]
        );
    }

    /// A player whose Powder Burn cooldown runs to `end_ms` (`u64::MAX`: no end), at time 0.
    struct BurnCooling {
        end_ms: u64,
    }

    impl CageWorld for BurnCooling {
        fn tag(&self, _: &str) -> bool {
            false
        }

        fn marker(&self, _: &str) -> bool {
            false
        }

        fn input(&self, _: &str) -> bool {
            false
        }

        fn cooldown(&self, test: &CooldownTest) -> bool {
            let burn = crate::objectstream::lowercase_crc32("Ability_Musket_PowderBurn");
            test.holds(0, [(burn, self.end_ms)])
        }
    }

    /// A cooldown activity reads its `OnEnter` and `OnExit` as a time first, else as a name, and
    /// keeps `IndefiniteCooldown` (`playeractions_ability_musket.actionlist`,
    /// `Musket_PowerShot_Upperbody`, and `playeractions_ability_hatchet.actionlist`,
    /// `Hatchet_Berserk_Cooldown`, build 25810808, trimmed).
    #[test]
    fn a_cooldown_activity_keeps_its_times_and_an_endless_cooldown() {
        const LOAD: &str = "Musket_PowerShot_Upperbody";
        const BERSERK: &str = "Hatchet_Berserk_Cooldown";
        let text = r#"<ActionList><Actions>
 <Action Name="Musket_PowerShot_Upperbody" FragmentName="Ability_Musket_LoadChargeShot_UB">
  <ActivationCondition><IfActiveAbilityMoveName AbilityName="Ability_Musket_PowerShot"/></ActivationCondition>
  <Activities>
   <SetCooldownTimer><Default AbilityID="Ability_Musket_PowerShot" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON" IndefiniteCooldown="true"/></SetCooldownTimer>
   <IfThenElse ResetWhenReinstalled="false" Comment="Activate CoolDown after startup">
    <IfCondition><And><IfCooldownTimer AbilityID="Ability_Musket_PowderBurn" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON" IsInfinite="true"/></And></IfCondition>
    <ThenActivity><Group><SetCooldownTimer><Default AbilityID="Ability_Musket_PowderBurn" SlotToCHeckAlias="ACTIVE_MAIN_HAND_WEAPON" OnEnter="1.0" OnExit="1.0"/></SetCooldownTimer></Group></ThenActivity>
   </IfThenElse>
  </Activities>
 </Action>
 <Action Name="Hatchet_Berserk_Cooldown">
  <ActivationCondition><IfHasStatusEffect StatusEffect="Hatchet_Berserk"/></ActivationCondition>
  <Activities>
   <SetCooldownTimer><Default AbilityID="Ability_Hatchet_Berserk" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON" IndefiniteCooldown="true"/></SetCooldownTimer>
   <SetCooldownTimer><Default AbilityID="Ability_Hatchet_Berserk" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON" CheckAllSlots="true" OnEnter="NoEffect" OnExit="Enable"/></SetCooldownTimer>
  </Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let cooldowns = |name: &str| {
            list.action(name)
                .and_then(|action| action.ability.as_ref())
                .map(|ability| ability.cooldowns.clone())
                .expect("an ability action")
        };
        let lengths = |cooldown: &CooldownActivity| {
            (
                cooldown.length(cooldown.on_enter),
                cooldown.length(cooldown.on_exit),
            )
        };
        let [load, loaded_burn] = cooldowns(LOAD).try_into().expect("two cooldowns");
        assert_eq!(
            lengths(&load),
            (Some(CooldownLength::Endless), None),
            "the load's cooldown has no end"
        );
        assert_eq!(load.condition, Condition::True);
        assert_eq!(
            lengths(&loaded_burn),
            (
                Some(CooldownLength::Fixed { ms: 1_000 }),
                Some(CooldownLength::Fixed { ms: 1_000 })
            ),
            "a time in place of the table's"
        );
        assert!(
            loaded_burn
                .condition
                .holds_in(&BurnCooling { end_ms: u64::MAX }),
            "only on a loaded Powder Burn"
        );
        assert!(
            !loaded_burn.condition.holds_in(&BurnCooling {
                end_ms: u64::from(u32::MAX)
            }),
            "not on its plain cooldown"
        );
        let [endless, on_exit] = cooldowns(BERSERK).try_into().expect("two cooldowns");
        assert_eq!(lengths(&endless), (Some(CooldownLength::Endless), None));
        assert_eq!(lengths(&on_exit), (None, Some(CooldownLength::Table)));
    }

    /// A `<Conditional Name>` cooldown entry is on only while its named condition holds, and the
    /// `<Default>` beside it only while that condition does not
    /// (`playeractions_ability_blunderbuss.actionlist`, `Ability_Blunderbuss_MortarShot_Active`
    /// and its `MortarChargeHasBeenFired`, build 25810808, trimmed): Mortar Shot's cooldown
    /// starts as the action ends only after a fired mortar.
    #[test]
    fn a_conditional_cooldown_entry_is_on_only_while_its_named_condition_holds() {
        const ACTIVE: &str = "Ability_Blunderbuss_MortarShot_Active";
        const FIRED_MARKER: &str = "MortarChargeFired";
        let text = r#"<ActionList><Actions>
 <Action Name="Ability_Blunderbuss_MortarShot_Active">
  <ActivationCondition><IfMannequinTag TagName="Blunderbuss"/></ActivationCondition>
  <Activities>
   <SetCooldownTimer>
    <Default AbilityID="Ability_Blunderbuss_MortarShot" CheckAllSlots="true" OnEnter="NoEffect" OnExit="NoEffect"/>
    <Conditional Name="MortarChargeHasBeenFired" AbilityID="Ability_Blunderbuss_MortarShot" CheckAllSlots="true" OnEnter="NoEffect" OnExit="Enable"/>
   </SetCooldownTimer>
  </Activities>
 </Action>
</Actions>
<Conditions>
 <Or Name="MortarChargeHasBeenFired">
  <And><IfMannequinTag TagName="Blunderbuss"/><IfMannequinMarker MarkerName="MortarChargeFired"/></And>
 </Or>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let [default, fired] = list
            .action(ACTIVE)
            .and_then(|action| action.ability.as_ref())
            .map(|ability| ability.cooldowns.clone())
            .expect("an ability action")
            .try_into()
            .expect("two cooldown entries");
        let world = |markers| CageState {
            tags: &["Blunderbuss"],
            markers,
            inputs: &[],
        };
        let not_fired = world(&[]);
        let after_a_shot = world(&[FIRED_MARKER]);
        assert!(
            default.condition.holds_in(&not_fired),
            "the default before a shot"
        );
        assert!(
            !default.condition.holds_in(&after_a_shot),
            "not after a shot"
        );
        assert!(
            !fired.condition.holds_in(&not_fired),
            "the case waits for a shot"
        );
        assert!(
            fired.condition.holds_in(&after_a_shot),
            "the case after a shot"
        );
        assert_eq!(
            fired.length(fired.on_exit),
            Some(CooldownLength::Table),
            "its exit starts the table's cooldown"
        );
        assert_eq!(
            default.length(default.on_exit),
            None,
            "the default starts none"
        );
    }

    #[test]
    fn an_ability_action_names_its_ability_cost_cooldown_spells_and_effects() {
        // `playeractions_ability_lifemagic.actionlist`, Smite, trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Ability_Life_Staff_Smite" FragmentName="Ability_Life_Staff_Smite">
  <ActivationCondition><And>
   <IfActiveAbilityMoveName AbilityName="Ability_Life_Staff_Smite"/>
   <IfManaCost ComparisonType="GreaterThanOrEqual" CostID="LifeStaff_Smite" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/>
   <Not><IfCooldownTimer AbilityID="Ability_Life_Staff_Smite" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/></Not>
   <Not><IfActiveAbilityMoveName AbilityName="Not_This"/></Not>
  </And></ActivationCondition>
  <Activities>
   <PerformActiveAbility><Default AbilityName="Ability_Life_Staff_Smite"/></PerformActiveAbility>
   <ModifyStatusEffects><Default><EffectsToApplyOnEnter><EffectId EffectId="Smite_Slow"/></EffectsToApplyOnEnter></Default></ModifyStatusEffects>
   <IfThenElse><IfCondition><IfExternalCondition ConditionName="NoSmiteUpgrade_RayCast"/></IfCondition>
    <ThenActivity><CastSpellRaycast SpellName="LifeStaff_Smite"/></ThenActivity>
    <ElseActivity><Group><SetCooldownTimer><Default AbilityID="Ability_Life_Staff_Smite"/></SetCooldownTimer></Group></ElseActivity>
   </IfThenElse>
   <CastSpell><Default SpellName="Always_Cast"/></CastSpell>
  </Activities>
 </Action>
</Actions>
<Conditions>
 <And Name="NoSmiteUpgrade_RayCast"><IfInput InputName="attack_shoot"/><IfMannequinTag TagName="Heal"/><IfMannequinMarker MarkerName="Magic_IsReadying_Smite"/></And>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Ability_Life_Staff_Smite").expect("action");
        let ability = action.ability.as_ref().expect("an ability action");
        assert_eq!(
            ability.move_name.as_deref(),
            Some("Ability_Life_Staff_Smite")
        );
        assert_eq!(ability.mana_cost.as_deref(), Some("LifeStaff_Smite"));
        assert_eq!(ability.needs_ready, ["Ability_Life_Staff_Smite"]);
        assert_eq!(ability.performs, ["Ability_Life_Staff_Smite"]);
        assert_eq!(
            ability
                .cooldowns
                .iter()
                .map(|cooldown| cooldown.ability.as_str())
                .collect::<Vec<&str>>(),
            ["Ability_Life_Staff_Smite"]
        );
        let effects: Vec<&StatusEffectChange> = action
            .state_activities
            .iter()
            .filter_map(|activity| match &activity.default {
                Some(StateCase::StatusEffects(change)) => Some(change),
                _ => None,
            })
            .collect();
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].apply_on_enter, ["Smite_Slow"]);
        let spells: Vec<(&str, CastKind)> = action
            .casts
            .iter()
            .map(|cast| (cast.spell.as_str(), cast.kind))
            .collect();
        assert_eq!(
            spells,
            [
                ("LifeStaff_Smite", CastKind::Raycast),
                ("Always_Cast", CastKind::Plain)
            ]
        );
        let smite = &action.casts[0].condition;
        let state = |inputs: &'static [&'static str]| CageState {
            tags: &["Heal"],
            markers: &["Magic_IsReadying_Smite"],
            inputs,
        };
        assert!(
            smite.holds_in(&state(&["attack_shoot"])),
            "the named condition holds"
        );
        assert!(!smite.holds_in(&state(&[])), "not without the key");
        assert!(
            action.casts[1].condition.holds_in(&state(&[])),
            "an unconditional cast"
        );
        assert!(
            list.action("Ability_Life_Staff_Smite")
                .is_some_and(|action| action.ability.is_some())
        );
    }

    /// `playeractions_ability_firemagic.actionlist` (build 25810808), Flame Thrower, trimmed:
    /// its damage spell is a `ChannelSpell` activity. Before, the parser read no channel, and
    /// the flame thrower cast nothing (live 2026-12-01).
    #[test]
    fn a_channel_activity_is_a_cast_of_its_spell() {
        let text = r#"<ActionList><Actions>
 <Action Name="Ability_Fire_Staff_FlameThrower" FragmentName="Ability_Fire_Staff_FlameThrower">
  <Activities><ChannelSpell SpellName="FireStaff_FlameThrower"/></Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list
            .action("Ability_Fire_Staff_FlameThrower")
            .expect("action");
        let spells: Vec<(&str, CastKind)> = action
            .casts
            .iter()
            .map(|cast| (cast.spell.as_str(), cast.kind))
            .collect();
        assert_eq!(spells, [("FireStaff_FlameThrower", CastKind::Channel)]);
    }

    /// A marker test holds for a marker clip of another case: the ice gauntlet's Ice Storm
    /// casts test `Magic_IsReady_IceStorm`, and its fragments set `Magic_IsReady_Icestorm`
    /// (`player_magicgauntlet_ice.adb`, build 25810808). Inferred: the client compares the
    /// names without case, since retail Ice Storm casts with this data.
    #[test]
    fn a_marker_test_ignores_the_case_of_the_marker() {
        let state = CageState {
            tags: &[],
            markers: &["Magic_IsReady_Icestorm"],
            inputs: &[],
        };
        assert!(Condition::Marker("Magic_IsReady_IceStorm".to_owned()).holds_in(&state));
    }

    /// The parts that keep a condition from holding: through each `All`, the failing parts
    /// only.
    #[test]
    fn the_failing_parts_name_the_tests_that_do_not_hold() {
        let state = CageState {
            tags: &["Ice"],
            markers: &[],
            inputs: &[],
        };
        let condition = Condition::All(vec![
            Condition::Tag("Ice".to_owned()),
            Condition::All(vec![Condition::Marker("Ready".to_owned())]),
            Condition::Not(Box::new(Condition::Tag("Ice".to_owned()))),
        ]);
        assert_eq!(
            condition.failing_parts(&state),
            [
                &Condition::Marker("Ready".to_owned()),
                &Condition::Not(Box::new(Condition::Tag("Ice".to_owned())))
            ]
        );
        assert!(Condition::True.failing_parts(&state).is_empty());
    }

    /// `Slam_Upgrade_KiteShield_Stagger` of `playeractions_ability_flail.actionlist` (build
    /// 25810808): its equipment test names the kite shield, and the condition holds only at run
    /// time.
    #[test]
    fn an_equipment_test_reads_its_item_classes_and_needs_the_run_time() {
        struct Shielded;
        impl CageWorld for Shielded {
            fn tag(&self, _tag: &str) -> bool {
                false
            }
            fn marker(&self, _marker: &str) -> bool {
                false
            }
            fn input(&self, _input: &str) -> bool {
                false
            }
            fn ability_active(&self, ability: &str) -> bool {
                ability == "Ability_Flail_Slam"
            }
            fn required_equipment(&self, classes: &[String]) -> bool {
                classes.iter().any(|class| class == "KiteShield")
            }
        }
        let text = r#"<ActionList><Actions/>
<Conditions>
 <And Name="Slam_Upgrade_KiteShield_Stagger">
  <IfAbilityActive AbilityName="Ability_Flail_Slam"/>
  <ActionConditionHasRequiredEquipment><RequiredItemClasses>
   <RequiredClass RequiredClass="KiteShield"/>
  </RequiredItemClasses></ActionConditionHasRequiredEquipment>
 </And>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let condition = list
            .resolved_condition("Slam_Upgrade_KiteShield_Stagger")
            .expect("named");
        assert!(condition.reads_state());
        assert!(!condition.holds(&[], &[]), "never with tags alone");
        assert!(condition.holds_in(&Shielded));
        let mut parts = match &condition {
            Condition::All(parts) => parts.clone(),
            other => panic!("an And: {other:?}"),
        };
        assert_eq!(
            parts.pop(),
            Some(Condition::RequiredEquipment(vec!["KiteShield".to_owned()]))
        );
    }

    /// The flail list names its ability conditions with a lower-case `name` (build 25810808).
    #[test]
    fn a_named_condition_is_found_by_a_name_in_any_case() {
        let text = r#"<ActionList><Actions/>
<Conditions>
 <And name="CanAttack_Flail_Slam"><IfMannequinTag TagName="Flail"/></And>
 <And Name="Slam_Upgrade_Standard_Damage"><IfMannequinTag TagName="Upgrade"/></And>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let names: Vec<&str> = list
            .conditions
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            names,
            ["CanAttack_Flail_Slam", "Slam_Upgrade_Standard_Damage"]
        );
        let state = CageState {
            tags: &["Flail"],
            markers: &[],
            inputs: &[],
        };
        assert!(
            list.resolved_condition("CanAttack_Flail_Slam")
                .is_some_and(|condition| condition.holds_in(&state))
        );
    }

    /// A named condition is found, put in place and shared by its name in any case: the fire
    /// staff's `Passive_Firestaff_FireMage_DmgNoDmg_Inactive` names the list's `..._InActive`
    /// (build 25810808).
    #[test]
    fn a_named_condition_is_looked_up_by_its_name_in_any_case() {
        const DEFINED: &str = "Passive_Firestaff_FireMage_DmgNoDmg_InActive";
        const ASKED: &str = "Passive_Firestaff_FireMage_DmgNoDmg_Inactive";
        let text = format!(
            r#"<ActionList><Actions/>
<Conditions>
 <And Name="{DEFINED}"><IfMannequinTag TagName="Fire"/></And>
 <And Name="Reads_It"><IfExternalCondition ConditionName="{ASKED}"/></And>
</Conditions></ActionList>"#
        );
        let list = ActionList::parse(&text).expect("list");
        let state = CageState {
            tags: &["Fire"],
            markers: &[],
            inputs: &[],
        };
        assert!(list.condition(ASKED).is_some(), "the list's own lookup");
        assert!(
            list.resolved_condition("reads_it")
                .is_some_and(|condition| condition.holds_in(&state)),
            "a name that names it is put in place"
        );
        let other_case = ActionList::parse(&format!(
            r#"<ActionList><Actions/>
<Conditions><And Name="{ASKED}"><IfMannequinTag TagName="Ice"/></And></Conditions></ActionList>"#
        ))
        .expect("list");
        let shared = shared_conditions(&[list, other_case]);
        assert_eq!(
            shared.len(),
            2,
            "the other case names the first list's condition"
        );
        assert!(
            shared_condition(&shared, ASKED).is_some(),
            "the shared table"
        );
    }

    /// A player whose Smite key is pressed, with mana, and the cooldowns `cooling`.
    struct Pressed {
        cooling: &'static [&'static str],
    }

    impl CageWorld for Pressed {
        fn tag(&self, _: &str) -> bool {
            false
        }

        fn marker(&self, _: &str) -> bool {
            false
        }

        fn input(&self, _: &str) -> bool {
            false
        }

        fn ability_move(&self, ability: &str, _: u32, _: u32) -> bool {
            ability == "Ability_Life_Staff_Smite"
        }

        fn cooldown(&self, test: &CooldownTest) -> bool {
            self.cooling.contains(&test.ability.as_str())
        }

        fn mana_cost(&self, _: &str, compare: ManaCompare) -> bool {
            compare == ManaCompare::AtLeast
        }
    }

    #[test]
    fn an_ability_action_starts_on_its_key_when_its_cooldown_is_over() {
        let text = r#"<ActionList><Actions>
 <Action Name="Smite" FragmentName="Smite">
  <ActivationCondition><And>
   <IfActiveAbilityMoveName AbilityName="Ability_Life_Staff_Smite"/>
   <IfManaCost ComparisonType="GreaterThanOrEqual" CostID="LifeStaff_Smite" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/>
   <Not><IfCooldownTimer AbilityID="Ability_Life_Staff_Smite" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/></Not>
  </And></ActivationCondition>
  <DeactivationCondition><IfFragmentDone UseHostActionFragment="true" FragmentName="" ExitOffsetSeconds="0.25"/></DeactivationCondition>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Smite").expect("action");
        let activation = action.activation.as_ref().expect("an activation");
        assert!(activation.holds_in(&Pressed { cooling: &[] }));
        assert!(!activation.holds_in(&Pressed {
            cooling: &["Ability_Life_Staff_Smite"]
        }));
        assert_eq!(
            action.deactivation,
            Some(Condition::All(vec![Condition::FragmentDone {
                fragment: None,
                exit_offset_ms: 250
            }]))
        );
    }

    /// `IfFragmentDone` without `ExitOffsetSeconds` is done 0.2 s before the end of its fragment
    /// (the client's maker of the test sets that offset; its loader writes the attribute over
    /// it): `Nav_Stop` and `Sheathe_MainHand_1_UB` name none, `Unsheathe_MainHand_1_UB` names
    /// `"0"`, `Unsheathe_MainHand_1_Attack` `"0.1"` (build 25810808).
    #[test]
    fn a_fragment_done_test_without_an_exit_offset_is_done_two_tenths_before_the_end() {
        const NAMED_NONE_MS: u32 = 200;
        const NAMED_ZERO_MS: u32 = 0;
        const NAMED_TENTH_MS: u32 = 100;
        let text = r#"<ActionList><Actions>
 <Action Name="Nav_Stop" FragmentName="Nav_Stop"><DeactivationCondition>
  <IfFragmentDone UseHostActionFragment="true" FragmentName=""/></DeactivationCondition></Action>
 <Action Name="Unsheathe_MainHand_1_UB" FragmentName="Unsheathe_UpperBody"><DeactivationCondition>
  <IfFragmentDone UseHostActionFragment="true" ExitOffsetSeconds="0"/></DeactivationCondition></Action>
 <Action Name="Unsheathe_MainHand_1_Attack" FragmentName="Attack_Unsheathe_C1"><DeactivationCondition>
  <IfFragmentDone UseHostActionFragment="true" ExitOffsetSeconds="0.1"/></DeactivationCondition></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let offset = |name: &str| {
            let deactivation = list.action(name).expect("action").deactivation.clone();
            match deactivation {
                Some(Condition::All(tests)) => match tests.as_slice() {
                    [Condition::FragmentDone { exit_offset_ms, .. }] => Some(*exit_offset_ms),
                    _ => None,
                },
                _ => None,
            }
        };
        assert_eq!(offset("Nav_Stop"), Some(NAMED_NONE_MS), "no attribute");
        assert_eq!(offset("Unsheathe_MainHand_1_UB"), Some(NAMED_ZERO_MS));
        assert_eq!(offset("Unsheathe_MainHand_1_Attack"), Some(NAMED_TENTH_MS));
    }

    /// `playeractions_ability_musket.actionlist` and `playeractions_archery.actionlist`: a tag
    /// activity keeps its `OnEnter` and `OnExit`, the branch it is in and its named cases.
    /// The `TriggerEntity` activities of an action, as the creature lists write them
    /// (`werewolf_combat.actionlist`: `Disease_On` with no branch; the nameplate lists: a
    /// `Group` in a marker branch).
    #[test]
    fn trigger_activities_keep_their_names_and_branches() {
        let text = r#"<ActionList><Actions>
 <Action Name="Combat_Disease_Intro" FragmentName="Disease_Intro"><Activities>
  <TriggerEntity><Default TriggerName="Disease_On"/></TriggerEntity>
  <IfThenElse ResetWhenReinstalled="true"><IfCondition><IfMannequinMarker MarkerName="EnableNameplate"/></IfCondition>
   <ThenActivity><Group><TriggerEntity><Default TriggerName="EnableNameplate"/></TriggerEntity></Group></ThenActivity>
  </IfThenElse>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Combat_Disease_Intro").expect("action");
        assert_eq!(
            action.triggers,
            [
                EntityTrigger {
                    condition: Condition::True,
                    name: "Disease_On".to_owned(),
                },
                EntityTrigger {
                    condition: Condition::All(vec![Condition::All(vec![Condition::Marker(
                        "EnableNameplate".to_owned(),
                    )])]),
                    name: "EnableNameplate".to_owned(),
                },
            ]
        );
    }

    /// `Revive` of `broken_reaction.actionlist` and `HeavyRevive` of
    /// `ancientguardian_heavyboss_combat.actionlist` (build 25810808), cut to their revives. The
    /// retail skeletons stand up 0.03 to 0.1 s after their fall, not after the 6 s of `DelayTime`.
    #[test]
    fn a_revive_activity_reads_the_delay_the_client_reads() {
        let text = r#"<ActionList><Actions>
 <Action Name="Revive" FragmentName="Revive"><Activities><ReviveFromDeathsDoor><Default TriggerOption="OnUpdate" DelayTime="6.0" HealthPercent="0.45"/></ReviveFromDeathsDoor></Activities></Action>
 <Action Name="HeavyRevive" FragmentName="HeavyRevive"><Activities><ReviveFromDeathsDoor><Default TriggerOption="OnExit" DelayTimeSeconds="0.0" HealthPercent="1.00"/></ReviveFromDeathsDoor></Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("a list");
        let revive = |name| list.action(name).expect("the action").revive;
        assert_eq!(
            revive("Revive"),
            Some(ReviveActivity {
                after_s: Some(0.0),
                health_share: 0.45,
            })
        );
        assert_eq!(
            revive("HeavyRevive"),
            Some(ReviveActivity {
                after_s: None,
                health_share: 1.0,
            })
        );
    }

    /// `Despawn` of `baseai_spawn.actionlist`, `Minion_Despawn` of `baseai_summon_reset.actionlist`,
    /// `Attack_SelfExplode` of `autoguided_surprise_combat.actionlist` and `Death_Interact_End` of
    /// `isabella_phase2_combat.actionlist` (build 25810808), cut to their deaths.
    #[test]
    fn a_death_activity_keeps_its_time_and_its_credit() {
        let text = r#"<ActionList><Actions>
 <Action Name="Despawn" FragmentName="Idle"><Activities><Death><Default TriggerOption="OnEnter" DelayTime="0.0" SkipDeathsDoor="true" ClearContributors="true"/></Death></Activities></Action>
 <Action Name="Minion_Despawn" FragmentName="r_Death"><Activities><Death><Default DelayTime="0.0"/></Death></Activities></Action>
 <Action Name="Attack_SelfExplode" FragmentName="SelfExplode"><Activities><Death><Default TriggerOption="OnExit" SkipDeathsDoor="true" ClearContributors="false"/></Death></Activities></Action>
 <Action Name="Death_Interact_End" FragmentName="End"><Activities><Death><Default TriggerOption="OnUpdate" DelayTime="18.25" SkipDeathsDoor="true" ClearContributors="false"/></Death></Activities></Action>
 <Action Name="Idle" FragmentName="Idle"><Activities/></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let death = |name: &str| list.action(name).expect("action").death;
        let dies = |after_s, clears_credit| {
            Some(DeathActivity {
                after_s,
                clears_credit,
            })
        };
        assert_eq!(death("Despawn"), dies(Some(0.0), true));
        assert_eq!(death("Minion_Despawn"), dies(Some(0.0), false));
        assert_eq!(death("Attack_SelfExplode"), dies(None, false));
        assert_eq!(death("Death_Interact_End"), dies(Some(18.25), false));
        assert_eq!(death("Idle"), None);
    }

    /// `Leash` of `baseai_leash.actionlist` and `SummonReset` of `baseai_summon_reset.actionlist`
    /// (build 25810808), cut to their orders.
    #[test]
    fn an_order_keeps_its_branch() {
        let text = r#"<ActionList><Actions>
 <Action Name="Leash" FragmentName="Leash"><Activities><IfThenElse ResetWhenReinstalled="true"><IfCondition><IfMannequinTag TagName="HasSummonedMinion"/></IfCondition>
  <ThenActivity><Group><AIAssignOrder><Default Order="Despawn"/></AIAssignOrder></Group></ThenActivity><ElseActivity/></IfThenElse></Activities></Action>
 <Action Name="SummonReset" FragmentName=""><Activities><AIAssignOrder><Default Order="Despawn"/></AIAssignOrder></Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let orders = |name: &str| list.action(name).expect("action").orders.clone();
        let [(branch, order)] = &orders("Leash")[..] else {
            panic!("one order");
        };
        assert_eq!(order, "Despawn");
        assert!(branch.holds(&["HasSummonedMinion"], &[]));
        assert!(!branch.holds(&[], &[]));
        assert_eq!(
            orders("SummonReset"),
            [(Condition::True, "Despawn".to_owned())]
        );
    }

    #[test]
    fn mob_block_and_stamina_activities_read_with_their_branches() {
        // Retail `damned_block.actionlist` (build 25810808), trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Block" FragmentName="">
  <ActivationCondition><And><IfMannequinTag TagName="Shield_OH"/><IfMannequinTag TagName="Alerted"/></And></ActivationCondition>
  <DeactivationCondition><Or><Not><IfMannequinTag TagName="Shield_OH"/></Not><IfMannequinTag TagName="BlockBroken"/></Or></DeactivationCondition>
  <Activities><IfThenElse ResetWhenReinstalled="true">
   <IfCondition><Not><IfMannequinMarker MarkerName="DisableBlock"/></Not></IfCondition>
   <ThenActivity><Group>
    <ActivateBlock><Default OnEnter="ActivateOffHandWeapon" OnExit="Deactivate"/><Conditional Name="GreatAxeman" OnEnter="ActivateMainHandWeapon" OnExit="Deactivate"/></ActivateBlock>
    <SetMannequinTag ResetWhenReinstalled="true"><Default TagName="Block" OnEnter="Set" OnExit="Unset" DelayTimer="0.0"/></SetMannequinTag>
   </Group></ThenActivity></IfThenElse></Activities>
 </Action>
 <Action Name="BlockBroken" FragmentName="">
  <ActivationCondition><And><IfMannequinTag TagName="BlockBroken"/></And></ActivationCondition>
  <DeactivationCondition/>
  <Activities>
   <SetMannequinTag ResetWhenReinstalled="true"><Default TagName="BlockBroken" OnEnter="Unset" OnExit="NoEffect" DelayTimer="8.0"/></SetMannequinTag>
   <DisableStaminaRegen ResetWhenReinstalled="true"><Default OnEnter="Disable" OnExit="Enable"/></DisableStaminaRegen>
   <ResetStamina ResetWhenReinstalled="false"><Default OnEnter="NoEffect" OnExit="Reset"/></ResetStamina>
  </Activities>
 </Action>
 <Action Name="ActivateGrit">
  <ActivationCondition><And><IfHasStatusEffect StatusEffect="AI_Enable_Stagger"/></And></ActivationCondition>
  <Activities><ActivateGrit><Default OnEnter="Activate" OnExit="Deactivate" DamageTableRow=""/></ActivateGrit></Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let block = list.action("Block").expect("block");
        // A `Not` reads its children as one `All`, as every condition list does.
        let open = Condition::All(vec![Condition::All(vec![Condition::Not(Box::new(
            Condition::All(vec![Condition::Marker("DisableBlock".to_owned())]),
        ))])]);
        assert_eq!(
            block.block_activities,
            [BlockActivity {
                condition: open.clone(),
                on_enter: BlockChange::Raise,
                on_exit: BlockChange::Lower,
            }]
        );
        assert_eq!(block.tag_activities[0].condition, open);
        assert_eq!(
            block.tag_activities[0]
                .default
                .as_ref()
                .map(|case| case.on_exit),
            Some(TagChange::Unset)
        );
        let broken = list.action("BlockBroken").expect("broken");
        assert_eq!(
            broken.tag_activities[0]
                .default
                .as_ref()
                .map(|case| case.delay_ms),
            Some(8_000)
        );
        assert_eq!(
            broken.stamina,
            StaminaActivities {
                regen_off: Some(Condition::True),
                reset_on_exit: Some(Condition::True),
                grit_on: None,
            }
        );
        assert!(broken.block_activities.is_empty());
        // The stagger list's grit action has no fragment; its grit is on while it runs.
        let grit = list.action("ActivateGrit").expect("grit action");
        assert_eq!(grit.fragment, "");
        assert_eq!(grit.stamina.grit_on, Some(Condition::True));
    }

    #[test]
    fn the_stagger_plays_its_front_or_back_fragment_by_the_side_of_the_hit() {
        // `Reaction_Staggered` of `baseai_stagger.actionlist`, trimmed.
        let text = r#"<ActionList><Actions>
 <Action Name="Reaction_Staggered" FragmentName="r_Stagger" ServerStarted="true"><Activities>
  <ChangeActionFragment ResetWhenReinstalled="true">
   <Default UseDefaultFragment="true" FragmentName=""/>
   <Conditional Name="damaged_front" UseDefaultFragment="false" FragmentName="r_Stagger_F"/>
   <Conditional Name="damaged_back" UseDefaultFragment="false" FragmentName="r_Stagger_B"/>
  </ChangeActionFragment>
 </Activities></Action>
</Actions><Conditions>
 <Or Name="damaged_front">
  <IfDamagedByAngle Max="90.000000" Min="0.000000" Tolerance="0.010000"/>
  <IfDamagedByAngle Max="0.000000" Min="-90.000000" Tolerance="0.010000"/>
 </Or>
 <Or Name="damaged_back">
  <IfDamagedByAngle Max="180.000000" Min="90.000000" Tolerance="0.010000"/>
  <IfDamagedByAngle Max="-90.000000" Min="-180.000000" Tolerance="0.010000"/>
 </Or>
</Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let stagger = list.action("Reaction_Staggered").expect("stagger");
        let side = |min_deg, max_deg| Condition::DamagedByAngle {
            min_deg,
            max_deg,
            tolerance_centi_deg: 1,
        };
        let case = |sides: Vec<Condition>, fragment: &str| FragmentCase {
            condition: Condition::All(vec![Condition::True, Condition::Any(sides)]),
            fragment: fragment.to_owned(),
        };
        assert_eq!(
            stagger.fragment_cases,
            [
                case(vec![side(0, 90), side(-90, 0)], "r_Stagger_F"),
                case(vec![side(90, 180), side(-180, -90)], "r_Stagger_B"),
            ]
        );
        assert_eq!(
            side(0, 90).test_element(),
            Some(DAMAGED_BY_ANGLE_TEST_ELEMENT)
        );
    }

    #[test]
    fn tag_activities_keep_their_changes_branches_and_cases() {
        let text = r#"<ActionList><Conditions>
 <And Name="Bow_PenetratingAimActive"><IfMannequinTag TagName="Penetrating"/></And>
</Conditions><Actions>
 <Action Name="Aim" FragmentName="Aim"><Activities>
  <SetMannequinTag><Default TagName="Aim" OnEnter="Set" OnExit="Unset"/>
   <Conditional Name="Bow_PenetratingAimActive" TagName="PenetratingAim" OnEnter="NoEffect" OnExit="Unset"/></SetMannequinTag>
  <IfThenElse ResetWhenReinstalled="true"><IfCondition><IfMannequinMarker MarkerName="ShotFired"/></IfCondition>
   <ThenActivity><Group><SetMannequinTag><Default TagName="ReloadRequired" OnEnter="Set" OnExit="NoEffect"/></SetMannequinTag></Group></ThenActivity>
   <ElseActivity><SetMannequinTag><Default TagName="AimDownSights" OnEnter="UnSet" OnExit="Unset"/></SetMannequinTag></ElseActivity>
  </IfThenElse>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Aim").expect("action");
        let case = |tag: &str, on_enter, on_exit| TagCase {
            tag: tag.to_owned(),
            on_enter,
            on_exit,
            delay_ms: 0,
        };
        let shot = Condition::All(vec![Condition::Marker("ShotFired".to_owned())]);
        assert_eq!(
            action.tag_activities,
            [
                TagActivity {
                    condition: Condition::True,
                    resets: false,
                    cases: vec![(
                        Condition::All(vec![Condition::Tag("Penetrating".to_owned())]),
                        case("PenetratingAim", TagChange::Keep, TagChange::Unset)
                    )],
                    default: Some(case("Aim", TagChange::Set, TagChange::Unset)),
                },
                TagActivity {
                    condition: Condition::All(vec![shot.clone()]),
                    resets: true,
                    cases: Vec::new(),
                    default: Some(case("ReloadRequired", TagChange::Set, TagChange::Keep)),
                },
                TagActivity {
                    condition: Condition::All(vec![Condition::Not(Box::new(shot))]),
                    resets: true,
                    cases: Vec::new(),
                    default: Some(case("AimDownSights", TagChange::Unset, TagChange::Unset)),
                },
            ]
        );
        let tagged = CageState {
            tags: &["Penetrating"],
            ..CageState::default()
        };
        assert_eq!(
            action.tag_activities[0]
                .case_in(&tagged)
                .map(|case| case.tag.as_str()),
            Some("PenetratingAim")
        );
        assert_eq!(
            action.tag_activities[0]
                .case_in(&CageState::default())
                .map(|case| case.tag.as_str()),
            Some("Aim")
        );
    }

    /// `playeractions_ability_musket.actionlist`: Shooter's Stance's ready step starts on a press
    /// that is up to 20 frames old, and its aim step ends on a press of this frame only (the test
    /// without `BackTicks`).
    #[test]
    fn an_ability_move_test_counts_back_its_own_frames() {
        let text = r#"<ActionList><Actions>
 <Action Name="Ready" FragmentName="Ready">
  <ActivationCondition><IfActiveAbilityMoveName AbilityName="Ability_Musket_ShootersStance" BackTicks="20"/></ActivationCondition>
  <DeactivationCondition><IfActiveAbilityMoveName AbilityName="Ability_Musket_ShootersStance"/></DeactivationCondition>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Ready").expect("action");
        let test = |ticks| {
            Condition::All(vec![Condition::AbilityMove {
                ability: "Ability_Musket_ShootersStance".to_owned(),
                back_ticks: ticks,
                hold_ticks: 0,
            }])
        };
        assert_eq!(action.activation, Some(test(20)));
        assert_eq!(action.deactivation, Some(test(0)));
    }

    /// A test reads as the client knows it: in any case and with or without its class prefix
    /// (the retail `ifInput` of `playeractions_attack` and `ActionConditionIfTransmogOpen` of
    /// `playeractions_inventory`).
    #[test]
    fn a_test_reads_in_any_case_and_with_its_class_prefix() {
        let text = r#"<ActionList><Actions>
 <Action Name="Tests" FragmentName="Tests"><ActivationCondition><and>
  <ifInput InputName="attack_primary_hold"/>
  <ActionConditionIfTransmogOpen/>
  <IfTransmogOpen/>
  <ActionConditionHasRequiredEquipment><RequiredItemClasses>
   <RequiredClass RequiredClass="KiteShield"/>
  </RequiredItemClasses></ActionConditionHasRequiredEquipment>
  <group><TRUE/></group>
 </and></ActivationCondition></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Tests").expect("action");
        // The activation condition wraps its tests in an `All` of its own.
        assert_eq!(
            action.activation,
            Some(Condition::All(vec![Condition::All(vec![
                Condition::Input(InputTest::named("attack_primary_hold")),
                Condition::Other(EngineTest::named("IfTransmogOpen")),
                Condition::Other(EngineTest::named("IfTransmogOpen")),
                Condition::RequiredEquipment(vec!["KiteShield".to_owned()]),
                Condition::All(vec![Condition::True]),
            ])]))
        );
    }

    /// `IsRequestingInteraction` keeps its list (`playeractions_interact.actionlist`, build
    /// 25810808: the `CommittedInteraction` activation): one `InteractionId` pair per listed
    /// kind, in file order, after the test's own attributes.
    #[test]
    fn a_test_keeps_the_list_of_its_child_elements() {
        let text = r#"<ActionList><Actions>
 <Action Name="CommittedInteraction" FragmentName="Crafting_Station_Interaction"><ActivationCondition><And>
  <IsRequestingInteraction Comment="stations">
   <Interactions>
    <Interaction InteractionId="OpenTradingPost"/>
    <Interaction InteractionId="OpenStorage"/>
   </Interactions>
  </IsRequestingInteraction>
 </And></ActivationCondition></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("CommittedInteraction").expect("action");
        assert_eq!(
            action.activation,
            Some(Condition::All(vec![Condition::All(vec![
                Condition::Other(EngineTest {
                    name: "IsRequestingInteraction".to_owned(),
                    attributes: vec![
                        ("InteractionId".to_owned(), "OpenTradingPost".to_owned()),
                        ("InteractionId".to_owned(), "OpenStorage".to_owned()),
                    ],
                })
            ])]))
        );
    }

    /// Each setting of the retail tests reads into its test (the values of
    /// `playeractions_sheathe`, `playeractions_global`, `playeractions_ability_*` and
    /// `playeractions_reaction` lists): none is dropped.
    #[test]
    fn every_test_setting_reads_as_the_list_writes_it() {
        let text = r#"<ActionList><Actions>
 <Action Name="Tests" FragmentName="Tests"><ActivationCondition><And>
  <IfInput InputName="Use_MainHandSlot_2" BackTicks="20" BackTickCancelInput="Use_MainHandSlot_1" IgnoreSlowdown="true"/>
  <IfActionStatus ActionName="UseBacktickInputs" Status="Installed" ActiveTime="0.8f" ActiveTimeComparisonType="GreaterThanOrEqual"/>
  <IfActionStatus ActionName="Switch_MainHand_2_UB" Status="Pending"/>
  <IfActionStatus ActionName="Attack" Status="Uninstalled"/>
  <IfFragmentPlaying UseHostActionFragment="false" FragmentName="Ability_Fire_Staff_Storm_Loop" FragmentTime="6.0"/>
  <IfHasStatusEffect StatusEffectCategory="CarryOrb"/>
  <IfHasStatusEffect StatusEffect="Greatsword_Counter_BlockCount" ComparisonType="Equal" StackSize="2"/>
  <IfHasStatusEffect StatusEffect="Hatchet_Berserk" OnlyCheckOwnedStatusEffects="true"/>
  <IfHasStatusEffect CheckForPredictedStatusEffects="true"/>
  <IfItemInSlot SlotToCheckAlias="MAIN_HAND_OPTION_2" RequireSlotValid="false" RequireSlotActive="true"/>
  <IfCooldownTimer AbilityID="IceMagic_IcePylon" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON" IsInfinite="true"/>
  <IfActiveAbilityMoveName AbilityName="IceMagic_IcePylon" NumTicksToHoldFor="30"/>
  <IfDamagedByAngle Max="90.000000" Min="0.000000" Tolerance="0.010000"/>
 </And></ActivationCondition></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Tests").expect("action");
        let status = |effect: Option<&str>, category: Option<&str>| StatusTest {
            effect: effect.map(str::to_owned),
            category: category.map(str::to_owned),
            stack: None,
            owned_only: false,
            predicted: false,
        };
        let expected = vec![
            Condition::Input(InputTest {
                back_ticks: 20,
                cancel: Some("Use_MainHandSlot_1".to_owned()),
                ignore_slowdown: true,
                ..InputTest::named("Use_MainHandSlot_2")
            }),
            Condition::ActionStatus {
                action: "UseBacktickInputs".to_owned(),
                status: ActionPhase::Installed,
                time: Some(TimeTest {
                    compare: ValueCompare::AtLeast,
                    ms: 800,
                }),
            },
            Condition::ActionStatus {
                action: "Switch_MainHand_2_UB".to_owned(),
                status: ActionPhase::Pending,
                time: None,
            },
            Condition::ActionStatus {
                action: "Attack".to_owned(),
                status: ActionPhase::None,
                time: None,
            },
            Condition::FragmentPlaying {
                fragment: Some("Ability_Fire_Staff_Storm_Loop".to_owned()),
                time: Some(TimeTest {
                    compare: ValueCompare::AtLeast,
                    ms: 6_000,
                }),
            },
            Condition::StatusEffect(status(None, Some("CarryOrb"))),
            Condition::StatusEffect(StatusTest {
                stack: Some((ValueCompare::Equal, 2)),
                ..status(Some("Greatsword_Counter_BlockCount"), None)
            }),
            Condition::StatusEffect(StatusTest {
                owned_only: true,
                ..status(Some("Hatchet_Berserk"), None)
            }),
            Condition::StatusEffect(StatusTest {
                predicted: true,
                ..status(None, None)
            }),
            Condition::ItemInSlot(SlotTest {
                slot: "MAIN_HAND_OPTION_2".to_owned(),
                valid: false,
                active: true,
            }),
            Condition::Cooldown(CooldownTest {
                ability: "IceMagic_IcePylon".to_owned(),
                infinite: true,
            }),
            Condition::AbilityMove {
                ability: "IceMagic_IcePylon".to_owned(),
                back_ticks: 0,
                hold_ticks: 30,
            },
            Condition::DamagedByAngle {
                min_deg: 0,
                max_deg: 90,
                tolerance_centi_deg: 1,
            },
        ];
        assert_eq!(
            action.activation,
            Some(Condition::All(vec![Condition::All(expected)]))
        );
    }

    /// A time test compares the time in the status (or since the fragment started) with its
    /// own value as its comparison says.
    #[test]
    fn a_time_test_compares_the_elapsed_time() {
        let at_least = TimeTest {
            compare: ValueCompare::AtLeast,
            ms: 800,
        };
        assert!(!at_least.holds(799));
        assert!(at_least.holds(800));
        let below = TimeTest {
            compare: ValueCompare::Below,
            ms: 100,
        };
        assert!(below.holds(99));
        assert!(!below.holds(100));
    }

    /// `playeractions_ability_lifemagic.actionlist`: Beacon needs more mana than its cost
    /// (`Beacon_Mana_Check` is `LessThanOrEqual`), a flail out (`IfMannequinTagInItemSlot`) and
    /// a client setting (`IfStackConfigVar`).
    #[test]
    fn mana_compares_slot_tags_and_settings_read_as_the_list_says() {
        let text = r#"<ActionList><Conditions>
 <And Name="Beacon_Mana_Check"><IfManaCost ComparisonType="LessThanOrEqual" CostID="LifeStaff_Beacon"/></And>
</Conditions><Actions>
 <Action Name="Beacon" FragmentName="Beacon">
  <ActivationCondition><And>
   <Not><IfExternalCondition ConditionName="Beacon_Mana_Check"/></Not>
   <IfMannequinTagInItemSlot TagName="Flail" SlotToCheckAlias="ACTIVE_MAIN_HAND_WEAPON"/>
   <IfStackConfigVar StackVar="javelin.enable-ammoless-weapons"/>
  </And></ActivationCondition>
 </Action>
</Actions></ActionList>"#;
        struct Flail {
            mana: f32,
        }
        impl CageWorld for Flail {
            fn tag(&self, _: &str) -> bool {
                false
            }
            fn marker(&self, _: &str) -> bool {
                false
            }
            fn input(&self, _: &str) -> bool {
                false
            }
            fn mana_cost(&self, _: &str, compare: ManaCompare) -> bool {
                compare.holds(self.mana, 30.0)
            }
            fn tag_in_slot(&self, tag: &str, slot: &str) -> bool {
                tag == "Flail" && slot == "ACTIVE_MAIN_HAND_WEAPON"
            }
            fn config_var(&self, variable: &str) -> bool {
                variable == "javelin.enable-ammoless-weapons"
            }
        }
        let list = ActionList::parse(text).expect("list");
        let activation = list
            .action("Beacon")
            .and_then(|action| action.activation.as_ref())
            .expect("an activation");
        assert!(
            activation.holds_in(&Flail { mana: 100.0 }),
            "more mana than the cost"
        );
        assert!(
            !activation.holds_in(&Flail { mana: 30.0 }),
            "mana at the cost"
        );
        assert_eq!(
            list.resolved_condition("Beacon_Mana_Check"),
            Some(Condition::All(vec![Condition::ManaCost {
                cost: "LifeStaff_Beacon".to_owned(),
                compare: ManaCompare::AtMost,
            }]))
        );
        assert!(ManaCompare::Below.holds(29.0, 30.0) && !ManaCompare::Below.holds(30.0, 30.0));
    }

    #[test]
    fn an_action_without_ability_parts_has_none() {
        let text = r#"<ActionList><Actions><Action Name="Idle" FragmentName="Idle"><Activities/></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        assert_eq!(
            list.action("Idle")
                .and_then(|action| action.ability.as_ref()),
            None
        );
    }

    #[test]
    fn status_effect_rows_keep_their_branch_their_cases_and_their_four_kinds() {
        // `playeractions_attack.actionlist` (build 25810808): the ranged attack's sprint delay
        // under `Not IsMelee`; the other entries are made up from the row kinds of the lists.
        let text = r#"<ActionList><Actions>
 <Action Name="Attack" FragmentName="Attack_Primary"><Activities>
  <IfThenElse ResetWhenReinstalled="false"><IfCondition><Not><IfExternalCondition ConditionName="IsMelee"/></Not></IfCondition>
   <ThenActivity><ModifyStatusEffects><Default><EffectsToApplyOnEnter><EffectId EffectId="Sprint_Delay_Timer"/></EffectsToApplyOnEnter></Default></ModifyStatusEffects></ThenActivity>
  </IfThenElse>
  <ModifyStatusEffects>
   <Default OnlyRemoveOwnedStatusEffects="true" OnlyRemoveOneStack="false">
    <EffectsToRemoveOnEnter><EffectId EffectId="Old"/></EffectsToRemoveOnEnter>
    <EffectsToApplyOnExit><EffectId EffectId="After"/></EffectsToApplyOnExit>
    <EffectsToRemoveOnExit><EffectId EffectId="During"/><EffectId EffectId="Stack"/></EffectsToRemoveOnExit>
   </Default>
   <Conditional Name="IsMelee" OnlyRemoveOneStack="true"/>
  </ModifyStatusEffects>
 </Activities></Action>
</Actions>
<Conditions><Or Name="IsMelee"><IfMannequinTag TagName="Melee"/></Or></Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Attack").expect("action");
        let [delay, rows] = action.state_activities.as_slice() else {
            panic!(
                "two status effect activities: {:?}",
                action.state_activities
            );
        };
        assert!(
            delay.condition.holds(&[], &[]),
            "a ranged attack delays the sprint"
        );
        assert!(
            !delay.condition.holds(&["Melee"], &[]),
            "a melee one does not"
        );
        assert_eq!(
            delay.default,
            Some(StateCase::StatusEffects(StatusEffectChange {
                apply_on_enter: vec!["Sprint_Delay_Timer".to_owned()],
                ..StatusEffectChange::default()
            }))
        );
        assert_eq!(
            rows.default,
            Some(StateCase::StatusEffects(StatusEffectChange {
                apply_on_enter: Vec::new(),
                remove_on_enter: vec!["Old".to_owned()],
                apply_on_exit: vec!["After".to_owned()],
                remove_on_exit: vec!["During".to_owned(), "Stack".to_owned()],
                one_stack: false,
                owned_only: true,
            }))
        );
        let [(melee, empty)] = rows.cases.as_slice() else {
            panic!("one conditional case: {:?}", rows.cases);
        };
        assert!(melee.holds(&["Melee"], &[]));
        assert_eq!(
            empty,
            &StateCase::StatusEffects(StatusEffectChange {
                one_stack: true,
                ..StatusEffectChange::default()
            }),
            "a case with no row changes nothing while it holds"
        );
    }

    #[test]
    fn set_loaded_ammo_loads_at_its_marker_and_empties_on_exit() {
        // `playeractions_ability_blunderbuss.actionlist`, build 25810808: the Mortar Shot and
        // its mode.
        let text = r#"<ActionList><Actions>
 <Action Name="Ability_Blunderbuss_MortarShot" FragmentName="Ability_Blunderbuss_MortarShot_Start"><Activities>
  <IfThenElse ResetWhenReinstalled="false"><IfCondition><IfMannequinMarker MarkerName="MortarChargeComplete"/></IfCondition>
   <ThenActivity><Group><SetLoadedAmmo>
    <Default AmmoCount="3" OnEnter="Set" OnExit="NoEffect"/>
    <Conditional Name="MobileOverload" AmmoCount="4" OnEnter="Set" OnExit="NoEffect"/>
   </SetLoadedAmmo></Group></ThenActivity>
  </IfThenElse>
 </Activities></Action>
 <Action Name="Ability_Blunderbuss_MortarShot_Active"><Activities>
  <SetLoadedAmmo><Default AmmoCount="0" OnEnter="NoEffect" OnExit="Set"/></SetLoadedAmmo>
 </Activities></Action>
 <Action Name="Firearm_Reload_SubState" FragmentName="Firearm_Reload_Start_UpperBody"><Activities>
  <SetLoadedAmmo><Default FullReload="true" OnEnter="Set" OnExit="NoEffect"/></SetLoadedAmmo>
 </Activities></Action>
</Actions>
<Conditions><Or Name="MobileOverload"><IfMannequinTag TagName="Overload"/></Or></Conditions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let shot = list.action("Ability_Blunderbuss_MortarShot").expect("shot");
        let [load] = shot.state_activities.as_slice() else {
            panic!("one ammo activity: {:?}", shot.state_activities);
        };
        assert!(!load.condition.holds(&[], &[]), "only at its marker");
        assert!(load.condition.holds(&[], &["MortarChargeComplete"]));
        assert_eq!(
            load.default,
            Some(StateCase::LoadedAmmo {
                on_enter: Some(AmmoLoad::Count(3)),
                on_exit: None,
            })
        );
        let [(overload, four)] = load.cases.as_slice() else {
            panic!("one conditional case: {:?}", load.cases);
        };
        assert!(overload.holds(&["Overload"], &[]));
        assert_eq!(
            four,
            &StateCase::LoadedAmmo {
                on_enter: Some(AmmoLoad::Count(4)),
                on_exit: None,
            }
        );
        let mode = list
            .action("Ability_Blunderbuss_MortarShot_Active")
            .expect("mode");
        assert_eq!(
            mode.state_activities[0].default,
            Some(StateCase::LoadedAmmo {
                on_enter: None,
                on_exit: Some(AmmoLoad::Count(0)),
            }),
            "the mode empties the weapon as it ends"
        );
        let reload = list.action("Firearm_Reload_SubState").expect("reload");
        assert_eq!(
            reload.state_activities[0].default,
            Some(StateCase::LoadedAmmo {
                on_enter: Some(AmmoLoad::Full),
                on_exit: None,
            })
        );
    }

    #[test]
    fn an_action_casts_a_spell_while_its_marker_is_on() {
        // `playeractions_ability_firemagic.actionlist`: the fire staff's light attack.
        let text = r#"<ActionList><Actions>
 <Action Name="Fire_Staff_Cast_Primary" FragmentName="Magic_Staff_Cast_Primary_C1"><Activities>
  <IfThenElse Comment="x"><IfCondition><And><IfExternalCondition ConditionName="IsMelee"/></And></IfCondition>
   <ThenActivity><CastSpell><Default SpellName="Not_This"/></CastSpell></ThenActivity></IfThenElse>
  <IfThenElse Comment="Cast light attack Projectile"><IfCondition><And><IfMannequinMarker MarkerName="CastFireProjectile"/></And></IfCondition>
   <ThenActivity><CastSpell><Default SpellName="Elemental_Fire_Projectile"/></CastSpell></ThenActivity></IfThenElse>
 </Activities></Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let action = list.action("Fire_Staff_Cast_Primary").expect("action");
        let cast = |marker: &str| {
            action
                .casts
                .iter()
                .find(|cast| cast.condition.holds(&["Fire"], &[marker]))
                .map(|cast| cast.spell.as_str())
        };
        assert_eq!(
            cast("CastFireProjectile"),
            Some("Elemental_Fire_Projectile")
        );
        assert_eq!(cast("Other"), None, "the melee check never holds");
        assert_eq!(action.casts[1].condition.markers(), ["CastFireProjectile"]);
    }

    /// The hit facts a reaction table reads, as the engine sets them.
    struct HitFacts<'a>(&'a [&'a str]);

    impl CageWorld for HitFacts<'_> {
        fn tag(&self, _tag: &str) -> bool {
            false
        }

        fn marker(&self, _marker: &str) -> bool {
            false
        }

        fn input(&self, _input: &str) -> bool {
            false
        }

        fn external(&self, name: &str) -> bool {
            self.0.contains(&name)
        }
    }

    #[test]
    fn a_reaction_table_gives_its_rows_in_order_with_their_tests() {
        // `playerreactiontableharness.actionlist` (build 25810808), its first, fourth and an
        // untested row.
        let text = r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="*" Reaction="r_B0_Break"><And>
  <IfExternalCondition ConditionName="blocked"/>
  <IfExternalCondition ConditionName="last_hit_depleted_stamina"/></And></ReactionTableData>
 <ReactionTableData PowerLevel="2" Reaction="r_R2_F"><IfExternalCondition ConditionName="damaged_front"/></ReactionTableData>
 <ReactionTableData PowerLevel="5" Reaction="r_R4_F_Overhead"></ReactionTableData>
 <ReactionTableData PowerLevel="n/a" Reaction="r_Bad"/>
 <ReactionTableData PowerLevel="*" Reaction="r_R0_F"><And>
  <IfExternalCondition ConditionName="damaged_front"/>
  <Group><IfExternalCondition ConditionName="Stagger_Resisted"/></Group></And></ReactionTableData>
</Reactions></ActionList>"#;
        let rows = reaction_table(text).expect("table");
        let levels: Vec<Option<u32>> = rows.iter().map(|row| row.power_level).collect();
        assert_eq!(
            levels,
            [None, Some(2), Some(5), None],
            "the bad level is left out"
        );
        assert_eq!(rows[0].fragment, "r_B0_Break");
        assert!(
            rows[0]
                .condition
                .holds_in(&HitFacts(&["blocked", "last_hit_depleted_stamina"]))
        );
        assert!(!rows[0].condition.holds_in(&HitFacts(&["blocked"])));
        assert!(rows[1].condition.holds_in(&HitFacts(&["damaged_front"])));
        assert_eq!(rows[2].condition, Condition::True);
        assert!(
            rows[3]
                .condition
                .holds_in(&HitFacts(&["damaged_front", "Stagger_Resisted"])),
            "a group's test holds"
        );
        assert!(!rows[3].condition.holds_in(&HitFacts(&["damaged_front"])));
    }

    /// The harness's own named conditions take the place of the names its rows test
    /// (`playerreactiontableharness.actionlist`, build 25810808, its first row and two of its
    /// conditions): the rows read the hit's typed tests.
    #[test]
    fn a_reaction_table_puts_its_named_conditions_in_its_rows() {
        let text = r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="*" Reaction="r_B0_Break"><And>
  <IfExternalCondition ConditionName="blocked"/>
  <IfExternalCondition ConditionName="last_hit_depleted_stamina"/></And></ReactionTableData>
 <ReactionTableData PowerLevel="0" Reaction="r_R2_F" AlignToDirection="true" AlignOffsetAngle="-90"><IfExternalCondition ConditionName="unknown_fact"/></ReactionTableData>
</Reactions><Conditions>
 <And Name="blocked"><IfDamaged RequireDamageWasBlocked="true" RequireDamageDepletedStamina="false"/></And>
 <IfDamaged Name="last_hit_depleted_stamina" RequireDamageDepletedStamina="true"/>
</Conditions></ActionList>"#;
        let rows = reaction_table(text).expect("table");
        let damaged = |attributes: &[(&str, &str)]| {
            Condition::Other(EngineTest {
                name: "IfDamaged".to_owned(),
                attributes: attributes
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                    .collect(),
            })
        };
        assert_eq!(
            rows[0].condition,
            Condition::All(vec![Condition::All(vec![
                Condition::All(vec![damaged(&[
                    ("RequireDamageWasBlocked", "true"),
                    ("RequireDamageDepletedStamina", "false"),
                ])]),
                damaged(&[("RequireDamageDepletedStamina", "true")]),
            ])])
        );
        assert_eq!(
            rows[1].condition,
            Condition::All(vec![Condition::External("unknown_fact".to_owned())]),
            "a name the table does not hold stays a name"
        );
        assert_eq!(
            [rows[0].align_offset_deg, rows[1].align_offset_deg],
            [None, Some(-90)]
        );
    }

    /// `SetReactionFragment` and `ClearDamaged` (`playeractions_reaction.actionlist`, build
    /// 25810808): the second has no settings and is its own case.
    #[test]
    fn the_reaction_activities_read_their_table_and_the_clear() {
        let text = r#"<ActionList><Actions><Action Name="Reaction" FragmentName="r_R2_F"><Activities>
  <SetReactionFragment Comment="This needs to be after any tag changes">
   <Default ReactionTablePath="SharedAssets/springboardentitites/PlayerData/PlayerReactionTableHarness.sbs"/>
  </SetReactionFragment>
  <ClearDamaged Comment="This needs to be after SetReactionFragment"/>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let cases: Vec<Option<&StateCase>> = list
            .action("Reaction")
            .expect("action")
            .state_activities
            .iter()
            .map(|activity| activity.default.as_ref())
            .collect();
        let table = StateCase::ReactionFragment {
            table: "SharedAssets/springboardentitites/PlayerData/PlayerReactionTableHarness.sbs"
                .to_owned(),
        };
        assert_eq!(cases, [Some(&table), Some(&StateCase::ClearDamaged)]);
    }

    /// `PlayerEmoteController` (`playeractions_social.actionlist`, build 25810808) and
    /// `BlockEmotes` (`playeractions_interact.actionlist`) have no settings: each is its own
    /// case, in file order with the action's other state activities.
    #[test]
    fn the_emote_activities_are_state_activities_of_their_own() {
        let text = r#"<ActionList><Actions><Action Name="Emote" FragmentName="Emote_Wave"><Activities>
  <PlayerEmoteController/>
  <SetToggleInput><Default InputName="block" OnEnter="ToggleOff" OnExit="NoEffect"/></SetToggleInput>
  <BlockEmotes/>
 </Activities></Action></Actions></ActionList>"#;
        let list = ActionList::parse(text).expect("list");
        let cases: Vec<Option<&StateCase>> = list
            .action("Emote")
            .expect("action")
            .state_activities
            .iter()
            .map(|activity| activity.default.as_ref())
            .collect();
        let toggle = StateCase::ToggleOff {
            input: "block".to_owned(),
        };
        assert_eq!(
            cases,
            [
                Some(&StateCase::EmoteController),
                Some(&toggle),
                Some(&StateCase::BlockEmotes)
            ]
        );
    }

    /// A cut of `player_male.chrparams` (build 25810808): its include and folders stay in file
    /// order; the wildcards and the event database are left out.
    #[test]
    fn an_animation_list_keeps_its_includes_and_folders_in_file_order() {
        const SHARED: &str = "objects/characters/player/player_shared.chrparams";
        const MARKETING: &str = "animations/marketing";
        const ADIANA: &str = "animations/Gameplay/Character/Npc/SuperNatural/Adiana";
        let text = format!(
            r##"<Params>
 <AnimationList>
  <Animation name="$Include" path="{SHARED}"/>
  <Animation name="$AnimEventDatabase" path="animations/Gameplay/Character/Player/male/TEMP_male.animevents"/>
  <Animation name="#filepath" path="{MARKETING}"/>
  <Animation name="*" path="*/*.caf"/>
  <Animation name="#filepath" path="{ADIANA}"/>
  <Animation name="*" path="*/*.bspace"/>
 </AnimationList>
 <BBoxIncludeList/>
 <IK_Definition><AimIK_Definition><DirectionalBlends>
  <Joint AnimToken="aim_poses" ParameterJoint="aim_direction"/>
 </DirectionalBlends></AimIK_Definition></IK_Definition>
</Params>"##
        );
        let list = AnimationList::parse(&text).expect("list");
        assert_eq!(list.pose_tokens, ["aim_poses"]);
        assert_eq!(
            list.sources,
            [
                AnimationSource::Include(SHARED.to_owned()),
                AnimationSource::Folder(MARKETING.to_owned()),
                AnimationSource::Folder(ADIANA.to_owned()),
            ]
        );
        assert!(
            AnimationList::parse("<ControllerDef/>").is_err(),
            "not a .chrparams file"
        );
    }

    /// A list's `<IfExternalCondition>` that names another list's condition reads it from the
    /// shared table; its own names stay its own.
    #[test]
    fn an_external_condition_of_another_list_is_read_from_the_shared_table() {
        const NAV: &str = r#"<ActionList><Actions/><Conditions>
            <IfInput Name="AnyNavInput" InputName="ForwardNav"/>
            <IfInput Name="Own" InputName="walk"/>
        </Conditions></ActionList>"#;
        const SPRINT: &str = r#"<ActionList><Actions>
            <Action Name="Sprint" FragmentName="Sprint"><ActivationCondition><And>
                <IfExternalCondition ConditionName="AnyNavInput"/>
                <IfExternalCondition ConditionName="Own"/>
            </And></ActivationCondition></Action>
        </Actions><Conditions><IfInput Name="Own" InputName="sprint"/></Conditions></ActionList>"#;
        let nav = ActionList::parse(NAV).expect("nav");
        let sprint = ActionList::parse(SPRINT).expect("sprint");
        let shared = shared_conditions(&[nav, sprint.clone()]);
        assert_eq!(shared.len(), 2, "one of each name");
        let sprint = sprint.resolved_with(&shared);
        assert_eq!(
            sprint.actions[0].activation,
            Some(Condition::All(vec![Condition::All(vec![
                Condition::Input(InputTest::named("ForwardNav")),
                Condition::Input(InputTest::named("sprint")),
            ])]))
        );
    }

    /// A named condition of a list that names another list's condition reads it from the shared
    /// table too, so a fragment transition that names it by name gets it whole (the weapon lists'
    /// `CanAttack_*` and `Exhausted` of `playeractions_global`); its own names stay its own.
    #[test]
    fn a_named_condition_reads_the_other_lists_names_from_the_shared_table() {
        const GLOBAL: &str = r#"<ActionList><Actions/><Conditions>
            <IfInput Name="Exhausted" InputName="exhausted"/>
            <IfInput Name="Own" InputName="global"/>
        </Conditions></ActionList>"#;
        const WEAPON: &str = r#"<ActionList><Actions/><Conditions>
            <And Name="CanAttack_Heavy">
                <Not><IfExternalCondition ConditionName="Exhausted"/></Not>
                <IfExternalCondition ConditionName="Own"/>
            </And>
            <IfInput Name="Own" InputName="weapon"/>
        </Conditions></ActionList>"#;
        let global = ActionList::parse(GLOBAL).expect("global");
        let weapon = ActionList::parse(WEAPON).expect("weapon");
        let shared = shared_conditions(&[global, weapon.clone()]);
        let weapon = weapon.resolved_with(&shared);
        assert_eq!(
            weapon.resolved_condition("CanAttack_Heavy"),
            Some(Condition::All(vec![
                Condition::Not(Box::new(Condition::All(vec![Condition::Input(
                    InputTest::named("exhausted")
                )]))),
                Condition::Input(InputTest::named("weapon")),
            ]))
        );
    }

    /// A transition's condition name reads the character's one table, with the names in it
    /// put in place from that table; a name no list holds reads none.
    #[test]
    fn a_shared_condition_resolves_its_names_from_the_one_table() {
        const GLOBAL: &str = r#"<ActionList><Actions/><Conditions>
            <IfInput Name="Exhausted" InputName="exhausted"/>
        </Conditions></ActionList>"#;
        const ATTACK: &str = r#"<ActionList><Actions/><Conditions>
            <And Name="CanAttack_Sprint">
                <Not><IfExternalCondition ConditionName="Exhausted"/></Not>
            </And>
        </Conditions></ActionList>"#;
        let shared = shared_conditions(&[
            ActionList::parse(GLOBAL).expect("global"),
            ActionList::parse(ATTACK).expect("attack"),
        ]);
        assert_eq!(
            shared_condition(&shared, "CanAttack_Sprint"),
            Some(Condition::All(vec![Condition::Not(Box::new(
                Condition::All(vec![Condition::Input(InputTest::named("exhausted"))])
            ))]))
        );
        assert_eq!(shared_condition(&shared, "Missing"), None);
    }

    /// An empty activation condition starts nothing by itself.
    #[test]
    fn an_action_with_an_empty_activation_does_not_start_by_itself() {
        const LIST: &str = r#"<ActionList><Actions>
            <Action Name="Attack_Sprint" FragmentName="Attack_Sprint"><ActivationCondition/>
                <DeactivationCondition><Or><IfFragmentDone UseHostActionFragment="true"/></Or>
                </DeactivationCondition></Action>
        </Actions></ActionList>"#;
        let list = ActionList::parse(LIST).expect("list");
        assert_eq!(list.actions[0].activation, None);
        assert!(list.actions[0].deactivation.is_some());
    }

    /// `MoveSpeed` keeps its value and comparison, in both attribute spellings.
    #[test]
    fn a_move_speed_test_keeps_its_value_and_comparison() {
        const LIST: &str = r#"<ActionList><Actions/><Conditions>
            <And Name="Sprint_Speed"><MoveSpeed Value="4.5" Comparison="GreaterThanOrEqual"/></And>
            <MoveSpeed Name="Slow" Value="2.50" ComparisonType="LessThanOrEqual" UseOutputVelocity="true"/>
            <MoveSpeed Name="Moving" Comparison="GreaterThan" Value="0.0"/>
        </Conditions></ActionList>"#;
        let list = ActionList::parse(LIST).expect("list");
        let speed = |name: &str| {
            list.conditions
                .iter()
                .find(|(own, _)| own == name)
                .map(|(_, condition)| condition.clone())
        };
        assert_eq!(
            speed("Sprint_Speed"),
            Some(Condition::All(vec![Condition::MoveSpeed {
                centi_mps: 450,
                compare: ValueCompare::AtLeast,
                output: false,
            }]))
        );
        assert_eq!(
            speed("Slow"),
            Some(Condition::MoveSpeed {
                centi_mps: 250,
                compare: ValueCompare::AtMost,
                output: true,
            })
        );
        assert!(ValueCompare::Above.holds(1, 0) && !ValueCompare::Above.holds(0, 0));
    }

    /// The stack tests of the creature lists (build 25810808): a misspelled word is `Equal`, and
    /// the size stands left of the word.
    #[test]
    fn a_stack_test_puts_its_size_left_of_the_word() {
        const MOST: u32 = 4;
        let held = |compare, size| -> Vec<u32> {
            let test = stack_test(Some(compare), Some(size));
            (0..=MOST)
                .filter(|stacks| holds_stacks(test, *stacks))
                .collect()
        };
        assert_eq!(held("Equal", "2"), [2]);
        assert_eq!(held("GreatherThanOrEqual", "2"), [2]);
        assert_eq!(held("GreaterThenOrEqual", "4"), [4]);
        assert_eq!(held("GreaterThanOrEqual", "1"), [1]);
        assert_eq!(held("LessThanOrEqual", "1"), [1, 2, 3, 4]);
        assert_eq!(held("GreaterThan", "0"), [1, 2, 3, 4], "0 is no stack test");
        assert_eq!(held("Equal", "0"), [1, 2, 3, 4]);
        assert_eq!(stack_test(None, None), None);
        assert_eq!(stack_test(None, Some("2")), Some((ValueCompare::Equal, 2)));
    }

    /// A condition tests an element through its `All`, `Any` and `Not` parts (the gather's
    /// deactivation: `Not IsRequestingInteraction`, in an `Any` with other tests).
    #[test]
    fn a_condition_tests_an_element_through_its_logic_parts() {
        const REQUEST: &str = "IsRequestingInteraction";
        const BROKEN_TOOL: &str = "IfItemInSlotBroken";
        const CAN_SPRINT: &str = "IfCanSprint";
        let deactivation = Condition::All(vec![Condition::Any(vec![
            Condition::Not(Box::new(Condition::Other(EngineTest::named(REQUEST)))),
            Condition::Other(EngineTest::named(BROKEN_TOOL)),
        ])]);
        assert!(deactivation.tests(REQUEST));
        assert!(!deactivation.tests(CAN_SPRINT));
        assert!(
            !Condition::Tag(REQUEST.to_owned()).tests(REQUEST),
            "a tag is no test"
        );
    }
}
