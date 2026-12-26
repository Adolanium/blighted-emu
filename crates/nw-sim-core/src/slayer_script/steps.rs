// SPDX-License-Identifier: AGPL-3.0-or-later
//! The timed steps of the player's sequences that act on the server: hits, spells, shots, costs,
//! grit, immunity and moves to a target.
//!
//! A sequence body makes each step with `FUN_146085050`. Entry 8 of a step class's table starts
//! the step, entry 9 updates it with the frame's seconds (xmm1) and entry 10 ends it. The
//! `Transition`, `SequenceMarker`, `SetAnimationByCondition`, `TrackTimeInSequence`,
//! `TestSequenceEvent`, `HitStun` and `DisableCollision` steps run as client code. The table
//! leaves out the entries of the classes here ([`is_host_step`]), so that the machine asks the
//! host for them: the client's code sends a request to its server or writes to its screen, and
//! the server gets a [`StepEvent`] in place of it.
//!
//! **Observed** (build 25810808): the tables (the entry 4 of each asks its class's type id
//! getter first), the field names and offsets (the reflect code of each class) and the rules of
//! each entry (its code). A name field holds the lowercase CRC-32 8 bytes on.

use super::MachineError;
use super::components;
use super::layers::{LAYER_TIME, call_method, set_layer_speed};
use super::machine::{Arguments, Machine, Returned};
use super::player::PlayerHost;
use super::value::{Address, BYTE, DWORD, QWORD, Value};

/// The part of a step's run an entry of its table does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Start,
    Update,
    End,
}

/// The step classes the server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Damage,
    CastSpell,
    PayManaCost,
    RangedAttack,
    PayStaminaCost,
    DisableStaminaRegen,
    ActivateGrit,
    ConsumeLoadedAmmo,
    Invulnerability,
    CritWindow,
    UsePaperdollItem,
    Homing,
    SpawnSlice,
    SlowDown,
    /// A class that acts on the client's screen, sound or prediction only.
    ClientOnly,
}

/// The table entries the server answers.
const ENTRIES: &[(u64, Class, Part)] = &[
    (0x1_4460_cfc0, Class::Damage, Part::Start),
    (0x1_4461_2ff0, Class::Damage, Part::Update),
    (0x1_4461_1830, Class::Damage, Part::End),
    (0x1_4460_cc80, Class::CastSpell, Part::Start),
    (0x1_4461_2f50, Class::CastSpell, Part::Update),
    (0x1_4460_d370, Class::PayManaCost, Part::Start),
    (0x1_4460_d5e0, Class::RangedAttack, Part::Start),
    (0x1_4460_ff60, Class::PayStaminaCost, Part::Start),
    (0x1_4461_46f0, Class::PayStaminaCost, Part::Update),
    (0x1_4461_2350, Class::PayStaminaCost, Part::End),
    (0x1_4460_f2a0, Class::DisableStaminaRegen, Part::Start),
    (0x1_4461_1c20, Class::DisableStaminaRegen, Part::End),
    (0x1_4460_bcf0, Class::ActivateGrit, Part::Start),
    (0x1_4461_1510, Class::ActivateGrit, Part::End),
    (0x1_4460_f150, Class::ConsumeLoadedAmmo, Part::Start),
    (0x1_4461_1b10, Class::ConsumeLoadedAmmo, Part::End),
    (0x1_4460_f860, Class::Invulnerability, Part::Start),
    (0x1_4461_1e90, Class::Invulnerability, Part::End),
    (0x1_4460_f1a0, Class::CritWindow, Part::Start),
    (0x1_4461_1b20, Class::CritWindow, Part::End),
    (0x1_4461_1410, Class::UsePaperdollItem, Part::Start),
    (0x1_4460_f6a0, Class::Homing, Part::Start),
    (0x1_4461_45a0, Class::Homing, Part::Update),
    (0x1_4461_1dd0, Class::Homing, Part::End),
    (0x1_4461_1000, Class::SpawnSlice, Part::Start),
    (0x1_4461_25a0, Class::SpawnSlice, Part::End),
    (0x1_4461_0540, Class::SlowDown, Part::Start),
    (0x1_4461_4980, Class::SlowDown, Part::Update),
    (0x1_4461_24f0, Class::SlowDown, Part::End),
    // AttackHeightRetargeting: writes the aim blend of the character's animation.
    (0x1_4460_be60, Class::ClientOnly, Part::Start),
    (0x1_4461_1600, Class::ClientOnly, Part::End),
    // AudioPreload.
    (0x1_4460_c080, Class::ClientOnly, Part::Start),
    (0x1_4461_1660, Class::ClientOnly, Part::End),
    // AudioTrigger.
    (0x1_4460_c390, Class::ClientOnly, Part::Start),
    (0x1_4461_2f30, Class::ClientOnly, Part::Update),
    (0x1_4461_17b0, Class::ClientOnly, Part::End),
    // CAGEAttachment.
    (0x1_4460_c440, Class::ClientOnly, Part::Start),
    (0x1_4461_1820, Class::ClientOnly, Part::End),
    // Its destructor, which leaves the buses of the attachment.
    (0x1_4460_16c0, Class::ClientOnly, Part::End),
    // CastSpellTargetArc: draws the arc of a throw.
    (0x1_4460_e920, Class::ClientOnly, Part::Start),
    (0x1_4461_3550, Class::ClientOnly, Part::Update),
    // CastSpellTargeting: draws the circle of a spell's place.
    (0x1_4460_edf0, Class::ClientOnly, Part::Start),
    (0x1_4461_1920, Class::ClientOnly, Part::End),
    // CharacterEvent: an event of the character's effects.
    (0x1_4460_f0c0, Class::ClientOnly, Part::Start),
    (0x1_4461_1ae0, Class::ClientOnly, Part::End),
    // HandToWeaponIK: its set up (the class's entry before the start) and its update.
    (0x1_4461_2920, Class::ClientOnly, Part::Start),
    (0x1_4461_44a0, Class::ClientOnly, Part::Update),
    // HideAttachment.
    (0x1_4460_f330, Class::ClientOnly, Part::Start),
    (0x1_4461_1c60, Class::ClientOnly, Part::End),
    // MaterialOverride.
    (0x1_4460_fab0, Class::ClientOnly, Part::Start),
    (0x1_4461_20c0, Class::ClientOnly, Part::End),
    // ParticleEffect.
    (0x1_4460_fd80, Class::ClientOnly, Part::Start),
    (0x1_4461_2200, Class::ClientOnly, Part::End),
    // ShakeCamera.
    (0x1_4461_0430, Class::ClientOnly, Part::Start),
    // ToggleLimbIK.
    (0x1_4461_1180, Class::ClientOnly, Part::Start),
    (0x1_4461_2620, Class::ClientOnly, Part::End),
    // WeaponEffects.
    (0x1_4461_1460, Class::ClientOnly, Part::Start),
    (0x1_4461_4d20, Class::ClientOnly, Part::Update),
    (0x1_4461_2810, Class::ClientOnly, Part::End),
];

/// The step's number, unique in the script.
const STEP_ID: i64 = 0x18;
/// The script ctx.
const STEP_CTX: i64 = 0x38;
/// The ctx's mark of the running sequence, a new number at each start of one.
const CTX_SEQUENCE_MARK: i64 = 0x1a8;
/// A condition call in a step: its two arguments (the ctx and the script's data) and its
/// object, whose entry 1 answers (`FUN_144600ea0`).
const CONDITION_DATA: i64 = 0x8;
const CONDITION_OBJECT: i64 = 0x10;
const CONDITION_ENTRY: i64 = 0x8;
/// The float argument that carries an update's seconds.
const SECONDS_ARGUMENT: usize = 1;

/// The options of `m_optionOnEnter`, `m_optionOnExit` and the like: on, off; any other value
/// changes nothing.
const OPTION_ON: u32 = 0;
const OPTION_OFF: u32 = 1;

