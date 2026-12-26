// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's components that the script reads through the ALC's component cache (ALC
//! `+0xf00`, tools repository `slayer-ctx/cache-components.tsv`), answered from the server's
//! state of the player.
//!
//! The script calls a component through one of its interfaces: a field of the component that
//! holds a function table. The server gives each such interface a table of its own (a host
//! object) whose slots hold the client's own methods of that table, so a call of a slot comes
//! to the server by the method's address, and the server answers it from its state. A slot the
//! server does not fill fails the read ([`MachineError::NoField`]).
//!
//! **Observed** (build 25810808) unless a constant says otherwise; the proof of each method is
//! on its constant.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_content::character_points::ATTRIBUTE_COUNT;
use nw_content::generated::Tables;
use nw_content::mounts::MountSurface;
use nw_content::status_effects::{JumpModifier, StatusEffectRules};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::FishingState;
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::abilities::stacked;
use super::extras::INTERACTOR_FREE;
use super::facets::{self, FacetObjects, TRAVERSAL_KINDS, TraversalPoint};
use super::machine::{Arguments, Machine, Returned, Target};
use super::mounts::{self, MountRows, RiddenMount, RiderSequences};
use super::player::{PlayerHost, input_record};
use super::steps::{StepAction, StepEvent};
use super::value::{Address, BYTE, Code, DWORD, QWORD, Value, WORD};

/// The bytes of a pointer.
const POINTER_BYTES: i64 = 8;

/// The ALC's component cache (`FUN_14483c1e0`).
pub(super) const ALC_COMPONENTS: i64 = 0xf00;

/// The cache field of the `VitalsComponent` (`FUN_1408759f0` reads it at cache `+0x28`).
const CACHE_VITALS: i64 = 0x28;
/// The field of the `VitalsComponent` that holds the interface the script calls
/// (`FUN_1448978d0`, `FUN_144897930`, `FUN_1448986b0` call through `component + 0xe8`). The
/// component's constructor `FUN_14671cd70` writes the table `0x14853f058` there; slot 8 of the
/// table it writes at `+0`, `0x14853ec58`, gives the name `VitalsComponent`.
const VITALS_INTERFACE: i64 = 0xe8;
/// Slot `0x20` of the interface: the current health, a float (`FUN_1448986b0` divides it by
/// [`VITALS_MAX_HEALTH`] for the health fraction of ctx `0x1370`).
const VITALS_HEALTH: (i64, u64) = (0x20, 0x1_467f_5680);
/// Slot `0x28` of the interface: the most health, a float (`FUN_1448986b0`).
const VITALS_MAX_HEALTH: (i64, u64) = (0x28, 0x1_467f_e090);
/// Slot `0xc0` of the interface: dead, bit 0 of `+0xd78` (the same call as
/// `ActionConditionIfDead` `FUN_142c08db0`; ctx `0x1320` `FUN_1448978d0`).
const VITALS_DEAD: (i64, u64) = (0xc0, 0x1_4684_bf40);
/// Slot `0xc8` of the interface: on death's door, bit 1 of `+0xd78` (the same call as
/// `ActionConditionIfDeathsDoor` `FUN_142c08e00`; ctx `0x1328` `FUN_144897930`).
const VITALS_DEATHS_DOOR: (i64, u64) = (0xc8, 0x1_4684_bf50);

/// The cache field of the `ReactionTrackingComponent` (`FUN_145c53b60` reads it at cache
/// `+0xe0`; research repository `notes/findings/2026-12-03-cage-engine.md` 6.15: constructor
/// `FUN_1467182d0`, slot 8 of its table `0x14854d3e0` gives the name).
const CACHE_REACTION_TRACKING: i64 = 0xe0;
/// The live hit record of the `ReactionTrackingComponent`: the record the damage tests read
/// (`FUN_142c08a20`, `FUN_142c08ce0`, `FUN_142c08b20`) and the client's own copy
/// `FUN_14673d630` copies. Its fields below are offsets in the record.
const REACTION_LIVE_RECORD: i64 = 0xb0;
/// The record's count of the hits it saw, a 32-bit number: a hit window is open while it is
/// less than [`RECORD_HITS`] (`FUN_145c26520`). The client facet `FUN_14683ebe0` sets it to
/// the live record's [`RECORD_HITS`], which the end of each Mannequin update
/// (`FUN_144838490`, slot `0x118` `0x146917860`) sets to 0 after it copied it here.
const RECORD_SEEN: i64 = 0x10;
/// The record's count of hits, a 32-bit number: the network's `reactionRefCount` (the client
/// facet `FUN_14683ebe0`, the chunk `FUN_146718530`).
const RECORD_HITS: i64 = 0x14;
/// The record's count of the hits in a row, a float: the network's `stunToBreakout`. The dodge
/// out of a stagger asks for 2 (ctx `0x14b0` `FUN_144896b20`, `ActionConditionIfCanBreakReaction`
/// `FUN_142bfc6b0`).
const RECORD_BREAKOUT: i64 = 0x40;
/// The record's facts of the hit, a byte of bits ([`HIT_BLOCKED`] and on): the network's
/// `reactionFlags`.
const RECORD_FLAGS: i64 = 0x44;
/// The record's side of the hit: radians clockwise of the character's facing, a float (the
/// test `FUN_142c08b20` multiplies it by `DAT_147fbe078`, 57.29578, for degrees).
const RECORD_ANGLE: i64 = 0x60;
/// The record's hit volume: the lowercase CRC-32 of its name (`FUN_142c08a20` compares it with
/// `RequireHitVolumeName`, which the reader `FUN_142c09c90` turns into a CRC with
/// `FUN_1412f49b0`). 0 when the hit struck no named volume (Inferred: the test passes any
/// volume for a name CRC of 0, and the client facet starts the record at 0).
const RECORD_HIT_VOLUME: i64 = 0x64;
/// The record's power level, a 32-bit number (`FUN_142c08ce0`).
const RECORD_POWER_LEVEL: i64 = 0x68;
/// The way of the hit, three floats and a 0: the network's `damagedDir`, a unit vector of the
/// world. The ctx's entry `0xec0` (`FUN_1448a17d0`) pushes the player by it.
const RECORD_WAY: i64 = 0x30;
/// The push in metres, three floats and a 0: aside, along [`RECORD_WAY`] and up; the network's
/// `impactDist` (the damage row's `ImpactDistanceX`, `Y` and `Z`, its block or critical ones by
/// the hit's flags). The client facet `FUN_14683ebe0` writes it twice.
const RECORD_IMPACT: i64 = 0x50;
/// The same push, but 0 for a hit with [`HIT_NO_PUSH`].
const RECORD_PUSH: i64 = 0x70;
const FLOAT_BYTES: usize = 4;
/// How fast the push fades, a float: the damage row's `ImpactDecayRate` (its block or critical
/// one), 0 with [`HIT_NO_PUSH`].
const RECORD_PUSH_DECAY: i64 = 0x80;
/// The reaction's time in frames of 1/30 s, a float: the damage row's `HitStun` (its block or
/// critical one), or the `AdjustedHitStun` of an adjusted power level. The step `FUN_14460f4b0`
/// fits the speed of a reaction's sequence to it.
const RECORD_STUN: i64 = 0x84;
/// The record's byte that the ctx entry `FUN_1448975c0` gives when a hit window is open: the
/// damage row's `ForceAttackToHit` (Inferred: the client facet `FUN_14683ebe0` sets this byte
/// of its record to bit 19 of the row's flags, the bit the damage table reader
/// `FUN_14677e190` sets from `ForceAttackToHit`).
const RECORD_FORCED: i64 = 0x90;

/// The bits of [`RECORD_FLAGS`], in the order of the damage test's settings: the reader
/// `FUN_142c09c90` reads `RequireDamageWasBlocked`, `RequireCriticalHit`,
/// `RequireDamageDepletedStamina`, `RequireDeflectDamage`, `FailOnNoReactionDamage`,
/// `IgnoreDeflectDamage` and `RequireRanged` into the test's bytes `+0x18` to `+0x1e`, and the
/// test `FUN_142c08a20` asks each byte for the bit here (`IgnoreDeflectDamage` for no
/// [`HIT_DEFLECTED`]).
const HIT_BLOCKED: u8 = 0x01;
/// The hit took the blocker's last stamina (a guard break).
const HIT_DEPLETED_STAMINA: u8 = 0x02;
/// The hit was deflected.
const HIT_DEFLECTED: u8 = 0x04;
/// The hit plays no reaction (`FailOnNoReactionDamage`; `FUN_142c08ce0` also skips it).
const HIT_NO_REACTION: u8 = 0x08;
/// The hit does not push: the client facet `FUN_14683ebe0` clears the push and its decay (the
/// name is Inferred from that).
const HIT_NO_PUSH: u8 = 0x10;
/// The hit was critical.
const HIT_CRITICAL: u8 = 0x20;
/// The hit came from a ranged attack.
const HIT_RANGED: u8 = 0x40;

/// The cache field of the `InteractorComponent` (tools repository
/// `slayer-ctx/cache-components.tsv`; the ctx constructor `FUN_144889e30` puts it at ctx
/// `+0xd0`).
const CACHE_INTERACTOR: i64 = 0x68;
/// Where to stand for the interaction the player starts (`FUN_144901500` makes it and
/// `0x144917c40` stores it): the way to face, the place to stand and the thing's place, three
/// floats and one more each, then a byte that says they are set and one that says the thing
/// keeps the player off. The ctx's entry `0x1280` (`FUN_14489bc00`) copies them.
const INTERACTION_WAY: i64 = 0xc0;
const INTERACTION_STAND: i64 = 0xd0;
const INTERACTION_THING: i64 = 0xe0;
const INTERACTION_SET: i64 = 0xf0;
const INTERACTION_KEEPS_OFF: i64 = 0xf1;

/// The cache field of the `StaminaComponent` (ctor `FUN_14671b180`), and its interface at
/// `+0x150` (table `0x1485440f8`; ctx `0x1000` `FUN_144895110`, `0x1008` `FUN_144895130`).
const CACHE_STAMINA: i64 = 0xd0;
const STAMINA_INTERFACE: i64 = 0x150;
/// Slot `0x8` of the interface: the stamina, a float (component `+0xb0`).
const STAMINA_NOW: (i64, u64) = (0x8, 0x1_467f_5840);
/// Slot `0x10` of the interface: the most stamina, a float (component `+0xb4` times `+0xc0`).
const STAMINA_MOST: (i64, u64) = (0x10, 0x1_467f_5870);

/// The cache field of the `ManaComponent` (ctor `FUN_146709950`), and its interface at `+0x140`
/// (table `0x1485435b0`; ctx `0xfe8` `FUN_144893560`).
const CACHE_MANA: i64 = 0xe8;
const MANA_INTERFACE: i64 = 0x140;
/// Slot `0x18` of the interface: the mana, a float (component `+0xb0`).
const MANA_NOW: (i64, u64) = (0x18, 0x1_467f_5690);
/// Slot `0x20` of the interface: the most mana, a float (component `+0xb4` times `+0x1d4`, times
/// the stat of the entity; ctx `0xfe0` `FUN_144899210` divides by it for the mana's share).
const MANA_MOST: (i64, u64) = (0x20, 0x1_467f_56a0);
/// Slot `0x108` of the component's own table `0x1485431a8`: (component, cost id, item tag,
/// float out); the cost row of the id (`FUN_146802700`, table `ManaCosts_Player`), and whether
/// there is one. It does not read the item tag.
const MANA_COST: (i64, u64) = (0x108, 0x1_4680_2990);
/// The mana cost's float out argument (r9).
const MANA_COST_OUT: usize = 3;
/// `FUN_142574620`: (float in and out, entity id, method, stat): a stat's multiplier of an
/// entity. Its one use in the ctx is the mana cost (`FUN_144894680`, ctx `0xff0`), with the
/// entity id of the `VitalsComponent` (`+0x58`) and the stat [`STAT_MANA_COST`].
pub(super) const STAT_MULTIPLIER: u64 = 0x1_4257_4620;
/// `FUN_14488c440`, the ctx's entry `0xb48`: (ctx, stat, flag, least, most, mounted). Asks the
/// `StatMultiplierTableComponent` (interface entry `0x10`, `FUN_143feb9e0`) for the stat, holds it
/// between least (1 at most) and most (1 at least) and puts it in the input record, where the
/// ctx's entries that move the body by the keys (`0xa00` `FUN_14488dc00`, `0xa08`
/// `FUN_14488f510`) take it. The sprint (`FUN_142402bb0`), the roll (`FUN_1423ed7d0`), the walk
/// (`FUN_1423fd8e0`), the emotes (`FUN_1423ef1f0`) and the mount (`FUN_1423fb3a0`) ask it.
pub(super) const SPEED_MULTIPLIER: u64 = 0x1_4488_c440;
const SPEED_STAT_ARGUMENT: usize = 1;
const SPEED_FLAG_ARGUMENT: usize = 2;
const SPEED_LEAST_ARGUMENT: usize = 3;
/// Its arguments on the stack.
const SPEED_MOST_ON_STACK: usize = 0;
const SPEED_MOUNTED_ON_STACK: usize = 1;
/// The stat numbers of the speeds, as the client's `STAT_MULTIPLIER` enum has them
/// (`FUN_143ff1970`): `MoveSpeedMod`, `SprintSpeedMod` and the end of the enum, a stat no table
/// has, so its multiple is 1.
const STAT_MOVE_SPEED: u128 = 0x34;
const STAT_SPRINT_SPEED: u128 = 0x35;
const STAT_END: u128 = 0x55;
/// The input record's speed multiple (1 in a new record, `FUN_142a1e3a0`), and the flag after it
/// (its meaning is Unknown).
const RECORD_SPEED_SCALE: i64 = 0x18;
const RECORD_SPEED_FLAG: i64 = 0x1c;
/// Whether the road under the player (`FUN_145c52f40`: the terrain's `roads` layer, 0 when the
/// player is farther from the terrain than the asked height) compares with a value: the ctx's
/// entry `0xa58` (`FUN_144899640`: test, value, height). The server has no client terrain, so
/// [`super::template`] puts the function of the action lists' same test there, `IfOnRoad`
/// (`FUN_142c41000`), which the table does not hold, and the host answers for it. The tests are
/// equal, less, at most, greater and at least; the client's margin (`DAT_147f41070`) is
/// [`f32::EPSILON`].
pub(super) const ON_ROAD: u64 = 0x1_42c4_1000;
const ROAD_TEST: usize = 1;
const ROAD_ASKED: usize = 2;
const ROAD_HEIGHT: usize = 3;
/// Whether the player's combat status is as asked: the ctx's entry `0x858` (`FUN_144896d10`:
/// in combat, and also in combat with a player) finds the `CombatStatusComponent` by the client's
/// own component bus (`FUN_142ac1490`), which the server does not run; with no component it says
/// "no" to both. [`super::template`] puts the function of the action lists' same test there,
/// `IfCombatStatus` (`FUN_142c02600`), as for [`ON_ROAD`].
pub(super) const COMBAT_STATUS: u64 = 0x1_42c0_2600;
const COMBAT_ASKED: usize = 1;
const COMBAT_WITH_PLAYER_ASKED: usize = 2;
/// The stat number of the mana cost (`FUN_144894680`).
const STAT_MANA_COST: u128 = 0x33;
/// The multiplier's stat argument, the address of a byte (r9).
const STAT_ARGUMENT: usize = 3;

/// The cache field of the `GritComponent` (ctor `FUN_146701230`, own table `0x14855ebe0`; ctx
/// `0x1098` `FUN_144893b40`, `0x10a0` `FUN_144898280`).
const CACHE_GRIT: i64 = 0xd8;
/// Slot `0x128` of its table: the grit, a float (`+0xd8`).
const GRIT_NOW: (i64, u64) = (0x128, 0x1_467f_5620);
/// Slot `0x130` of its table: the most grit, a float (`+0xe4` times `+0xdc`).
const GRIT_MOST: (i64, u64) = (0x130, 0x1_467f_5650);
/// Its byte that says the grit is on: the test `FUN_142c1daf0` needs it for
/// `RequireGritActive`.
const GRIT_ACTIVE: i64 = 0x258;

/// The cache field of the `ChargeComponent` (ctor `FUN_1466f2360`), and its interface at
/// `+0x1b0` (table `0x14855d9d8`; ctx `0x10b0` `FUN_1448934d0`).
const CACHE_CHARGE: i64 = 0x140;
/// Slot `0x108` of the component's own table `0x14855d4c0`: (component, amount); adds to the
/// charge (ctx `0x10b8` `FUN_144890fb0`).
const CHARGE_ADD: (i64, u64) = (0x108, 0x1_4694_afc0);
const CHARGE_ADDED: usize = 1;
/// Slot `0x120` of that table: (component, share per second, share of the most) (ctx `0x10c0`
/// `FUN_144891070`).
const CHARGE_OVER_TIME: (i64, u64) = (0x120, 0x1_467d_aa30);
const CHARGE_SHARE_PER_S: usize = 1;
const CHARGE_REGAINED_SHARE: usize = 2;
/// Slot `0x128` of that table: whether that change still runs (ctx `0x10d0` `0x14489c590`).
const CHARGE_RUNS: (i64, u64) = (0x128, 0x1_4684_bcb0);

/// The cache field of the `HomingComponent`, and slot `0x110` of its own table `0x148548860`:
/// its byte `m_isHoming` (ctx `0x14e0` `FUN_1448987f0`).
pub(super) const CACHE_HOMING: i64 = 0x120;
const HOMING_RUNS: (i64, u64) = (0x110, 0x1_406c_2810);

/// The cache field of the `PointsAccumulatorComponent` (the ctx's `+0x178`), and its interface
/// at `+0x98` (table `0x14828c7d8`): the combo points of the weapon in the hand.
const CACHE_POINTS: i64 = 0x1a0;
const POINTS_INTERFACE: i64 = 0x98;
/// Slot `0x8` of the interface: (interface, category, amount, restarts) (ctx `0x1840`
/// `0x14488c200`).
const POINTS_ADD: (i64, u64) = (0x8, 0x1_43bb_9ee0);
const POINTS_ADDED: usize = 2;
const POINTS_RESTART: usize = 3;
/// Slot `0x18` of the interface: the points, a whole number (ctx `0x1830` `0x144894e80`).
const POINTS_NOW: (i64, u64) = (0x18, 0x1_43bb_dfd0);

const CHARGE_INTERFACE: i64 = 0x1b0;
/// Slot `0x18` of the interface: the heart rune charge, a float.
const CHARGE_NOW: (i64, u64) = (0x18, 0x1_467f_5520);
/// Slot `0x20` of the interface: the most charge, a float.
const CHARGE_MOST: (i64, u64) = (0x20, 0x1_467f_5560);

/// The cache field of the `MagicComponent` (ctor `FUN_146707920`, own table `0x148541ec8`).
const CACHE_MAGIC: i64 = 0xf0;

/// The cache field of the `MountComponent` (ctor `FUN_1438d6570`), and its interface at
/// `+0x118` (table `0x148239668`).
pub(super) const CACHE_MOUNT: i64 = 0x170;
pub(super) const MOUNT_INTERFACE: i64 = 0x118;

/// The cache field of the `PlayerComponent` (ctor `FUN_146711a30`), and its interface at `+0x98`
/// (table `0x148538298`).
const CACHE_PLAYER: i64 = 0x0;
const PLAYER_INTERFACE: i64 = 0x98;
/// Slot `0x58` of the interface: whether the client's own part of the component (`+0x80`) is
/// told of a heavy reaction (ctx `0xf10` `FUN_14488e990`). The server has no such part, so it is
/// false (Inferred: the part is the client's facet).
const PLAYER_CLIENT_PART: (i64, u64) = (0x58, 0x1_4684_df60);
/// Slot `0x68` of the interface: (interface, share): whether the bag's weight is above that
/// share of the encumbrance limit (ctx `0x1330` `FUN_144897990`).
const PLAYER_ENCUMBERED: (i64, u64) = (0x68, 0x1_4684_e520);
/// The share's float argument (xmm1).
const ENCUMBERED_SHARE: usize = 1;
/// Slot `0xd8` of the interface: when it is false, the player is logged off unless slot `0x48`
/// gives 2 (ctx `0x13d8` `FUN_144899900`, `ActionConditionIfPlayerIsLoggedOff`). The server
/// runs the script only for a player in the world, so it is true.
const PLAYER_LOGGED_ON: (i64, u64) = (0xd8, 0x1_4684_e510);
/// Slot `0x170` of the interface: the inventory is open (ctx `0x14d0` `FUN_144898f40`,
/// `ActionConditionIfIsLoadoutOpen`).
const PLAYER_LOADOUT_OPEN: (i64, u64) = (0x170, 0x1_4684_e270);
/// Its bytes of the open windows: the store (ctx `0x15d8` `FUN_14489cc80`), the mount choice
/// (ctx `0x1598` `FUN_1448992f0`), the transmog window (ctx `0x15e0` `FUN_14489a410`), the view
/// of the mount's attachments (ctx `0x15e8` `0x1448992d0`) and the armor dyeing (ctx `0x15f0`
/// `0x1448964c0`), in the order of the component's own names (`FUN_146713160`).
const PLAYER_IN_STORE: i64 = 0x27d;
const PLAYER_MOUNT_CHOICE: i64 = 0x27e;
const PLAYER_TRANSMOG: i64 = 0x280;
const PLAYER_MOUNT_ATTACHMENTS: i64 = 0x281;
const PLAYER_ARMOR_DYEING: i64 = 0x282;

/// `ReactionTrackingComponent` slot `0x108` (ctx `0xee0`, `FUN_144890c70`): closes the hit window:
/// the seen reactions of the live record are the reactions it has.
const HIT_WINDOW_CLOSES: (i64, u64) = (0x108, 0x1_467a_4e70);
/// Slot `0x108` of the `BuilderComponent`'s own table `0x14837cb40`: it ends the placement of a
/// structure (ctx `0xa90` `FUN_14488e9e0`, as a reaction starts).
const BUILDER_STOPS_PLACING: (i64, u64) = (0x108, 0x1_447c_8460);

/// The cache field of the `GatheringComponent` (ctor `FUN_1448f85a0`), and its byte that says
/// the item is valid for the gathering (ctx `0x1238` `FUN_144898ca0`,
/// `ActionConditionIsItemValidForGathering`).
pub(super) const CACHE_GATHERING: i64 = 0x88;
const GATHERING_ITEM_VALID: i64 = 0x98;
/// The animation tag of the action of the thing it gathers, a string (ctx `0x16c0`
/// `FUN_144893a40` gives the tag's CRC, 0 for none), and the type's CRC where it has no
/// gatherable (`FUN_1448ff1d0`; ctx `0xe50` `FUN_14489c650` looks the tool up by it).
const GATHERING_ACTION_TAG: i64 = 0x190;
const GATHERING_TYPE: i64 = 0xd4;
/// Its `Restriction` where it has no gatherable (`FUN_1448ff050`): the ctx's entry `0x1448`
/// (`FUN_14489e900`) asks by it whether the gather may go on.
const GATHERING_RESTRICTION: i64 = 0xe9;
/// The item it asks for where it has no gatherable, an item descriptor that `FUN_142519610`
/// copies: its numbers, two lists and a third, each with its end in the object, and a text. No
/// item, as the component's constructor leaves it (`FUN_1448f8c20`).
const GATHERING_ITEM: i64 = 0xf0;
const DESCRIPTOR_BYTES: std::ops::Range<i64> = 0x8..0xe;
const DESCRIPTOR_WORD: i64 = 0xe;
const DESCRIPTOR_NUMBERS: [(i64, u32); 4] = [(0x10, 0), (0x14, 1), (0x50, u32::MAX), (0x54, 0x33)];
/// Each list's first entry and the field of its end.
const DESCRIPTOR_LISTS: [(i64, i64); 3] = [(0x18, 0x30), (0x38, 0x48), (0x80, 0x98)];
const DESCRIPTOR_TEXT: i64 = 0x58;
/// The text's allocator, a name for the client's memory reports: the server gives none.
const DESCRIPTOR_ALLOCATOR: i64 = 0x78;

/// The cache field of the `ContainerComponent`, its interface (table `0x1483947b8`) and the
/// entry that says whether the bag has the item of a descriptor (`0x1448d7520`, which counts the
/// stacks with `FUN_1448d7340`). The script asks it only for a gather that needs a tool, and
/// such a gather asks for no item ([`GATHERING_ITEM`]), so no stack is it.
const CACHE_CONTAINER: i64 = 0xa8;
const CONTAINER_INTERFACE: i64 = 0x98;
const CONTAINER_HAS_ITEM: (i64, u64) = (0x68, 0x1_448d_7520);