/// `CAGEDamage`.
const DAMAGE_KEY: i64 = 0x48;
const DAMAGE_ROW: i64 = 0x60;
const DAMAGE_SELF: i64 = 0x70;
const DAMAGE_SCALE: i64 = 0x80;
const DAMAGE_OFFSET: i64 = 0x90;
const DAMAGE_SHAPE: i64 = 0xa0;
const DAMAGE_RADIUS: i64 = 0xa4;
const DAMAGE_HALF_HEIGHT: i64 = 0xa8;
const DAMAGE_BOX: i64 = 0xb0;
const DAMAGE_ATTACHED: i64 = 0xc8;
const DAMAGE_JOINT: i64 = 0xe0;
const DAMAGE_OVERRIDES_SLOT: i64 = 0xf0;
const DAMAGE_SLOT: i64 = 0xf4;
const DAMAGE_OFFHAND: i64 = 0xf8;
const DAMAGE_ROTATION: i64 = 0x100;
const DAMAGE_AMMO_SLOT: i64 = 0x110;
const DAMAGE_NO_SIGHT_CHECK: i64 = 0x130;
const DAMAGE_END_AS_CENTER: i64 = 0x131;
const DAMAGE_CAMERA_PITCH: i64 = 0x133;
const DAMAGE_DURABILITY: i64 = 0x134;
const DAMAGE_DURABILITY_ON_USE: i64 = 0x135;
const DAMAGE_CONDITION: i64 = 0x138;
const DAMAGE_PULSE_S: i64 = 0x150;
const DAMAGE_ALLIES_ONLY: i64 = 0x154;
const DAMAGE_INTERVAL_S: i64 = 0x158;
/// Its run state: a hit was asked for, its condition held, the time of the pulse, the time
/// since the last hit.
const DAMAGE_RAN: i64 = 0x168;
const DAMAGE_ACTIVE: i64 = 0x169;
const DAMAGE_PULSE_TIME: i64 = 0x178;
const DAMAGE_INTERVAL_TIME: i64 = 0x17c;
/// A pulse as long as this or longer never starts anew (`DAT_147efb378`).
const PULSE_LIMIT_S: f32 = 3.0;
/// The slot aliases a hit's weapon comes from: the active main hand and the active offhand.
const ACTIVE_MAIN_HAND: u32 = 0x34;
const ACTIVE_OFFHAND: u32 = 0x37;

/// `CAGECastSpell`; its last field is its run state: the condition held.
const CAST_SPELL: i64 = 0x48;
const CAST_DURABILITY: i64 = 0x58;
const CAST_CONDITION: i64 = 0x78;
const CAST_ACTIVE: i64 = 0xc0;

/// `CAGEPayManaCost`.
const MANA_COST: i64 = 0x48;
const MANA_OFFHAND: i64 = 0x58;

/// `CAGERangedAttack`.
const RANGED_NAME: i64 = 0x48;
const RANGED_CHARGE: i64 = 0x58;
const RANGED_ROW: i64 = 0x68;
const RANGED_OFFSET: i64 = 0xa0;
const RANGED_ROTATION: i64 = 0xb0;
const RANGED_ACCURACY: i64 = 0xc4;
const RANGED_USES_AMMO: i64 = 0xd1;
const RANGED_ACTIVE_SLOT_AMMO: i64 = 0xd2;
const RANGED_AMMO_SLOT: i64 = 0xd4;
const RANGED_CONSUMES_AMMO: i64 = 0xd8;
const RANGED_AMMO_COUNT: i64 = 0xdc;
const RANGED_AIM_JOINT: i64 = 0x110;
const RANGED_CONDITION: i64 = 0x150;

/// `SlowDownPrediction`: the second its window ends at (every step's own field), and the longest
/// round trip it counts (`FUN_144614980`, `DAT_147fc332c` is the second of a microsecond).
const STEP_END_S: i64 = 0xc;
const MOST_ROUND_TRIP_S: f32 = 2.0;
/// Its own fields: the seconds the slowing took so far, the sequence time it slows from, and
/// whether it waits while the camera turns the player.
const SLOW_LOST_S: i64 = 0x48;
const SLOW_FROM_S: i64 = 0x4c;
const SLOW_WAITS: i64 = 0x54;
/// The script instance's entry that has the script answer a question (`FUN_14608b930`):
/// (instance, question). The question's name is at [`QUESTION_NAME`], the answer in its own
/// fields.
const INSTANCE_ASKS: i64 = 0x470;
const QUESTION_NAME: i64 = 0x10;
/// Whether the attack of the player waits (`FUN_144610540`, answered by `FUN_14214cbe0`, which
/// names its abilities): the state and the sequence asked for, none for the ones that run, then
/// whether the body slows with its layer and whether the script keeps the last hit (both
/// `FUN_142a242b0`: bits 0 and 1 of the body's `+0x612`), and whether the attack waits for the
/// camera.
const WAITS_QUESTION: u32 = 0x336f_b11c;
const WAITS_OBJECT: i64 = 0x20;
const WAITS_STATE: i64 = 0x28;
const WAITS_SEQUENCE: i64 = 0x2c;
const SLOWS_ANSWER: i64 = 0x30;
const KEEPS_HIT_ANSWER: i64 = 0x31;
const WAITS_ANSWER: i64 = 0x34;
const NONE_ASKED: u32 = u32::MAX;
/// The sequence time while the camera turns the player (`FUN_141ff9e60`: the markers `0x21` and
/// `0x22`); the script leaves [`NOT_TURNING`] with none.
const TURNS_QUESTION: u32 = 0x7d58_5297;
const TURNS_ANSWER: i64 = 0x20;
const NOT_TURNING: f32 = -1.0;
/// The ctx slot that gives the number of the layer that updates.
const CTX_LAYER: i64 = 0x58;
/// The ctx slot that gives the script instance.
pub(super) const CTX_INSTANCE: i64 = 0x580;
/// The speed of a layer that no step slows.
const PLAIN_SPEED: f32 = 1.0;

/// `PayStaminaCost`; its last field is its run state: the cost is on.
const STAMINA_COST: i64 = 0x48;
const STAMINA_MULTIPLIER: i64 = 0x58;
const STAMINA_STOPS_REGEN: i64 = 0x5c;
const STAMINA_OVER_TIME: i64 = 0x5d;
const STAMINA_CONDITION: i64 = 0x60;
const STAMINA_ACTIVE: i64 = 0x78;

/// `DisableStaminaRegen`: 0 turns the stop off and 1 turns it on (`StaminaComponent` slot
/// `0x118`).
const REGEN_ON_ENTER: i64 = 0x40;
const REGEN_ON_EXIT: i64 = 0x44;
const REGEN_RUNS: u32 = 0;
const REGEN_STOPS: u32 = 1;

/// `ActivateGrit`.
const GRIT_ON_ENTER: i64 = 0x40;
const GRIT_ON_EXIT: i64 = 0x44;
const NO_REACTION_ON_ENTER: i64 = 0x48;
const NO_REACTION_ON_EXIT: i64 = 0x4c;
const GRIT_ROW: i64 = 0x58;
const GRIT_CONDITION: i64 = 0x68;

/// `ConsumeLoadedAmmo`.
const AMMO_COUNT: i64 = 0x40;
const AMMO_WHOLE_CLIP: i64 = 0x44;
const AMMO_ON_EXIT: i64 = 0x45;

/// `Invulnerability`.
const IMMUNE_SHOWN: i64 = 0x40;
const IMMUNE_TEXT: i64 = 0x48;