/// The ALC interface's entry `0x58` (`FUN_14483d550`): the actor state the server sent, which
/// the ALC's client facet holds at `+0x430`, of the class of its own actor state at `+0xae0`
/// (its constructor `FUN_14482c2b0` builds both with `FUN_142a1e9c0`). The server's body is
/// that state, so it answers with the body of [`ALC_OWN_STATE_ENTRY`].
pub(super) const ALC_SERVER_STATE: u64 = 0x1_4483_d550;
/// The ALC interface's entry of its own actor state.
const ALC_OWN_STATE_ENTRY: i64 = 0x50;

/// The cache field of the `CooldownTimersComponent` (ctor `FUN_1466f4550`, own table
/// `0x148540418`; ctx `0x11c0` `FUN_144897120`). It holds one map of cooldown ends per ability
/// key (`cdmap1` to `cdmap3`, [`nw_messages::cooldowns`]).
const CACHE_COOLDOWNS: i64 = 0xf8;
/// Slot `0x128` of its table: (component, ability, ability of the end, end out, any weapon):
/// the end of the second ability's cooldown in the map of the first ability's key, and whether
/// there is one. The key is the ability's on the weapon in the hand (`FUN_146802d60`), or with
/// the last argument on any weapon (`FUN_146802b40`).
const COOLDOWN_END: (i64, u64) = (0x128, 0x1_467f_4d90);
/// Slot `0x140` of its table (`FUN_14676d670`): (component, ability, any weapon): a cooldown of
/// the map of the ability's key runs.
const COOLDOWN_KEY_RUNS: (i64, u64) = (0x140, 0x1_4676_d670);
/// The interface at its `+0x3b0` (table `0x148540850`; ctx `0x11d0` `FUN_144896f40`).
const CONSUMABLE_INTERFACE: i64 = 0x3b0;
/// Slot `0x48` of the interface: (interface, consumable): the seconds left of a consumable's
/// cooldown, a float; 0 with none.
const CONSUMABLE_LEFT: (i64, u64) = (0x48, 0x1_467f_4370);
/// The arguments of the cooldown calls.
const COOLDOWN_KEY_ABILITY: usize = 1;
const COOLDOWN_ABILITY: usize = 2;
const COOLDOWN_OUT: usize = 3;
const COOLDOWN_KEY_ANY_WEAPON: usize = 2;
/// The end of an ability no cooldown ran for: retail fills each key's map with every ability of
/// the cooldown table at this end (Observed: `general-other-01`, 98 abilities).
const NO_COOLDOWN_US: u64 = 1;
/// The microseconds of a second.
const US_PER_S: f64 = 1_000_000.0;

/// The raycast state of the spell's place of the newest ability (the client enum of
/// `ActionConditionSpellSpawnLocationState`, registered by `FUN_142c6aed0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum SpellPlace {
    /// The raycast found no place (`RaycastFailed`).
    Failed = -1,
    /// No raycast (`RaycastNone`).
    #[default]
    None = 0,
    /// The raycast runs (`RaycastPending`).
    Pending = 1,
    /// The raycast found the place (`RaycastPassed`).
    Passed = 2,
}

/// The server's vitals of a player that the script reads.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerVitals {
    /// The current health.
    pub health: f32,
    /// The most health.
    pub max_health: f32,
    /// Dead.
    pub dead: bool,
    /// On death's door.
    pub deaths_door: bool,
}

/// A hit the player takes in a frame, as the client's hit record holds it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerHit {
    /// The hits in a row, this one included ([`RECORD_BREAKOUT`]).
    pub breakout: f32,
    /// Its power level.
    pub power_level: i32,
    /// A block met it.
    pub blocked: bool,
    /// It took the blocker's last stamina.
    pub depleted_stamina: bool,
    /// It was deflected.
    pub deflected: bool,
    /// It plays no reaction.
    pub no_reaction: bool,
    /// It was critical.
    pub critical: bool,
    /// It came from a ranged attack.
    pub ranged: bool,
    /// Its damage row forces it to hit.
    pub forced: bool,
    /// The hit volume it struck (`Head`), any case.
    pub hit_volume: Option<String>,
    /// The side it came from: degrees clockwise of the character's facing, -180 to 180.
    pub angle_deg: f32,
    /// It does not push the player.
    pub no_push: bool,
    /// The way of the hit in the world, a unit vector.
    pub way: [f32; 3],
    /// How far it pushes the player, in metres: aside, along `way` and up.
    pub push_m: [f32; 3],
    /// How fast its push fades.
    pub push_decay: f32,
    /// The time of its reaction, in frames of 1/30 s.
    pub stun_frames: f32,
}

impl PlayerHit {
    /// Its byte of facts ([`RECORD_FLAGS`]), the network's `reactionFlags`.
    pub fn flags(&self) -> u8 {
        [
            (self.blocked, HIT_BLOCKED),
            (self.depleted_stamina, HIT_DEPLETED_STAMINA),
            (self.deflected, HIT_DEFLECTED),
            (self.no_reaction, HIT_NO_REACTION),
            (self.no_push, HIT_NO_PUSH),
            (self.critical, HIT_CRITICAL),
            (self.ranged, HIT_RANGED),
        ]
        .into_iter()
        .filter(|(fact, _)| *fact)
        .fold(0, |flags, (_, bit)| flags | bit)
    }
}

/// A value and its most.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Gauge {
    /// The value now.
    pub now: f32,
    /// The most it can be.
    pub most: f32,
}

/// Where a player stands for the interaction it starts, in the world.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InteractionPlace {
    /// The way it faces, a unit vector.
    pub way: [f32; 3],
    /// Where it stands, metres.
    pub stand: [f32; 3],
    /// Where the thing is, metres.
    pub thing: [f32; 3],
    /// The thing keeps the player at a distance.
    pub keeps_off: bool,
}

/// The windows a player's client has open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerWindows {
    /// The inventory.
    pub loadout: bool,
    /// The store.
    pub store: bool,
    /// The choice of a mount.
    pub mount_choice: bool,
    /// The transmog window.
    pub transmog: bool,
    /// The view of the mount's attachments.
    pub mount_attachments: bool,
    /// The armor dyeing.
    pub armor_dyeing: bool,
}

/// The road under a player.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RoadUnder {
    /// The share of road at its place, 0 to 1.
    pub share: f32,
    /// How far its feet are above or below the terrain, m.
    pub off_terrain_m: f32,
}

/// What a player's `StatMultiplierTableComponent` multiplies by, for the stats the script asks
/// for: 1 changes nothing. The client reads its own from message 1525
/// ([`nw_messages::stat_multipliers`]), so both must hold the same values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatMultipliers {
    /// A mana cost (`ManaCost`, stat `0x33`).
    pub mana_cost: f32,
    /// The speed of a walk (`MoveSpeedMod`, stat `0x34`).
    pub move_speed: f32,
    /// The speed of a sprint and a roll (`SprintSpeedMod`, stat `0x35`).
    pub sprint_speed: f32,
    /// The speed of a mount's dash on a road (`MountOnRoadDashSpeedMod`, stat `0x48`).
    pub on_road_dash: f32,
    /// The speed of a mount's dash off the roads (`MountOffRoadDashSpeedMod`, stat `0x49`).
    pub off_road_dash: f32,
}

impl Default for StatMultipliers {
    /// Each 1, as a player with no effects has them.
    fn default() -> Self {
        Self {
            mana_cost: 1.0,
            move_speed: 1.0,
            sprint_speed: 1.0,
            on_road_dash: 1.0,
            off_road_dash: 1.0,
        }
    }
}

/// The server's state of a player that the script reads from the player's components, but for
/// its hits ([`set_hit`]) and cooldowns ([`set_cooldowns`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    /// The vitals.
    pub vitals: PlayerVitals,
    /// The stamina.
    pub stamina: Gauge,
    /// The mana.
    pub mana: Gauge,
    /// What its stats multiply by.
    pub multipliers: StatMultipliers,
    /// The grit.
    pub grit: Gauge,
    /// The grit is on.
    pub grit_active: bool,
    /// The heart rune charge.
    pub charge: Gauge,
    /// The heart rune's charge drains ([`StepAction::ChargeOverTime`]).
    pub charge_over_time: bool,
    /// The value of each attribute, by its number.
    pub attributes: [u32; ATTRIBUTE_COUNT],
    /// It is in a group.
    pub in_group: bool,
    /// It rides a mount.
    pub riding: bool,
    /// The mount it rides or summons.
    pub mount: Option<RiddenMount>,
    /// The places ahead to step up, vault and mantle at.
    pub points: [Option<TraversalPoint>; TRAVERSAL_KINDS],
    /// Its settings, a bit for each (message 2515).
    pub settings: u32,
    /// It is in combat.
    pub in_combat: bool,
    /// A fast travel channels.
    pub fast_travel: bool,
    /// The stage of the performance it plays in (`MusicalPerformanceState`), 0 for none.
    pub performance_stage: u8,
    /// The lowercase CRC-32 of the grade of that performance's score, once it has one.
    pub performance_grade: Option<u32>,
    /// The paperdoll slot of the instrument it plays there.
    pub performance_instrument: Option<u32>,
    /// The fishing state its record counts for.
    pub fishing: FishingState,
    /// The emote it asks for and may play: the CRC of its id.
    pub emote_allowed: Option<u32>,
    /// It is stealthed.
    pub stealthed: bool,
    /// It is in the tutorial.
    pub in_tutorial: bool,
    /// The bag's weight as a share of the encumbrance limit; 0 with no limit.
    pub encumbrance: f32,
    /// The open windows.
    pub windows: PlayerWindows,
    /// Its item is valid for the thing it gathers.
    pub gathering_item_valid: bool,
    /// It moves to a target ([`StepAction::Homing`]).
    pub homing: bool,
    /// The combo points of the weapon in its hand, whole ones.
    pub combo_points: u32,
    /// The tag of the open crafting station's animation (`Blacksmithing_Craft`), if one is open.
    pub crafting_tag: Option<&'static str>,
    /// It has a crafting station open.
    pub at_station: bool,
    /// The lowercase CRC-32 of the animation tag of its gathering: the `GatheringFragment` of the
    /// thing's row once enough players gather it, else its `IdleFragment`.
    pub gathering_tag: Option<u32>,
    /// Where it stands for the interaction it starts, if the thing has a place to stand at.
    pub interaction: Option<InteractionPlace>,
    /// The road under it.
    pub road: RoadUnder,
}

impl Default for PlayerState {
    /// A player of no values and no effects, with no window open.
    fn default() -> Self {
        Self {
            vitals: PlayerVitals::default(),
            stamina: Gauge::default(),
            mana: Gauge::default(),
            multipliers: StatMultipliers::default(),
            grit: Gauge::default(),
            grit_active: false,
            charge: Gauge::default(),
            charge_over_time: false,
            attributes: [0; ATTRIBUTE_COUNT],
            in_group: false,
            riding: false,
            mount: None,
            points: [None; TRAVERSAL_KINDS],
            settings: 0,
            in_combat: false,
            fast_travel: false,
            performance_stage: 0,
            performance_grade: None,
            performance_instrument: None,
            fishing: FishingState::FishingUnequipped,
            emote_allowed: None,
            stealthed: false,
            in_tutorial: false,
            encumbrance: 0.0,
            windows: PlayerWindows::default(),
            gathering_item_valid: false,
            homing: false,
            combo_points: 0,
            crafting_tag: None,
            at_station: false,
            gathering_tag: None,
            interaction: None,
            road: RoadUnder::default(),
        }
    }
}

/// An ability on a key of a weapon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappedAbility {
    /// The lowercase CRC-32 of its id.
    pub ability: u32,
    /// Its key: 0, 1 or 2.
    pub key: usize,
    /// It is on the weapon in the hand.
    pub in_hand: bool,
}

/// The end of a cooldown an ability started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilityEnd {
    /// The lowercase CRC-32 of the ability's id.
    pub ability: u32,
    /// The key (0, 1 or 2) of the press that started it.
    pub key: usize,
    /// When it ends, µs of the body's clock ([`super::PlayerBody`]); `u64::MAX`: no end.
    pub end_us: u64,
}

/// A player's cooldowns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerCooldowns {
    /// The body's clock now, µs.
    pub now_us: u64,
    /// The abilities on the keys of its weapons.
    pub mapped: Vec<MappedAbility>,
    /// The cooldowns that were started.
    pub started: Vec<AbilityEnd>,
    /// The abilities that have a free use left, which pays a cooldown.
    pub free_uses: Vec<u32>,
    /// How many free uses of each ability are taken, by its CRC.
    pub free_uses_taken: BTreeMap<u32, u32>,
    /// The end of each consumable's cooldown, µs of the body's clock, by the consumable's CRC.
    pub consumables: BTreeMap<u32, u64>,
}