/// `Homing`.
const HOMING_LOCKS_PLACE: i64 = 0x91;
const HOMING_EXPONENTIAL: i64 = 0x92;
const HOMING_FALLS_BACK: i64 = 0x93;
const HOMING_REPEATS_INPUT: i64 = 0x94;
const HOMING_TURN_RATE: i64 = 0x98;
const HOMING_RADIUS: i64 = 0x9c;
const HOMING_MAX_ANGLE: i64 = 0xa0;
const HOMING_HEIGHT: i64 = 0xa4;
const HOMING_RADIUS_WEIGHT: i64 = 0xa8;
const HOMING_ANGLE_WEIGHT: i64 = 0xac;
const HOMING_HEIGHT_WEIGHT: i64 = 0xb0;
const HOMING_CONE_WIDTH: i64 = 0xb4;
const HOMING_MOVES: i64 = 0xb8;
const HOMING_DISTANCE: i64 = 0xbc;
const HOMING_DURATION: i64 = 0xc0;
const HOMING_VELOCITY: i64 = 0xc4;
const HOMING_MOST_DISTANCE: i64 = 0xc8;
const HOMING_TURNS_ON: i64 = 0xcc;
const HOMING_MOVES_ON: i64 = 0xcd;
const HOMING_UPWARDS: i64 = 0xce;
const HOMING_AI_RADIUS: i64 = 0xcf;
const HOMING_CAMERA_LOCK: i64 = 0xd0;
const HOMING_ARC: i64 = 0xd1;
const HOMING_SWITCHES: i64 = 0xd2;
const HOMING_ARC_AHEAD: i64 = 0xd4;
const HOMING_ARC_RAISE: i64 = 0xd8;

/// `SpawnSlice`; its last field is its run state: the condition held.
const SLICE_PATH: i64 = 0x68;
const SLICE_DESPAWNS: i64 = 0x70;
const SLICE_CLIENTS_ONLY: i64 = 0x91;
const SLICE_CONDITION: i64 = 0xb8;
const SLICE_ACTIVE: i64 = 0xd0;

/// The shape a melee hit sweeps (`m_meleeAttackShapeCastType`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitShape {
    /// The weapon's own shape (0).
    Weapon,
    /// A sphere (1).
    Sphere,
    /// A capsule (2) that stands on its half height.
    Capsule,
    /// A box (3).
    Box,
    /// The other capsule (4), which takes the same two sizes as [`HitShape::Capsule`].
    OtherCapsule,
}

impl HitShape {
    fn of(number: Value) -> Result<Self, MachineError> {
        Ok(match number.bits()? {
            0 => Self::Weapon,
            1 => Self::Sphere,
            2 => Self::Capsule,
            3 => Self::Box,
            4 => Self::OtherCapsule,
            _ => return Err(MachineError::NotBits(number)),
        })
    }
}

/// A `CAGEDamage` step's fields.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageStep {
    /// `m_damageKey`: the hit's name CRC. Hits of one name in one run of a sequence are one hit.
    pub key: u32,
    /// `m_damageTableRow`: the damage row's id CRC.
    pub row: u32,
    /// `m_damageSelf`: it hits the player itself, with no shape.
    pub hits_self: bool,
    /// `m_scale`.
    pub scale: [f32; 3],
    /// `m_offset`, metres.
    pub offset_m: [f32; 3],
    /// `m_rotationOffset`, degrees.
    pub rotation_deg: [f32; 3],
    /// `m_meleeAttackShapeCastType`.
    pub shape: HitShape,
    /// `m_meleeAttackShapeRadius`, metres.
    pub radius_m: f32,
    /// `m_meleeAttackCapsuleHalfHeight`, metres.
    pub half_height_m: f32,
    /// `m_meleeAttackBoxDimensions`, metres.
    pub box_m: [f32; 3],
    /// `m_attachedAnimationAlias`: the attached character whose joint it follows, 0 for the
    /// player's own.
    pub attached: u32,
    /// `m_jointName`: the joint's name CRC, 0 for none.
    pub joint: u32,
    /// The paperdoll slot alias of the weapon that hits.
    pub weapon_slot: u32,
    /// `m_ammoSlotForScaling`: the slot of the ammo that scales it.
    pub ammo_slot: u32,
    /// `m_disableLOSCheck`.
    pub through_walls: bool,
    /// `m_useEndAsCenter`.
    pub end_as_center: bool,
    /// `m_useCameraPitch`.
    pub camera_pitch: bool,
    /// `m_takeDurability`.
    pub takes_durability: bool,
    /// `m_affectAlliesOnly`.
    pub allies_only: bool,
}

/// A `CAGERangedAttack` step's fields.
#[derive(Debug, Clone, PartialEq)]
pub struct RangedStep {
    /// `m_rangedAttackName`: the attack's name CRC.
    pub name: u32,
    /// `m_damageTableRow`: the damage row's id CRC, 0 for the weapon's own.
    pub row: u32,
    /// `m_chargeValue`.
    pub charge: f32,
    /// `m_posOffset`, metres.
    pub offset_m: [f32; 3],
    /// `m_rotOffset`, degrees.
    pub rotation_deg: [f32; 3],
    /// `m_accuracyBonus`.
    pub accuracy_bonus: f32,
    /// `m_useAmmo`.
    pub uses_ammo: bool,
    /// The slot alias of its ammo (`m_ammoSlot`), `None` for the loaded ammo of the active
    /// weapon (`m_useActiveWeaponSlotAmmo`).
    pub ammo_slot: Option<u32>,
    /// The ammo it takes (`m_consumeAmmo`, `m_ammoCountToConsume`), `None` for none.
    pub takes_ammo: Option<u32>,
    /// `m_aimJoint`: the joint's name CRC.
    pub aim_joint: u32,
}

/// A `Homing` step's fields: the turn and move to the best target.
#[derive(Debug, Clone, PartialEq)]
pub struct HomingStep {
    /// `m_lockInitialTargetPos`.
    pub locks_place: bool,
    /// `m_useExponential`.
    pub exponential: bool,
    /// `m_fallbackToInputDir`.
    pub falls_back_to_input: bool,
    /// `m_repeatInitialInput`.
    pub repeats_input: bool,
    /// `m_turnRate`.
    pub turn_rate: f32,
    /// `m_radius`, metres.
    pub radius_m: f32,
    /// `m_maxAngle`, degrees.
    pub max_angle_deg: f32,
    /// `m_height`, metres.
    pub height_m: f32,
    /// `m_radiusWeight`.
    pub radius_weight: f32,
    /// `m_angleWeight`.
    pub angle_weight: f32,
    /// `m_heightWeight`.
    pub height_weight: f32,
    /// `m_minConeWidth`, metres.
    pub cone_width_m: f32,
    /// `m_moveToTarget`.
    pub moves: bool,
    /// `m_moveToDistance`, metres.
    pub stop_distance_m: f32,
    /// `m_moveToDuration`, seconds.
    pub duration_s: f32,
    /// `m_moveToVelocity`, metres a second.
    pub velocity_mps: f32,
    /// `m_maxMoveDistance`, metres.
    pub most_distance_m: f32,
    /// `m_allowRotationAfterReachingTargetAngle`.
    pub turns_on: bool,
    /// `m_allowMovementAfterReachingTargetPos`.
    pub moves_on: bool,
    /// `m_allowUpwardsMovement`.
    pub upwards: bool,
    /// `m_useRadiusforAITarget`.
    pub ai_radius: bool,
    /// `m_cameraTargetLock`.
    pub camera_lock: bool,
    /// `m_useArc`.
    pub arc: bool,
    /// `m_allowTargetSwitching`.
    pub switches_target: bool,
    /// `m_arcLookAhead`.
    pub arc_ahead: f32,
    /// `m_arcTargetAdjustZ`, metres.
    pub arc_raise_m: f32,
}

/// What a step asks of the server.
#[derive(Debug, Clone, PartialEq)]
pub enum StepAction {
    /// A melee hit now.
    Hit {
        /// The hit.
        damage: Box<DamageStep>,
        /// The mark of the run of the sequence ([`CTX_SEQUENCE_MARK`]).
        mark: u32,
        /// A new pulse starts: what the hit met before can be hit again.
        new_pulse: bool,
    },
    /// The weapon in the slot alias loses durability for the use, hit or not.
    WeaponUsed(u32),
    /// The aim of the spell (its id CRC) starts: the server casts its ray and gives the answer
    /// with [`super::spells::set_spell_place`].
    AimSpell(u32),
    /// The aim ends.
    AimEnds,
    /// The script asks for the place of the spell (its id CRC) to cast it: the server answers as
    /// for the aim.
    PlaceSpell(u32),
    /// Mana comes back (true) or not.
    ManaRegen(bool),
    /// The hits counted for the ability (its id CRC) count from none again.
    HitsForgotten(u32),
    /// The count of the item in the paperdoll slot is taken.
    TakeItem {
        /// The slot.
        slot: u32,
        /// How many.
        count: u32,
    },
    /// The ammo loaded in the active weapon is this, `None` for all it holds; never more than
    /// the player carries.
    LoadAmmo(Option<u8>),
    /// A spell is cast. A cast with no step ([`StepEvent::step`]) pays its whole cost at once.
    Cast {
        /// The spell's id CRC.
        spell: u32,
        /// `m_takeDurability`.
        takes_durability: bool,
    },
    /// The cast of the spell (its id CRC) goes on for the seconds: a spell with a duration takes
    /// its mana over it.
    CastGoesOn(u32, f32),
    /// A mana cost is paid.
    PayMana {
        /// `m_costID`: the cost's id CRC.
        cost: u32,
        /// `m_offhandWeapon`: the offhand's cost list has it, not the main hand's.
        offhand: bool,
    },
    /// A shot.
    Shoot(Box<RangedStep>),
    /// A stamina cost is paid.
    PayStamina {
        /// `m_costID`: the cost's id CRC.
        cost: u32,
        /// `m_costMultiplier`.
        multiplier: f32,
        /// The seconds a cost over time is paid for; `None` for the whole cost at once.
        seconds: Option<f32>,
    },
    /// The heart rune's charge changes by this.
    AddCharge(f32),
    /// The heart rune's charge gains this, as from a hit.
    GainCharge(f32),
    /// The heart rune's charge drains to none over some time. The beast form asks for (10 %, 0)
    /// or, with its upgrade, (5 %, 50 %) (`FUN_141b26120`). Inferred: the first is a share of a
    /// second, because the client itself reads only the second (`FUN_1467daa30`).
    ChargeOverTime {
        /// The share of its most that goes each second.
        share_per_s: f32,
        /// The share of its most that may come back while it drains (`FUN_146836050`).
        regained_share: f32,
    },
    /// The combo points of the weapon change by this, and stay between none and the most.
    AddComboPoints {
        /// How many.
        points: f32,
        /// The time they clear after starts again (Inferred).
        restarts: bool,
    },
    /// The mount's stamina changes by this, and comes back after the delay.
    MountStamina {
        /// The change.
        change: f32,
        /// The seconds.
        delay_s: f32,
    },
    /// The mount starts to dash (true) or stops.
    MountDash(bool),
    /// The loadout window opens (true) or closes.
    ShowLoadout(bool),
    /// The player takes its instrument in the hands.
    InstrumentOut,
    /// The player puts its instrument away, and the music ends.
    InstrumentAway,
    /// The music's own event (`FUN_143943880`), whose use is Unknown.
    MusicEvent,
    /// The player leaves the crafting station it has open.
    LeaveCrafting,
    /// The player ends the interaction it has.
    LeaveInteraction,
    /// The things its spells placed get the message of this name CRC (`Enable_PylonBurst`).
    TellSpells(u32),
    /// The player takes the tool for the thing it gathers in its hands.
    ToolOut,
    /// The player puts the tool in its hands away.
    ToolAway,
    /// Stamina comes back (true) or not.
    StaminaRegen(bool),
    /// Stamina comes back at the rate of a block (true) or at its own.
    BlockRegenRate(bool),
    /// Stamina comes back after the seconds.
    StaminaDelay(f32),
    /// The item in the slot alias guards the player, or nothing does.
    Guard(Option<u32>),
    /// The grit is full again.
    GritFull,
    /// From now on the body stops at what it meets at this angle or more, degrees, between its
    /// way and the outward side; or it slides again.
    HaltArc(Option<f32>),
    /// The player starts or leaves the fragment of the name CRC: the seconds (`InSequenceTime`)
    /// of each ability that names it in its `InSequence` start now while a layer plays it, and
    /// stop when none does (`FUN_146935600`; `FUN_1467a25c0`: a character with a script has the
    /// sequence columns, the others `InAction`).
    ActionChanges(u32),
    /// The fragment of the name CRC goes on for the record: each ability that names it in its
    /// `InSequence` and whose seconds are over activates, once.
    ActionGoesOn(u32),
    /// The fragment of the name CRC is done: each ability that names it in its `AfterSequence`
    /// activates.
    AfterAction(u32),
    /// Grit goes on or off, with the damage row it is for (its id CRC, 0 for none).
    Grit(bool, u32),
    /// The player takes no reaction to hits (true) or does.
    NoReaction(bool),
    /// Ammo leaves the active weapon's clip: the count, `None` for the whole clip.
    ConsumeAmmo(Option<u32>),
    /// The player is immune to hits (true) or not, and what the hit shows, if it shows one.
    Immune(bool, Option<String>),
    /// A crit window opens (true) or closes. The client only keeps the flag, at `+0xaa8` of the
    /// component; its use is Unknown.
    CritWindow(bool),
    /// The item in the active paperdoll slot is used.
    UseItem,
    /// The move to a target starts.
    Homing(Box<HomingStep>),
    /// The move to a target ends.
    HomingEnds,
    /// A slice spawns at the player.
    Spawn(String),
    /// The slice of the step's spawn goes.
    Despawn,
    /// The ability (its id CRC) starts.
    AbilityStarts(u32),
    /// The ability ends.
    AbilityEnds(u32),
    /// The cooldown of an ability starts.
    Cooldown {
        /// The ability's id CRC.
        ability: u32,
        /// It has no end yet: a loaded shot's.
        endless: bool,
    },
    /// The ability is ready: its cooldown is over at once.
    CooldownReady(u32),
    /// This emote starts, or the emote that plays ends.
    Emote(Option<u32>),
    /// The player's stealth starts or ends.
    Stealth(bool),
    /// A free use of the ability pays its cooldown.
    TakeFreeUse(u32),
    /// The free uses of the ability count from 0 again.
    FreeUsesBack(u32),
    /// The player summons its mount.
    SummonMount,
    /// The player gets off its mount or stops to summon it, for the reason (a byte of the
    /// client's dismount message).
    LeaveMount(u8),
}

/// What a step asked of the server, in run order.
#[derive(Debug, Clone, PartialEq)]
pub struct StepEvent {
    /// The step's number; `None` for what the code around the steps asks.
    pub step: Option<u32>,
    /// What it asks.
    pub action: StepAction,
}

/// Whether the server answers the client function `address` itself, a step's entry or the start
/// or the end of an emote: the table leaves it out.
#[must_use]
pub fn is_host_step(address: u64) -> bool {
    entry(address).is_some() || super::facets::is_host_entry(address)
}

fn entry(address: u64) -> Option<(Class, Part)> {
    ENTRIES
        .iter()
        .find(|(at, ..)| *at == address)
        .map(|(_, class, part)| (*class, *part))
}

/// Takes what the steps asked of the server since the last take.
pub fn take_steps(host: &mut PlayerHost) -> Vec<StepEvent> {
    std::mem::take(components::steps(host))
}

/// The answer to the step entry `function`, or what [`super::motion`] answers to any other.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Some((class, part)) = entry(function) else {
        return super::motion::answer(machine, function, arguments)
            .or_else(|| super::abilities::answer(machine, function, arguments));
    };
    let mut answered = || {
        let step = arguments.integers[0].memory()?;
        let mut run = StepRun { machine, step };
        match part {
            Part::Start => run.start(class),
            Part::Update => run.update(class, arguments.floats[SECONDS_ARGUMENT].float()?),
            Part::End => run.end(class),
        }?;
        Ok(Returned::integer(Value::Bits(0)))
    };
    Some(answered())
}