impl PlayerCooldowns {
    /// The key of `ability`: on the weapon in the hand first, then with `any_weapon` on
    /// another.
    fn key_of(&self, ability: u32, any_weapon: bool) -> Option<usize> {
        let on = |in_hand| {
            self.mapped
                .iter()
                .find(|mapped| mapped.ability == ability && mapped.in_hand == in_hand)
                .map(|mapped| mapped.key)
        };
        on(true).or_else(|| on(false).filter(|_| any_weapon))
    }

    /// The end of the cooldown of `ability` in the map of `key`, where `table` holds the
    /// abilities of the cooldown table; `None` for an ability the map does not hold.
    fn end_of(&self, ability: u32, key: usize, table: &BTreeMap<u32, f32>) -> Option<u64> {
        self.started
            .iter()
            .find(|started| started.ability == ability && started.key == key)
            .map(|started| started.end_us)
            .or_else(|| table.contains_key(&ability).then_some(NO_COOLDOWN_US))
    }

    /// Whether a cooldown of the map of `key` runs.
    fn key_runs(&self, key: usize) -> bool {
        self.started
            .iter()
            .any(|started| started.key == key && started.end_us > self.now_us)
    }
}

/// The rows of the client's tables that the components look up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComponentTables {
    /// The mana of each cost (`ManaCosts_Player`), by the lowercase CRC-32 of its id.
    pub mana_costs: BTreeMap<u32, f32>,
    /// The stamina of each cost (`StaminaData`), by the lowercase CRC-32 of its id.
    pub stamina_costs: BTreeMap<u32, f32>,
    /// The seconds of each ability's cooldown (`Cooldowns_Player`), by the lowercase CRC-32 of
    /// its id.
    pub cooldowns_s: BTreeMap<u32, f32>,
    /// The game modes, by lower-case id, whose row bars the mounts: `AllowMounts` is not set
    /// (`FUN_145bf78e0`).
    pub modes_without_mounts: BTreeSet<String>,
    /// The rider's sequences of each mount type.
    pub rider_sequences: RiderSequences,
    /// The CRC-32 of each emote's `FragmentName`, by the lowercase CRC-32 of its id.
    pub emote_fragments: BTreeMap<u32, u32>,
    /// The CRC-32 of each interaction animation's `PlayerMannequinFragmentStartInteraction`, by
    /// the lowercase CRC-32 of its id.
    pub interaction_fragments: BTreeMap<u32, u32>,
    /// The `CastDistance` of each spell in metres, by the lowercase CRC-32 of its id. A spell
    /// that scales with its caster has none here: the script asks for none of them.
    pub cast_distances_m: BTreeMap<u32, f32>,
    /// The abilities whose row has `SupportsSmartcast`, by the lowercase CRC-32 of their id.
    pub smartcast_abilities: BTreeSet<u32>,
    /// The status effects the client puts on and ends itself (`IsClientPredicted`), by the
    /// lowercase CRC-32 of their id.
    pub predicted_effects: BTreeMap<u32, PredictedEffect>,
}

/// A status effect the client puts on itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PredictedEffect {
    /// The lowercase CRC-32 of each of its categories.
    pub categories: Vec<u32>,
    /// `StackMax`.
    pub most_stacks: u8,
    /// `JumpModType` and `JumpModScalar`.
    pub jump: Option<JumpModifier>,
}

impl ComponentTables {
    /// The rows of the game tables `tables`: every `ManaData`, `StaminaData` and `CooldownData`
    /// row.
    #[must_use]
    pub fn from_tables(tables: &Tables) -> Self {
        // Costs and times of some tens.
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        Self {
            mana_costs: tables
                .mana_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (lowercase_crc32(&row.cost_id), row.mana_cost as f32))
                .collect(),
            stamina_costs: tables
                .stamina_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (lowercase_crc32(&row.cost_id), row.stamina_cost as f32))
                .collect(),
            cooldowns_s: tables
                .cooldown_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (lowercase_crc32(&row.ability_id), row.time as f32))
                .collect(),
            modes_without_mounts: tables
                .game_mode_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.allow_mounts != Some(true))
                .map(|row| row.game_mode_id.to_lowercase())
                .collect(),
            rider_sequences: RiderSequences::from_rows(
                tables.mount_type_data.iter().flat_map(|table| &table.rows),
            ),
            emote_fragments: tables
                .emote_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (&row.unique_tag_id, &row.fragment_name))
                .map(|(id, fragment)| (lowercase_crc32(id), lowercase_crc32(fragment)))
                .collect(),
            interaction_fragments: tables
                .interaction_animation_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    let fragment = &row.player_mannequin_fragment_start_interaction;
                    (&row.interaction_animation_id, fragment)
                })
                .filter(|(_, fragment)| !fragment.is_empty())
                .map(|(id, fragment)| (lowercase_crc32(id), lowercase_crc32(fragment)))
                .collect(),
            cast_distances_m: tables
                .spell_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| {
                    row.scale_with_dynamic_scale != Some(true)
                        && row.scale_with_character_bounding_box != Some(true)
                })
                .map(|row| {
                    let distance_m = row.cast_distance.unwrap_or_default() as f32;
                    (lowercase_crc32(&row.spell_id), distance_m)
                })
                .collect(),
            smartcast_abilities: tables
                .ability_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.supports_smartcast == Some(true))
                .map(|row| lowercase_crc32(&row.ability_id))
                .collect(),
            predicted_effects: StatusEffectRules::from_tables(tables)
                .client_predicted()
                .map(|rule| {
                    let categories = rule.categories.iter();
                    let effect = PredictedEffect {
                        categories: categories.map(|name| lowercase_crc32(name)).collect(),
                        most_stacks: rule.stack_max,
                        jump: rule.jump,
                    };
                    (rule.crc, effect)
                })
                .collect(),
        }
    }
}

/// The server's values of a player's components that the script calls for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Components {
    /// The state ([`set_state`]).
    pub(super) state: PlayerState,
    /// The raycast state of the newest spell ([`super::spells`]).
    pub(super) spell_place: SpellPlace,
    /// How the ray of the shown spell went, as the script set it.
    pub(super) shown_ray: u32,
    /// The rows of its mount.
    pub(super) mount_rows: MountRows,
    /// The cooldowns ([`set_cooldowns`]).
    cooldowns: PlayerCooldowns,
    /// The table rows ([`set_tables`]).
    pub(super) tables: Arc<ComponentTables>,
    /// What the steps asked of the server ([`super::steps::take_steps`]).
    steps: Vec<StepEvent>,
}

/// The part of [`Components`] that lasts from record to record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct KeptComponents {
    spell_place: SpellPlace,
    shown_ray: u32,
    mount_rows: MountRows,
}

impl Components {
    /// What lasts from record to record.
    pub(super) fn kept(&self) -> KeptComponents {
        KeptComponents {
            spell_place: self.spell_place,
            shown_ray: self.shown_ray,
            mount_rows: self.mount_rows.clone(),
        }
    }

    /// Goes on with `kept`.
    pub(super) fn keep(&mut self, kept: KeptComponents) {
        self.spell_place = kept.spell_place;
        self.shown_ray = kept.shown_ray;
        self.mount_rows = kept.mount_rows;
    }
}

/// The components of a player the server writes its values to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentObjects {
    /// The `ReactionTrackingComponent`.
    reactions: Address,
    /// The `GritComponent`.
    grit: Address,
    /// The `PlayerComponent`.
    player: Address,
    /// The `GatheringComponent`.
    gathering: Address,
    /// The `InteractorComponent`.
    interactor: Address,
    /// The parts [`facets`] fills.
    facets: FacetObjects,
}

/// The slots of a function table the server answers, with the client's method of each.
type Methods = &'static [(i64, u64)];

/// Each component interface the script calls: the component's cache field, the interface's
/// field in the component (0 for the component's own table) and its slots.
const INTERFACES: &[(i64, i64, Methods)] = &[
    (
        CACHE_VITALS,
        VITALS_INTERFACE,
        &[
            VITALS_HEALTH,
            VITALS_MAX_HEALTH,
            VITALS_DEAD,
            VITALS_DEATHS_DOOR,
        ],
    ),
    (
        CACHE_STAMINA,
        STAMINA_INTERFACE,
        &[STAMINA_NOW, STAMINA_MOST],
    ),
    (CACHE_STAMINA, 0, &[super::extras::BLOCK_REGEN_RATE]),
    (CACHE_MANA, 0, &[MANA_COST]),
    (CACHE_MANA, MANA_INTERFACE, &[MANA_NOW, MANA_MOST]),
    (CACHE_GRIT, 0, &[GRIT_NOW, GRIT_MOST]),
    (
        CACHE_CHARGE,
        0,
        &[CHARGE_ADD, CHARGE_OVER_TIME, CHARGE_RUNS],
    ),
    (CACHE_CHARGE, CHARGE_INTERFACE, &[CHARGE_NOW, CHARGE_MOST]),
    (CACHE_HOMING, 0, &[HOMING_RUNS]),
    (CACHE_POINTS, POINTS_INTERFACE, &[POINTS_ADD, POINTS_NOW]),
    (CACHE_CONTAINER, CONTAINER_INTERFACE, &[CONTAINER_HAS_ITEM]),
    (CACHE_MAGIC, 0, super::spells::METHODS),
    (CACHE_MOUNT, MOUNT_INTERFACE, mounts::METHODS),
    (facets::CACHE_BUILDER, 0, &[BUILDER_STOPS_PLACING]),
    (CACHE_REACTION_TRACKING, 0, &[HIT_WINDOW_CLOSES]),
    (
        CACHE_PLAYER,
        PLAYER_INTERFACE,
        &[
            PLAYER_CLIENT_PART,
            PLAYER_ENCUMBERED,
            PLAYER_LOGGED_ON,
            PLAYER_LOADOUT_OPEN,
            facets::IN_TUTORIAL,
        ],
    ),
    (CACHE_COOLDOWNS, 0, &[COOLDOWN_END, COOLDOWN_KEY_RUNS]),
    (CACHE_COOLDOWNS, CONSUMABLE_INTERFACE, &[CONSUMABLE_LEFT]),
    (
        facets::CACHE_SETTINGS,
        facets::SETTINGS_INTERFACE,
        &[facets::SETTING_INDEX, facets::SETTING_ON],
    ),
    (
        facets::CACHE_EMOTES,
        facets::EMOTES_INTERFACE,
        &[facets::EMOTE_ALLOWED],
    ),
    (
        facets::CACHE_STEALTH,
        facets::STEALTH_INTERFACE,
        &[facets::STEALTHED],
    ),
];

/// Fills the components of the ALC's component cache `cache` (the cache's values, one per
/// pointer field) with no hit and no interaction, and gives each component interface the
/// script calls a table of its own.
///
/// # Errors
///
/// Returns [`MachineError`] when the cache has no such component.
pub(super) fn make(
    host: &mut PlayerHost,
    cache: &[Value],
) -> Result<ComponentObjects, MachineError> {
    let component = |field: i64| {
        let index =
            usize::try_from(field / POINTER_BYTES).map_err(|_| MachineError::Offset(field))?;
        cache
            .get(index)
            .ok_or(MachineError::Offset(field))?
            .address()
    };
    for (cached, interface, methods) in INTERFACES {
        make_table(host, component(*cached)?.at(*interface), methods)?;
    }
    let objects = ComponentObjects {
        reactions: component(CACHE_REACTION_TRACKING)?,
        grit: component(CACHE_GRIT)?,
        player: component(CACHE_PLAYER)?,
        gathering: component(CACHE_GATHERING)?,
        interactor: component(CACHE_INTERACTOR)?,
        facets: facets::make(host, component)?,
    };
    // The script bars the interactions and lets them go on (ctx `0xa78`; the ctx's entry `0x1248`
    // reads it back): free at the start (Inferred).
    write_flag(host, component(CACHE_INTERACTOR)?.at(INTERACTOR_FREE), true)?;
    set_hit(host, &objects, Some(&PlayerHit::default()))?;
    set_gathering(host, &objects, GatheringWork::default())?;
    make_no_item(host, objects.gathering.at(GATHERING_ITEM))?;
    set_state(host, &objects, PlayerState::default())?;
    Ok(objects)
}

/// Fills the item descriptor at `at` with no item.
fn make_no_item(host: &mut PlayerHost, at: Address) -> Result<(), MachineError> {
    for byte in DESCRIPTOR_BYTES {
        host.fill(at.at(byte), BYTE, Value::Bits(0))?;
    }
    host.fill(at.at(DESCRIPTOR_WORD), WORD, Value::Bits(0))?;
    for (field, number) in DESCRIPTOR_NUMBERS {
        host.fill(at.at(field), DWORD, Value::Bits(u128::from(number)))?;
    }
    for (first, end) in DESCRIPTOR_LISTS {
        host.fill(at.at(end), QWORD, Value::Address(at.at(first)))?;
    }
    host.fill(at.at(DESCRIPTOR_ALLOCATOR), QWORD, Value::Bits(0))?;
    super::items::fill_string(host, at.at(DESCRIPTOR_TEXT), "")
}

/// Gives the interface at `at` a table of the methods `methods`.
pub(super) fn make_table(
    host: &mut PlayerHost,
    at: Address,
    methods: &[(i64, u64)],
) -> Result<(), MachineError> {
    let table = host.object();
    for (slot, method) in methods {
        host.fill(table.at(*slot), QWORD, Value::Code(Code::Function(*method)))?;
    }
    host.fill(at, QWORD, Value::Address(table))
}

/// Sets the table rows the components look up.
pub fn set_tables(host: &mut PlayerHost, tables: Arc<ComponentTables>) {
    host.components.tables = tables;
}

/// Sets the cooldowns the script reads.
pub fn set_cooldowns(host: &mut PlayerHost, cooldowns: PlayerCooldowns) {
    host.components.cooldowns = cooldowns;
}

/// How many free uses of the ability `ability` are taken.
pub(super) fn free_uses_taken(host: &PlayerHost, ability: u32) -> u32 {
    let taken = &host.components.cooldowns.free_uses_taken;
    taken.get(&ability).copied().unwrap_or_default()
}

/// Whether the ability `ability` has a free use left.
pub(super) fn has_free_use(host: &PlayerHost, ability: u32) -> bool {
    host.components.cooldowns.free_uses.contains(&ability)
}

/// The seconds of the cooldown of `ability` on the key of `key_ability`; `None` when the key's
/// ability is on no key ([`COOLDOWN_KEY_ANY_WEAPON`]) or the table has no such row.
pub(super) fn cooldown_length(
    host: &PlayerHost,
    key_ability: u32,
    ability: u32,
    any_weapon: bool,
) -> Option<f32> {
    let Components {
        cooldowns, tables, ..
    } = &host.components;
    cooldowns.key_of(key_ability, any_weapon)?;
    tables.cooldowns_s.get(&ability).copied()
}

/// Lets the cooldown of an ability run to `end_us` in the map of its key (`None`: it is ready),
/// for the rest of the record; the server sets the next record's ([`set_cooldowns`]). The call
/// names the key's ability, the ability and whether any weapon counts. Whether the ability is
/// on a key.
pub(super) fn start_cooldown(
    host: &mut PlayerHost,
    (key_ability, ability, any_weapon): (u32, u32, bool),
    end_us: Option<u64>,
) -> bool {
    let cooldowns = &mut host.components.cooldowns;
    let Some(key) = cooldowns.key_of(key_ability, any_weapon) else {
        return false;
    };
    cooldowns
        .started
        .retain(|started| (started.ability, started.key) != (ability, key));
    cooldowns.started.extend(end_us.map(|end_us| AbilityEnd {
        ability,
        key,
        end_us,
    }));
    true
}

/// Sets the state the script reads.
///
/// # Errors
///
/// Returns [`MachineError`] when a component cannot be written.
pub fn set_state(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
    state: PlayerState,
) -> Result<(), MachineError> {
    host.components.state = state;
    for (at, flag) in [
        (objects.grit.at(GRIT_ACTIVE), state.grit_active),
        (objects.player.at(PLAYER_IN_STORE), state.windows.store),
        (
            objects.player.at(PLAYER_MOUNT_CHOICE),
            state.windows.mount_choice,
        ),
        (objects.player.at(PLAYER_TRANSMOG), state.windows.transmog),
        (
            objects.player.at(PLAYER_MOUNT_ATTACHMENTS),
            state.windows.mount_attachments,
        ),
        (
            objects.player.at(PLAYER_ARMOR_DYEING),
            state.windows.armor_dyeing,
        ),
        (
            objects.gathering.at(GATHERING_ITEM_VALID),
            state.gathering_item_valid,
        ),
    ] {
        write_flag(host, at, flag)?;
    }
    let place = state.interaction.unwrap_or_default();
    for (at, vector) in [
        (INTERACTION_WAY, place.way),
        (INTERACTION_STAND, place.stand),
        (INTERACTION_THING, place.thing),
    ] {
        fill_vector(host, objects.interactor.at(at), vector)?;
    }
    for (at, flag) in [
        (INTERACTION_SET, state.interaction.is_some()),
        (INTERACTION_KEEPS_OFF, place.keeps_off),
    ] {
        write_flag(host, objects.interactor.at(at), flag)?;
    }
    mounts::set(host, state.mount.as_ref())?;
    facets::set(host, objects.facets)
}

/// The work of the thing the player gathers; the default is none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatheringWork {
    /// The animation tag of its `GatheringAction`
    /// ([`nw_content::gathering::Gatherable::action_tag`]).
    pub action_tag: &'static str,
    /// The CRC-32 of its lowercase `GatheringType`, 0 for none.
    pub kind: u32,
    /// Its `Restriction` ([`nw_content::gathering::Gatherables::restriction`]).
    pub restriction: u8,
}

/// Sets the work of the thing the player gathers. Observed: the client's start of a gathering
/// (`FUN_144901500`) writes the tag of the row's action (`FUN_14336eda0`) and the row's type
/// (`FUN_14336ee90`).
///
/// # Errors
///
/// Returns [`MachineError`] when the component cannot be written.
pub fn set_gathering(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
    work: GatheringWork,
) -> Result<(), MachineError> {
    super::items::fill_string(
        host,
        objects.gathering.at(GATHERING_ACTION_TAG),
        work.action_tag,
    )?;
    let id = Value::Bits(u128::from(work.kind));
    host.fill(objects.gathering.at(GATHERING_TYPE), DWORD, id)?;
    let restriction = Value::Bits(u128::from(work.restriction));
    host.fill(
        objects.gathering.at(GATHERING_RESTRICTION),
        BYTE,
        restriction,
    )
}

/// Sets the hit the player takes in the next update; `None` for none. The client puts a hit
/// live for one Mannequin update and takes it at that update's end, so the server sets it
/// before each update (research repository `notes/findings/2026-12-03-cage-engine.md` 6.15).
///
/// # Errors
///
/// Returns [`MachineError`] when the record cannot be written.
pub fn set_hit(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
    hit: Option<&PlayerHit>,
) -> Result<(), MachineError> {
    write_hit(host, objects.reactions.at(REACTION_LIVE_RECORD), hit)
}

/// Whether the last hit left a count of hits in a row.
pub(super) fn counts_hits(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &ComponentObjects,
) -> Result<bool, MachineError> {
    let count = objects
        .reactions
        .at(REACTION_LIVE_RECORD)
        .at(RECORD_BREAKOUT);
    Ok(machine.read(count, DWORD)?.float()? > 0.0)
}

/// Ends the count of hits in a row, as the client does at the end of the first update in which its
/// script no longer keeps the hit (`0x146917860`).
pub(super) fn forget_hits(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
) -> Result<(), MachineError> {
    let count = objects
        .reactions
        .at(REACTION_LIVE_RECORD)
        .at(RECORD_BREAKOUT);
    host.fill(count, DWORD, Value::of_float(0.0))
}

/// Writes `hit` to the hit record `record`, which opens its window; with no hit, closes the
/// window and keeps the last hit's facts, as the client's end of a frame does (`0x146917860`),
/// for a reaction reads them while it plays.
fn write_hit(
    host: &mut PlayerHost,
    record: Address,
    hit: Option<&PlayerHit>,
) -> Result<(), MachineError> {
    let dword = |value: u32| Value::Bits(u128::from(value));
    let hits = u32::from(hit.is_some());
    host.fill(record.at(RECORD_SEEN), DWORD, dword(0))?;
    host.fill(record.at(RECORD_HITS), DWORD, dword(hits))?;
    let Some(shown) = hit else {
        return Ok(());
    };
    let volume = shown.hit_volume.as_deref().map_or(0, lowercase_crc32);
    let (push_m, push_decay) = if shown.no_push {
        ([0.0; 3], 0.0)
    } else {
        (shown.push_m, shown.push_decay)
    };
    fill_vector(host, record.at(RECORD_WAY), shown.way)?;
    fill_vector(host, record.at(RECORD_IMPACT), shown.push_m)?;
    fill_vector(host, record.at(RECORD_PUSH), push_m)?;
    for (at, value) in [
        (RECORD_PUSH_DECAY, push_decay),
        (RECORD_STUN, shown.stun_frames),
        (RECORD_BREAKOUT, shown.breakout),
    ] {
        host.fill(record.at(at), DWORD, Value::of_float(value))?;
    }
    host.fill(
        record.at(RECORD_FLAGS),
        BYTE,
        Value::Bits(u128::from(shown.flags())),
    )?;
    host.fill(
        record.at(RECORD_ANGLE),
        DWORD,
        Value::of_float(shown.angle_deg.to_radians()),
    )?;
    host.fill(record.at(RECORD_HIT_VOLUME), DWORD, dword(volume))?;
    host.fill(
        record.at(RECORD_POWER_LEVEL),
        DWORD,
        dword(shown.power_level.cast_unsigned()),
    )?;
    write_flag(host, record.at(RECORD_FORCED), shown.forced)
}

/// Writes `vector` at `at`, with a 0 after it.
fn fill_vector(
    host: &mut PlayerHost,
    at: Address,
    [x, y, z]: [f32; 3],
) -> Result<(), MachineError> {
    for (axis_at, axis) in (0..).step_by(FLOAT_BYTES).zip([x, y, z, 0.0]) {
        host.fill(at.at(axis_at), DWORD, Value::of_float(axis))?;
    }
    Ok(())
}

/// Writes the byte `flag` at `at`.
pub(super) fn write_flag(
    host: &mut PlayerHost,
    at: Address,
    flag: bool,
) -> Result<(), MachineError> {
    host.fill(at, BYTE, Value::Bits(u128::from(flag)))
}

/// The answer to a call of a method [`make`] put in a table, or of a function that reads a
/// component; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(method)) = target else {
        return None;
    };
    let state = &machine.host.components.state;
    let returned = match method {
        _ if method == VITALS_HEALTH.1 => float(state.vitals.health),
        _ if method == VITALS_MAX_HEALTH.1 => float(state.vitals.max_health),
        _ if method == VITALS_DEAD.1 => flag(state.vitals.dead),
        _ if method == VITALS_DEATHS_DOOR.1 => flag(state.vitals.deaths_door),
        _ if method == STAMINA_NOW.1 => float(state.stamina.now),
        _ if method == STAMINA_MOST.1 => float(state.stamina.most),
        _ if method == MANA_NOW.1 => float(state.mana.now),
        _ if method == MANA_MOST.1 => float(state.mana.most),
        _ if method == MANA_COST.1 => return Some(mana_cost(machine, arguments)),
        STAT_MULTIPLIER => return Some(stat_multiplier(machine, arguments)),
        SPEED_MULTIPLIER => return Some(speed_multiplier(machine, arguments)),
        ON_ROAD => return Some(on_road(state.road, arguments)),
        COMBAT_STATUS => return Some(combat_status(state.in_combat, arguments)),
        _ if method == HIT_WINDOW_CLOSES.1 => return Some(close_hit_window(machine, arguments)),
        // The server's script has no placement ([`super::player`]'s `BUILDER_PLACING`).
        _ if method == BUILDER_STOPS_PLACING.1 => Returned::integer(Value::Bits(0)),
        _ if method == GRIT_NOW.1 => float(state.grit.now),
        _ if method == GRIT_MOST.1 => float(state.grit.most),
        _ if method == CHARGE_NOW.1 => float(state.charge.now),
        _ if method == CHARGE_MOST.1 => float(state.charge.most),
        _ if method == HOMING_RUNS.1 => flag(state.homing),
        _ if method == CONTAINER_HAS_ITEM.1 => flag(false),
        _ if method == CHARGE_ADD.1 => {
            return Some(
                arguments.floats[CHARGE_ADDED]
                    .float()
                    .map(|added| super::extras::tell(machine, StepAction::AddCharge(added))),
            );
        }
        _ if method == CHARGE_RUNS.1 => flag(state.charge_over_time),
        _ if method == CHARGE_OVER_TIME.1 => {
            return Some(charge_over_time(machine, arguments));
        }
        _ if method == POINTS_NOW.1 => {
            Returned::integer(Value::Bits(u128::from(state.combo_points)))
        }
        _ if method == POINTS_ADD.1 => return Some(add_points(machine, arguments)),
        _ if method == PLAYER_ENCUMBERED.1 => {
            return Some(
                arguments.floats[ENCUMBERED_SHARE]
                    .float()
                    .map(|share| flag(share >= 0.0 && state.encumbrance > share)),
            );
        }
        _ if method == PLAYER_CLIENT_PART.1 => flag(false),
        _ if method == PLAYER_LOGGED_ON.1 => flag(true),
        _ if method == PLAYER_LOADOUT_OPEN.1 => flag(state.windows.loadout),
        ALC_SERVER_STATE => return Some(own_state(machine, arguments)),
        _ if method == COOLDOWN_END.1 => return Some(cooldown_end(machine, arguments)),
        _ if method == COOLDOWN_KEY_RUNS.1 => return Some(cooldown_key_runs(machine, arguments)),
        _ if method == CONSUMABLE_LEFT.1 => return Some(consumable_left(machine, arguments)),
        _ => {
            return mounts::answer(machine, method, arguments)
                .or_else(|| facets::answer(machine, method, arguments))
                .or_else(|| super::spells::answer(machine, method, arguments))
                .or_else(|| super::steps::answer(machine, method, arguments));
        }
    };
    Some(Ok(returned))
}