/// Whether the body slows with the layer the script instance `instance` runs, while an attack of
/// the player waits for the round trip of its network.
pub(super) fn body_slows(
    machine: &mut Machine<'_, PlayerHost>,
    instance: Address,
) -> Result<bool, MachineError> {
    attack_waits(machine, instance, SLOWS_ANSWER)
}

/// Whether the script instance `instance` keeps the last hit: a stagger plays.
pub(super) fn keeps_hit(
    machine: &mut Machine<'_, PlayerHost>,
    instance: Address,
) -> Result<bool, MachineError> {
    attack_waits(machine, instance, KEEPS_HIT_ANSWER)
}

/// The byte at `answer` of [`WAITS_QUESTION`] for the state and the sequence that run.
fn attack_waits(
    machine: &mut Machine<'_, PlayerHost>,
    instance: Address,
    answer: i64,
) -> Result<bool, MachineError> {
    let none = Value::Bits(NONE_ASKED.into());
    let answer = ask_script(
        machine,
        instance,
        WAITS_QUESTION,
        &[
            (WAITS_OBJECT, QWORD, Value::Bits(0)),
            (WAITS_STATE, DWORD, none),
            (WAITS_SEQUENCE, DWORD, none),
            (SLOWS_ANSWER, BYTE, Value::Bits(0)),
            (KEEPS_HIT_ANSWER, BYTE, Value::Bits(0)),
            (WAITS_ANSWER, BYTE, Value::Bits(0)),
        ],
        (answer, BYTE),
    )?;
    Ok(low_byte(answer)? != 0)
}

/// Has the script instance `instance` answer the question `name` with these fields; gives the
/// field at `answer`.
fn ask_script(
    machine: &mut Machine<'_, PlayerHost>,
    instance: Address,
    name: u32,
    fields: &[(i64, u32, Value)],
    (answer, bytes): (i64, u32),
) -> Result<Value, MachineError> {
    let question = machine.allocate();
    let name = (QUESTION_NAME, DWORD, Value::Bits(name.into()));
    for (at, bytes, value) in std::iter::once(&name).chain(fields) {
        machine.write(question.at(*at), *bytes, *value)?;
    }
    call_method(
        machine,
        instance,
        INSTANCE_ASKS,
        &[Value::Address(question)],
    )?;
    let answer = machine.read(question.at(answer), bytes)?;
    machine.free(question)?;
    Ok(answer)
}

/// One entry of a step's table as it runs.
struct StepRun<'m, 's> {
    machine: &'m mut Machine<'s, PlayerHost>,
    step: Address,
}

impl StepRun<'_, '_> {
    fn start(&mut self, class: Class) -> Result<(), MachineError> {
        match class {
            Class::Damage => self.start_damage(),
            Class::CastSpell => {
                let active = self.condition(CAST_CONDITION)?;
                self.set_flag(CAST_ACTIVE, active)?;
                if active {
                    let action = StepAction::Cast {
                        spell: self.dword(CAST_SPELL)?,
                        takes_durability: self.flag(CAST_DURABILITY)?,
                    };
                    self.ask(action)?;
                }
                Ok(())
            }
            Class::PayManaCost => {
                let action = StepAction::PayMana {
                    cost: self.dword(MANA_COST)?,
                    offhand: self.flag(MANA_OFFHAND)?,
                };
                self.ask(action)
            }
            Class::RangedAttack => {
                if self.condition(RANGED_CONDITION)? {
                    let shot = Box::new(self.ranged()?);
                    self.ask(StepAction::Shoot(shot))?;
                }
                Ok(())
            }
            Class::PayStaminaCost => self.start_stamina(),
            Class::DisableStaminaRegen => self.stamina_regen(REGEN_ON_ENTER),
            Class::ActivateGrit => {
                if self.condition(GRIT_CONDITION)? {
                    self.grit(GRIT_ON_ENTER, NO_REACTION_ON_ENTER)?;
                }
                Ok(())
            }
            Class::ConsumeLoadedAmmo => self.consume_ammo(false),
            Class::Invulnerability => {
                let text = if self.flag(IMMUNE_SHOWN)? {
                    self.text(IMMUNE_TEXT)?
                } else {
                    None
                };
                self.ask(StepAction::Immune(true, text))
            }
            Class::CritWindow => self.ask(StepAction::CritWindow(true)),
            Class::UsePaperdollItem => self.ask(StepAction::UseItem),
            Class::Homing => {
                let homing = Box::new(self.homing()?);
                self.ask(StepAction::Homing(homing))
            }
            Class::SpawnSlice => {
                let active = !self.flag(SLICE_CLIENTS_ONLY)? && self.condition(SLICE_CONDITION)?;
                self.set_flag(SLICE_ACTIVE, active)?;
                match self.text(SLICE_PATH)? {
                    Some(slice) if active => self.ask(StepAction::Spawn(slice)),
                    _ => Ok(()),
                }
            }
            Class::SlowDown => {
                let waits = self.waits_for_the_camera()?;
                self.set_flag(SLOW_WAITS, waits)
            }
            Class::ClientOnly => Ok(()),
        }
    }

    fn update(&mut self, class: Class, seconds: f32) -> Result<(), MachineError> {
        match class {
            Class::Damage => self.update_damage(seconds),
            Class::CastSpell if self.flag(CAST_ACTIVE)? => {
                let spell = self.dword(CAST_SPELL)?;
                self.ask(StepAction::CastGoesOn(spell, seconds))
            }
            Class::PayStaminaCost
                if self.flag(STAMINA_OVER_TIME)? && self.flag(STAMINA_ACTIVE)? =>
            {
                self.pay_stamina(Some(seconds))
            }
            Class::SlowDown => self.slow_down(seconds),
            _ => Ok(()),
        }
    }

    fn end(&mut self, class: Class) -> Result<(), MachineError> {
        match class {
            // A window shorter than a frame still hits once.
            Class::Damage if !self.flag(DAMAGE_RAN)? && self.flag(DAMAGE_ACTIVE)? => {
                self.update_damage(0.0)
            }
            Class::PayStaminaCost
                if self.flag(STAMINA_STOPS_REGEN)? && self.flag(STAMINA_ACTIVE)? =>
            {
                self.ask(StepAction::StaminaRegen(true))
            }
            Class::DisableStaminaRegen => self.stamina_regen(REGEN_ON_EXIT),
            Class::ActivateGrit => {
                if self.dword(GRIT_ON_EXIT)? == OPTION_OFF || self.condition(GRIT_CONDITION)? {
                    self.grit(GRIT_ON_EXIT, NO_REACTION_ON_EXIT)?;
                }
                Ok(())
            }
            Class::ConsumeLoadedAmmo => self.consume_ammo(true),
            Class::Invulnerability => self.ask(StepAction::Immune(false, None)),
            Class::CritWindow => self.ask(StepAction::CritWindow(false)),
            Class::Homing => self.ask(StepAction::HomingEnds),
            Class::SpawnSlice if self.flag(SLICE_ACTIVE)? && self.flag(SLICE_DESPAWNS)? => {
                self.ask(StepAction::Despawn)
            }
            Class::SlowDown => self.set_layer_speed(PLAIN_SPEED),
            _ => Ok(()),
        }
    }

    /// The layer's clip gets longer by the round trip of the player's network in all, spread
    /// over the clip up to the step's end (`FUN_144614980`). The server's own clip does too:
    /// Observed (45 retail ledgers, the own state of `Attack_Primary_2H_Melee_GreatAxe` before
    /// the next swing): 17 records below 36 ms, 18 from 36 ms, 19 from about 70 ms. The
    /// client's cvar `g_actionStateLocalAttackAnimDelayToOffsetInterpDelayInReactionInMS` adds
    /// its default, 0.
    ///
    /// An attack that waits starts to slow once the camera no longer turns the player, and
    /// spreads the round trip over the rest. The client's setting
    /// `javelin.alc-disable-attack-slowdown-while-camera-facing-active` turns the wait on;
    /// Observed on (client trace 2026-12-23, Whirling Blade and the void blade).
    fn slow_down(&mut self, seconds: f32) -> Result<(), MachineError> {
        if seconds <= 0.0 {
            return Ok(());
        }
        let waits = self.flag(SLOW_WAITS)?;
        let lost_s = self.float(SLOW_LOST_S)?;
        if waits
            && lost_s == 0.0
            && let Some(time_s) = self.camera_turns_at()?
        {
            return self.set_float(SLOW_FROM_S, time_s);
        }
        let end_s = self.float(STEP_END_S)?;
        let layer = self.layer()?;
        let ctx = self.field(STEP_CTX, QWORD)?.memory()?;
        let time_s = call_method(self.machine, ctx, LAYER_TIME, &[Value::Bits(layer.into())])?
            .float
            .float()?;
        if time_s >= end_s || seconds >= end_s {
            return Ok(());
        }
        let from_s = if waits { self.float(SLOW_FROM_S)? } else { 0.0 };
        let round_trip_s = self
            .machine
            .host
            .round_trip
            .as_secs_f32()
            .min(MOST_ROUND_TRIP_S);
        let speed = (end_s - from_s) / (round_trip_s + end_s - from_s);
        self.set_float(SLOW_LOST_S, lost_s + seconds * (PLAIN_SPEED - speed))?;
        self.set_layer_speed(speed)
    }

    /// Whether the player's attack slows only once the camera no longer turns the player.
    fn waits_for_the_camera(&mut self) -> Result<bool, MachineError> {
        let instance = self.instance()?;
        attack_waits(self.machine, instance, WAITS_ANSWER)
    }

    /// The sequence time while the camera turns the player; `None` while it does not.
    fn camera_turns_at(&mut self) -> Result<Option<f32>, MachineError> {
        let instance = self.instance()?;
        let time_s = ask_script(
            self.machine,
            instance,
            TURNS_QUESTION,
            &[(TURNS_ANSWER, DWORD, Value::of_float(NOT_TURNING))],
            (TURNS_ANSWER, DWORD),
        )?
        .float()?;
        Ok((time_s != NOT_TURNING).then_some(time_s))
    }

    /// The number of the layer the step runs on.
    fn layer(&mut self) -> Result<u32, MachineError> {
        let ctx = self.field(STEP_CTX, QWORD)?.memory()?;
        low_dword(call_method(self.machine, ctx, CTX_LAYER, &[])?.integer)
    }

    fn set_layer_speed(&mut self, speed: f32) -> Result<(), MachineError> {
        let layer = self.layer()?;
        let instance = self.instance()?;
        set_layer_speed(self.machine, instance, layer, speed)
    }

    /// The script instance the step runs in.
    fn instance(&mut self) -> Result<Address, MachineError> {
        let ctx = self.field(STEP_CTX, QWORD)?.memory()?;
        call_method(self.machine, ctx, CTX_INSTANCE, &[])?
            .integer
            .address()
    }

    fn start_damage(&mut self) -> Result<(), MachineError> {
        let interval = self.float(DAMAGE_INTERVAL_S)?;
        self.set_float(DAMAGE_PULSE_TIME, 0.0)?;
        self.set_float(DAMAGE_INTERVAL_TIME, interval)?;
        self.set_flag(DAMAGE_RAN, false)?;
        let active = self.condition(DAMAGE_CONDITION)?;
        self.set_flag(DAMAGE_ACTIVE, active)?;
        if active && self.flag(DAMAGE_DURABILITY_ON_USE)? {
            let slot = self.weapon_slot()?;
            self.ask(StepAction::WeaponUsed(slot))?;
        }
        Ok(())
    }

    /// The hit comes in the first update and then once an interval. A pulse shorter than
    /// [`PULSE_LIMIT_S`] starts anew at its end.
    fn update_damage(&mut self, seconds: f32) -> Result<(), MachineError> {
        self.set_flag(DAMAGE_RAN, true)?;
        if self.dword(DAMAGE_ROW)? == 0 || !self.flag(DAMAGE_ACTIVE)? {
            return Ok(());
        }
        let pulse_time = self.float(DAMAGE_PULSE_TIME)? + seconds;
        self.set_float(DAMAGE_PULSE_TIME, pulse_time)?;
        let interval = self.float(DAMAGE_INTERVAL_S)?;
        let waited = self.float(DAMAGE_INTERVAL_TIME)? + seconds;
        if waited < interval {
            return self.set_float(DAMAGE_INTERVAL_TIME, waited);
        }
        self.set_float(DAMAGE_INTERVAL_TIME, waited - interval)?;
        let pulse = self.float(DAMAGE_PULSE_S)?;
        let new_pulse = pulse > 0.0 && pulse < PULSE_LIMIT_S && pulse < pulse_time;
        if new_pulse {
            self.set_float(DAMAGE_PULSE_TIME, pulse_time - pulse)?;
        }
        let ctx = self.field(STEP_CTX, QWORD)?.memory()?;
        let mark = call_method(self.machine, ctx, CTX_SEQUENCE_MARK, &[])?.integer;
        let action = StepAction::Hit {
            damage: Box::new(self.damage()?),
            mark: low_dword(mark)?,
            new_pulse,
        };
        self.ask(action)
    }

    fn start_stamina(&mut self) -> Result<(), MachineError> {
        let active = self.condition(STAMINA_CONDITION)?;
        self.set_flag(STAMINA_ACTIVE, active)?;
        if !active {
            return Ok(());
        }
        if self.flag(STAMINA_STOPS_REGEN)? {
            self.ask(StepAction::StaminaRegen(false))?;
        }
        if self.flag(STAMINA_OVER_TIME)? {
            return Ok(());
        }
        self.pay_stamina(None)
    }

    fn pay_stamina(&mut self, seconds: Option<f32>) -> Result<(), MachineError> {
        let action = StepAction::PayStamina {
            cost: self.dword(STAMINA_COST)?,
            multiplier: self.float(STAMINA_MULTIPLIER)?,
            seconds,
        };
        self.ask(action)
    }

    fn stamina_regen(&mut self, option: i64) -> Result<(), MachineError> {
        match self.dword(option)? {
            REGEN_RUNS => self.ask(StepAction::StaminaRegen(true)),
            REGEN_STOPS => self.ask(StepAction::StaminaRegen(false)),
            _ => Ok(()),
        }
    }

    fn grit(&mut self, grit: i64, no_reaction: i64) -> Result<(), MachineError> {
        let row = self.dword(GRIT_ROW)?;
        if let Some(on) = option(self.dword(grit)?) {
            self.ask(StepAction::Grit(on, row))?;
        }
        if let Some(on) = option(self.dword(no_reaction)?) {
            self.ask(StepAction::NoReaction(on))?;
        }
        Ok(())
    }

    /// Takes the ammo at the end the step takes it at: its exit (`at_exit`) or its start.
    fn consume_ammo(&mut self, at_exit: bool) -> Result<(), MachineError> {
        if self.flag(AMMO_ON_EXIT)? != at_exit {
            return Ok(());
        }
        let count = if self.flag(AMMO_WHOLE_CLIP)? {
            None
        } else {
            Some(low_byte(self.field(AMMO_COUNT, BYTE)?)?)
        };
        self.ask(StepAction::ConsumeAmmo(count))
    }

    fn weapon_slot(&mut self) -> Result<u32, MachineError> {
        if self.flag(DAMAGE_OFFHAND)? {
            Ok(ACTIVE_OFFHAND)
        } else if self.flag(DAMAGE_OVERRIDES_SLOT)? {
            self.dword(DAMAGE_SLOT)
        } else {
            Ok(ACTIVE_MAIN_HAND)
        }
    }