/// The list of what the steps asked of the server.
pub(super) fn steps(host: &mut PlayerHost) -> &mut Vec<StepEvent> {
    &mut host.components.steps
}

/// Answers [`ALC_SERVER_STATE`].
fn own_state(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let table = machine
        .read(arguments.integers[0].memory()?, QWORD)?
        .address()?;
    let slot = ALC_OWN_STATE_ENTRY;
    machine.call(Target::Slot { table, slot }, arguments)
}

/// Answers [`HIT_WINDOW_CLOSES`].
fn close_hit_window(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let record = arguments.integers[0].memory()?.at(REACTION_LIVE_RECORD);
    let hits = machine.read(record.at(RECORD_HITS), DWORD)?;
    machine.write(record.at(RECORD_SEEN), DWORD, hits)?;
    Ok(Returned::integer(hits))
}

/// Answers [`CHARGE_OVER_TIME`].
fn charge_over_time(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let action = StepAction::ChargeOverTime {
        share_per_s: arguments.floats[CHARGE_SHARE_PER_S].float()?,
        regained_share: arguments.floats[CHARGE_REGAINED_SHARE].float()?,
    };
    Ok(super::extras::tell(machine, action))
}

/// Answers [`POINTS_ADD`].
fn add_points(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let action = StepAction::AddComboPoints {
        points: arguments.floats[POINTS_ADDED].float()?,
        restarts: is_set(arguments.integers[POINTS_RESTART])?,
    };
    Ok(super::extras::tell(machine, action))
}

/// Answers [`MANA_COST`].
fn mana_cost(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let id = machine.read(arguments.integers[1].memory()?, DWORD)?;
    let costs = &machine.host.components.tables.mana_costs;
    let cost = costs.get(&crc(id)?).copied();
    if let Some(cost) = cost {
        let out = arguments.integers[MANA_COST_OUT].memory()?;
        machine.write(out, DWORD, Value::of_float(cost))?;
    }
    Ok(flag(cost.is_some()))
}

/// Answers [`STAT_MULTIPLIER`] for the mana cost.
fn stat_multiplier(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let stat = machine.read(arguments.integers[STAT_ARGUMENT].memory()?, BYTE)?;
    if stat.bits()? != STAT_MANA_COST {
        return Err(MachineError::NoCall(Target::Code(Code::Function(
            STAT_MULTIPLIER,
        ))));
    }
    let scale = Value::of_float(machine.host.components.state.multipliers.mana_cost);
    machine.write(arguments.integers[0].memory()?, DWORD, scale)?;
    Ok(flag(true))
}

/// Answers [`SPEED_MULTIPLIER`]. A mount that dashes asks for the stat of its surface; on a
/// surface with none the record keeps its multiple.
fn speed_multiplier(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let stat = machine.read(arguments.integers[SPEED_STAT_ARGUMENT].memory()?, BYTE)?;
    let PlayerState {
        multipliers, mount, ..
    } = machine.host.components.state;
    let mounted = is_set(stacked(arguments, SPEED_MOUNTED_ON_STACK)?.part(0, BYTE)?)?;
    let dash = mount
        .and_then(|mount| mount.now)
        .filter(|now| mounted && now.dashing);
    let scale = match (dash, stat.bits()?) {
        (Some(now), _) => match now.surface {
            MountSurface::OnRoad => Some(multipliers.on_road_dash),
            MountSurface::OffRoad => Some(multipliers.off_road_dash),
            MountSurface::InVeryShallowWater
            | MountSurface::InShallowWater
            | MountSurface::InDeepWater => None,
        },
        (None, STAT_MOVE_SPEED) => Some(multipliers.move_speed),
        (None, STAT_SPRINT_SPEED) => Some(multipliers.sprint_speed),
        (None, STAT_END) => Some(1.0),
        (None, _) => {
            return Err(MachineError::NoCall(Target::Code(Code::Function(
                SPEED_MULTIPLIER,
            ))));
        }
    };
    let record = input_record(machine, arguments)?;
    if let Some(scale) = scale {
        let least = arguments.floats[SPEED_LEAST_ARGUMENT].float()?.min(1.0);
        let most = stacked(arguments, SPEED_MOST_ON_STACK)?
            .part(0, DWORD)?
            .float()?
            .max(1.0);
        let scale = Value::of_float(scale.clamp(least, most));
        machine.write(record.at(RECORD_SPEED_SCALE), DWORD, scale)?;
    }
    let on = is_set(arguments.integers[SPEED_FLAG_ARGUMENT])?;
    write_flag(&mut machine.host, record.at(RECORD_SPEED_FLAG), on)?;
    Ok(Returned::integer(Value::Bits(0)))
}

/// Answers [`COMBAT_STATUS`] for a player that is `in_combat`. The sim keeps no combat with
/// players apart, so the script never hears of one.
fn combat_status(in_combat: bool, arguments: &Arguments) -> Result<Returned, MachineError> {
    let asked = |index: usize| Ok(arguments.integers[index].bits()? & u128::from(u8::MAX) != 0);
    Ok(flag(
        asked(COMBAT_ASKED)? == in_combat && !asked(COMBAT_WITH_PLAYER_ASKED)?,
    ))
}

/// Answers [`ON_ROAD`] with the road `road`: no road for a player farther from the terrain than
/// the asked height.
fn on_road(road: RoadUnder, arguments: &Arguments) -> Result<Returned, MachineError> {
    let asked = arguments.floats[ROAD_ASKED].float()?;
    let near = road.off_terrain_m <= arguments.floats[ROAD_HEIGHT].float()?;
    let share = if near { road.share } else { 0.0 };
    Ok(flag(match arguments.integers[ROAD_TEST].bits()? {
        0 => (share - asked).abs() <= f32::EPSILON,
        1 => share < asked - f32::EPSILON,
        2 => share < asked + f32::EPSILON,
        3 => asked + f32::EPSILON < share,
        4 => asked - f32::EPSILON < share,
        _ => false,
    }))
}

/// Answers [`COOLDOWN_END`].
fn cooldown_end(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let any_weapon = arguments.stack.first().copied().unwrap_or(Value::Bits(0));
    let Components {
        cooldowns, tables, ..
    } = &machine.host.components;
    let ability = crc(arguments.integers[COOLDOWN_ABILITY])?;
    let end_us = cooldowns
        .key_of(
            crc(arguments.integers[COOLDOWN_KEY_ABILITY])?,
            is_set(any_weapon)?,
        )
        .and_then(|key| cooldowns.end_of(ability, key, &tables.cooldowns_s));
    if let Some(end_us) = end_us {
        let out = arguments.integers[COOLDOWN_OUT].memory()?;
        machine.write(out, QWORD, Value::Bits(u128::from(end_us)))?;
    }
    Ok(flag(end_us.is_some()))
}

/// Answers [`COOLDOWN_KEY_RUNS`].
fn cooldown_key_runs(
    machine: &Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let cooldowns = &machine.host.components.cooldowns;
    let key = cooldowns.key_of(
        crc(arguments.integers[COOLDOWN_KEY_ABILITY])?,
        is_set(arguments.integers[COOLDOWN_KEY_ANY_WEAPON])?,
    );
    Ok(flag(key.is_some_and(|key| cooldowns.key_runs(key))))
}

/// Answers [`CONSUMABLE_LEFT`].
fn consumable_left(
    machine: &Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let consumable = crc(arguments.integers[1])?;
    Ok(float(consumable_left_s(&machine.host, consumable)))
}

/// The seconds the cooldown of the consumable of the CRC has left.
pub(super) fn consumable_left_s(host: &PlayerHost, consumable: u32) -> f32 {
    let cooldowns = &host.components.cooldowns;
    let end_us = cooldowns.consumables.get(&consumable);
    let left_us = end_us.map_or(0, |end_us| end_us.saturating_sub(cooldowns.now_us));
    // A cooldown of some minutes.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let left_s = (left_us as f64 / US_PER_S) as f32;
    left_s
}

/// The CRC in the low 32 bits of `value`.
fn crc(value: Value) -> Result<u32, MachineError> {
    u32::try_from(value.bits()? & u128::from(u32::MAX)).map_err(|_| MachineError::NotBits(value))
}

/// Whether the byte argument `value` is set.
pub(super) fn is_set(value: Value) -> Result<bool, MachineError> {
    Ok(value.bits()? & u128::from(u8::MAX) != 0)
}

/// A float result (xmm0).
pub(super) fn float(value: f32) -> Returned {
    Returned {
        integer: Value::Bits(0),
        float: Value::of_float(value),
    }
}