    fn damage(&mut self) -> Result<DamageStep, MachineError> {
        Ok(DamageStep {
            key: self.dword(DAMAGE_KEY)?,
            row: self.dword(DAMAGE_ROW)?,
            hits_self: self.flag(DAMAGE_SELF)?,
            scale: self.floats(DAMAGE_SCALE)?,
            offset_m: self.floats(DAMAGE_OFFSET)?,
            rotation_deg: self.floats(DAMAGE_ROTATION)?,
            shape: HitShape::of(self.field(DAMAGE_SHAPE, DWORD)?)?,
            radius_m: self.float(DAMAGE_RADIUS)?,
            half_height_m: self.float(DAMAGE_HALF_HEIGHT)?,
            box_m: self.floats(DAMAGE_BOX)?,
            attached: self.dword(DAMAGE_ATTACHED)?,
            joint: self.dword(DAMAGE_JOINT)?,
            weapon_slot: self.weapon_slot()?,
            ammo_slot: self.dword(DAMAGE_AMMO_SLOT)?,
            through_walls: self.flag(DAMAGE_NO_SIGHT_CHECK)?,
            end_as_center: self.flag(DAMAGE_END_AS_CENTER)?,
            camera_pitch: self.flag(DAMAGE_CAMERA_PITCH)?,
            takes_durability: self.flag(DAMAGE_DURABILITY)?,
            allies_only: self.flag(DAMAGE_ALLIES_ONLY)?,
        })
    }

    fn ranged(&mut self) -> Result<RangedStep, MachineError> {
        let uses_ammo = self.flag(RANGED_USES_AMMO)?;
        let own_slot = !self.flag(RANGED_ACTIVE_SLOT_AMMO)?;
        let takes_ammo = uses_ammo && self.flag(RANGED_CONSUMES_AMMO)?;
        Ok(RangedStep {
            name: self.dword(RANGED_NAME)?,
            row: self.dword(RANGED_ROW)?,
            charge: self.float(RANGED_CHARGE)?,
            offset_m: self.floats(RANGED_OFFSET)?,
            rotation_deg: self.floats(RANGED_ROTATION)?,
            accuracy_bonus: self.float(RANGED_ACCURACY)?,
            uses_ammo,
            ammo_slot: own_slot.then(|| self.dword(RANGED_AMMO_SLOT)).transpose()?,
            takes_ammo: takes_ammo
                .then(|| self.dword(RANGED_AMMO_COUNT))
                .transpose()?,
            aim_joint: self.dword(RANGED_AIM_JOINT)?,
        })
    }

    fn homing(&mut self) -> Result<HomingStep, MachineError> {
        Ok(HomingStep {
            locks_place: self.flag(HOMING_LOCKS_PLACE)?,
            exponential: self.flag(HOMING_EXPONENTIAL)?,
            falls_back_to_input: self.flag(HOMING_FALLS_BACK)?,
            repeats_input: self.flag(HOMING_REPEATS_INPUT)?,
            turn_rate: self.float(HOMING_TURN_RATE)?,
            radius_m: self.float(HOMING_RADIUS)?,
            max_angle_deg: self.float(HOMING_MAX_ANGLE)?,
            height_m: self.float(HOMING_HEIGHT)?,
            radius_weight: self.float(HOMING_RADIUS_WEIGHT)?,
            angle_weight: self.float(HOMING_ANGLE_WEIGHT)?,
            height_weight: self.float(HOMING_HEIGHT_WEIGHT)?,
            cone_width_m: self.float(HOMING_CONE_WIDTH)?,
            moves: self.flag(HOMING_MOVES)?,
            stop_distance_m: self.float(HOMING_DISTANCE)?,
            duration_s: self.float(HOMING_DURATION)?,
            velocity_mps: self.float(HOMING_VELOCITY)?,
            most_distance_m: self.float(HOMING_MOST_DISTANCE)?,
            turns_on: self.flag(HOMING_TURNS_ON)?,
            moves_on: self.flag(HOMING_MOVES_ON)?,
            upwards: self.flag(HOMING_UPWARDS)?,
            ai_radius: self.flag(HOMING_AI_RADIUS)?,
            camera_lock: self.flag(HOMING_CAMERA_LOCK)?,
            arc: self.flag(HOMING_ARC)?,
            switches_target: self.flag(HOMING_SWITCHES)?,
            arc_ahead: self.float(HOMING_ARC_AHEAD)?,
            arc_raise_m: self.float(HOMING_ARC_RAISE)?,
        })
    }

    /// Whether the condition call at `at` of the step holds; one with no object does.
    fn condition(&mut self, at: i64) -> Result<bool, MachineError> {
        let Value::Address(object) = self.field(at + CONDITION_OBJECT, QWORD)? else {
            return Ok(true);
        };
        let ctx = self.field(at, QWORD)?;
        let data = self.field(at + CONDITION_DATA, QWORD)?;
        let held = call_method(self.machine, object, CONDITION_ENTRY, &[ctx, data])?.integer;
        Ok(low_byte(held)? != 0)
    }

    fn ask(&mut self, action: StepAction) -> Result<(), MachineError> {
        let step = self.dword(STEP_ID)?;
        components::steps(&mut self.machine.host).push(StepEvent {
            step: Some(step),
            action,
        });
        Ok(())
    }

    fn field(&mut self, at: i64, size: u32) -> Result<Value, MachineError> {
        self.machine.read(self.step.at(at), size)
    }

    fn dword(&mut self, at: i64) -> Result<u32, MachineError> {
        low_dword(self.field(at, DWORD)?)
    }

    fn flag(&mut self, at: i64) -> Result<bool, MachineError> {
        Ok(low_byte(self.field(at, BYTE)?)? != 0)
    }

    fn float(&mut self, at: i64) -> Result<f32, MachineError> {
        self.field(at, DWORD)?.float()
    }

    fn floats(&mut self, at: i64) -> Result<[f32; 3], MachineError> {
        let next = i64::from(DWORD);
        Ok([
            self.float(at)?,
            self.float(at + next)?,
            self.float(at + 2 * next)?,
        ])
    }