/// A bool result (al).
pub(super) fn flag(value: bool) -> Returned {
    Returned::integer(Value::Bits(u128::from(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each fact of a hit is the bit of it the damage test asks for.
    #[test]
    fn a_hit_s_facts_are_the_damage_test_s_bits() {
        let hit = |change: fn(&mut PlayerHit)| {
            let mut hit = PlayerHit::default();
            change(&mut hit);
            hit.flags()
        };
        assert_eq!(hit(|_| ()), 0);
        assert_eq!(hit(|hit| hit.blocked = true), HIT_BLOCKED);
        assert_eq!(hit(|hit| hit.depleted_stamina = true), HIT_DEPLETED_STAMINA);
        assert_eq!(hit(|hit| hit.deflected = true), HIT_DEFLECTED);
        assert_eq!(hit(|hit| hit.no_reaction = true), HIT_NO_REACTION);
        assert_eq!(hit(|hit| hit.no_push = true), HIT_NO_PUSH);
        assert_eq!(hit(|hit| hit.critical = true), HIT_CRITICAL);
        assert_eq!(hit(|hit| hit.ranged = true), HIT_RANGED);
        assert_eq!(
            hit(|hit| {
                hit.blocked = true;
                hit.ranged = true;
            }),
            HIT_BLOCKED | HIT_RANGED
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
pub(super) mod local_data_tests {
    use nw_messages::SlotBits;

    use super::*;
    use crate::slayer_script::items::ItemFacts;
    use crate::slayer_script::layers::call_method;
    use crate::slayer_script::layers::local_data_tests::player;
    use crate::slayer_script::{Address, PlayerGear, PlayerObjects, WornItem, set_gear};

    /// The ctx entries the tests call (tools repository `slayer-ctx/slots.tsv`).
    const CTX_DEAD: i64 = 0x1320;
    const CTX_DEATHS_DOOR: i64 = 0x1328;
    const CTX_HEALTH_SHARE: i64 = 0x1370;
    const CTX_HIT_FORCED: i64 = 0x11a0;
    const CTX_STAMINA: i64 = 0x1000;
    const CTX_STAMINA_SHARE: i64 = 0x1008;
    const CTX_MANA: i64 = 0xfe8;
    const CTX_MANA_COST: i64 = 0xff8;
    const CTX_GRIT: i64 = 0x1098;
    const CTX_CHARGE: i64 = 0x10b0;
    const CTX_COOLDOWN: i64 = 0x11c0;
    const CTX_GATHERING_ITEM: i64 = 0x1238;
    const CTX_ENCUMBERED: i64 = 0x1330;
    const CTX_LOGGED_OFF: i64 = 0x13d8;
    const CTX_REACTIONS: i64 = 0x14b0;
    const CTX_HIT_WINDOW_CLOSES: i64 = 0xee0;
    const CTX_LOADOUT: i64 = 0x14d0;
    const CTX_MOUNTED: i64 = 0x1580;
    const CTX_MOUNT_CHOICE: i64 = 0x1598;
    const CTX_IN_STORE: i64 = 0x15d8;
    const CTX_TRANSMOG: i64 = 0x15e0;
    const CTX_MOUNT_STAMINA: i64 = 0x1640;
    /// The compare kinds of the ctx's number tests: below, above and at least.
    const BELOW: u128 = 1;
    const ABOVE: u128 = 3;
    const AT_LEAST: u128 = 4;
    /// The float argument register of the health share's number (xmm2).
    const NUMBER_ARGUMENT: usize = 2;
    const FULL: f32 = 1000.0;
    /// The bit of the input record's flag word that says it rides.
    const RECORD_RIDES: u128 = 1 << 22;
    /// Where a name the script passes holds its CRC.
    pub(in crate::slayer_script) const NAME_CRC: i64 = 8;
    /// Where it holds its text.
    const NAME_TEXT: i64 = 0xc;
    /// The paperdoll slot alias of the main-hand weapon in the hand, as the script passes it.
    const ACTIVE_MAIN_HAND: u128 = 0x34;

    /// Whether the ctx entry `slot` of `objects` is true, with `arguments` after the ctx.
    pub(in crate::slayer_script) fn holds(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        slot: i64,
        arguments: &[Value],
    ) -> bool {
        let returned = call_method(machine, objects.ctx, slot, arguments).unwrap();
        returned.integer.bits().unwrap() & 0xff != 0
    }

    /// Calls the ctx entry `slot` with the integers `integers` and the floats `floats` after the
    /// ctx, each at its argument number.
    pub(in crate::slayer_script) fn call(
        machine: &mut Machine<'_, PlayerHost>,
        ctx: Address,
        slot: i64,
        integers: &[(usize, Value)],
        floats: &[(usize, f32)],
    ) -> Returned {
        let mut arguments = Arguments::integers(&[Value::Address(ctx)]);
        for (number, value) in integers {
            match number.checked_sub(arguments.integers.len()) {
                None => arguments.integers[*number] = *value,
                Some(stacked) => {
                    arguments
                        .stack
                        .resize(arguments.stack.len().max(stacked + 1), Value::Bits(0));
                    arguments.stack[stacked] = *value;
                }
            }
        }
        for (number, value) in floats {
            arguments.floats[*number] = Value::of_float(*value);
        }
        let table = machine.read(ctx, QWORD).unwrap().address().unwrap();
        machine
            .call(Target::Slot { table, slot }, &arguments)
            .unwrap()
    }

    /// Whether a call's al is set.
    fn is_true(returned: Returned) -> bool {
        returned.integer.bits().unwrap() & 0xff != 0
    }

    /// The float the ctx entry `slot` gives.
    fn number(
        machine: &mut Machine<'_, PlayerHost>,
        ctx: Address,
        slot: i64,
        integers: &[(usize, Value)],
    ) -> f32 {
        call(machine, ctx, slot, integers, &[])
            .float
            .float()
            .unwrap()
    }

    /// A mount its rider still summons.
    pub(in crate::slayer_script) const fn mount() -> RiddenMount {
        RiddenMount {
            id: 0x11,
            kind: 0x22,
            summoning: true,
            now: None,
            walking: false,
            summon_over: false,
            auto_dash: false,
            stamina: 0.0,
        }
    }

    /// Sets the state `state` on the player.
    pub(in crate::slayer_script) fn give(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        state: PlayerState,
    ) {
        set_state(&mut machine.host, &objects.components, state).unwrap();
    }

    /// Whether the health share compares with `number` as `compare` says (ctx `0x1370`).
    fn health_share(
        machine: &mut Machine<'_, PlayerHost>,
        ctx: Address,
        compare: u128,
        number: f32,
    ) -> bool {
        is_true(call(
            machine,
            ctx,
            CTX_HEALTH_SHARE,
            &[(1, Value::Bits(compare))],
            &[(NUMBER_ARGUMENT, number)],
        ))
    }

    /// A player of the vitals `vitals`.
    fn of_vitals(vitals: PlayerVitals) -> PlayerState {
        PlayerState {
            vitals,
            ..PlayerState::default()
        }
    }

    /// The spells whose cast distance the script asks for with a locked camera (`FUN_142153f20`,
    /// `FUN_142177580`, `FUN_14216f2f0` and `FUN_142170c60` name them) all have one.
    #[test]
    fn the_spells_of_a_locked_camera_have_a_cast_distance() {
        const SPELLS: [&str; 4] = [
            "IceMagic_Spell_IceStorm",
            "FireStaff_PillarOfFire",
            "Spell_Bow_Spell_RainOfArrows",
            "Spell_Ability_FireStaff_Storm",
        ];
        let layout = nw_content::layout::repo_layout();
        let bundle = nw_content::ContentBundle::load(&layout).unwrap();
        let distances = ComponentTables::from_tables(&bundle.tables).cast_distances_m;
        for spell in SPELLS {
            let distance = distances.get(&lowercase_crc32(spell));
            assert!(distance.is_some_and(|m| *m > 0.0), "{spell}: {distance:?}");
        }
    }

    /// The game's own rows: a sword gives its tag, every shield the off hand's in one
    /// of its two cells, a pick
    /// gathers by mining and a potion has classes but no weapon row; the costs and the cooldowns
    /// are there by their ids.
    #[test]
    fn the_game_s_tables_give_the_items_and_the_costs() {
        use nw_content::ContentBundle;
        use nw_content::combat::CombatSource;
        use nw_content::layout::repo_layout;
        use nw_content::player_items::PlayerItems;
        let bundle = ContentBundle::load(&repo_layout()).unwrap();
        let items = PlayerItems::of(&CombatSource::from_tables(&bundle.tables));
        let of_class = |class: &str| {
            items
                .iter()
                .map(|(_, item)| item)
                .find(|item| item.weapon && item.classes.iter().any(|own| own == class))
                .unwrap()
        };
        let sword = of_class("Sword");
        assert!(sword.tags.iter().any(|tag| tag == "Sword"), "{sword:?}");
        let pick = of_class("PickAxe");
        assert_eq!(pick.gathers, [lowercase_crc32("Mining")]);
        let shields: Vec<_> = items
            .iter()
            .filter(|(id, item)| id.starts_with("1hshield") && item.weapon)
            .collect();
        assert!(!shields.is_empty());
        for (id, item) in shields {
            let mut tags = item.tags.iter().chain(&item.off_hand_tags);
            assert!(tags.any(|tag| tag == "Shield_OH"), "{id}: {item:?}");
        }
        let potion = items.get("PotionHealthT1").unwrap();
        assert!(!potion.weapon && !potion.classes.is_empty(), "{potion:?}");

        let tables = ComponentTables::from_tables(&bundle.tables);
        let row = &bundle.tables.cooldown_data[0].rows[0];
        assert_eq!(
            tables.cooldowns_s[&lowercase_crc32(&row.ability_id)],
            row.time as f32
        );
        assert!(!tables.mana_costs.is_empty());
        // Retail: 42 land dodges of 42 took 45.
        assert_eq!(tables.stamina_costs[&lowercase_crc32("Dodge")], 45.0);
        assert!(tables.modes_without_mounts.contains("duel"));
    }

    /// The client's own dead and death's door tests read the server's vitals.
    #[test]
    fn the_script_reads_dead_and_deaths_door_from_the_vitals() {
        let (mut machine, objects) = player();
        let alive = [Value::Bits(0)];
        assert!(!holds(&mut machine, &objects, CTX_DEAD, &alive));
        assert!(!holds(&mut machine, &objects, CTX_DEATHS_DOOR, &alive));
        let deaths_door = PlayerVitals {
            deaths_door: true,
            ..PlayerVitals::default()
        };
        give(&mut machine, &objects, of_vitals(deaths_door));
        assert!(!holds(&mut machine, &objects, CTX_DEAD, &alive));
        assert!(holds(&mut machine, &objects, CTX_DEATHS_DOOR, &alive));
        let dead = PlayerVitals {
            dead: true,
            ..PlayerVitals::default()
        };
        give(&mut machine, &objects, of_vitals(dead));
        assert!(holds(&mut machine, &objects, CTX_DEAD, &alive));
    }

    /// The combat question of the script's own heal out of combat (`FUN_14248c0f0`) gets the
    /// server's combat status, and never a combat with a player.
    #[test]
    fn the_script_reads_the_combat_status() {
        const CTX_COMBAT_STATUS: i64 = 0x858;
        let (mut machine, objects) = player();
        for in_combat in [false, true] {
            let state = PlayerState {
                in_combat,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            for asked in [false, true] {
                for (with_player, answer) in [(false, asked == in_combat), (true, false)] {
                    let values = [asked, with_player].map(|on| Value::Bits(u128::from(on)));
                    assert_eq!(
                        holds(&mut machine, &objects, CTX_COMBAT_STATUS, &values),
                        answer,
                        "in combat {in_combat}, asked {asked}, with a player {with_player}"
                    );
                }
            }
        }
    }

    /// The client's own health share is the server's health over its most health.
    #[test]
    fn the_script_reads_the_health_share_from_the_vitals() {
        let (mut machine, objects) = player();
        let quarter = PlayerVitals {
            health: FULL / 4.0,
            max_health: FULL,
            ..PlayerVitals::default()
        };
        give(&mut machine, &objects, of_vitals(quarter));
        assert!(health_share(&mut machine, objects.ctx, BELOW, 0.3));
        assert!(!health_share(&mut machine, objects.ctx, BELOW, 0.2));
        assert!(health_share(&mut machine, objects.ctx, ABOVE, 0.2));
        assert!(!health_share(&mut machine, objects.ctx, ABOVE, 0.3));
    }

    /// The client's own stamina, mana, grit, charge and mount stamina reads give the server's
    /// numbers, and their shares.
    #[test]
    fn the_script_reads_the_server_s_gauges() {
        let (mut machine, objects) = player();
        let gauge = |now| Gauge { now, most: FULL };
        let state = PlayerState {
            stamina: gauge(250.0),
            mana: gauge(40.0),
            grit: gauge(500.0),
            grit_active: true,
            charge: gauge(750.0),
            mount: Some(RiddenMount {
                stamina: 30.0,
                ..mount()
            }),
            ..PlayerState::default()
        };
        give(&mut machine, &objects, state);
        let ctx = objects.ctx;
        let on = Value::Bits(1);
        let mut read =
            |slot, integers: &[(usize, Value)]| number(&mut machine, ctx, slot, integers);
        assert_eq!(read(CTX_STAMINA, &[]), 250.0);
        assert_eq!(read(CTX_STAMINA_SHARE, &[]), 0.25);
        assert_eq!(read(CTX_MANA, &[]), 40.0);
        assert_eq!(read(CTX_GRIT, &[(1, on)]), 500.0);
        assert_eq!(read(CTX_GRIT, &[(1, on), (2, on)]), 0.5);
        assert_eq!(read(CTX_CHARGE, &[]), 750.0);
        assert_eq!(read(CTX_CHARGE, &[(1, on)]), 75.0);
        assert_eq!(read(CTX_MOUNT_STAMINA, &[]), 30.0);
        let off = PlayerState {
            grit_active: false,
            ..state
        };
        give(&mut machine, &objects, off);
        assert_eq!(number(&mut machine, ctx, CTX_GRIT, &[(1, on)]), 0.0);
        assert_eq!(number(&mut machine, ctx, CTX_GRIT, &[]), 500.0);
    }

    /// Each window and gathering test of the client reads its own
    /// value of the server's state.
    #[test]
    fn each_of_the_script_s_state_tests_reads_its_own_value() {
        type Change = fn(&mut PlayerState);
        let tests: [(i64, Option<Value>, Change); 5] = [
            (CTX_IN_STORE, None, |state| state.windows.store = true),
            (CTX_MOUNT_CHOICE, None, |state| {
                state.windows.mount_choice = true;
            }),
            (CTX_TRANSMOG, None, |state| state.windows.transmog = true),
            (CTX_LOADOUT, None, |state| state.windows.loadout = true),
            (CTX_GATHERING_ITEM, None, |state| {
                state.gathering_item_valid = true;
            }),
        ];
        let (mut machine, objects) = player();
        for (changed, (_, _, change)) in tests.iter().enumerate() {
            let mut state = PlayerState::default();
            change(&mut state);
            give(&mut machine, &objects, state);
            for (asked, (slot, argument, _)) in tests.iter().enumerate() {
                assert_eq!(
                    holds(&mut machine, &objects, *slot, argument.as_slice()),
                    asked == changed,
                    "ctx {slot:#x} with the state of test {changed}"
                );
            }
        }
        assert!(!holds(&mut machine, &objects, CTX_LOGGED_OFF, &[]));
    }

    /// The bag's weight is above a share of the limit, and the hits in a row reach a count,
    /// as the client's own tests ask.
    #[test]
    fn the_script_reads_the_encumbrance_and_the_hits_in_a_row() {
        let (mut machine, objects) = player();
        let state = PlayerState {
            encumbrance: 0.8,
            ..PlayerState::default()
        };
        give(&mut machine, &objects, state);
        let mut above = |share| {
            is_true(call(
                &mut machine,
                objects.ctx,
                CTX_ENCUMBERED,
                &[],
                &[(1, share)],
            ))
        };
        assert!(above(0.7));
        assert!(!above(0.8));
        assert!(!above(1.0));
        let hit = PlayerHit {
            breakout: 2.0,
            ..PlayerHit::default()
        };
        set_hit(&mut machine.host, &objects.components, Some(&hit)).unwrap();
        set_hit(&mut machine.host, &objects.components, None).unwrap();
        let mut reached =
            |count| holds(&mut machine, &objects, CTX_REACTIONS, &[Value::Bits(count)]);
        assert!(reached(2));
        assert!(!reached(3));
        assert!(counts_hits(&mut machine, &objects.components).unwrap());
        forget_hits(&mut machine.host, &objects.components).unwrap();
        assert!(!counts_hits(&mut machine, &objects.components).unwrap());
        assert!(!holds(
            &mut machine,
            &objects,
            CTX_REACTIONS,
            &[Value::Bits(1)]
        ));
    }

    /// The client's mounted test needs the ride of the input record and of the server.
    #[test]
    fn the_script_reads_the_ride_from_the_record_and_the_server() {
        let (mut machine, objects) = player();
        let riding = PlayerState {
            riding: true,
            ..PlayerState::default()
        };
        give(&mut machine, &objects, riding);
        assert!(!holds(&mut machine, &objects, CTX_MOUNTED, &[]));
        machine
            .host
            .fill(objects.record, DWORD, Value::Bits(RECORD_RIDES))
            .unwrap();
        assert!(holds(&mut machine, &objects, CTX_MOUNTED, &[]));
        give(&mut machine, &objects, PlayerState::default());
        assert!(!holds(&mut machine, &objects, CTX_MOUNTED, &[]));
    }

    /// Puts a sword in the player's hand.
    pub(in crate::slayer_script) fn draw_sword(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
    ) {
        const MAIN_HAND_1: u32 = 0x18;
        let gear = PlayerGear {
            active: SlotBits::of([MAIN_HAND_1]),
            worn: vec![WornItem {
                slot: MAIN_HAND_1,
                classes: vec!["Sword".to_owned()],
                facts: ItemFacts {
                    weapon: true,
                    equippable: true,
                    tags: vec!["1H_Melee".to_owned(), "Sword".to_owned()],
                    ..ItemFacts::default()
                },
                loaded_ammo: 0,
            }],
            ..PlayerGear::default()
        };
        set_gear(machine, objects, &gear).unwrap();
    }

    /// A name of the CRC `crc`, as the script passes one.
    pub(in crate::slayer_script) fn name_of(
        machine: &mut Machine<'_, PlayerHost>,
        crc: u32,
    ) -> Value {
        let name = machine.host.object();
        machine
            .host
            .fill(name.at(NAME_CRC), DWORD, Value::Bits(u128::from(crc)))
            .unwrap();
        machine
            .host
            .fill(name.at(NAME_TEXT), BYTE, Value::Bits(0))
            .unwrap();
        Value::Address(name)
    }

    /// The client's mana test compares the server's mana with the cost row times the player's
    /// cost multiplier, and is false for a cost the table does not hold.
    #[test]
    fn the_script_compares_the_mana_with_the_cost_row() {
        const COST: u32 = 0x77;
        const NO_COST: u32 = 0x88;
        let (mut machine, objects) = player();
        draw_sword(&mut machine, &objects);
        set_tables(
            &mut machine.host,
            Arc::new(ComponentTables {
                mana_costs: BTreeMap::from([(COST, 50.0)]),
                ..ComponentTables::default()
            }),
        );
        let mut pays = |cost, mana_cost| {
            let state = PlayerState {
                mana: Gauge {
                    now: 40.0,
                    most: FULL,
                },
                multipliers: StatMultipliers {
                    mana_cost,
                    ..StatMultipliers::default()
                },
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            let name = name_of(&mut machine, cost);
            holds(
                &mut machine,
                &objects,
                CTX_MANA_COST,
                &[name, Value::Bits(AT_LEAST), Value::Bits(ACTIVE_MAIN_HAND)],
            )
        };
        assert!(!pays(COST, 1.0));
        assert!(pays(COST, 0.5));
        assert!(!pays(NO_COST, 1.0));
    }

    /// Whether the client's cooldown test of `ability` holds: its end compares above now, for
    /// the weapon slot in the hand (ctx `0x11c0` as the script calls it).
    fn cools(
        machine: &mut Machine<'_, PlayerHost>,
        ctx: Address,
        ability: u32,
        any_weapon: bool,
        endless: bool,
    ) -> bool {
        let name = name_of(machine, ability);
        is_true(call(
            machine,
            ctx,
            CTX_COOLDOWN,
            &[
                (1, name),
                (2, Value::Bits(ACTIVE_MAIN_HAND)),
                (3, Value::Bits(u128::from(endless))),
                (4, Value::Bits(u128::from(any_weapon))),
                (5, Value::Bits(ABOVE)),
            ],
            &[],
        ))
    }

    /// The client's cooldown test reads the end of the ability in the map of its key: on the
    /// weapon in the hand, or on any weapon when asked.
    #[test]
    fn the_script_reads_a_cooldown_of_the_ability_s_key() {
        const RUNS: u32 = 0x11;
        const ENDED: u32 = 0x22;
        const PUT_AWAY: u32 = 0x33;
        const ENDLESS: u32 = 0x44;
        const NOT_IN_TABLE: u32 = 0x55;
        const NOT_MAPPED: u32 = 0x66;
        const NOW_US: u64 = 1_000_000;
        const LENGTH_S: f32 = 20.0;
        let (mut machine, objects) = player();
        draw_sword(&mut machine, &objects);
        let mapped = |ability, key, in_hand| MappedAbility {
            ability,
            key,
            in_hand,
        };
        let started = |ability, key, end_us| AbilityEnd {
            ability,
            key,
            end_us,
        };
        set_tables(
            &mut machine.host,
            Arc::new(ComponentTables {
                cooldowns_s: [RUNS, ENDED, PUT_AWAY, ENDLESS, NOT_MAPPED]
                    .map(|ability| (ability, LENGTH_S))
                    .into(),
                ..ComponentTables::default()
            }),
        );
        set_cooldowns(
            &mut machine.host,
            PlayerCooldowns {
                now_us: NOW_US,
                mapped: vec![
                    mapped(RUNS, 0, true),
                    mapped(ENDED, 1, true),
                    mapped(ENDLESS, 2, true),
                    mapped(NOT_IN_TABLE, 0, true),
                    mapped(PUT_AWAY, 0, false),
                ],
                free_uses: Vec::new(),
                free_uses_taken: BTreeMap::new(),
                started: vec![
                    started(RUNS, 0, NOW_US + 1),
                    started(ENDED, 1, NOW_US),
                    started(PUT_AWAY, 0, NOW_US + 1),
                    started(ENDLESS, 2, u64::MAX),
                    started(NOT_MAPPED, 1, NOW_US + 1),
                ],
                consumables: BTreeMap::new(),
            },
        );
        let mut cools =
            |ability, any, endless| cools(&mut machine, objects.ctx, ability, any, endless);
        assert!(cools(RUNS, false, false));
        assert!(!cools(ENDED, false, false));
        assert!(cools(ENDLESS, false, false));
        assert!(cools(ENDLESS, false, true));
        assert!(!cools(RUNS, false, true));
        assert!(!cools(PUT_AWAY, false, false));
        assert!(cools(PUT_AWAY, true, false));
        assert!(!cools(NOT_MAPPED, true, false));
        assert!(
            cools(NOT_IN_TABLE, false, false),
            "a cooldown of its key runs"
        );
    }

    /// The heart rune's charge: the script asks for its changes, and sees that one still runs.
    #[test]
    fn the_script_changes_the_heart_rune_s_charge() {
        const CTX_CHARGE_ADD: i64 = 0x10b8;
        const CTX_CHARGE_OVER_TIME: i64 = 0x10c0;
        const CTX_CHARGE_RUNS: i64 = 0x10d0;
        const PERCENT: Value = Value::Bits(0);
        let (mut machine, objects) = player();
        give(&mut machine, &objects, PlayerState::default());
        assert!(!holds(&mut machine, &objects, CTX_CHARGE_RUNS, &[]));
        let runs = PlayerState {
            charge_over_time: true,
            ..PlayerState::default()
        };
        give(&mut machine, &objects, runs);
        assert!(holds(&mut machine, &objects, CTX_CHARGE_RUNS, &[]));
        let ctx = objects.ctx;
        call(
            &mut machine,
            ctx,
            CTX_CHARGE_ADD,
            &[(2, PERCENT)],
            &[(1, 5.0)],
        );
        call(
            &mut machine,
            ctx,
            CTX_CHARGE_OVER_TIME,
            &[],
            &[(1, 25.0), (2, 50.0)],
        );
        let told: Vec<StepAction> = super::super::steps::take_steps(&mut machine.host)
            .into_iter()
            .map(|step| step.action)
            .collect();
        assert_eq!(
            told,
            [
                StepAction::AddCharge(5.0),
                StepAction::ChargeOverTime {
                    share_per_s: 0.25,
                    regained_share: 0.5
                }
            ]
        );
    }

    /// The push of a hit is in the live record, and a hit that does not push has none.
    #[test]
    fn the_live_record_has_the_push_of_the_hit() {
        const ALONG: i64 = 4;
        let (mut machine, objects) = player();
        let hit = PlayerHit {
            way: [0.0, 1.0, 0.0],
            push_m: [0.0, 1.5, 0.0],
            push_decay: 2.0,
            stun_frames: 30.0,
            ..PlayerHit::default()
        };
        let still = PlayerHit {
            no_push: true,
            ..hit.clone()
        };
        let mut record = |hit: &PlayerHit| {
            set_hit(&mut machine.host, &objects.components, Some(hit)).unwrap();
            let record = objects.components.reactions.at(REACTION_LIVE_RECORD);
            [
                RECORD_WAY + ALONG,
                RECORD_IMPACT + ALONG,
                RECORD_PUSH + ALONG,
                RECORD_PUSH_DECAY,
                RECORD_STUN,
            ]
            .map(|at| {
                let value = machine.read(record.at(at), DWORD).unwrap();
                value.float().unwrap()
            })
        };
        assert_eq!(record(&hit), [1.0, 1.5, 1.5, 2.0, 30.0]);
        assert_eq!(record(&still), [1.0, 1.5, 0.0, 0.0, 30.0]);
    }

    /// A hit opens the window the client's own hit reads need, for one update, and closes
    /// with none.
    #[test]
    fn a_hit_opens_the_hit_window_the_script_reads() {
        let (mut machine, objects) = player();
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        let forced = PlayerHit {
            forced: true,
            ..PlayerHit::default()
        };
        set_hit(&mut machine.host, &objects.components, Some(&forced)).unwrap();
        assert!(holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        call(&mut machine, objects.ctx, CTX_HIT_WINDOW_CLOSES, &[], &[]);
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        set_hit(&mut machine.host, &objects.components, Some(&forced)).unwrap();
        set_hit(&mut machine.host, &objects.components, None).unwrap();
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
    }
}