    /// The C string the pointer at `at` points at; `None` for a null pointer.
    fn text(&mut self, at: i64) -> Result<Option<String>, MachineError> {
        let Value::Address(text) = self.field(at, QWORD)? else {
            return Ok(None);
        };
        let bytes = self.machine.c_string(text)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn set_flag(&mut self, at: i64, flag: bool) -> Result<(), MachineError> {
        let flag = Value::Bits(u128::from(flag));
        self.machine.write(self.step.at(at), BYTE, flag)
    }

    fn set_float(&mut self, at: i64, value: f32) -> Result<(), MachineError> {
        self.machine
            .write(self.step.at(at), DWORD, Value::of_float(value))
    }
}

/// What an on/off option asks for; `None` for no change.
const fn option(number: u32) -> Option<bool> {
    match number {
        OPTION_ON => Some(true),
        OPTION_OFF => Some(false),
        _ => None,
    }
}

pub(super) fn low_dword(value: Value) -> Result<u32, MachineError> {
    Ok(value.bits()? as u32)
}

fn low_byte(value: Value) -> Result<u32, MachineError> {
    Ok(u32::from(value.bits()? as u8))
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use std::time::Duration;

    use super::super::layers::layer_speed;
    use super::super::layers::local_data_tests::player;
    use super::super::machine::Target;
    use super::super::player::PlayerObjects;
    use super::super::value::Code;
    use super::*;

    const STEP: u32 = 0x330;
    /// The bytes of the largest step class here.
    const STEP_BYTES: i64 = 0x210;
    /// A frame with an exact sum in binary.
    const FRAME_S: f32 = 0.0625;
    const ROW: u32 = 0xe7ca_f699;

    /// A step object with every field 0, as one with no condition and no text.
    fn step(machine: &mut Machine<'_, PlayerHost>, objects: &PlayerObjects) -> Address {
        let step = machine.host.object();
        let next = i64::from(DWORD);
        for at in 0..STEP_BYTES / next {
            machine
                .write(step.at(at * next), DWORD, Value::Bits(0))
                .unwrap();
        }
        machine
            .write(step.at(STEP_CTX), QWORD, Value::Address(objects.ctx))
            .unwrap();
        set(machine, step, STEP_ID, STEP);
        step
    }

    fn set(machine: &mut Machine<'_, PlayerHost>, step: Address, at: i64, number: u32) {
        let number = Value::Bits(u128::from(number));
        machine.write(step.at(at), DWORD, number).unwrap();
    }

    fn set_float(machine: &mut Machine<'_, PlayerHost>, step: Address, at: i64, value: f32) {
        machine
            .write(step.at(at), DWORD, Value::of_float(value))
            .unwrap();
    }

    fn set_byte(machine: &mut Machine<'_, PlayerHost>, step: Address, at: i64) {
        machine.write(step.at(at), BYTE, Value::Bits(1)).unwrap();
    }

    /// Runs the entry of `class` for `part` and gives what the step asked for.
    fn run(
        machine: &mut Machine<'_, PlayerHost>,
        step: Address,
        class: Class,
        part: Part,
    ) -> Vec<StepAction> {
        let function = ENTRIES
            .iter()
            .find(|(_, of, does)| *of == class && *does == part)
            .unwrap()
            .0;
        let mut arguments = Arguments::integers(&[Value::Address(step)]);
        arguments.floats[SECONDS_ARGUMENT] = Value::of_float(FRAME_S);
        answer(machine, function, &arguments).unwrap().unwrap();
        take_steps(&mut machine.host)
            .into_iter()
            .map(|event| {
                assert_eq!(event.step, Some(STEP));
                event.action
            })
            .collect()
    }

    /// The pulses of the hits in `asked`.
    fn pulses(asked: &[StepAction]) -> Vec<bool> {
        asked
            .iter()
            .map(|action| match action {
                StepAction::Hit { new_pulse, .. } => *new_pulse,
                other => panic!("{other:?} is no hit"),
            })
            .collect()
    }

    #[test]
    fn each_entry_is_listed_once() {
        for (number, (address, ..)) in ENTRIES.iter().enumerate() {
            assert!(ENTRIES[number + 1..].iter().all(|(at, ..)| at != address));
        }
    }

    /// A hit comes at the first update, then once an interval, and a pulse opens it again.
    #[test]
    fn a_damage_step_hits_at_its_interval_and_pulse() {
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        set(&mut machine, step, DAMAGE_ROW, ROW);
        set_float(&mut machine, step, DAMAGE_INTERVAL_S, 2.0 * FRAME_S);
        set_float(&mut machine, step, DAMAGE_PULSE_S, 2.5 * FRAME_S);
        assert!(run(&mut machine, step, Class::Damage, Part::Start).is_empty());
        let hits: Vec<Vec<bool>> = (0..5)
            .map(|_| pulses(&run(&mut machine, step, Class::Damage, Part::Update)))
            .collect();
        assert_eq!(
            hits,
            [vec![false], vec![false], vec![], vec![true], vec![]],
            "the first update has a whole interval behind it and one frame more"
        );
        assert!(run(&mut machine, step, Class::Damage, Part::End).is_empty());
    }

    /// A window with no update in it hits once at its end, and a step with no damage row never.
    #[test]
    fn a_damage_window_shorter_than_a_frame_hits_once() {
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        set(&mut machine, step, DAMAGE_ROW, ROW);
        set_byte(&mut machine, step, DAMAGE_DURABILITY_ON_USE);
        assert_eq!(
            run(&mut machine, step, Class::Damage, Part::Start),
            [StepAction::WeaponUsed(ACTIVE_MAIN_HAND)]
        );
        let asked = run(&mut machine, step, Class::Damage, Part::End);
        let [StepAction::Hit { damage, .. }] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        assert_eq!(damage.row, ROW);
        assert_eq!(damage.shape, HitShape::Weapon);
        set(&mut machine, step, DAMAGE_ROW, 0);
        run(&mut machine, step, Class::Damage, Part::Start);
        assert!(run(&mut machine, step, Class::Damage, Part::End).is_empty());
    }

    /// A stamina cost is paid at once, or per frame when it is paid over time.
    #[test]
    fn a_stamina_step_pays_at_once_or_over_time() {
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        set(&mut machine, step, STAMINA_COST, ROW);
        set_float(&mut machine, step, STAMINA_MULTIPLIER, 1.0);
        let pays = |seconds| StepAction::PayStamina {
            cost: ROW,
            multiplier: 1.0,
            seconds,
        };
        assert_eq!(
            run(&mut machine, step, Class::PayStaminaCost, Part::Start),
            [pays(None)]
        );
        assert!(run(&mut machine, step, Class::PayStaminaCost, Part::Update).is_empty());
        set_byte(&mut machine, step, STAMINA_OVER_TIME);
        set_byte(&mut machine, step, STAMINA_STOPS_REGEN);
        assert_eq!(
            run(&mut machine, step, Class::PayStaminaCost, Part::Start),
            [StepAction::StaminaRegen(false)]
        );
        assert_eq!(
            run(&mut machine, step, Class::PayStaminaCost, Part::Update),
            [pays(Some(FRAME_S))]
        );
        assert_eq!(
            run(&mut machine, step, Class::PayStaminaCost, Part::End),
            [StepAction::StaminaRegen(true)]
        );
    }

    /// Grit goes on at the step's start and off at its end; the "no change" option asks nothing.
    #[test]
    fn a_grit_step_sets_only_what_its_options_name() {
        const NO_CHANGE: u32 = 2;
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        for (at, number) in [
            (GRIT_ON_ENTER, OPTION_ON),
            (GRIT_ON_EXIT, OPTION_OFF),
            (NO_REACTION_ON_ENTER, NO_CHANGE),
            (NO_REACTION_ON_EXIT, NO_CHANGE),
            (GRIT_ROW, ROW),
        ] {
            set(&mut machine, step, at, number);
        }
        assert_eq!(
            run(&mut machine, step, Class::ActivateGrit, Part::Start),
            [StepAction::Grit(true, ROW)]
        );
        assert_eq!(
            run(&mut machine, step, Class::ActivateGrit, Part::End),
            [StepAction::Grit(false, ROW)]
        );
    }

    /// The clip gets longer by the round trip in all, as the retail server's swings do
    /// ([`StepRun::slow_down`]), by 2 s at most, and the step's end gives the speed back.
    #[test]
    fn a_slowed_clip_takes_the_round_trip_longer() {
        const END_S: f32 = 0.6;
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        set_float(&mut machine, step, STEP_END_S, END_S);
        let mut speed_at = |round_trip_ms| {
            machine.host.round_trip = Duration::from_millis(round_trip_ms);
            assert!(run(&mut machine, step, Class::SlowDown, Part::Start).is_empty());
            assert!(run(&mut machine, step, Class::SlowDown, Part::Update).is_empty());
            let slowed = layer_speed(&mut machine, objects.instance);
            assert!(run(&mut machine, step, Class::SlowDown, Part::End).is_empty());
            assert_eq!(layer_speed(&mut machine, objects.instance), PLAIN_SPEED);
            slowed
        };
        assert_eq!(speed_at(0), PLAIN_SPEED);
        for (round_trip_ms, whole_s) in [(50, 0.65), (100, 0.7), (9_000, 2.6)] {
            let slowed_s = END_S / speed_at(round_trip_ms);
            assert!(
                (slowed_s - whole_s).abs() < 1e-5,
                "{round_trip_ms} ms: {slowed_s} s"
            );
        }
    }

    /// The machine asks the server for each entry the table leaves out.
    #[test]
    fn the_machine_asks_the_server_for_a_left_out_step() {
        let (mut machine, objects) = player();
        let step = step(&mut machine, &objects);
        set(&mut machine, step, CAST_SPELL, ROW);
        let start = Target::Code(Code::Function(ENTRIES[3].0));
        machine
            .call(start, &Arguments::integers(&[Value::Address(step)]))
            .unwrap();
        assert_eq!(
            take_steps(&mut machine.host),
            [StepEvent {
                step: Some(STEP),
                action: StepAction::Cast {
                    spell: ROW,
                    takes_durability: false,
                },
            }]
        );
    }
}
