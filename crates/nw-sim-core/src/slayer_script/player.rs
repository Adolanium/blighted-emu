// SPDX-License-Identifier: AGPL-3.0-or-later
//! The server's side of the player script: the host objects the script reaches through its
//! context, filled with the server's values. A host object answers only the fields the server
//! filled or the client's code wrote; any other read is [`MachineError::NoField`], so a value
//! the server does not have stops the run and is never taken as zero.
//!
//! The objects and their fields, as the client lays them out (build 25810808; research
//! repository `notes/findings/2026-12-20-player-slayer-script.md`):
//! - the action list component (ALC): its interface at [`ALC_INTERFACE`], whose table's entries
//!   the client's code runs; the script owner at [`ALC_SCRIPT_OWNER`]; the current input
//!   record at [`ALC_INPUT_RECORD`];
//! - the script context (ctx), with the fields its constructor `FUN_144889e30` sets;
//! - the input record ([`set_input`]), filled from the record the client sent;
//! - the input history the ALC holds at [`ALC_INPUT_HISTORY`], which [`set_input`] moves on
//!   by one record as the client's moves on before it makes each record;
//! - the body state the ALC holds at [`ALC_BODY_STATE`] ([`set_body`]), filled from the
//!   server's own state of the player's body;
//! - the ALC's client facet at [`FACETED_FACET`], whose character resize the server
//!   answers with the player's own character shape ([`PlayerHost::shape`]);
//! - the components the ALC's cache holds at [`ALC_COMPONENTS`]: the character component and
//!   the traversal component, filled with the player slice's character shapes, and the
//!   paperdoll component ([`set_gear`]), filled with the server's slot maps and worn items.

use std::collections::BTreeMap;
use std::time::Duration;

use nw_content::gameplay_config::KeyStack;
use nw_content::player_script::{ItemClass, PaperdollSlot};
use nw_content::status_effects::JumpModifier;
use nw_messages::SlotBits;
use nw_messages::client_input::ClientInputMsg;
use nw_messages::paperdoll::SLOT_BITS_BYTES;
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::items::ItemFacts;
use super::library::name_crc;
use super::machine::{Arguments, Host, Machine, Returned, Target};
use super::memory::{Pieces, Spans};
use super::motion::Rotation;
use super::template::make_instance;
use super::value::{Address, BYTE, Code, DWORD, ObjectId, QWORD, Region, VECTOR, Value, WORD};
use crate::EquipLoad;
use crate::character::{CapsuleShape, PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M};

/// Where the ALC holds its interface: the table the ALC maker `FUN_14482b130` sets at
/// `+0x98` (`param_1[0x13]`), [`ALC_INTERFACE_TABLE`]. The ctx calls the ALC through it.
pub(super) const ALC_INTERFACE: i64 = 0x98;
/// The table of the ALC's interface.
const ALC_INTERFACE_TABLE: i64 = 0x1_4838_7b70;
/// Where the ALC holds the script owner: the Slayer set-up `FUN_144840e50` passes this field to
/// the script request (`FUN_143155650`), which stores the owner there; the interface's entry
/// `0x190` (`FUN_14483fb40`: interface `+0x1068`, then the owner's `+0x18`) gives the owner's
/// instance.
const ALC_SCRIPT_OWNER: i64 = 0x1100;
/// Where the ALC holds its current input record: the interface's entry `0x70`
/// (`FUN_14483c4a0`: interface `+0xc40`) gives it; the client's facet sets it to its own record
/// (`FUN_14485cc10` through `FUN_144849db0`).
const ALC_INPUT_RECORD: i64 = 0xcd8;
/// Where the ALC holds its input history: the interface's entry `0x410` (`FUN_14483cd20`:
/// interface `+0x1240`) gives it, and its entry `0x828` (`FUN_14483ac10`) asks it for the
/// number of an input's name CRC. The client's facet makes it for the local player
/// (`FUN_14485f060`, through the input bus `FUN_144853860`) with [`HISTORY_RECORDS`] records.
const ALC_INPUT_HISTORY: i64 = 0x12d8;

/// The input history's table, which its constructor `FUN_1464d19a0` sets, and the fields its
/// entries the ctx calls (`0x20`, `0x30`, `0x60`, `0x70` and `0x108`) read, as the constructor
/// sets them:
const HISTORY_TABLE: i64 = 0x1_4850_d240;
/// - the input map (`param_1[1]`, the object the history's maker `FUN_1464f7ae0` is an entry
///   of, with the table [`INPUT_MAP_TABLE`]), whose entry `0x30` the entry `0x20` calls;
const HISTORY_INPUT_MAP: i64 = 0x8;
/// - the rings: a vector (start `+0x200`, end `+0x208`) of one vector of 0x20 bytes (start,
///   end) per input, each of [`HISTORY_RECORDS`] states of [`STATE`] bytes, the state the input
///   was in at each record: the records it had been in that state for, and whether it was on;
const HISTORY_RINGS_START: i64 = 0x200;
const HISTORY_RINGS_END: i64 = 0x208;
const RING_VECTOR_BYTES: i64 = 0x20;
const VECTOR_END: i64 = 0x8;
const STATE: u32 = 2;
/// - the held-back flags (start `+0x260`, end `+0x268`), one byte per input, which the
///   constructor sets to 0: a held-back input reads as off. The script holds an input back
///   through the history's entry `0xa8` (`FUN_1465017d0`: history, input number, held back),
///   and the history's tick `FUN_14651c120` lets it go in the first record the input is off;
const HISTORY_HELD_BACK_START: i64 = 0x260;
const HISTORY_HELD_BACK_END: i64 = 0x268;
/// - the number of records (`+0x280`) and the index of the current record (`+0x284`), which
///   the constructor sets to 0.
const HISTORY_RECORDS_AT: i64 = 0x280;
const HISTORY_INDEX: i64 = 0x284;
const HISTORY_RECORDS: u32 = 60;
/// The history's entry `0xe0` (`FUN_146516e40`): (history, input number, on); counts one more
/// state of the input into the current record. The script turns inputs on and off with it (the
/// ctx's `FUN_1448a6c80`). Its set of the inputs that are on (`+0x18`) is only for the client's
/// own next record, so the host keeps none.
const HISTORY_SET: u64 = 0x1_4651_6e40;
/// The input map's table (its constructor `FUN_1464d2090` sets it), and its entry `0x30`
/// (`FUN_1464fd630`), which the history asks for the number of an input's name CRC: the number
/// the client's action map holds for the CRC (the input profile's actions, in input-number
/// order), else `-1`. The server answers it from the input names.
const INPUT_MAP_TABLE: i64 = 0x1_4850_d1e8;
const INPUT_MAP_NUMBER: u64 = 0x1_464f_d630;
const NO_INPUT: u128 = 0xffff_ffff;
/// The most records a state counts (`FUN_14651c120`).
const MOST_RECORDS: u8 = 0xfe;

/// Where the ALC holds its body state: the interface's entry `0x50` (`FUN_14483c7b0`: interface
/// `+0xc38`) gives it; the client's facet sets it to its own actor state (`FUN_14485cc10`
/// through `FUN_144849dc0`), which the ALC's constructor `FUN_14482c2b0` builds at its `+0xae0`
/// with `FUN_142a1e9c0` (0x6b0 bytes).
pub(super) const ALC_BODY_STATE: i64 = 0xcd0;
/// The body state's table (its constructor `FUN_142a1e9c0` sets it), and the fields its entries
/// the ctx calls read (findings 2026-12-10 and 2026-12-06 name the state's fields):
const BODY_TABLE: i64 = 0x1_480f_f208;
/// - the state's number (the entry `0x8`, `FUN_142a28250`): `idAbs` plus `idRel`, as the replica
///   reader `FUN_142a2bc70` sets it (the field names: the ALC's constructor `FUN_142a36d50`);
const BODY_STATE_NUMBER: i64 = 0x8;
/// - the state's time (the entry `0x240`, `FUN_142a28240`: the anchor plus the offset times
///   1000): the anchor, µs (`timeAnchor`), and the offset from it, ms (`timeOffsetAbs` plus
///   `timeOffsetRel`; the replica reader `FUN_142a2bc70` sets both from the state's children);
const BODY_TIME_ANCHOR: i64 = 0x20;
const BODY_TIME_OFFSET: i64 = 0x28;
/// - the flag word (the entry `0xe0`, `FUN_142a28ae0`, tests its bit 4): `dataBits` in the low
///   byte, `moreDataBits` in the high byte (`FUN_142a2bc70`); the physics update
///   `FUN_142a256a0` sets bit 4 when the ground probe finds ground;
const BODY_FLAGS: i64 = 0x450;
/// - the `combinedExtraNetworkData` byte (the entries `0x1c8` and `0x1d8`, `FUN_142a28b00` and
///   `FUN_142a28af0`, test its bits 6 and 7);
const BODY_EXTRA: i64 = 0x452;
/// - the place (the entry `0x20`, `FUN_142a281d0`, gives its address): four floats, the last a
///   copy of the height, as the place reader `FUN_142a28350` makes it;
const BODY_PLACE: i64 = 0x460;
/// - the `waterDepth` byte (the entry `0xb8`, `FUN_1406f5c60`);
const BODY_WATER_DEPTH: i64 = 0x490;
/// - the distance to the ground under the feet, m (the entry `0xc0`, `FUN_142a27b40`): the
///   ground probe `FUN_141714b40` gives it, at most [`crate::footing::GROUND_DISTANCE_MAX_M`];
const BODY_GROUND_DISTANCE: i64 = 0x5f8;
/// - the ground's normal (the entry `0xc8`, `FUN_142a27ba0`, gives its address): four floats,
///   the last 0, up (`0x147f41210`) when the probe finds no ground;
const BODY_GROUND_NORMAL: i64 = 0x600;
/// - whether the ground under the feet is a character (the entry `0xd8`, `FUN_142a28a10`): the
///   probe sets it when the body it hits is of the type `Character`
///   (`{962E37A1-3401-4672-B896-0A6157CFAC97}`, `FUN_140d62930`).
const BODY_ON_CHARACTER: i64 = 0x611;
/// - the output velocity, m/s (the entry `0x30`, `0x142a281c0`, gives its address): the
///   integrate `FUN_142a29f70` stores there the velocity it moves the body by, along the ground;
const BODY_OUTPUT_VELOCITY: i64 = 0x480;
/// - the moved velocity, m/s (the entry `0x38`, `0x142a27a90`, gives its address): the physics
///   update `FUN_142a256a0` stores there how far the body went in the step, over its time;
const BODY_MOVED_VELOCITY: i64 = 0x5d0;
/// - the velocity, m/s (the entry `0xa8`, `FUN_142a27d90`, copies its 16 bytes): the integrate
///   `FUN_142a29f70` sets it; its readers the script runs (the ALC's local velocity
///   `FUN_14483d440`) take x, y and z, and the reset `FUN_142a24260` clears all four lanes.
pub(super) const BODY_VELOCITY: i64 = 0x500;
/// - the fall velocity, m/s: the integrate `FUN_142a29f70` adds gravity to it, the script's stop
///   (`FUN_142a24260`) clears it.
pub(super) const BODY_FALL_VELOCITY: i64 = 0x4b0;

/// Where the script instance holds its script data, the `PlayerState` (main table
/// `0x148059ac0`, whose name getter gives that name): the instance's init `FUN_146089100` stores
/// there what its owner's slot `0x38` makes (`param_1[0x38]`).
pub(super) const INSTANCE_PLAYER_STATE: i64 = 0x1c0;
/// The `PlayerState`'s tags, a bit set (part table `0x148059b08`, 155 bits; research findings
/// 2026-12-20, section 7).
const PLAYER_STATE_TAGS: i64 = 0xa8;
/// The `PlayerState`'s sequence markers, a bit set (part table `0x148059b88`, 314 bits).
const PLAYER_STATE_MARKERS: i64 = 0xc8;
/// The bit sets' slot that tests one bit (`0x142152520` for the tags, `0x1421742d0` for the
/// markers).
const BIT_SET_TEST: i64 = 0x38;

/// The ALC's collision ignore counts, one byte each, in [`CollisionIgnores`] order
/// (`ActorToActor`, `PlayerToPlayer`, `Terrain`, `TraversalAbility`: the names the counter's
/// log takes from `0x149f1f3c0`). The ALC's interface entry `0x320` (`FUN_14484a120`) adds one
/// to or takes one from each count its flags name, through the entry `0x310`
/// (`FUN_144849dd0`: a count stays in 0..=255 and logs past either end). The ALC maker
/// `FUN_14482b130` clears them, and the local client's handler of the server's states
/// `FUN_14486e790` sets them from the server's state.
const ALC_COLLISION_IGNORES: i64 = 0xb25;
/// The number of collision ignore counts.
const COLLISION_IGNORE_KINDS: usize = 4;

/// Whether the ALC divides by its float at [`ALC_DIVISOR`]: `FUN_14483c950` gives one over it
/// while this byte is set, else one. The ALC maker `FUN_14482b130` clears the byte and sets the
/// float to 1; the script sets the byte through `FUN_14484aea0`.
const ALC_DIVIDES: i64 = 0xb2a;
const ALC_DIVISOR: i64 = 0xb20;

/// Whether a server state with a new count at its `+0xd` came since the last step (the ALC's
/// interface entry `0x798`, `FUN_14483fd30`, reads it). Only the local client's handler of the
/// server's states `FUN_14486e790` sets it (`0x14486ea8c`, through the interface's `0x7a0`,
/// `FUN_14484a650`); the ALC step `FUN_144838490` clears it (`0x144838a83`) and the ALC maker
/// `FUN_14482b130` clears it (Observed: the only writers of the interface's `+0xe5a` in
/// `0x144800000..0x1448c0000` and in the decompiled code). The server's script gets no
/// server state of its own, so it is clear (Inferred).
const ALC_SERVER_STATE_CAME: i64 = 0xef2;

/// Whether the body hangs on a grapple: the interface's entry `0x618` (`0x14484b1d0`, then
/// `FUN_144840640`, its only writer) sets it and takes the turn of the body back as it clears
/// it. A start (the ctx's entry `0x630`) needs the character's `grapple_bone`, which the server
/// does not have, so the host refuses it and the byte stays clear.
const ALC_ON_GRAPPLE: i64 = 0xddb;

/// Whether no transition step of a sequence may run its check (`FUN_14460a5d0` asks it through
/// the interface's entry `0x538`, `0x1448415f0`; the entry `0x540`, `0x14484a1d0`, sets it, and
/// no other code of the ALC does): clear at first (Inferred).
const ALC_TRANSITIONS_BARRED: i64 = 0xb1a;

/// Where the ALC holds its game transform component: `FUN_144843310` sets it from the component
/// cache's `GameTransformComponent` (cache field `0x118`, `FUN_1406e0330`).
const ALC_TRANSFORM: i64 = 0xef8;
/// Whether the AI ignores the ALC's entity (the interface's entry `0x1d8`, which the ctx's
/// entry `0x1250` asks): the ALC's constructor clears it, and only the debug toggle
/// `g_toggleIgnoredByAI` (`FUN_14484a330`) sets it, so it is clear for a player.
const ALC_IGNORED_BY_AI: i64 = 0x1576;
/// A byte the interface's entry `0x210` (`FUN_144841600`, which the ctx's entry `0x1698` asks:
/// in the first time user experience) tests first. The ALC's constructor clears it with the
/// byte before (`0x14482c14e`), and nothing else writes it.
const ALC_NOT_FIRST_TIME: i64 = 0x17f1;
const COMPONENT_TRANSFORM: i64 = 0x118;
/// The transform component's transform interface (its constructor `FUN_14161c520` stores the
/// table at its `+0x98`): its entry `0x48` (`FUN_140ca34a0`) gives the address of the world
/// transform.
const TRANSFORM_INTERFACE: i64 = 0x98;
const TRANSFORM_INTERFACE_TABLE: i64 = 0x1_4803_53a8;
/// The world transform (`m_worldTM`): three rows of four floats, the rotation in the first three
/// columns and the place in the last (`FUN_1413fa720` takes the length of a column of the first
/// three as that axis's scale).
const TRANSFORM_WORLD: i64 = 0x140;
const TRANSFORM_ROW_BYTES: i64 = 0x10;
/// Whether the transform has a scale other than one (`FUN_14483d440` then takes the scale out of
/// the rotation first): the constructor clears it, and only `FUN_141787180` sets it, for a scale
/// more than 0.0001 from one in an axis. The player slice's (`slices/player.dynamicslice`, build
/// 25810808) world and local transforms have a scale of one.
const TRANSFORM_SCALED: i64 = 0x1e1;

/// The entries of the ALC's interface that ask the engine, which the server answers (the table
/// holds none of them):
/// - `0x38` (`FUN_14483c990`): writes the ALC's entity id at its second argument and gives that
///   address;
const ALC_ENTITY_ID: u64 = 0x1_4483_c990;
/// - `0x48` (`0x1433b6dd0`, through `FUN_1416b00d0`): the address of the ALC's entity, whose id
///   (`+0x20`) the ctx looks the entity's bus handlers up by; the server gives the ALC's own
///   entity reference ([`FACETED_OWN_ENTITY`]), which holds the id at the same place;
const ALC_ENTITY: u64 = 0x1_433b_6dd0;
/// - `0xd0` (`0x1448348e0`): the byte at `+0x1d75` of the ALC's client facet (the facet maker
///   `FUN_1448394e0` makes the `ActionListComponentClientFacet`, `FUN_14482c2b0`, whose
///   constructor clears it). No client code writes it on its own (Observed: the only instruction
///   with the displacement `0x1d75` is that read; the decompiled code has no other write of
///   `+0x1d74` or `+0x1d75`), so it is clear for the server (Inferred). The client gives it no
///   name;
const ALC_FACET_FLAG: u64 = 0x1_4483_48e0;
/// - `0x1c0` (`FUN_144841b90`): whether the ALC's entity is the local player (`FUN_14485c4d0`:
///   the player component of the entity is the local client's). The server runs each player's
///   script as that player's own client runs it, so it answers true.
const ALC_LOCAL_PLAYER: u64 = 0x1_4484_1b90;
/// - `FUN_1416b0170`: (entity reference); the entity reference of the entity's
///   `GameTransformComponent`, which is the entity's own: the same one.
const ENTITY_OF_TRANSFORM: u64 = 0x1_416b_0170;
/// - `FUN_140865920`: (out, entity id, message); sends a message of the transform bus to an
///   entity and gives its answer, four floats. The script sends one: the push of a hit toward a
///   point (`FUN_14488ca30`) asks for the place of the ALC's entity with
///   [`ENTITY_PLACE_MESSAGE`] and takes it from the point.
const ENTITY_TRANSFORM: u64 = 0x1_4086_5920;
const ENTITY_PLACE_MESSAGE: u64 = 0x1_4057_17fc;
/// - the client facet's character resize (`FUN_144864ac0`, from the ALC's entry `0x5c0`,
///   `FUN_144848e20`): it asks the entity's character controller for the shape of the resize
///   type at its second argument (`CharacterControllerResizeTypes`), with the radius and half
///   line of that shape. The server's character takes that shape.
const FACET_RESIZE: u64 = 0x1_4486_4ac0;
/// - the ctx's entry `0xb58` (`FUN_14488bfe0`): puts on the player the status effect whose id
///   CRC is at the second argument's `+8`, while the ALC's entity is the local player and has a
///   body (the ALC's entries `0x1c0` and `0x50`): `FUN_14401d530` finds the effect in the
///   status effect database of the entity's `StatusEffectsComponent` and stacks it when it is
///   `IsClientPredicted`: the script's next question finds it, in the same record. The
///   server's status effects put it on: the host keeps the CRC for them
///   ([`PlayerHost::take_status_effects`]).
const STATUS_EFFECT_PUT_ON: u64 = 0x1_4488_bfe0;
const STATUS_EFFECT_ID: i64 = 0x8;
/// The script instance's entry `0x4d0` (`FUN_146084910`): whether the condition of a name holds.
/// It finds the condition by the CRC at the name's `+8` in the maps of its template and calls it
/// (the columns `SlayerScriptCondition` and `PostHitSlayerScriptCondition` of `AbilityData`).
const INSTANCE_CONDITION: i64 = 0x4d0;
/// The argument that holds a status effect's name or a category's (its id CRC at
/// [`STATUS_EFFECT_ID`]), and the one that asks for the entity's own effects.
const STATUS_EFFECT_NAME: usize = 1;
const STATUS_EFFECT_OWN: usize = 2;
/// The argument number of [`STATUS_EFFECT_OWN`], counted from 1.
const STATUS_EFFECT_OWN_ARGUMENT: u8 = 3;
/// The CRC that names no category: [`STATUS_EFFECT_CATEGORY_HELD`] answers false for it.
const NO_CATEGORY: u32 = 0;
/// The argument of [`STATUS_EFFECT_END`] that asks for one stack.
const STATUS_EFFECT_ONE_STACK: usize = 3;
/// A flag argument is its low byte.
const FLAG_BYTE: u128 = 0xff;
/// - the ctx's entry `0x1340` (`FUN_1448983b0`): whether the player holds the status effect
///   whose id CRC is at the second argument's `+8`. The entity's `StatusEffectsComponent` looks
///   for it in the effects it predicts (`FUN_14402aaf0`) when the effect's data has the flag
///   `IsClientPredicted` (flag `0x2c`, `FUN_1444becf0` from the loader `FUN_1444b5570`: bit
///   `0x1000` of the flags' second word), else in the effects it holds (its table's entry
///   `0x10`, `FUN_14402abf0`). The server holds both kinds (Inferred: the client predicts what
///   the server puts on), so the host answers from the effects the server holds
///   ([`PlayerHost::set_status_effects`]). A true third argument asks only for the effects the
///   entity put on itself (the table's entry `0x18`, with the entity's id from
///   `FUN_1417123f0`), which the server does not give: the host refuses it.
const STATUS_EFFECT_HELD: u64 = 0x1_4489_83b0;
/// - the ctx's entry `0x1348` (`FUN_1448984a0`): whether the player holds an effect of the
///   category whose CRC is at the second argument's `+8` (0: none). The component goes through
///   the effects it holds (its table's entry `0x20`, `FUN_14402ac70`) and asks each one's data
///   for the category (`FUN_1444bce70`: the data's category CRCs, which the loader makes from
///   `EffectCategories`, split at `+`, each with the lower-case CRC `FUN_1412f49b0` in
///   `FUN_14178be60`). A true third argument asks the entity's own effects, as for
///   [`STATUS_EFFECT_HELD`]: the host refuses it.
const STATUS_EFFECT_CATEGORY_HELD: u64 = 0x1_4489_84a0;
/// - the ctx's entry `0xb60` (`FUN_1448a2760`): ends the status effect whose id CRC is at the
///   second argument's `+8`, while the entity is the local player (a false third argument) and
///   the component's entity ref names an entity: one stack of it (a true fourth argument,
///   `FUN_14403d230`) or all of it (`FUN_14403d0a0`). The component ends it only when its data
///   is `IsClientPredicted` and the entity holds it (the table's entry `0x10`), at once. The
///   host keeps the end for the server's status effects
///   ([`PlayerHost::take_status_effect_ends`]), which apply that rule.
const STATUS_EFFECT_END: u64 = 0x1_448a_2760;
/// - the ctx's entry `0x788` (`FUN_14489a220`): whether an input is held, through an option
///   that turns a hold into a toggle (its sixth argument, the option's name: the script names
///   only `Hud.LocalPlayer.Options.Accessibility.ToggleBlockAimDownSights`). The option's
///   record (`FUN_14488bbc0`) takes the option's value (`FUN_1448a2460`); while it is off, the
///   answer is the input record's bit of the input (`FUN_142a23f30`, [`INPUT_HELD`]): the third
///   argument's input, or the second's when the fourth or the fifth argument is true. The server
///   does not have the player's options: it takes each at its default, which the options'
///   constructor `FUN_14457ccc0` sets (`m_toggleBlockAimDownSights`, `+0x2fc` of
///   `SerializedOptionsData`, as its reflection `FUN_1445ae0e0` names it: off).
const INPUT_HELD_THROUGH_OPTION: u64 = 0x1_4489_a220;
const OPTION_SECOND_INPUT: usize = 1;
const OPTION_THIRD_INPUT: usize = 2;
const OPTION_FOURTH_FLAG: usize = 3;
const OPTION_FIFTH_FLAG_ON_STACK: usize = 0;
const OPTION_FIFTH_FLAG_ARGUMENT: u8 = 5;
/// - the ctx's entry `0x1498` (`FUN_144899de0`): whether the stack config variable named by the
///   second argument (a C string) is set. The client gets the global
///   `Javelin::ActionListComponentStackConfigManager` by its type name and asks it for the
///   variable (`FUN_1448afe30`). The manager asks the stack config's layers for the name (the
///   remote config layers: `StackConfig::LayerRemote`, `FUN_14085e300`). The host answers from
///   the server's own layers ([`PlayerHost::new`]), the ones the client gets from this server,
///   and gives the client's own default for a name no layer has
///   ([`KeyStack::client_switch`]); a value other than true or false stops the run.
const STACK_CONFIG_FLAG: u64 = 0x1_4489_9de0;
/// The argument of [`STACK_CONFIG_FLAG`] that names the variable.
const STACK_CONFIG_NAME: usize = 1;
/// The client's reader of a wide prefix-coded integer from a stream (`FUN_14087b910`, the
/// record reader's for mask bit 0): (_, status, out, stream). It reads the first byte if the
/// stream has one; the count of its leading 1 bits is the count of extra bytes, little-endian
/// above the first byte's bits that are left (the format of
/// [`nw_messages::wire::Reader::wide_prefixed`]). With all of them it writes the integer at
/// `out`, sets the status's byte 1 and moves the stream's cursor past them; else it writes 1 to
/// the status's word, with the cursor past the first byte when the stream had one. It gives the
/// status. The host answers it: on a stream with no first byte the client's code tests a byte
/// it never read, so the table leaves the function out.
const WIDE_PREFIXED_READ: u64 = 0x1_4087_b910;
const WIDE_READ_STATUS: usize = 1;
const WIDE_READ_OUT: usize = 2;
const WIDE_READ_STREAM: usize = 3;
const WIDE_READ_DONE: i64 = 1;
const WIDE_READ_FAILED: u128 = 1;
const WIDE_PREFIXED_MOST_BYTES: i64 = 9;
/// Whether the input record (the first argument) holds an input (the second): its bit in the
/// record's words (`FUN_142a23f30`). The host runs the client's code for it.
const INPUT_HELD: u64 = 0x1_42a2_3f30;
/// The ALC interface's entry `0x450` (`FUN_14483ed20`): (interface, vector out); the place of the
/// player's transform. The host runs the client's code for it.
const OWN_PLACE: u64 = 0x1_4483_ed20;
/// The client functions the host runs on the machine: the table holds them.
pub const HOST_RUNS: [u64; 6] = [
    INPUT_HELD,
    OWN_PLACE,
    RECORD_CONSTRUCTOR,
    RECORD_COPY,
    RECORD_READER,
    RECORD_DESTRUCTOR,
];
/// The client functions the host answers: the table leaves them out, so that the machine asks
/// the host for them.
pub const HOST_FUNCTIONS: [u64; 123] = [
    PLAYER_FLAG,
    super::items::ALIAS_IS_WEAPON,
    super::items::WEAPON_NEEDS_MET,
    super::extras::ANALYTICS_JUMP.1,
    super::extras::IN_GROUP,
    super::extras::ATTRIBUTE,
    super::extras::PERFORMANCE_GRADE_IS,
    super::extras::INSTRUMENT,
    super::extras::INSTRUMENT_IS,
    super::extras::GAIN_CHARGE,
    super::extras::CLIENT_PARTS[0],
    super::extras::CLIENT_PARTS[1],
    super::extras::CLIENT_PARTS[2],
    super::extras::CLIENT_PARTS[3],
    super::extras::CLIENT_PARTS[4],
    super::extras::CLIENT_PARTS[5],
    super::extras::CLIENT_PARTS[6],
    super::extras::END_STATUS_EFFECTS,
    super::extras::KEEP_JUMP_MODIFIER,
    super::items::CONSUMABLE_COOLDOWN,
    super::extras::LOG_FORMAT,
    super::extras::INTERACTION_AVAILABLE,
    super::extras::LOG_CORE,
    super::extras::LOG_CHANNEL,
    super::extras::LOG_LINE,
    super::extras::INTERACTION_TAG,
    super::spells::LOCKED_IN_REACH,
    ALC_FACET_FLAG,
    LOG_TAKES,
    super::settings::READ_SWITCH,
    super::settings::READ_NUMBER,
    super::extras::PAPERDOLL_TOOL_OUT,
    super::extras::CAMP_PLACED,
    super::extras::CAMP_TURNED,
    super::extras::ALIGN_TO_INTERACTION,
    super::extras::LEAVE_INTERACTION,
    super::extras::PAY_MANA,
    super::extras::GATHERING_TOOL_AWAY,
    super::extras::GATHERING_TAG,
    super::extras::LEAVE_CRAFTING,
    super::extras::ANALYTICS_EVENT,
    super::extras::ANALYTICS_SENDS.1,
    super::extras::TOOL_OUT,
    super::extras::SHOW_LOADOUT,
    super::extras::MUSIC,
    super::extras::TOOL_AWAY,
    super::extras::CRAFTING_TAG,
    super::extras::CLIENT_SCREEN[8],
    super::extras::CLIENT_SCREEN[9],
    super::extras::CLIENT_SCREEN[10],
    super::hands::CONSUME_SLOT_SET,
    super::hands::CONSUME_SLOT_CLEARED,
    ENTITY_OF_TRANSFORM,
    ENTITY_TRANSFORM,
    super::extras::CLIENT_SCREEN[0],
    super::extras::CLIENT_SCREEN[1],
    super::extras::CLIENT_SCREEN[2],
    super::extras::CLIENT_SCREEN[3],
    super::extras::CLIENT_SCREEN[4],
    super::extras::CLIENT_SCREEN[5],
    super::extras::CLIENT_SCREEN[6],
    super::extras::CLIENT_SCREEN[7],
    super::extras::NEW_ENTITY_ID,
    super::extras::TAKE_ITEM,
    super::extras::LOAD_AMMO,
    super::extras::LOAD_SLOT_AMMO,
    super::extras::MANA_STOPS,
    super::extras::HITS_FORGOTTEN,
    super::spells::AIM,
    super::spells::AIM_ENDS,
    super::spells::PLACE,
    super::spells::CAST,
    super::extras::COUNT_COLLISION_IGNORE,
    super::extras::PAY_STAMINA,
    super::extras::RUNS_AGAIN,
    super::step_classes::CLASS_SYSTEM,
    super::step_classes::EACH_CLASS,
    STATUS_EFFECT_PUT_ON,
    STATUS_EFFECT_HELD,
    STATUS_EFFECT_CATEGORY_HELD,
    STATUS_EFFECT_END,
    INPUT_HELD_THROUGH_OPTION,
    FACET_RESIZE,
    PAPERDOLL_SLOT_ITEM,
    PAPERDOLL_SHEATHED,
    ITEM_DEFINITION,
    STACK_CONFIG_FLAG,
    WIDE_PREFIXED_READ,
    GAME_EVENT,
    FISHING_STATE_IS,
    ENCUMBERED,
    super::buses::ABILITY_DISABLED,
    super::buses::AIM_MARK,
    super::buses::MOUNT_ALLOWED,
    super::buses::STORAGE_IS_OPEN,
    super::buses::WEAPON_GLOW,
    super::buses::WEAPON_GLOWS,
    super::extras::CAMERA_STATE,
    super::extras::EMOTE_BARRED,
    super::extras::ITEM_ANIMATION_PLAYS,
    super::extras::ITEM_ANIMATION_STARTS,
    super::extras::ITEM_ANIMATION_STOPS,
    super::extras::SET_STEALTH,
    super::extras::STAMINA_STOPS,
    super::extras::STAMINA_DELAY,
    super::extras::GUARD,
    super::extras::GRIT_FULL,
    super::extras::INTERACTION_BARRED,
    super::extras::EFFECT_PREDICTION,
    super::extras::AIM_MARK_SHOWN,
    super::extras::AIM_MARK_AMMO,
    super::extras::LOCAL_PLAYER_FLAG,
    super::extras::ITEM_SOUND_STARTS,
    super::extras::ITEM_SOUND_SWITCHES,
    super::extras::ITEM_SOUND,
    super::extras::CONTROLLER_ARC,
    super::hands::SHEATHE,
    super::hands::SET_ACTIVE,
    super::items::WEAPON_OF_HOLD,
    super::items::ITEM_EQUIPPABLE,
    super::components::STAT_MULTIPLIER,
    super::components::SPEED_MULTIPLIER,
    super::components::ALC_SERVER_STATE,
];

/// `FUN_146167130`: (module, level); whether the client's log takes lines of the level. The
/// server keeps no log of the client's code.
const LOG_TAKES: u64 = 0x1_4616_7130;
/// The ctx's entry `0x14c8` (`0x1448981e0`): the `PlayerComponent`'s byte `+0x288`. The
/// constructor clears it and nothing sets it.
const PLAYER_FLAG: u64 = 0x1_4489_81e0;
/// The client functions with the same answer every time.
const CONSTANT_ANSWERS: [(u64, bool); 6] = [
    (PLAYER_FLAG, false),
    (ALC_LOCAL_PLAYER, true),
    (ALC_FACET_FLAG, false),
    (LOG_TAKES, false),
    (super::extras::RUNS_AGAIN, false),
    (super::buses::ABILITY_DISABLED, false),
];
/// The ctx's entry `0x8f0` (`FUN_1448a4810`): (ctx, event, number, parameter); sends the event
/// (`CAGE.OutOfStamina`) to the client's own screens. The server has none, so it does nothing.
const GAME_EVENT: u64 = 0x1_448a_4810;
/// The ctx's entry `0x1518` (`FUN_144897bc0`): (ctx, state); whether the fishing state is the one
/// asked for. The client reads it from its current input record (`+0x470`); that is only a claim,
/// so the server gives the state it checked ([`super::components::PlayerState::fishing`]).
const FISHING_STATE_IS: u64 = 0x1_4489_7bc0;
/// The ctx's entry `0x1330` (`FUN_144897990`): (ctx, share, immobilized, most); asks the
/// `PlayerComponent`'s interface (entry `0x68`) whether the bag weighs more than a share of its
/// limit: the second argument, a float, or with the third [`IMMOBILIZED_SCALE`] (the
/// `PlayerDataManager`'s entry `0x618`: the same read as `IfEncumbered`, `FUN_142c0faf0`). The
/// fourth takes the manager's entry `0x620`, which the server does not know: it stops the run.
const ENCUMBERED: u64 = 0x1_4489_7990;
/// `Encumbrance Immobilization Modifier` (`playerbaseattributes.pbadb`).
const IMMOBILIZED_SCALE: f32 = 1.5;
const ENCUMBERED_SHARE: usize = 1;
const ENCUMBERED_IMMOBILIZED: usize = 2;
const ENCUMBERED_MOST: usize = 3;
const ENCUMBERED_MOST_ARGUMENT: u8 = 4;
const CTX_PLAYER_COMPONENT: i64 = 0x68;
const PLAYER_COMPONENT_INTERFACE: i64 = 0x98;
const PLAYER_ENCUMBERED_ENTRY: i64 = 0x68;
/// The ALC interface's entry `0x938` (`FUN_14483fc30`), a float: the water's surface at the body,
/// at least the ALC's `+0x18b8`. The ALC's constructor `FUN_14482b130` sets that to the least
/// positive float, and nothing else writes it. The surface is the first of the three fields of a
/// `region.waterqt` cell (`FUN_146a0f1d0`; the floor is `FUN_146a0f1b0`, the flags
/// `FUN_146a0f180`). The ctx's entry `0x1020` asks it: the swim test `FUN_1421ad840` wants the
/// feet 1.4 m under it.
const WATER_HEIGHT: u64 = 0x1_4483_fc30;

/// Where the ALC's component cache starts: the interface's entry `0x8f0` (`FUN_14483c1e0`:
/// interface `+0xe68`) gives it. The ALC's activate (`FUN_144843310`, through `FUN_145bde1d0`)
/// fills each of its fields with the component of the entity of one type id (research
/// findings 2026-12-20, the entity component cache), 0 when the entity has none. The player
/// slice (`slices/player.dynamicslice`, build 25810808) has every one but four
/// ([`ABSENT_COMPONENTS`]). The server gives the player an object for each one it has; the
/// fields of a component that no entry here names are none the server has, so a read of one
/// stops the run. The fields with values the script reads:
const ALC_COMPONENTS: i64 = 0xf00;
/// The cache's fields, one qword each.
const CACHE_FIELDS: i64 = 0x1a8;
/// The cache's components the player slice has none of: `BotComponent` (0x30),
/// `GatherableControllerComponent` (0x90), `AITargetSelectorComponent` (0x178) and
/// `BlackboardComponent` (0x188).
const ABSENT_COMPONENTS: [i64; 4] = [0x30, 0x90, 0x178, 0x188];
/// - the `PaperdollComponent`;
const COMPONENT_PAPERDOLL: i64 = 0x8;
/// - the `TraversalComponent` (`FUN_14416f780`);
const COMPONENT_TRAVERSAL: i64 = 0x40;
/// - the `CharacterComponent` (`FUN_141798d90`).
const COMPONENT_CHARACTER: i64 = 0x48;
/// - the `BuilderComponent` (`FUN_1406c1220`; type id getter `FUN_1428455c0`).
const COMPONENT_BUILDER: i64 = 0xb8;
/// - the `OwnershipMessageComponent` (`FUN_14394e540`; type id getter `0x143b476f0`).
const COMPONENT_OWNERSHIP_MESSAGE: i64 = 0x150;
/// A faceted component's reference to its own entity (a `LocalEntityRef`; the faceted base's
/// constructor `FUN_141619050` puts its table here) and its client facet (`FUN_1447c9060`
/// makes the `BuilderComponentClientFacet` and keeps it here). The ctx's entry `0x13c8`
/// (`FUN_14489a040`, the same read as `ActionConditionIfStructureIsInValidLocation`,
/// `FUN_142c4d950`) resolves the reference, asserts that the facet and the reference's name
/// are there, and asks the facet. The ctx's constructor's step `FUN_14248e590` asks it in each
/// update, so on retail both are always there (Observed). The reference names the component's
/// own entity, the main entity of the player prefab (Inferred: the faceted base holds it, and
/// the ALC's entity, which holds the component cache, is the main entity).
const FACETED_OWN_ENTITY: i64 = 0x38;
pub(super) const FACETED_FACET: i64 = 0x80;
/// The table of a `LocalEntityRef` and its fields (`FUN_1417db510` reads them): the entity,
/// its name (a C string), the count of the name's holds and the entity's id. `FUN_1417db510`
/// gives the entity at once when it and a name are there, and none when the id is
/// [`NO_ENTITY`].
const ENTITY_REF_TABLE: i64 = 0x1_47fc_5f90;
const ENTITY_REF_ENTITY: i64 = 0x8;
const ENTITY_REF_NAME: i64 = 0x10;
const ENTITY_REF_HOLDS: i64 = 0x18;
const ENTITY_REF_ID: i64 = 0x20;
pub(super) const NO_ENTITY: u128 = 0xffff_ffff;
/// The name of the player prefab's main entity.
const MAIN_ENTITY_NAME: &str = "RootPlayer";
/// The name of the prefab's child that has the paperdoll.
const INVENTORY_ENTITY_NAME: &str = "Inventory";
/// The builder's client facet's structure interface and its table (the facet's constructor
/// `FUN_1447c5d20`), and the reference to the structure the player places (`+0x80`, the same
/// constructor: no entity, no name, id [`NO_ENTITY`]). The interface's entry `0x70`
/// (`FUN_1447cc2e0`) is false when the reference names no entity, so a player who places
/// nothing has no structure in a valid place.
const BUILDER_STRUCTURE_INTERFACE: i64 = 0x58;
const BUILDER_STRUCTURE_TABLE: i64 = 0x1_4837_d0a8;
const BUILDER_STRUCTURE: i64 = 0x80;
/// The builder's state, `playerBuilderState` of its replicated state
/// ([`nw_messages::BuilderState`]): the facet's `FUN_1447d2ac0` sets it (`0x1447d2b11`), and
/// the ctx's entry `0x13b8` (`FUN_144899ae0`) asks whether it is 1 or 2 (`FUN_1447cc000`,
/// `FUN_1447cc280`).
const BUILDER_STATE: i64 = 0x98;
/// Whether the player places a structure: the client sets it with its HUD value
/// `Hud.LocalPlayer.BuildMode.IsPlacingStructure` when its own placement starts
/// (`FUN_1447d0d70`) and ends (`FUN_1447c8460`), and the component's constructor
/// `FUN_1447c5c70` clears it (Observed: the writers of the builder's `+0x9c` in
/// `0x1447c0000..0x1447e0000`). The server learns of a placement only from its request, so
/// the server's script has it clear (Inferred).
const BUILDER_PLACING: i64 = 0x9c;
/// The character component's shape (`m_shape`, its reflection `FUN_1417601d0`): the address of
/// a shape configuration.
const CHARACTER_SHAPE: i64 = 0x188;
/// The character component's collider configurations (`m_characterColliderConfigs`, a vector:
/// its start and its end). `FUN_141713140` takes [`CHARACTER_SHAPE`] when it is empty, and the
/// player slice (`slices/player.dynamicslice`, build 25810808) holds none.
const CHARACTER_COLLIDERS_START: i64 = 0x258;
const CHARACTER_COLLIDERS_END: i64 = 0x260;
/// The capsule shape configuration's middle line and radius, m (`m_height`, `m_radius`; its
/// reflection `FUN_141773d90`); the player slice's are 0.8 and 0.41
/// ([`PLAYER_CAPSULE_LINE_M`], [`PLAYER_RADIUS_M`]).
const SHAPE_LINE: i64 = 0x10;
const SHAPE_RADIUS: i64 = 0x14;
/// The traversal component's resize params (`m_characterControllerResizeParams`, its
/// reflection `FUN_14416bc60`), and in them the half lines of the shapes other than the
/// standing one (`m_crouchCapsuleHalfHeight`, `m_crawlCapsuleHalfHeight`,
/// `m_mountCapsuleHalfHeight`; reflection `FUN_14416b760`).
const TRAVERSAL_RESIZE: i64 = 0x108;
const RESIZE_HALF_LINES: [(CapsuleShape, i64); 3] = [
    (CapsuleShape::Crouch, 0x8),
    (CapsuleShape::Prone, 0xc),
    (CapsuleShape::Mount, 0x10),
];
/// The paperdoll component's tables, as its constructor `FUN_14670b4f0` sets them: its table at
/// `+0` and its interface's at `+0x98`. The script's weapon tests (the ctx's entries `0xba0`,
/// `0xbc8` and the other item class tests) ask the table's entry `0x118` (`FUN_14682f420`) for
/// the slot of a slot alias, which asks the interface's entry `0x78` (`FUN_1467eb620`): client
/// code the machine runs, on the active map and the items in the slots.
const PAPERDOLL_TABLE: i64 = 0x1_4853_a220;
pub(super) const PAPERDOLL_INTERFACE: i64 = 0x98;
const PAPERDOLL_INTERFACE_TABLE: i64 = 0x1_4853_a6d8;
/// The paperdoll's slot maps, one bit per slot id in a qword: the active map (`+0x1c8`), the
/// sheathe map (`+0x1d0`) and the attached map (`+0x1d8`). The replica reader `FUN_146772d80`
/// copies the replica's `activeMap` to the first; it compares the replica's `sheatheMap` and
/// `itemSlotsAttachmentStatus` (the field names: the replica's constructor `FUN_14670e8e0`) with
/// the other two and sets each bit that differs (the interface's entry `0xa8` and the table's
/// entry `0x248`). The server fills them with the maps it sends the client.
pub(super) const PAPERDOLL_ACTIVE: i64 = 0x1c8;
/// The paperdoll's slot database (its asset's data, which the constructor's `FUN_1469272f0`
/// keeps), from the slot database the player slice names
/// ([`nw_content::player_script::PlayerScript::paperdoll_slots`]): its list of slot data from
/// `+0x50` to the end at `+0x58`, which `FUN_146841840` walks for a slot (the table's entry
/// `0x118` asks it of a slot that is no alias). A slot's data is [`SLOT_DATA_BYTES`] bytes: its
/// slot at `+0x8` and its four flags from `+0xc` (`SlotData`, `FUN_1468f6390`).
const PAPERDOLL_SLOT_DATABASE: i64 = 0x25b0;
const SLOT_DATABASE_FIRST: i64 = 0x50;
const SLOT_DATABASE_END: i64 = 0x58;
const SLOT_DATA_BYTES: i64 = 0x10;
const SLOT_DATA_SLOT: i64 = 0x8;
const SLOT_DATA_FLAGS: i64 = 0xc;
pub(super) const PAPERDOLL_SHEATHED_MAP: i64 = 0x1d0;
pub(super) const PAPERDOLL_ATTACHED: i64 = 0x1d8;
/// The paperdoll's equip load category, a byte: the paperdoll's update `FUN_146957d50` stores
/// there what its interface's entry `0x100` (`FUN_1467f7da0`) gives: 3 above the overburdened
/// percent (`+0x2774`), 2 from the slow percent (`+0x2770`), 1 from the normal percent
/// (`+0x276c`), else 0, of the load's percent of the most load. The interface's entry `0xf8`
/// (`FUN_1467f7d90`, which the ctx's entry `0x1090` asks) reads it, and the script puts on the
/// equip-load status effects of the category. The server fills it with its own category
/// ([`crate::EquipLoad`], in the client's order).
const PAPERDOLL_EQUIP_LOAD: i64 = 0x2690;
/// The scale of the body's moves that the ctx's entry `0xa00` takes from the paperdoll's entry
/// `0x1b8` (`0x1467f7f30`), a float: the constructor `FUN_14670cb20` sets it to 1. The script
/// (the ctx's entry `0xb50`) sets it to the scale of the equip load category and back to 1
/// through the entries `0x1c0` and `0x1c8`.
const PAPERDOLL_MOVE_SCALE: i64 = 0x268c;
/// The paperdoll's copy of its `EncumbranceLimits` row (`+0x2698`, `FUN_14688dd90`): the move
/// scale of each category, and whether the row was found. The `EquipLoadMoveSpeedMult` columns
/// of the row `Player` are all 1 (Observed; that these four are those columns is Inferred).
const PAPERDOLL_LOAD_MOVE_SCALES: i64 = 0x26c8;
const PAPERDOLL_LIMITS_FOUND: i64 = 0x2820;
const NO_MOVE_SCALE: f32 = 1.0;
/// Whether the player may not swap loadouts, a byte. Its setter is the table's entry `0x1e0`
/// (`0x146927eb0`), which the action lists' `DisableLoadoutSwapping` (`FUN_142aee360`) calls
/// too, and the swap's test `FUN_14679e160` refuses while it is set. The script sets it in a
/// fight with the loadout screen closed (`FUN_14248a190`, through the ctx's entry `0xf78`).
pub(super) const PAPERDOLL_SWAPS_BARRED: i64 = 0x2afa;
/// The paperdoll's weapon states, one for each of [`AMMO_SLOTS`] (`0x1485175a8`): the loaded
/// ammo is the byte at a state's `+0x10` (the interface's entry `0x338`, `0x146801950`, gives
/// it for the slot, which the ctx's entry `0x10a8` asks; `FUN_1467ad0e0` takes the ammo of a
/// shot from it, and `FUN_1468394a0` sets it from the server's state).
const PAPERDOLL_WEAPON_STATES: i64 = 0x2850;
const WEAPON_STATE_BYTES: i64 = 0x60;
const WEAPON_STATE_AMMO: i64 = 0x10;
const AMMO_SLOTS: std::ops::RangeInclusive<u32> = 0x18..=0x1a;
/// The table's entry `0x130` (`FUN_146800290`): the address of the hold of the item in a slot
/// below [`PAPERDOLL_SLOTS`] (the item, then its count's holder; `FUN_14682fd10` finds it in the
/// paperdoll's item map), and for any other slot, and a slot with no item, the address of an
/// empty hold (`FUN_14666c290`). The host answers it from the items the server's player wears.
const PAPERDOLL_SLOT_ITEM: u64 = 0x1_4680_0290;
const PAPERDOLL_SLOTS: u32 = 0x32;
/// The interface's entry `0xa0` (`FUN_14684eb80`): whether a slot of at most [`LAST_SLOT`]
/// (`FUN_145c6a7a0`) is sheathed, from the paperdoll's own sheathe map or, while the paperdoll's
/// client facet predicts, from the replica's `sheatheMap` (the facet's `+0x500`, then `+0x7d0`).
/// On the server both are the map the server sends, so the host answers from the paperdoll's
/// sheathe map.
const PAPERDOLL_SHEATHED: u64 = 0x1_4684_eb80;
const LAST_SLOT: i32 = 0x31;
/// An item's table's entry `0x140`, `FUN_145c48e50`, which the tables of the item classes hold
/// there: the item's definition, the item database's record of the item's id (`+0x40`), from
/// its `+0x2f8`. The table of the server's items holds this entry alone, and the host answers
/// it.
const ITEM_DEFINITION_ENTRY: i64 = 0x140;
const ITEM_DEFINITION: u64 = 0x1_45c4_8e50;
/// The definition's item classes, which `FUN_145c5f680` tests: a bit per class number
/// ([`nw_content::player_script::PlayerScript::item_classes`]), in [`ITEM_CLASS_WORDS`] words
/// from `+0x98`.
const DEFINITION_CLASSES: i64 = 0x98;
const ITEM_CLASS_WORDS: usize = 6;
/// An item hold's fields: the item, then the holder of its count.
const HOLD_ITEM: i64 = 0x0;
/// The item stack of a slot: the hold is at `+0x8`, and the stack's count, a dword, at `+0x1c`
/// (`FUN_145c6bc00` says whether a stack has an item).
pub(super) const STACK_HOLD: i64 = 0x8;
const STACK_COUNT: i64 = 0x1c;
const STACK_BYTES: u32 = 0x20;
/// The host's first objects, which [`PlayerHost::new`] makes: the hold of no item (in a stack
/// of zeros), and the table of the server's items, which [`make_player`] fills
/// ([`ITEM_DEFINITION_ENTRY`]).
const EMPTY_HOLD: Address = Address {
    region: Region::Object(0),
    offset: STACK_HOLD,
};
const ITEM_TABLE: Address = Address {
    region: Region::Object(1),
    offset: 0,
};

/// The ctx's fields its constructor `FUN_144889e30` sets to a component of the cache (the ctx
/// field, the cache field): `PaperdollComponent`, `PlayerComponent`, `GritComponent`,
/// `StatusEffectsComponent`, `StatMultiplierTableComponent`, `StaminaComponent`,
/// `ManaComponent`, `CooldownTimersComponent`, `MagicComponent`, `GatheringComponent`,
/// `InteractorComponent`, `CraftingComponent`, `MusicalPerformancePlayerComponent`,
/// `EmoteControllerComponent`, `ActivateVirtualInputComponent`, `MountComponent`,
/// `ChargeComponent`, `StealthInvisibilityComponent` and `PointsAccumulatorComponent`. It
/// takes its other fields from `+0x60` to `+0x1a8` from the own entity's bus handlers and the
/// ALC's entry `0x8a0`; the server fills none of them, so a read of one stops the run.
const CTX_COMPONENTS: [(i64, i64); 19] = [
    (0x60, 0x8),
    (0x68, 0x0),
    (0x70, 0xd8),
    (0x78, 0xc8),
    (0x88, 0x108),
    (0x90, 0xd0),
    (0x98, 0xe8),
    (0xa0, 0xf8),
    (0xa8, 0xf0),
    (0xb8, 0x88),
    (0xd0, 0x68),
    (0xd8, 0x70),
    (0xe0, 0x158),
    (0xf0, 0xc0),
    (0x120, 0x100),
    (0x130, 0x170),
    (0x140, 0x140),
    (0x170, 0x190),
    (0x178, 0x1a0),
];

/// The ctx's tables and its ALC, as its constructor `FUN_144889e30` sets them: its table at
/// `+0`, the tables of its parts at `+0x8` and `+0x30`, and the ALC at `+0x58`.
pub(super) const CTX_TABLE: i64 = 0x1_4839_0380;
const CTX_SECOND_TABLE_AT: i64 = 0x8;
const CTX_SECOND_TABLE: i64 = 0x1_4839_1c30;
const CTX_THIRD_TABLE_AT: i64 = 0x30;
const CTX_THIRD_TABLE: i64 = 0x1_4839_1c40;
const CTX_ALC: i64 = 0x58;
/// The ctx's fields the constructor sets to 0 before any other: `param_1[2..=5]` and
/// `param_1[7..=10]`.
const CTX_CLEARED: [i64; 8] = [0x10, 0x18, 0x20, 0x28, 0x38, 0x40, 0x48, 0x50];
/// The ctx's fields the constructor sets to `0xffffffff` (`param_1[0x34]`, `param_1[0x38]`).
const CTX_NONE: [i64; 2] = [0x1a0, 0x1c0];
const NONE_INDEX: u128 = 0xffff_ffff;
/// The ctx's byte the constructor clears (`*(char *)(param_1 + 0x39)`), and its two qwords
/// after it (`+0x1cc`, `+0x1d4`).
const CTX_CLEARED_BYTE: i64 = 0x1c8;
const CTX_CLEARED_AFTER_BYTE: [i64; 2] = [0x1cc, 0x1d4];

/// The client's input record (`0x490` bytes): its constructor `FUN_142a1e3a0`, its copy
/// `FUN_142a21900(target, source)`, its reader `FUN_142a26d30(status, before, record, stream)`
/// and its destructor `FUN_142a1f9a0`. The reader copies the record before into the record (the
/// copy rule), then reads the fields the record's mask names from the stream, as the client's
/// input reader `FUN_142a2f430` reads the records of an input one after another, the first after
/// a new record. The host runs this code ([`HOST_RUNS`]), so the record holds each field where
/// the client's own code puts it.
const RECORD_CONSTRUCTOR: u64 = 0x1_42a1_e3a0;
const RECORD_COPY: u64 = 0x1_42a2_1900;
const RECORD_READER: u64 = 0x1_42a2_6d30;
const RECORD_DESTRUCTOR: u64 = 0x1_42a1_f9a0;
const RECORD_BYTES: u32 = 0x490;
/// The reader's status: its byte 1 is set when the record was read whole.
const READ_WHOLE: i64 = 1;
/// The stream the record code reads (`FUN_1408787b0`): its end at `+0x8` and its cursor at
/// `+0x10`.
const STREAM_END: i64 = 0x8;
const STREAM_CURSOR: i64 = 0x10;
/// The input record's fields the server sets itself:
/// - the control byte (mask bit 1);
const RECORD_CONTROL: i64 = 0x8;
/// - and the record's input words it reads back for the input history: a vector of 32-bit words
///   (start `+0x30`, end `+0x38`), which the slots reader `FUN_142a2f9c0` fills and
///   `FUN_142a23f30` tests (bit `n % 32` of word `n / 32`).
const RECORD_WORDS_START: i64 = 0x30;
const RECORD_WORDS_END: i64 = 0x38;
/// The record's flags, and the one of a body that slows with its layer: the client's builder
/// `FUN_142a24660` takes it from the body state that the record before left (`+0x612`), and its
/// frame step `FUN_144838490` and its script (`FUN_144893e70`) then take the time of the record by
/// the speed of the layer.
const RECORD_FLAGS: i64 = 0;
const FLAG_BODY_SLOWS: u128 = 1;
const WORD_BYTES: i64 = 4;
const WORD_BITS: u32 = u32::BITS;
/// The control byte of a player that no status effect holds back: bits 0 to 3 set (sprint,
/// 1, navigate, dodge) and bits 4 and 5 (silenced, stunned) clear. The client's record builder
/// `FUN_142a2e1a0` clears bits 0 to 3 while a status effect holds flag 1, 2, 3 or 5, and sets
/// bits 4 and 5 while one holds flag 6 or 7 (research findings 2026-12-20, section 6).
pub const CONTROL_FREE: u8 = 0b1111;

/// A host object: the bytes the server filled or the client's code wrote, and where they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Object {
    bytes: Pieces,
    filled: Spans,
}

/// The state of an input the input history holds for the current record (the history's
/// `+0x1c8`): the records the input has been in it for, and whether it is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct InputState {
    records: u8,
    on: bool,
}

impl InputState {
    /// The state after one more record, as the history's tick `FUN_14651c120` moves it on: an
    /// input that turns on or off starts counting again, an input that is on counts one more
    /// record, and an input that stays off keeps its state.
    fn after(self, on: bool) -> Self {
        if !on && !self.on {
            return self;
        }
        self.counted(on)
    }

    /// The state with one more record counted in it, also while it stays off (`FUN_146516e40`).
    fn counted(self, on: bool) -> Self {
        let records = if on == self.on { self.records } else { 0 };
        Self {
            records: records.saturating_add(1).min(MOST_RECORDS),
            on,
        }
    }

    /// The state as the ring holds it: the records in the low byte, whether it is on in the
    /// high byte.
    fn bits(self) -> u128 {
        u128::from(self.records) | u128::from(self.on) << u8::BITS
    }
}

/// The server's objects of one player script.
#[derive(Debug, Clone)]
pub struct PlayerHost {
    objects: Vec<Object>,
    entity: u64,
    /// The name CRC of each input, by number.
    inputs: Vec<u32>,
    /// The state of each input at the current record, by number.
    states: Vec<InputState>,
    /// The shape of the player's character, as the script last asked for it.
    shape: CapsuleShape,
    /// The objects of the item of each slot the player wore one in ([`set_gear`]).
    worn: BTreeMap<u32, WornObjects>,
    /// What the script asks of each worn item past its classes, by slot.
    pub(super) item_facts: BTreeMap<u32, ItemFacts>,
    /// The tag lists made for the script, by their tags.
    pub(super) tag_lists: BTreeMap<Vec<String>, Address>,
    /// The id CRCs of the status effects the script put on, in order, since the server last
    /// took them.
    status_effects: Vec<u32>,
    /// The status effects the player holds ([`PlayerHost::set_status_effects`]).
    pub(super) held_status_effects: Vec<HeldStatusEffect>,
    /// The status effect ends the script asked for, in order, since the server last took them.
    status_effect_ends: Vec<StatusEffectEnd>,
    /// The server's remote config layers, as one key stack ([`STACK_CONFIG_FLAG`]).
    stack_config: KeyStack,
    /// The component interfaces the server answers ([`super::components`]).
    pub(super) components: super::components::Components,
    /// The water's surface at the body, none where there is no water.
    water_height_m: Option<f32>,
    /// The round trip of the player's network, as its last input says it
    /// ([`nw_messages::InputHead::round_trip`]).
    pub(super) round_trip: Duration,
    /// The bus handlers the server answers ([`super::buses`]).
    pub(super) buses: super::buses::PlayerBuses,
    /// The ctx's interactor handler, once the ctx is made.
    pub(super) interactor: Option<Address>,
}

/// What a [`PlayerHost`] keeps from record to record. The rest is the server's values, which
/// each record sets again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct HostChanges {
    objects: Vec<Object>,
    states: Vec<InputState>,
    shape: CapsuleShape,
    worn: BTreeMap<u32, WornObjects>,
    tag_lists: BTreeMap<Vec<String>, Address>,
    kept: super::components::KeptComponents,
    interactor: Option<Address>,
}

/// A status effect the player holds, as the client's `StatusEffectsComponent` knows it: the
/// lower-case CRC of its id and of each of its categories (`EffectCategories`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldStatusEffect {
    /// The id's CRC.
    pub id: u32,
    /// The categories' CRCs.
    pub categories: Vec<u32>,
    /// How many times it is stacked.
    pub stacks: u8,
    /// What it does to a jump (`JumpModType`, `JumpModScalar`).
    pub jump: Option<JumpModifier>,
    /// it is over in this record ([`super::extras::END_STATUS_EFFECTS`])
    pub over: bool,
}

/// An end of a status effect the script asks for ([`STATUS_EFFECT_END`]): the server ends it
/// only when the effect is `IsClientPredicted` and the player holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusEffectEnd {
    /// The id's CRC.
    pub id: u32,
    /// One stack of it (`FUN_14403d230`), else all of it (`FUN_14403d0a0`).
    pub one_stack: bool,
}

/// The objects of the item in a paperdoll slot: its hold, the item and its definition.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct WornObjects {
    hold: Address,
    item: Address,
    definition: Address,
}

impl PlayerHost {
    /// The host of the script of the player whose main entity's id is `entity` (`RootPlayer`, the
    /// ALC's entity, as the facets name it: [`nw_messages::facet`]), whose client's input
    /// actions are `inputs`, in input-number order
    /// ([`nw_content::player_abilities::PlayerAbilities::inputs`]), and whose server's remote
    /// config layers are `stack_config` (the layers the server gives the client).
    #[must_use]
    pub fn new(entity: u64, inputs: &[String], stack_config: KeyStack) -> Self {
        let mut empty_stack = Object::default();
        empty_stack.filled.add(0, STACK_BYTES);
        Self {
            objects: vec![empty_stack, Object::default()],
            entity,
            inputs: inputs
                .iter()
                .map(|name| name_crc(name.as_bytes()))
                .collect(),
            states: vec![InputState::default(); inputs.len()],
            shape: CapsuleShape::Default,
            worn: BTreeMap::new(),
            status_effects: Vec::new(),
            held_status_effects: Vec::new(),
            status_effect_ends: Vec::new(),
            stack_config,
            components: super::components::Components::default(),
            item_facts: BTreeMap::new(),
            tag_lists: BTreeMap::new(),
            water_height_m: None,
            round_trip: Duration::ZERO,
            buses: super::buses::PlayerBuses::default(),
            interactor: None,
        }
    }

    /// What this host keeps from record to record.
    pub(super) fn changes(&self) -> HostChanges {
        HostChanges {
            objects: self.objects.clone(),
            states: self.states.clone(),
            shape: self.shape,
            worn: self.worn.clone(),
            tag_lists: self.tag_lists.clone(),
            kept: self.components.kept(),
            interactor: self.interactor,
        }
    }

    /// Puts `changes` on this new host.
    pub(super) fn apply(&mut self, changes: HostChanges) {
        self.objects = changes.objects;
        self.states = changes.states;
        self.shape = changes.shape;
        self.worn = changes.worn;
        self.tag_lists = changes.tag_lists;
        self.components.keep(changes.kept);
        self.interactor = changes.interactor;
    }

    /// Sets what the ctx's bus handlers say of the player.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when a handler cannot be written.
    pub fn set_buses(&mut self, buses: super::buses::PlayerBuses) -> Result<(), MachineError> {
        super::buses::set(self, buses)
    }

    /// The number of the input action whose name CRC is `name`.
    pub(super) fn input_number(&self, name: u32) -> Option<u32> {
        let number = self.inputs.iter().position(|input| *input == name)?;
        u32::try_from(number).ok()
    }

    /// The client's switch `name` ([`STACK_CONFIG_FLAG`]).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::StackVariableNotFlag`] when a layer's value is not true or false.
    pub(super) fn switch(&self, name: &str) -> Result<bool, MachineError> {
        self.stack_config
            .client_switch(name)
            .ok_or_else(|| MachineError::StackVariableNotFlag(name.to_owned()))
    }

    /// The client's number `name` ([`super::settings`]).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::StackVariableNotNumber`] when a layer's value is not a number.
    pub(super) fn number_setting(&self, name: &str) -> Result<f32, MachineError> {
        self.stack_config
            .client_number(name)
            .ok_or_else(|| MachineError::StackVariableNotNumber(name.to_owned()))
    }

    /// Takes the id CRCs of the status effects the script put on since the last take, in order,
    /// for the server's status effects to put on.
    pub fn take_status_effects(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.status_effects)
    }

    /// Sets the status effects the player holds, which the script asks about.
    pub fn set_status_effects(&mut self, held: Vec<HeldStatusEffect>) {
        self.held_status_effects = held;
    }

    /// Puts one stack of the status effect `id` on the player, for the script's next questions,
    /// when it is one the client puts on itself.
    fn hold_predicted(&mut self, id: u32) {
        let Some(effect) = self.components.tables.predicted_effects.get(&id) else {
            return;
        };
        let held = &mut self.held_status_effects;
        if let Some(held) = held.iter_mut().find(|held| held.id == id) {
            held.stacks = held.stacks.saturating_add(1).min(effect.most_stacks);
        } else {
            held.push(HeldStatusEffect {
                id,
                categories: effect.categories.clone(),
                stacks: 1,
                jump: effect.jump,
                over: false,
            });
        }
    }

    /// Ends a status effect as `end` says, for the script's next questions, when it is one the
    /// client ends itself.
    fn end_predicted(&mut self, end: StatusEffectEnd) {
        if !self
            .components
            .tables
            .predicted_effects
            .contains_key(&end.id)
        {
            return;
        }
        self.held_status_effects.retain_mut(|held| {
            if held.id != end.id {
                return true;
            }
            held.stacks = held.stacks.saturating_sub(1);
            end.one_stack && held.stacks > 0
        });
    }

    /// Whether the player holds a status effect of the category with the CRC `category`.
    pub(super) fn holds_effect_of(&self, category: u32) -> bool {
        let mut held = self.held_status_effects.iter();
        held.any(|effect| effect.categories.contains(&category))
    }

    /// Takes the status effect ends the script asked for since the last take, in order, for the
    /// server's status effects to apply.
    pub fn take_status_effect_ends(&mut self) -> Vec<StatusEffectEnd> {
        std::mem::take(&mut self.status_effect_ends)
    }

    /// The shape of the player's character: standing until the script asks for another.
    #[must_use]
    pub const fn shape(&self) -> CapsuleShape {
        self.shape
    }

    /// A new object with no field.
    pub fn object(&mut self) -> Address {
        let id = ObjectId::try_from(self.objects.len()).unwrap_or(ObjectId::MAX);
        self.objects.push(Object::default());
        Address {
            region: Region::Object(id),
            offset: 0,
        }
    }

    /// Fills `size` bytes at `at`, an address of a host object, with `value`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when `at` is no host object's.
    pub fn fill(&mut self, at: Address, size: u32, value: Value) -> Result<(), MachineError> {
        let Region::Object(id) = at.region else {
            return Err(MachineError::NotAddress(Value::Address(at)));
        };
        let object = self.object_mut(id, at.offset)?;
        object.bytes.write(at.offset, size, value)?;
        object.filled.add(at.offset, size);
        Ok(())
    }

    /// A new object that holds `text` and the zero byte after it, as a C string.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the object cannot hold it.
    pub fn text(&mut self, text: &str) -> Result<Value, MachineError> {
        let at = self.object();
        for (offset, byte) in (0_i64..).zip(text.bytes().chain([0])) {
            self.fill(at.at(offset), BYTE, Value::Bits(u128::from(byte)))?;
        }
        Ok(Value::Address(at))
    }

    /// Fills `size` bytes at `at`, an address of a host object, with zeros.
    fn fill_zeros(&mut self, at: Address, size: u32) -> Result<(), MachineError> {
        let Region::Object(id) = at.region else {
            return Err(MachineError::NotAddress(Value::Address(at)));
        };
        self.object_mut(id, at.offset)?.filled.add(at.offset, size);
        Ok(())
    }

    /// What the script asks of the worn item at `item`.
    pub(super) fn facts_of(&self, item: Address) -> Result<&ItemFacts, MachineError> {
        self.worn
            .iter()
            .find(|(_, worn)| worn.item == item)
            .and_then(|(slot, _)| self.item_facts.get(slot))
            .ok_or(MachineError::NotAddress(Value::Address(item)))
    }

    /// The hold of the item in `slot`.
    pub(super) fn hold_of(&self, slot: i32) -> Address {
        u32::try_from(slot)
            .ok()
            .and_then(|slot| self.worn.get(&slot))
            .map_or(EMPTY_HOLD, |worn| worn.hold)
    }

    /// The objects of the item in `slot`, made the first time: its hold, the item with the
    /// table of the server's items, and its definition.
    fn worn_objects(&mut self, slot: u32) -> Result<WornObjects, MachineError> {
        if let Some(worn) = self.worn.get(&slot) {
            return Ok(*worn);
        }
        let stack = self.object();
        self.fill_zeros(stack, STACK_BYTES)?;
        let worn = WornObjects {
            hold: stack.at(STACK_HOLD),
            item: self.object(),
            definition: self.object(),
        };
        self.fill(worn.item, QWORD, Value::Address(ITEM_TABLE))?;
        self.worn.insert(slot, worn);
        Ok(worn)
    }

    fn object_mut(&mut self, id: ObjectId, offset: i64) -> Result<&mut Object, MachineError> {
        self.objects
            .get_mut(id as usize)
            .ok_or(MachineError::NoField { object: id, offset })
    }
}

/// [`ENTITY_TRANSFORM`]: the place of the body of the ALC whose own entity's id is asked.
fn entity_place(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [out, id, message, ..] = arguments.integers;
    if machine.code_at(message.memory()?)? != Code::Function(ENTITY_PLACE_MESSAGE) {
        return Err(MachineError::NoCall(Target::Code(Code::Function(
            ENTITY_TRANSFORM,
        ))));
    }
    let alc = id.memory()?.at(-ENTITY_REF_ID - FACETED_OWN_ENTITY);
    let body = machine.read(alc.at(ALC_BODY_STATE), QWORD)?.memory()?;
    let place = machine.read(body.at(BODY_PLACE), VECTOR)?;
    machine.write(out.memory()?, VECTOR, place)?;
    Ok(super::components::flag(false))
}

/// The answer to `function`, when it is one of the [`CONSTANT_ANSWERS`].
fn constant_answer(function: u64) -> Option<bool> {
    let mut answers = CONSTANT_ANSWERS.iter();
    answers
        .find(|(asked, _)| *asked == function)
        .map(|(_, answer)| *answer)
}

impl Host for PlayerHost {
    fn read(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
    ) -> Result<Value, MachineError> {
        let held = machine.host.object_mut(object, offset)?;
        if !held.filled.holds(offset, size) {
            return Err(MachineError::NoField { object, offset });
        }
        held.bytes.read(offset, size)
    }

    fn write(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError> {
        machine.host.fill(
            Address {
                region: Region::Object(object),
                offset,
            },
            size,
            value,
        )
    }

    fn call(
        machine: &mut Machine<'_, Self>,
        target: Target,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        if let Target::Code(Code::Function(function)) = target
            && let Some(answer) = constant_answer(function)
        {
            return Ok(super::components::flag(answer));
        }
        if let Some(answered) = super::components::answer(machine, target, arguments)
            .or_else(|| super::buses::answer(machine, target, arguments))
            .or_else(|| super::extras::answer(machine, target, arguments))
            .or_else(|| super::items::answer(machine, target, arguments))
            .or_else(|| super::hands::answer(machine, target, arguments))
            .or_else(|| super::animations::answer(machine, target, arguments))
            .or_else(|| super::step_classes::answer(machine, target, arguments))
            .or_else(|| super::settings::answer(machine, target, arguments))
        {
            return answered;
        }
        match target {
            Target::Code(Code::Function(ALC_ENTITY_ID)) => {
                let [_, out, ..] = arguments.integers;
                let entity = Value::Bits(u128::from(machine.host.entity));
                machine.write(out.memory()?, QWORD, entity)?;
                Ok(Returned::integer(out))
            }
            Target::Code(Code::Function(ALC_ENTITY)) => {
                let alc = arguments.integers[0].memory()?.at(-ALC_INTERFACE);
                Ok(Returned::integer(Value::Address(
                    alc.at(FACETED_OWN_ENTITY),
                )))
            }
            Target::Code(Code::Function(ENTITY_OF_TRANSFORM)) => {
                Ok(Returned::integer(arguments.integers[0]))
            }
            Target::Code(Code::Function(ENTITY_TRANSFORM)) => entity_place(machine, arguments),
            Target::Code(Code::Function(INPUT_MAP_NUMBER)) => {
                let crc = (arguments.integers[1].bits()? & u128::from(u32::MAX)) as u32;
                let number = machine.host.input_number(crc).map_or(NO_INPUT, u128::from);
                Ok(Returned::integer(Value::Bits(number)))
            }
            Target::Code(Code::Function(STATUS_EFFECT_PUT_ON)) => {
                let id = status_effect_crc(machine, arguments)?;
                machine.host.status_effects.push(id);
                machine.host.hold_predicted(id);
                Ok(Returned::integer(Value::Bits(0)))
            }
            Target::Code(Code::Function(STATUS_EFFECT_HELD)) => {
                own_effects_unasked(STATUS_EFFECT_HELD, arguments)?;
                let id = status_effect_crc(machine, arguments)?;
                let held = machine
                    .host
                    .held_status_effects
                    .iter()
                    .any(|effect| effect.id == id);
                Ok(Returned::integer(Value::Bits(u128::from(held))))
            }
            Target::Code(Code::Function(STATUS_EFFECT_CATEGORY_HELD)) => {
                own_effects_unasked(STATUS_EFFECT_CATEGORY_HELD, arguments)?;
                let category = status_effect_crc(machine, arguments)?;
                let held = category != NO_CATEGORY && machine.host.holds_effect_of(category);
                Ok(Returned::integer(Value::Bits(u128::from(held))))
            }
            Target::Code(Code::Function(STATUS_EFFECT_END)) => {
                let id = status_effect_crc(machine, arguments)?;
                let one_stack = flag(arguments.integers[STATUS_EFFECT_ONE_STACK])?;
                let end = StatusEffectEnd { id, one_stack };
                machine.host.status_effect_ends.push(end);
                machine.host.end_predicted(end);
                Ok(Returned::integer(Value::Bits(0)))
            }
            Target::Code(Code::Function(STACK_CONFIG_FLAG)) => {
                let name = arguments.integers[STACK_CONFIG_NAME].address()?;
                let name = String::from_utf8_lossy(&machine.c_string(name)?).into_owned();
                let set = machine.host.switch(&name)?;
                Ok(Returned::integer(Value::Bits(u128::from(set))))
            }
            Target::Code(Code::Function(WIDE_PREFIXED_READ)) => {
                let status = arguments.integers[WIDE_READ_STATUS];
                let stream = arguments.integers[WIDE_READ_STREAM].address()?;
                let cursor = machine.read(stream.at(STREAM_CURSOR), QWORD)?.address()?;
                let end = machine.read(stream.at(STREAM_END), QWORD)?.address()?;
                let bytes = (0..(end.offset - cursor.offset).min(WIDE_PREFIXED_MOST_BYTES))
                    .map(|at| Ok(machine.read(cursor.at(at), BYTE)?.bits()? as u8))
                    .collect::<Result<Vec<u8>, MachineError>>()?;
                let mut reader = nw_messages::wire::Reader::new(&bytes);
                match reader.wide_prefixed() {
                    Ok(value) => {
                        let read = bytes.len() - reader.remaining();
                        let read = i64::try_from(read).map_err(|_| MachineError::Size(QWORD))?;
                        machine.write(
                            arguments.integers[WIDE_READ_OUT].address()?,
                            QWORD,
                            Value::Bits(u128::from(value)),
                        )?;
                        machine.write(
                            status.address()?.at(WIDE_READ_DONE),
                            BYTE,
                            Value::Bits(1),
                        )?;
                        machine.write(
                            stream.at(STREAM_CURSOR),
                            QWORD,
                            Value::Address(cursor.at(read)),
                        )?;
                    }
                    Err(_) => {
                        machine.write(status.address()?, WORD, Value::Bits(WIDE_READ_FAILED))?;
                        if !bytes.is_empty() {
                            machine.write(
                                stream.at(STREAM_CURSOR),
                                QWORD,
                                Value::Address(cursor.at(1)),
                            )?;
                        }
                    }
                }
                Ok(Returned::integer(status))
            }
            Target::Code(Code::Function(INPUT_HELD_THROUGH_OPTION)) => {
                let record = input_record(machine, arguments)?;
                let fifth = arguments
                    .stack
                    .get(OPTION_FIFTH_FLAG_ON_STACK)
                    .copied()
                    .ok_or(MachineError::NoArgument(OPTION_FIFTH_FLAG_ARGUMENT))?;
                let input = if flag(arguments.integers[OPTION_FOURTH_FLAG])? || flag(fifth)? {
                    arguments.integers[OPTION_SECOND_INPUT]
                } else {
                    arguments.integers[OPTION_THIRD_INPUT]
                };
                machine.call(
                    Target::Code(Code::Function(INPUT_HELD)),
                    &Arguments::integers(&[Value::Address(record), input, Value::Bits(0)]),
                )
            }
            Target::Code(Code::Function(GAME_EVENT)) => Ok(Returned::integer(Value::Bits(0))),
            Target::Code(Code::Function(FISHING_STATE_IS)) => {
                let state = u128::from(machine.host.components.state.fishing.value());
                let asked = arguments.integers[1].bits()? & u128::from(u8::MAX);
                Ok(Returned::integer(Value::Bits(u128::from(state == asked))))
            }
            Target::Code(Code::Function(ENCUMBERED)) => {
                if flag(arguments.integers[ENCUMBERED_MOST])? {
                    return Err(MachineError::Unanswered {
                        function: ENCUMBERED,
                        argument: ENCUMBERED_MOST_ARGUMENT,
                    });
                }
                let share = if flag(arguments.integers[ENCUMBERED_IMMOBILIZED])? {
                    float(IMMOBILIZED_SCALE)
                } else {
                    arguments.floats[ENCUMBERED_SHARE]
                };
                let ctx = arguments.integers[0].address()?;
                let player = machine.read(ctx.at(CTX_PLAYER_COMPONENT), QWORD)?;
                let interface = player.address()?.at(PLAYER_COMPONENT_INTERFACE);
                let table = machine.read(interface, QWORD)?.address()?;
                let mut asked = Arguments::integers(&[Value::Address(interface)]);
                asked.floats[ENCUMBERED_SHARE] = share;
                machine.call(
                    Target::Slot {
                        table,
                        slot: PLAYER_ENCUMBERED_ENTRY,
                    },
                    &asked,
                )
            }
            Target::Code(Code::Function(WATER_HEIGHT)) => {
                let water = machine.host.water_height_m.unwrap_or(f32::MIN_POSITIVE);
                Ok(Returned {
                    integer: Value::Bits(0),
                    float: float(water.max(f32::MIN_POSITIVE)),
                })
            }
            Target::Code(Code::Function(FACET_RESIZE)) => {
                let resize = arguments.integers[1].bits()? & u128::from(u32::MAX);
                machine.host.shape = usize::try_from(resize)
                    .ok()
                    .and_then(|resize| CapsuleShape::ALL.get(resize).copied())
                    .ok_or(MachineError::NoShape(resize))?;
                Ok(Returned::integer(Value::Bits(0)))
            }
            Target::Code(Code::Function(HISTORY_SET)) => set_history_input(machine, arguments),
            Target::Code(Code::Function(PAPERDOLL_SLOT_ITEM)) => {
                let hold = machine.host.hold_of(slot_argument(arguments)?);
                Ok(Returned::integer(Value::Address(hold)))
            }
            Target::Code(Code::Function(PAPERDOLL_SHEATHED)) => {
                let slot = slot_argument(arguments)?;
                let interface = arguments.integers[0].address()?;
                let map = interface.at(PAPERDOLL_SHEATHED_MAP - PAPERDOLL_INTERFACE);
                let bit =
                    u32::try_from(slot).map_err(|_| MachineError::NoSlot(slot.cast_unsigned()))?;
                let sheathed =
                    slot <= LAST_SLOT && machine.read(map, QWORD)?.bits()? >> bit & 1 == 1;
                Ok(Returned::integer(Value::Bits(u128::from(sheathed))))
            }
            Target::Slot {
                table:
                    table @ Address {
                        region: Region::Object(_),
                        ..
                    },
                slot,
            } => match machine.read(table.at(slot), QWORD)? {
                Value::Code(code) => machine.call(Target::Code(code), arguments),
                other => Err(MachineError::NotCode(other)),
            },
            Target::Code(Code::Function(ITEM_DEFINITION)) => {
                let item = arguments.integers[0].address()?;
                let definition = machine
                    .host
                    .worn
                    .values()
                    .find(|worn| worn.item == item)
                    .ok_or(MachineError::NotAddress(Value::Address(item)))?
                    .definition;
                Ok(Returned::integer(Value::Address(definition)))
            }
            target => Err(MachineError::NoCall(target)),
        }
    }

    fn is_constant(function: u64) -> bool {
        constant_answer(function).is_some()
    }
}

/// The server's state of a player's body that the script reads: the values the server's own
/// state sends the client in its ALC children (the state number, `timeAnchor` and the time
/// offsets, the place,
/// `dataBits`, `moreDataBits`, `combinedExtraNetworkData`, `waterDepth`, `distGround`), and the
/// ground the client's probe finds under the feet, from the server's floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerBody {
    /// The state's number.
    pub state_number: u16,
    /// The state's time anchor, µs.
    pub time_anchor_us: u64,
    /// The state's time after its anchor, ms.
    pub time_offset_ms: u16,
    /// The place of the feet.
    pub place: [f32; 3],
    /// `dataBits`.
    pub data_bits: u8,
    /// `moreDataBits`.
    pub more_data_bits: u8,
    /// `combinedExtraNetworkData`.
    pub extra_network_data: u8,
    /// `waterDepth`.
    pub water_depth: u8,
    /// The distance from the feet down to the ground, m.
    pub ground_distance_m: f32,
    /// The unit normal of the ground under the feet.
    pub ground_normal: [f32; 3],
    /// Whether the ground under the feet is a character.
    pub on_character: bool,
    /// The velocity, m/s.
    pub velocity: [f32; 3],
    /// How fast gravity pulls it down, m/s.
    pub fall_mps: f32,
    /// The velocity the last step moved the body by, along the ground, m/s.
    pub output_velocity: [f32; 3],
    /// How far the body went in the last step, over its time, m/s.
    pub moved_velocity: [f32; 3],
    /// The water's surface at the body, none where there is no water.
    pub water_height_m: Option<f32>,
    /// The yaw of the way the body faces, radians, in the camera's yaw frame
    /// ([`crate::character::yaw_axes`]).
    pub yaw: f32,
    /// The rotation its last step left it with; `None`: that of its yaw.
    pub rotation: Option<Rotation>,
}

/// The server's paperdoll of a player that the script reads: the slot maps the server sends the
/// client (`activeMap`, `sheatheMap`, `itemSlotsAttachmentStatus`) and the items the player
/// wears.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerGear {
    /// The active map.
    pub active: SlotBits,
    /// The sheathe map.
    pub sheathed: SlotBits,
    /// The attached map.
    pub attached: SlotBits,
    /// The worn items.
    pub worn: Vec<WornItem>,
    /// The equip load category of the worn items.
    pub equip_load: EquipLoad,
}

/// An item a player wears.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WornItem {
    /// Its paperdoll slot.
    pub slot: u32,
    /// The item classes of its definition (`ItemClass`, split; the client's names with no
    /// `eItemClass_`).
    pub classes: Vec<String>,
    /// What else the script asks of it.
    pub facts: ItemFacts,
    /// The ammo loaded in it.
    pub loaded_ammo: u8,
}

/// The objects of a player's script: its ALC, its ctx, its input record, its input history, its
/// body state, its paperdoll and its script instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerObjects {
    /// The ALC.
    pub alc: Address,
    /// The ctx.
    pub ctx: Address,
    /// The current input record.
    pub record: Address,
    /// The input history.
    pub history: Address,
    /// The rings of the input history, one after another by input number.
    rings: Address,
    /// The body state.
    pub body: Address,
    /// The paperdoll component.
    pub paperdoll: Address,
    /// The game transform component.
    pub transform: Address,
    /// The script instance.
    pub instance: Address,
    /// The builder component.
    pub builder: Address,
    /// The components the server writes its values to ([`super::components`]).
    pub components: super::components::ComponentObjects,
}

/// Makes a player's objects on `machine`, whose template the client's code built
/// ([`super::build_template`]): the ALC, the ctx its constructor sets up, the input history as
/// its constructor sets it up, the input record of no input ([`set_input`] fills it and moves
/// the history on), the body state of `body` ([`set_body`]), the paperdoll of `gear`
/// ([`set_gear`]) and the script instance the Slayer system makes for the ctx
/// ([`make_instance`]), which the ALC holds as its script owner's.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code fails.
pub fn make_player(
    machine: &mut Machine<'_, PlayerHost>,
    body: &PlayerBody,
    gear: &PlayerGear,
) -> Result<PlayerObjects, MachineError> {
    let script = machine.script();
    let alc = machine.host.object();
    let record = machine.host.object();
    let ctx = machine.host.object();
    let body_state = machine.host.object();
    let host = &mut machine.host;
    host.fill(alc.at(ALC_INTERFACE), QWORD, program(ALC_INTERFACE_TABLE))?;
    host.fill(alc.at(ALC_INPUT_RECORD), QWORD, Value::Address(record))?;
    host.fill(body_state, QWORD, program(BODY_TABLE))?;
    host.fill(alc.at(ALC_BODY_STATE), QWORD, Value::Address(body_state))?;
    make_faceted(host, alc, host.entity, MAIN_ENTITY_NAME)?;
    let components = make_components(host, alc)?;
    let component_objects = super::components::make(host, &components)?;
    host.fill(ctx, QWORD, program(CTX_TABLE))?;
    host.fill(
        ctx.at(CTX_SECOND_TABLE_AT),
        QWORD,
        program(CTX_SECOND_TABLE),
    )?;
    host.fill(ctx.at(CTX_THIRD_TABLE_AT), QWORD, program(CTX_THIRD_TABLE))?;
    host.fill(ctx.at(CTX_ALC), QWORD, Value::Address(alc))?;
    for offset in CTX_CLEARED.into_iter().chain(CTX_CLEARED_AFTER_BYTE) {
        host.fill(ctx.at(offset), QWORD, Value::Bits(0))?;
    }
    for offset in CTX_NONE {
        host.fill(ctx.at(offset), QWORD, Value::Bits(NONE_INDEX))?;
    }
    host.fill(ctx.at(CTX_CLEARED_BYTE), BYTE, Value::Bits(0))?;
    for (field, cached) in CTX_COMPONENTS {
        host.fill(ctx.at(field), QWORD, components[cache_index(cached)])?;
    }
    host.fill(
        ITEM_TABLE.at(ITEM_DEFINITION_ENTRY),
        QWORD,
        Value::Code(Code::Function(ITEM_DEFINITION)),
    )?;
    for (entry, method) in [
        super::items::TAGS,
        super::items::OFF_HAND_TAGS,
        super::items::AMMO_TYPE,
    ] {
        host.fill(
            ITEM_TABLE.at(entry),
            QWORD,
            Value::Code(Code::Function(method)),
        )?;
    }
    let messages = components[cache_index(COMPONENT_OWNERSHIP_MESSAGE)].address()?;
    super::buses::make(host, ctx, messages)?;
    super::extras::make(host, ctx, |cached| {
        components[cache_index(cached)].address()
    })?;
    let transform = components[cache_index(COMPONENT_TRANSFORM)].address()?;
    host.fill(alc.at(ALC_TRANSFORM), QWORD, Value::Address(transform))?;
    for clear in [
        ALC_DIVIDES,
        ALC_TRANSITIONS_BARRED,
        ALC_IGNORED_BY_AI,
        ALC_NOT_FIRST_TIME,
    ] {
        host.fill(alc.at(clear), BYTE, Value::Bits(0))?;
    }
    host.fill(alc.at(ALC_DIVISOR), DWORD, float(1.0))?;
    host.fill(alc.at(ALC_SERVER_STATE_CAME), BYTE, Value::Bits(0))?;
    host.fill(alc.at(ALC_ON_GRAPPLE), BYTE, Value::Bits(0))?;
    host.fill(alc.at(ALC_COLLISION_IGNORES), DWORD, Value::Bits(0))?;
    host.fill(
        transform.at(TRANSFORM_INTERFACE),
        QWORD,
        program(TRANSFORM_INTERFACE_TABLE),
    )?;
    host.fill(transform.at(TRANSFORM_SCALED), BYTE, Value::Bits(0))?;
    let paperdoll = components[cache_index(COMPONENT_PAPERDOLL)].address()?;
    host.fill(paperdoll, QWORD, program(PAPERDOLL_TABLE))?;
    host.fill(
        paperdoll.at(PAPERDOLL_INTERFACE),
        QWORD,
        program(PAPERDOLL_INTERFACE_TABLE),
    )?;
    // The ctx's entry `0x5a0` (`FUN_144894ea0`) reads the id of the paperdoll's own entity, and
    // the script binds its paperdoll handler to it (`FUN_141e4b7b0`), where the paperdoll's
    // update sends its equip load changes (`FUN_146639b70`): the prefab's child `Inventory`,
    // whose id the client makes from the main entity's (Inferred).
    let inventory = host.entity ^ nw_messages::facet::component::INVENTORY_CHILD;
    let paperdoll_facet = make_faceted(host, paperdoll, inventory, INVENTORY_ENTITY_NAME)?;
    super::components::make_table(host, paperdoll_facet, &[super::items::KEEPS_OLD_STATE])?;
    make_slot_database(host, paperdoll, &script.paperdoll_slots)?;
    host.fill(
        paperdoll.at(PAPERDOLL_MOVE_SCALE),
        DWORD,
        Value::of_float(NO_MOVE_SCALE),
    )?;
    host.fill(
        paperdoll.at(PAPERDOLL_LOAD_MOVE_SCALES),
        VECTOR,
        floats([NO_MOVE_SCALE; 4]),
    )?;
    host.fill(paperdoll.at(PAPERDOLL_LIMITS_FOUND), BYTE, Value::Bits(1))?;
    host.fill(paperdoll.at(PAPERDOLL_SWAPS_BARRED), BYTE, Value::Bits(0))?;
    host.fill(
        paperdoll.at(super::hands::CONSUME_SLOT),
        DWORD,
        Value::Bits(super::hands::NO_CONSUME_SLOT),
    )?;
    host.fill(
        paperdoll.at(super::hands::TOOL_IS_OUT),
        BYTE,
        Value::Bits(0),
    )?;
    let (history, rings) = make_history(host)?;
    host.fill(alc.at(ALC_INPUT_HISTORY), QWORD, Value::Address(history))?;
    let animations = super::animations::make(&mut machine.host)?;
    let instance = make_instance(machine, ctx, Value::Address(animations))?;
    let owner = machine.read(instance.at(super::template::INSTANCE_OWNER), QWORD)?;
    machine.host.fill(alc.at(ALC_SCRIPT_OWNER), QWORD, owner)?;
    let objects = PlayerObjects {
        alc,
        ctx,
        record,
        history,
        rings,
        body: body_state,
        paperdoll,
        transform,
        instance,
        builder: components[cache_index(COMPONENT_BUILDER)].address()?,
        components: component_objects,
    };
    set_builder(&mut machine.host, &objects, nw_messages::BUILDER_IDLE)?;
    set_body(&mut machine.host, &objects, body)?;
    set_gear(machine, &objects, gear)?;
    construct_record(machine, objects.record)?;
    set_control(machine, &objects, CONTROL_FREE)?;
    record_history(machine, &objects, &[])?;
    Ok(objects)
}

/// The ALC's collision ignore counts ([`ALC_COLLISION_IGNORES`]): while a count is above 0,
/// the body does not collide with that kind of thing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollisionIgnores {
    /// Other actors.
    pub actor_to_actor: u8,
    /// Other players.
    pub player_to_player: u8,
    /// The terrain.
    pub terrain: u8,
    /// Traversal abilities.
    pub traversal_ability: u8,
}

/// The collision ignore counts the script holds on the ALC of `objects`.
///
/// # Errors
///
/// Returns [`MachineError`] when the counts are not numbers.
pub fn collision_ignores(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
) -> Result<CollisionIgnores, MachineError> {
    let mut counts = [0u8; COLLISION_IGNORE_KINDS];
    for (kind, count) in counts.iter_mut().enumerate() {
        let at = objects.alc.at(ALC_COLLISION_IGNORES + kind as i64);
        *count = machine.read(at, BYTE)?.bits()? as u8;
    }
    let [actor_to_actor, player_to_player, terrain, traversal_ability] = counts;
    Ok(CollisionIgnores {
        actor_to_actor,
        player_to_player,
        terrain,
        traversal_ability,
    })
}

/// The paperdoll's slot maps the script holds ([`PAPERDOLL_ACTIVE`], [`PAPERDOLL_SHEATHED_MAP`]):
/// one bit per slot id. The server compares them with the maps it sent to find the hand changes
/// the script made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandMaps {
    /// The active map: the slots whose items are in use.
    pub active: SlotBits,
    /// The sheathe map: the slots whose items are sheathed.
    pub sheathed: SlotBits,
}

/// The paperdoll's slot maps of `objects` as the script left them.
///
/// # Errors
///
/// Returns [`MachineError`] when a map is not a number.
pub fn hand_maps(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
) -> Result<HandMaps, MachineError> {
    let map = |machine: &mut Machine<'_, PlayerHost>, offset: i64| {
        let map = machine.read(objects.paperdoll.at(offset), QWORD)?.bits()? as u64;
        let bytes = map.to_le_bytes();
        let (slots, past) = bytes.split_at(SLOT_BITS_BYTES);
        if past.iter().any(|byte| *byte != 0) {
            return Err(MachineError::SlotPastLast(map));
        }
        let mut bits = [0; SLOT_BITS_BYTES];
        bits.copy_from_slice(slots);
        Ok(SlotBits(bits))
    };
    Ok(HandMaps {
        active: map(machine, PAPERDOLL_ACTIVE)?,
        sheathed: map(machine, PAPERDOLL_SHEATHED_MAP)?,
    })
}

/// Whether the script's tag `bit` is set ([`PLAYER_STATE_TAGS`]), as the client's own bit test
/// gives it.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code fails.
pub fn tag(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    bit: u32,
) -> Result<bool, MachineError> {
    test_bit(machine, objects, PLAYER_STATE_TAGS, bit)
}

/// Whether the script's sequence marker `bit` is set ([`PLAYER_STATE_MARKERS`]), as the
/// client's own bit test gives it.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code fails.
pub fn marker(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    bit: u32,
) -> Result<bool, MachineError> {
    test_bit(machine, objects, PLAYER_STATE_MARKERS, bit)
}

/// Whether the script condition whose lowercase name has the CRC-32 `name` holds: the script
/// instance's own test ([`INSTANCE_CONDITION`]), with the name object `name_object`.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code fails.
pub fn condition(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    (name_object, name): (Address, u32),
) -> Result<bool, MachineError> {
    machine.host.fill(
        name_object.at(STATUS_EFFECT_ID),
        DWORD,
        Value::Bits(u128::from(name)),
    )?;
    let table = machine.read(objects.instance, QWORD)?.address()?;
    let holds = machine
        .call(
            Target::Slot {
                table,
                slot: INSTANCE_CONDITION,
            },
            &Arguments::integers(&[
                Value::Address(objects.instance),
                Value::Address(name_object),
            ]),
        )?
        .integer
        .bits()?;
    Ok(holds & FLAG_BYTE != 0)
}

/// Runs the [`BIT_SET_TEST`] of the `PlayerState`'s bit set at `part` on `bit`.
fn test_bit(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    part: i64,
    bit: u32,
) -> Result<bool, MachineError> {
    let state = machine
        .read(objects.instance.at(INSTANCE_PLAYER_STATE), QWORD)?
        .address()?;
    let bits = state.at(part);
    let table = machine.read(bits, QWORD)?.address()?;
    let set = machine
        .call(
            Target::Slot {
                table,
                slot: BIT_SET_TEST,
            },
            &Arguments::integers(&[Value::Address(bits), Value::Bits(u128::from(bit))]),
        )?
        .integer
        .bits()?;
    Ok(set & 0xff != 0)
}

/// Sets the builder state of `objects` to `state`, the server's `playerBuilderState`
/// ([`BUILDER_STATE`]).
///
/// # Errors
///
/// Returns [`MachineError`] when an address is no host object's.
pub fn set_builder(
    host: &mut PlayerHost,
    objects: &PlayerObjects,
    state: u8,
) -> Result<(), MachineError> {
    host.fill(
        objects.builder.at(BUILDER_STATE),
        DWORD,
        Value::Bits(u128::from(state)),
    )
}

/// Fills the body state of `objects` with `body`, and the world transform of its transform
/// component with the body's place and yaw.
///
/// # Errors
///
/// Returns [`MachineError`] when an address is no host object's.
pub fn set_body(
    host: &mut PlayerHost,
    objects: &PlayerObjects,
    body: &PlayerBody,
) -> Result<(), MachineError> {
    let at = objects.body;
    host.fill(
        at.at(BODY_STATE_NUMBER),
        WORD,
        Value::Bits(u128::from(body.state_number)),
    )?;
    let [x, y, z] = body.place;
    let [normal_x, normal_y, normal_z] = body.ground_normal;
    host.fill(
        at.at(BODY_TIME_ANCHOR),
        QWORD,
        Value::Bits(u128::from(body.time_anchor_us)),
    )?;
    host.fill(
        at.at(BODY_TIME_OFFSET),
        WORD,
        Value::Bits(u128::from(body.time_offset_ms)),
    )?;
    host.fill(
        at.at(BODY_FLAGS),
        WORD,
        Value::Bits(u128::from(u16::from_le_bytes([
            body.data_bits,
            body.more_data_bits,
        ]))),
    )?;
    host.fill(
        at.at(BODY_EXTRA),
        BYTE,
        Value::Bits(u128::from(body.extra_network_data)),
    )?;
    host.fill(at.at(BODY_PLACE), VECTOR, floats([x, y, z, z]))?;
    host.fill(
        at.at(BODY_WATER_DEPTH),
        BYTE,
        Value::Bits(u128::from(body.water_depth)),
    )?;
    host.fill(
        at.at(BODY_GROUND_DISTANCE),
        DWORD,
        float(body.ground_distance_m),
    )?;
    host.fill(
        at.at(BODY_GROUND_NORMAL),
        VECTOR,
        floats([normal_x, normal_y, normal_z, 0.0]),
    )?;
    host.fill(
        at.at(BODY_ON_CHARACTER),
        BYTE,
        Value::Bits(u128::from(body.on_character)),
    )?;
    for (field, [x, y, z]) in [
        (BODY_VELOCITY, body.velocity),
        (BODY_FALL_VELOCITY, [0.0, 0.0, -body.fall_mps]),
        (BODY_OUTPUT_VELOCITY, body.output_velocity),
        (BODY_MOVED_VELOCITY, body.moved_velocity),
    ] {
        host.fill(at.at(field), VECTOR, floats([x, y, z, 0.0]))?;
    }
    host.water_height_m = body.water_height_m;
    let ([forward_x, forward_y], [right_x, right_y]) = crate::character::yaw_axes(body.yaw);
    let rows = [
        [right_x, forward_x, 0.0, x],
        [right_y, forward_y, 0.0, y],
        [0.0, 0.0, 1.0, z],
    ];
    for (row, values) in (0..).zip(rows) {
        host.fill(
            objects
                .transform
                .at(TRANSFORM_WORLD + row * TRANSFORM_ROW_BYTES),
            VECTOR,
            floats(values),
        )?;
    }
    Ok(())
}

/// Fills the paperdoll of `objects` with `gear`: its slot maps, and for each worn item its hold,
/// the item and the item's definition with the bits of its classes. A class the client's program
/// has no name for gives no bit: the game's own rows hold such names (`Axe` for each pickaxe;
/// that the client leaves them out is Inferred).
///
/// # Errors
///
/// Returns [`MachineError::NoItemClass`] for an item class past the class set, and
/// [`MachineError::NoSlot`] for an item in a slot the client's paperdoll has not.
pub fn set_gear(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    gear: &PlayerGear,
) -> Result<(), MachineError> {
    let classes = &machine.script().item_classes;
    let worn: Vec<(u32, [u32; ITEM_CLASS_WORDS])> = gear
        .worn
        .iter()
        .map(|item| {
            let mut words = [0; ITEM_CLASS_WORDS];
            for name in &item.classes {
                let Some(&ItemClass { number, .. }) = classes
                    .iter()
                    .find(|class| class.name.eq_ignore_ascii_case(name))
                else {
                    continue;
                };
                let word = words
                    .get_mut((number / u32::BITS) as usize)
                    .ok_or_else(|| MachineError::NoItemClass(name.clone()))?;
                *word |= 1 << (number % u32::BITS);
            }
            Ok((item.slot, words))
        })
        .collect::<Result<_, MachineError>>()?;
    let host = &mut machine.host;
    for (field, map) in [
        (PAPERDOLL_ACTIVE, gear.active),
        (PAPERDOLL_SHEATHED_MAP, gear.sheathed),
        (PAPERDOLL_ATTACHED, gear.attached),
    ] {
        host.fill(objects.paperdoll.at(field), QWORD, slot_map(map))?;
    }
    host.fill(
        objects.paperdoll.at(PAPERDOLL_EQUIP_LOAD),
        BYTE,
        Value::Bits(u128::from(gear.equip_load as u8)),
    )?;
    host.item_facts = gear
        .worn
        .iter()
        .map(|item| (item.slot, item.facts.clone()))
        .collect();
    let held: Vec<Address> = host.worn.values().map(|worn| worn.hold).collect();
    for hold in held {
        fill_stack(host, hold, None)?;
    }
    for (state, slot) in (0..).zip(AMMO_SLOTS) {
        let loaded = gear
            .worn
            .iter()
            .find(|item| item.slot == slot)
            .map_or(0, |item| item.loaded_ammo);
        let at = PAPERDOLL_WEAPON_STATES + state * WEAPON_STATE_BYTES + WEAPON_STATE_AMMO;
        host.fill(
            objects.paperdoll.at(at),
            BYTE,
            Value::Bits(u128::from(loaded)),
        )?;
    }
    for (slot, words) in worn {
        if slot >= PAPERDOLL_SLOTS {
            return Err(MachineError::NoSlot(slot));
        }
        let worn = host.worn_objects(slot)?;
        fill_stack(host, worn.hold, Some(worn.item))?;
        for (number, pair) in words.chunks(2).enumerate() {
            let bits = u128::from(pair[0]) | u128::from(pair[1]) << u32::BITS;
            host.fill(
                worn.definition
                    .at(DEFINITION_CLASSES + i64::from(QWORD) * number as i64),
                QWORD,
                Value::Bits(bits),
            )?;
        }
    }
    Ok(())
}

/// Makes the slot database of `paperdoll`, with the data of `slots`.
fn make_slot_database(
    host: &mut PlayerHost,
    paperdoll: Address,
    slots: &[PaperdollSlot],
) -> Result<(), MachineError> {
    let database = host.object();
    let list = host.object();
    for (number, slot) in (0..).zip(slots) {
        let data = list.at(SLOT_DATA_BYTES * number);
        host.fill(
            data.at(SLOT_DATA_SLOT),
            DWORD,
            Value::Bits(u128::from(slot.slot)),
        )?;
        let flags = [
            slot.can_be_sheathed,
            slot.can_be_active,
            slot.counts_toward_equip_load,
            slot.counts_toward_equip_load_when_unsheathed,
        ];
        host.fill(
            data.at(SLOT_DATA_FLAGS),
            DWORD,
            Value::Bits(u128::from(u32::from_le_bytes(flags.map(u8::from)))),
        )?;
    }
    let end = list.at(SLOT_DATA_BYTES * i64::try_from(slots.len()).unwrap_or(i64::MAX));
    host.fill(
        database.at(SLOT_DATABASE_FIRST),
        QWORD,
        Value::Address(list),
    )?;
    host.fill(database.at(SLOT_DATABASE_END), QWORD, Value::Address(end))?;
    host.fill(
        paperdoll.at(PAPERDOLL_SLOT_DATABASE),
        QWORD,
        Value::Address(database),
    )
}

/// A slot map as the qword the paperdoll holds it in.
fn slot_map(map: SlotBits) -> Value {
    let mut bytes = [0; QWORD as usize];
    bytes[..map.0.len()].copy_from_slice(&map.0);
    Value::Bits(u128::from(u64::from_le_bytes(bytes)))
}

/// The id CRC of the status effect or category a status effect function is called for: the
/// `+8` of its second argument.
pub(super) fn status_effect_crc(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<u32, MachineError> {
    let name = arguments.integers[STATUS_EFFECT_NAME].address()?;
    let id = machine.read(name.at(STATUS_EFFECT_ID), DWORD)?.bits()?;
    u32::try_from(id).map_err(|_| MachineError::NotBits(Value::Bits(id)))
}

/// Refuses a call of the status effect question `function` that asks only for the entity's own
/// effects, which the server does not give.
fn own_effects_unasked(function: u64, arguments: &Arguments) -> Result<(), MachineError> {
    if flag(arguments.integers[STATUS_EFFECT_OWN])? {
        return Err(MachineError::Unanswered {
            function,
            argument: STATUS_EFFECT_OWN_ARGUMENT,
        });
    }
    Ok(())
}

/// Whether a flag argument is true: its low byte is not 0.
fn flag(value: Value) -> Result<bool, MachineError> {
    Ok(value.bits()? & FLAG_BYTE != 0)
}

/// The slot a paperdoll function is called for: its second argument, a 32-bit signed number.
pub(super) fn slot_argument(arguments: &Arguments) -> Result<i32, MachineError> {
    Ok((arguments.integers[1].bits()? as u32).cast_signed())
}

/// Fills the stack around `hold` with one `item`, or with none.
fn fill_stack(
    host: &mut PlayerHost,
    hold: Address,
    item: Option<Address>,
) -> Result<(), MachineError> {
    let held = item.map_or(Value::Bits(0), Value::Address);
    host.fill(hold.at(HOLD_ITEM), QWORD, held)?;
    let count = Value::Bits(u128::from(item.is_some()));
    host.fill(hold.at(STACK_COUNT - STACK_HOLD), DWORD, count)
}

/// Makes the components the ALC's cache holds and fills the cache with them, 0 for the ones
/// the player has not ([`ABSENT_COMPONENTS`]). The character component's shape is the player's
/// standing capsule; the traversal component's resize params hold the half lines of the other
/// shapes. Gives the cache's values, by field.
fn make_components(host: &mut PlayerHost, alc: Address) -> Result<Vec<Value>, MachineError> {
    let mut cache = Vec::new();
    for field in (0..CACHE_FIELDS).step_by(QWORD as usize) {
        let value = if ABSENT_COMPONENTS.contains(&field) {
            Value::Bits(0)
        } else {
            Value::Address(host.object())
        };
        host.fill(alc.at(ALC_COMPONENTS + field), QWORD, value)?;
        cache.push(value);
    }
    let component = |field: i64| cache[cache_index(field)].address();
    let character = component(COMPONENT_CHARACTER)?;
    let traversal = component(COMPONENT_TRAVERSAL)?;
    let shape = host.object();
    host.fill(character.at(CHARACTER_SHAPE), QWORD, Value::Address(shape))?;
    for offset in [CHARACTER_COLLIDERS_START, CHARACTER_COLLIDERS_END] {
        host.fill(character.at(offset), QWORD, Value::Bits(0))?;
    }
    make_builder(host, component(COMPONENT_BUILDER)?)?;
    host.fill(shape.at(SHAPE_LINE), DWORD, float(PLAYER_CAPSULE_LINE_M))?;
    host.fill(shape.at(SHAPE_RADIUS), DWORD, float(PLAYER_RADIUS_M))?;
    for (resize, offset) in RESIZE_HALF_LINES {
        host.fill(
            traversal.at(TRAVERSAL_RESIZE + offset),
            DWORD,
            float(resize.half_line_m()),
        )?;
    }
    Ok(cache)
}

/// Fills the `BuilderComponent` `builder`: its reference to the main entity, named, and its
/// client facet with no structure to place ([`FACETED_OWN_ENTITY`], [`BUILDER_STRUCTURE`]).
fn make_builder(host: &mut PlayerHost, builder: Address) -> Result<(), MachineError> {
    let facet = make_faceted(host, builder, host.entity, MAIN_ENTITY_NAME)?;
    host.fill(
        facet.at(BUILDER_STRUCTURE_INTERFACE),
        QWORD,
        program(BUILDER_STRUCTURE_TABLE),
    )?;
    host.fill(builder.at(BUILDER_PLACING), BYTE, Value::Bits(0))?;
    let structure = facet.at(BUILDER_STRUCTURE);
    make_entity_ref(host, structure, Value::Bits(0), Value::Bits(0), NO_ENTITY)
}

/// Fills the reference of `component` to its own entity, the one of the id `entity` and `name`, and
/// gives it a client facet ([`FACETED_OWN_ENTITY`], [`FACETED_FACET`]). Gives the facet.
fn make_faceted(
    host: &mut PlayerHost,
    component: Address,
    entity: u64,
    name: &str,
) -> Result<Address, MachineError> {
    let own = host.object();
    let name = host.text(name)?;
    make_entity_ref(
        host,
        component.at(FACETED_OWN_ENTITY),
        Value::Address(own),
        name,
        u128::from(entity),
    )?;
    let facet = host.object();
    host.fill(component.at(FACETED_FACET), QWORD, Value::Address(facet))?;
    Ok(facet)
}

/// Fills the reference of `component` to its own entity with none, and gives it no client facet:
/// its functions take the component's own values.
pub(super) fn make_component_alone(
    host: &mut PlayerHost,
    component: Address,
) -> Result<(), MachineError> {
    let none = Value::Bits(0);
    make_entity_ref(
        host,
        component.at(FACETED_OWN_ENTITY),
        none,
        none,
        NO_ENTITY,
    )?;
    host.fill(component.at(FACETED_FACET), QWORD, none)
}

/// Fills the `LocalEntityRef` at `at` with `entity`, `name` and the id `id`, its name held by
/// nobody else ([`ENTITY_REF_TABLE`]).
fn make_entity_ref(
    host: &mut PlayerHost,
    at: Address,
    entity: Value,
    name: Value,
    id: u128,
) -> Result<(), MachineError> {
    host.fill(at, QWORD, program(ENTITY_REF_TABLE))?;
    host.fill(at.at(ENTITY_REF_ENTITY), QWORD, entity)?;
    host.fill(at.at(ENTITY_REF_NAME), QWORD, name)?;
    host.fill(at.at(ENTITY_REF_HOLDS), QWORD, Value::Bits(0))?;
    host.fill(at.at(ENTITY_REF_ID), QWORD, Value::Bits(id))
}

/// The index of the cache's field `field` in the values [`make_components`] gives.
const fn cache_index(field: i64) -> usize {
    (field / QWORD as i64) as usize
}

/// A float as its bits.
fn float(value: f32) -> Value {
    Value::Bits(u128::from(value.to_bits()))
}

/// Four floats as the bits of a vector, the first in the low bytes.
pub(super) fn floats(values: [f32; 4]) -> Value {
    Value::Bits(values.iter().rev().fold(0, |bits, value| {
        bits << u32::BITS | u128::from(value.to_bits())
    }))
}

/// Makes the input history of `host`'s inputs as its constructor `FUN_1464d19a0` sets it up:
/// its input map, its rings of states of no records off, its held-back flags of 0, its number of
/// records and its current record 0. Gives the history and its rings.
fn make_history(host: &mut PlayerHost) -> Result<(Address, Address), MachineError> {
    let inputs = i64::try_from(host.inputs.len()).map_err(|_| MachineError::Size(u32::MAX))?;
    let ring_bytes = i64::from(HISTORY_RECORDS * STATE);
    let history = host.object();
    let input_map = host.object();
    let ring_vectors = host.object();
    let rings = host.object();
    let held_back = host.object();
    host.fill(history, QWORD, program(HISTORY_TABLE))?;
    host.fill(input_map, QWORD, program(INPUT_MAP_TABLE))?;
    host.fill(
        history.at(HISTORY_INPUT_MAP),
        QWORD,
        Value::Address(input_map),
    )?;
    for number in 0..inputs {
        let vector = ring_vectors.at(number * RING_VECTOR_BYTES);
        let ring = rings.at(number * ring_bytes);
        host.fill(vector, QWORD, Value::Address(ring))?;
        host.fill(
            vector.at(VECTOR_END),
            QWORD,
            Value::Address(ring.at(ring_bytes)),
        )?;
    }
    let all_rings = u32::try_from(inputs * ring_bytes).map_err(|_| MachineError::Size(u32::MAX))?;
    host.fill_zeros(rings, all_rings)?;
    host.fill_zeros(held_back, u32::try_from(inputs).unwrap_or(u32::MAX))?;
    host.fill(
        history.at(HISTORY_RINGS_START),
        QWORD,
        Value::Address(ring_vectors),
    )?;
    host.fill(
        history.at(HISTORY_RINGS_END),
        QWORD,
        Value::Address(ring_vectors.at(inputs * RING_VECTOR_BYTES)),
    )?;
    host.fill(
        history.at(HISTORY_HELD_BACK_START),
        QWORD,
        Value::Address(held_back),
    )?;
    host.fill(
        history.at(HISTORY_HELD_BACK_END),
        QWORD,
        Value::Address(held_back.at(inputs)),
    )?;
    host.fill(
        history.at(HISTORY_RECORDS_AT),
        DWORD,
        Value::Bits(u128::from(HISTORY_RECORDS)),
    )?;
    host.fill(history.at(HISTORY_INDEX), DWORD, Value::Bits(0))?;
    Ok((history, rings))
}

/// Moves the input history of `objects` on by one record whose input words are `words`, as the
/// client's history moves on before the client makes each record: the next record index
/// (`FUN_146504490`: one more, 0 after the last), each input's state after the record
/// ([`InputState::after`]), and every input's state at that index of its ring.
fn record_history(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    words: &[u32],
) -> Result<(), MachineError> {
    let index = machine
        .read(objects.history.at(HISTORY_INDEX), DWORD)?
        .bits()?;
    let index = (index + 1) % u128::from(HISTORY_RECORDS);
    let index = i64::try_from(index).map_err(|_| MachineError::Size(DWORD))?;
    let held_back = machine
        .read(objects.history.at(HISTORY_HELD_BACK_START), QWORD)?
        .address()?;
    let host = &mut machine.host;
    host.fill(
        objects.history.at(HISTORY_INDEX),
        DWORD,
        Value::Bits(index as u128),
    )?;
    let ring_bytes = i64::from(HISTORY_RECORDS * STATE);
    let states = std::mem::take(&mut host.states);
    let mut moved = Vec::with_capacity(states.len());
    for (number, state) in (0..).zip(states) {
        let on = words
            .get(usize::try_from(number / WORD_BITS).unwrap_or(usize::MAX))
            .is_some_and(|word| word >> (number % WORD_BITS) & 1 == 1);
        let state = state.after(on);
        let at = objects
            .rings
            .at(i64::from(number) * ring_bytes + index * i64::from(STATE));
        host.fill(at, STATE, Value::Bits(state.bits()))?;
        if !state.on {
            host.fill(held_back.at(i64::from(number)), BYTE, Value::Bits(0))?;
        }
        moved.push(state);
    }
    host.states = moved;
    Ok(())
}

/// Runs [`HISTORY_SET`].
fn set_history_input(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [history, number, on, _] = arguments.integers;
    let history = history.memory()?;
    let number = number.bits()? as u32 as usize;
    let on = on.bits()? & u128::from(u8::MAX) != 0;
    if let Some(state) = machine.host.states.get_mut(number) {
        *state = state.counted(on);
        let bits = state.bits();
        let vectors = machine
            .read(history.at(HISTORY_RINGS_START), QWORD)?
            .address()?;
        let ring = machine
            .read(vectors.at(number as i64 * RING_VECTOR_BYTES), QWORD)?
            .address()?;
        let index = machine.read(history.at(HISTORY_INDEX), DWORD)?.bits()? as i64;
        machine.write(ring.at(index * i64::from(STATE)), STATE, Value::Bits(bits))?;
    }
    Ok(Returned::integer(Value::Bits(0)))
}

/// Fills the input record of `objects` with record `index` of `message` (newest first), as the
/// client's own record reader makes it from the input's records ([`RECORD_READER`]), and with
/// `control`, the control byte the server makes from its own status effects of the player
/// ([`CONTROL_FREE`]; the client's own byte, mask bit 1, is the client's view of its effects, so
/// the server does not take it). Then moves the input history on by the record's input words.
///
/// # Errors
///
/// Returns [`MachineError::NoRecord`] when `message` has no record `index`,
/// [`MachineError::Input`] when its records cannot be written, [`MachineError::RecordUnread`]
/// when the client's reader stops in a record, and [`MachineError`] when the client's code
/// fails.
pub fn set_input(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    message: &ClientInputMsg,
    index: usize,
    control: u8,
) -> Result<(), MachineError> {
    if index >= message.records.len() {
        return Err(MachineError::NoRecord(index));
    }
    let bytes = message
        .records_bytes()
        .map_err(|error| MachineError::Input(error.to_string()))?;
    let buffer = machine.allocate();
    write_bytes(machine, buffer, &bytes)?;
    let stream = machine.allocate();
    let end = i64::try_from(bytes.len()).map_err(|_| MachineError::NoRecord(index))?;
    machine.write(stream.at(STREAM_END), QWORD, Value::Address(buffer.at(end)))?;
    machine.write(stream.at(STREAM_CURSOR), QWORD, Value::Address(buffer))?;
    let status = machine.allocate();
    let before = new_record(machine)?;
    let read = new_record(machine)?;
    for number in 0..=index {
        machine.run(
            RECORD_READER,
            &Arguments::integers(&[
                Value::Address(status),
                Value::Address(before),
                Value::Address(read),
                Value::Address(stream),
            ]),
        )?;
        if machine.read(status.at(READ_WHOLE), BYTE)?.bits()? == 0 {
            return Err(MachineError::RecordUnread(number));
        }
        copy_record(machine, before, read)?;
    }
    copy_record(machine, objects.record, read)?;
    for record in [before, read] {
        machine.run(
            RECORD_DESTRUCTOR,
            &Arguments::integers(&[Value::Address(record)]),
        )?;
    }
    for memory in [before, read, status, stream, buffer] {
        machine.free(memory)?;
    }
    set_control(machine, objects, control)?;
    let words = record_words(machine, objects.record)?;
    record_history(machine, objects, &words)
}

/// Says in the player's record whether its body slows with the layer that runs. The client says it
/// in its input too, but only the answer of the script here counts.
///
/// # Errors
///
/// Returns [`MachineError`] when the record cannot be reached.
pub(super) fn set_body_slows(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    slows: bool,
) -> Result<(), MachineError> {
    let flags = objects.record.at(RECORD_FLAGS);
    let others = machine.read(flags, QWORD)?.bits()? & !FLAG_BODY_SLOWS;
    let slows = if slows { FLAG_BODY_SLOWS } else { 0 };
    machine.write(flags, QWORD, Value::Bits(others | slows))
}

/// Sets the control byte of the input record of `objects` to `control` ([`set_input`]).
fn set_control(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    control: u8,
) -> Result<(), MachineError> {
    machine.write(
        objects.record.at(RECORD_CONTROL),
        BYTE,
        Value::Bits(u128::from(control)),
    )
}

/// The ALC of the ctx a call has as its first argument.
fn alc_of(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Address, MachineError> {
    let ctx = arguments.integers[0].memory()?;
    machine.read(ctx.at(CTX_ALC), QWORD)?.address()
}

/// The current input record of the ctx a call has as its first argument.
pub(super) fn input_record(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Address, MachineError> {
    let alc = alc_of(machine, arguments)?;
    machine.read(alc.at(ALC_INPUT_RECORD), QWORD)?.address()
}

/// The place of the player of the ctx a call has as its first argument.
pub(super) fn own_place(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<[f32; 3], MachineError> {
    let interface = alc_of(machine, arguments)?.at(ALC_INTERFACE);
    let out = machine.host.object();
    let arguments = Arguments::integers(&[Value::Address(interface), Value::Address(out)]);
    machine.call(Target::Code(Code::Function(OWN_PLACE)), &arguments)?;
    vector(machine, out)
}

/// The three floats at `at`.
pub(super) fn vector(
    machine: &mut Machine<'_, PlayerHost>,
    at: Address,
) -> Result<[f32; 3], MachineError> {
    let mut axes = [0.0; 3];
    for (axis, offset) in axes.iter_mut().zip((0..).step_by(DWORD as usize)) {
        *axis = machine.read(at.at(offset), DWORD)?.float()?;
    }
    Ok(axes)
}

/// A new input record on the heap ([`construct_record`]).
fn new_record(machine: &mut Machine<'_, PlayerHost>) -> Result<Address, MachineError> {
    let record = machine.allocate();
    construct_record(machine, record)?;
    Ok(record)
}

/// Makes the input record at `record` as the client makes a record before it reads one
/// (`FUN_142a2f430`): its [`RECORD_BYTES`] cleared, then its constructor
/// ([`RECORD_CONSTRUCTOR`]).
fn construct_record(
    machine: &mut Machine<'_, PlayerHost>,
    record: Address,
) -> Result<(), MachineError> {
    machine.fill_bytes(record, 0, RECORD_BYTES)?;
    machine.run(
        RECORD_CONSTRUCTOR,
        &Arguments::integers(&[Value::Address(record)]),
    )?;
    Ok(())
}

/// Copies the input record `source` to `target` with the client's own copy ([`RECORD_COPY`]).
fn copy_record(
    machine: &mut Machine<'_, PlayerHost>,
    target: Address,
    source: Address,
) -> Result<(), MachineError> {
    machine.run(
        RECORD_COPY,
        &Arguments::integers(&[Value::Address(target), Value::Address(source)]),
    )?;
    Ok(())
}

/// The input words of the input record at `record` ([`RECORD_WORDS_START`]). A client that loads
/// sends a record with none: every input is off then (`FUN_142a23f30`).
fn record_words(
    machine: &mut Machine<'_, PlayerHost>,
    record: Address,
) -> Result<Vec<u32>, MachineError> {
    let start = machine.read(record.at(RECORD_WORDS_START), QWORD)?;
    let end = machine.read(record.at(RECORD_WORDS_END), QWORD)?;
    if start == end {
        return Ok(Vec::new());
    }
    let (start, end) = (start.address()?, end.address()?);
    (0..(end.offset - start.offset) / WORD_BYTES)
        .map(|number| Ok(machine.read(start.at(number * WORD_BYTES), DWORD)?.bits()? as u32))
        .collect()
}

/// Writes `bytes` to the memory at `target`, a qword at a time.
fn write_bytes(
    machine: &mut Machine<'_, PlayerHost>,
    target: Address,
    bytes: &[u8],
) -> Result<(), MachineError> {
    for (at, chunk) in (0..)
        .step_by(QWORD as usize)
        .zip(bytes.chunks(QWORD as usize))
    {
        let mut word = [0; QWORD as usize];
        word[..chunk.len()].copy_from_slice(chunk);
        let size = u32::try_from(chunk.len()).map_err(|_| MachineError::Size(QWORD))?;
        machine.write(
            target.at(at),
            size,
            Value::Bits(u128::from(u64::from_le_bytes(word))),
        )?;
    }
    Ok(())
}

#[cfg(test)]
fn object_id(address: Address) -> ObjectId {
    match address.region {
        Region::Object(id) => id,
        _ => ObjectId::MAX,
    }
}

pub(super) fn program(address: i64) -> Value {
    Value::Address(Address {
        region: Region::Program,
        offset: address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player's entity id.
    const PLAYER_ENTITY: u64 = 7;

    #[test]
    fn an_object_answers_only_what_was_filled_or_written() {
        const FIELD: i64 = 0x40;
        let script = nw_content::player_script::PlayerScript::default();
        let mut machine = Machine::new(
            &script,
            PlayerHost::new(PLAYER_ENTITY, &[], KeyStack::default()),
        )
        .unwrap();
        let object = machine.host.object();
        let id = object_id(object);
        assert_eq!(
            machine.read(object.at(FIELD), QWORD),
            Err(MachineError::NoField {
                object: id,
                offset: FIELD
            })
        );
        machine
            .host
            .fill(object.at(FIELD), DWORD, Value::Bits(7))
            .unwrap();
        assert_eq!(machine.read(object.at(FIELD), DWORD), Ok(Value::Bits(7)));
        assert!(
            machine.read(object.at(FIELD), QWORD).is_err(),
            "half of it was never filled"
        );
        machine
            .write(object.at(FIELD + i64::from(DWORD)), DWORD, Value::Bits(1))
            .unwrap();
        assert_eq!(
            machine.read(object.at(FIELD), QWORD),
            Ok(Value::Bits(1 << WORD_BITS | 7))
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
pub(super) mod local_data_tests {
    use std::sync::Arc;

    use nw_messages::FishingState;
    use nw_messages::client_input::{Bit8, InputPosition, InputRecord};
    use nw_messages::client_keys::ATTACK_PRESS_INPUT;
    use nw_messages::client_keys::{ClientControls, InputDevice};

    use super::*;
    use crate::slayer_script::buses::{self, PlayerBuses, PlayerGameModes, Warfare};
    use crate::slayer_script::components::{ComponentTables, PredictedEffect, set_tables};
    use crate::slayer_script::items::ItemUse;
    use crate::slayer_script::layers::local_data_tests::template;
    use crate::slayer_script::steps::{StepAction, take_steps};

    /// The ctx's slot that tests an input of the current input record (`FUN_144898c50`).
    const INPUT_ON: i64 = 0x770;
    /// The ctx's slots that read the control byte and the interaction kinds of the current input
    /// record (findings section 6); the second takes the kind by address (`FUN_14489f2d0`).
    const CAN_SPRINT: i64 = 0x1188;
    const INTERACTION_KIND_IS: i64 = 0x1468;
    /// The ctx's slot that asks whether the player may play the emote of the input record
    /// (`FUN_14489c7d0`).
    const EMOTE_ENABLED: i64 = 0x12e8;
    /// Bit 0 of the control byte: can sprint.
    const SPRINT_CONTROL: u8 = 1;
    const EMOTE: u32 = 0x1234_5678;
    const ON: u128 = 1;
    const OFF: u128 = 0;
    /// A player's entity id.
    const PLAYER_ENTITY: u64 = 0x5489_ec38_c63e_125b;
    /// The slots of a client record.
    const SLOTS: u8 = 19;

    /// A body standing on the ground at the retail own spawn state's `dataBits` (`f3`, 211 with
    /// the throttle bit), with a set bit 7 of its extra network data.
    const BODY: PlayerBody = PlayerBody {
        state_number: 0x0b2c,
        time_anchor_us: 0x2_9a3b_4c5d_6e7f,
        time_offset_ms: 9,
        place: [9_481.25, 2_715.5, 83.75],
        data_bits: 0xf3,
        more_data_bits: 0x53,
        extra_network_data: 0x80,
        water_depth: 1,
        ground_distance_m: 0.25,
        ground_normal: [0.0, 0.6, 0.8],
        on_character: false,
        velocity: [1.5, -2.0, 0.0],
        fall_mps: 5.25,
        output_velocity: [1.25, -1.75, 0.5],
        moved_velocity: [1.0, -1.5, 0.25],
        water_height_m: Some(83.5),
        yaw: 0.5,
        rotation: None,
    };

    /// The player's machine, a clone of the template with its objects made.
    fn player_machine() -> (Machine<'static, PlayerHost>, PlayerObjects) {
        player_machine_with(KeyStack::default())
    }

    /// A player's machine whose server's remote config layers are `stack_config`.
    fn player_machine_with(
        stack_config: KeyStack,
    ) -> (Machine<'static, PlayerHost>, PlayerObjects) {
        let template = template();
        let mut machine = template.clone();
        machine.host.stack_config = stack_config;
        let objects = make_player(&mut machine, &BODY, &gear(MAIN_HAND_1)).unwrap();
        (machine, objects)
    }

    /// Main-hand options 1 and 2 and off-hand option 1.
    pub(in crate::slayer_script) const MAIN_HAND_1: u32 = 0x18;
    pub(in crate::slayer_script) const MAIN_HAND_2: u32 = 0x19;
    pub(in crate::slayer_script) const OFF_HAND_1: u32 = 0x1b;
    pub(in crate::slayer_script) const LOADED_ARROWS: u8 = 3;
    /// A weapon the player may have in the hand, which is nothing to use.
    const HELD_WEAPON: ItemFacts = ItemFacts {
        weapon: true,
        equippable: true,
        usable: ItemUse {
            now: false,
            combat: true,
            mount: true,
            loot_limit: true,
        },
        gathers: Vec::new(),
        tags: Vec::new(),
        off_hand_tags: Vec::new(),
        ammo: crate::slayer_script::items::AmmoType::None,
        consumable: None,
    };

    /// A player with a sword in main-hand option 1 and a bow in option 2, with option `drawn`
    /// selected and in the hand and the other weapon slots sheathed, as the server sends the
    /// maps.
    pub(in crate::slayer_script) fn gear(drawn: u32) -> PlayerGear {
        let classes = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        PlayerGear {
            active: SlotBits::of([drawn, OFF_HAND_1]),
            sheathed: SlotBits::of((MAIN_HAND_1..=OFF_HAND_1).filter(|slot| *slot != drawn)),
            attached: SlotBits::of([drawn]),
            worn: vec![
                WornItem {
                    slot: MAIN_HAND_1,
                    classes: classes(&["EquippableMainHand", "Sword", "Melee"]),
                    facts: ItemFacts {
                        tags: classes(&["1H_Melee", "Sword"]),
                        ..HELD_WEAPON
                    },
                    loaded_ammo: 0,
                },
                WornItem {
                    slot: MAIN_HAND_2,
                    classes: classes(&["EquippableTwoHand", "Bow", "Ranged"]),
                    facts: HELD_WEAPON,
                    loaded_ammo: LOADED_ARROWS,
                },
            ],
            equip_load: EquipLoad::Slow,
        }
    }

    /// A record of the client whose input words hold `inputs` on.
    fn record_of(inputs: &[u32]) -> InputRecord {
        let mut record = InputRecord::default();
        record.slots.count = SLOTS;
        record.slots.values = vec![0; usize::from(SLOTS).div_ceil(2)];
        for input in inputs {
            record.slots.set_input(*input);
        }
        record
    }

    /// Where the client's record reader puts the fields these tests read (`FUN_142a26d30`, its
    /// writer `FUN_142a26320`): the record flags (mask bit 0), the counter after the mask, the frame time (mask bit 5), the
    /// view rotation (bit 6: `FUN_14087b640`, a quaternion x, y, z, w of the yaw about z times
    /// the negated pitch about x, none without a view), the sticks (the slots reader
    /// `FUN_142a2f9c0`: the left stick's right and forward axes, then the right stick's) and the
    /// emote id (row 15).
    const RECORD_COUNTER: i64 = 0xa;
    const RECORD_FRAME_TIME: i64 = 0xc0;
    const RECORD_VIEW_ROTATION: i64 = 0xd0;
    const NO_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    const HALF: f32 = 0.5;
    const RECORD_STICKS: [i64; 2] = [0xa8, 0xb8];
    const AXIS_BYTES: i64 = 4;
    const RECORD_EMOTE: i64 = 0x474;

    /// Fills the input record of `objects` with `record`, the only record of an input as the
    /// client writes it, and the control byte `control`.
    fn give_record(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        record: InputRecord,
        control: u8,
    ) -> Result<(), MachineError> {
        set_input(
            machine,
            objects,
            &ClientInputMsg::history(vec![record]),
            0,
            control,
        )
    }

    /// `given` as the client passes integers: the first in registers, the others on the stack.
    fn windows_arguments(given: &[Value]) -> Arguments {
        const REGISTERS: usize = 4;
        let mut arguments = Arguments::integers(&given[..given.len().min(REGISTERS)]);
        arguments.stack = given.iter().skip(REGISTERS).copied().collect();
        arguments
    }

    /// Calls the entry `slot` of the table of `object` with `object` and `arguments`.
    fn object_slot(
        machine: &mut Machine<'_, PlayerHost>,
        object: Address,
        slot: i64,
        arguments: &[Value],
    ) -> Value {
        let mut given = vec![Value::Address(object)];
        given.extend(arguments);
        let table = machine.read(object, QWORD).unwrap().address().unwrap();
        machine
            .call(Target::Slot { table, slot }, &windows_arguments(&given))
            .unwrap()
            .integer
    }

    fn ctx_slot(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        slot: i64,
        arguments: &[Value],
    ) -> Value {
        object_slot(machine, objects.ctx, slot, arguments)
    }

    fn low_byte(value: Value) -> u128 {
        match value {
            Value::Bits(bits) => bits & 0xff,
            other => panic!("{other:?} is not bits"),
        }
    }

    /// The client's code reads the server's input record as it reads its own: the input words,
    /// the control byte, the emote id and the interaction kinds.
    #[test]
    fn the_ctx_reads_the_input_record_the_server_fills() {
        let (mut machine, objects) = player_machine();
        let input = u128::from(ATTACK_PRESS_INPUT);
        let next = input + 1;
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(input)]
            )),
            OFF,
            "no input"
        );

        let mut record = record_of(&[ATTACK_PRESS_INPUT]);
        record.row_15 = Some(EMOTE);
        record.bit_8 =
            Some(Bit8::gather([0; nw_messages::RAW_ID_LEN], 1, 2, 3).expect("a gather body"));
        give_record(&mut machine, &objects, record, SPRINT_CONTROL).unwrap();
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(input)]
            )),
            ON
        );
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(next)]
            )),
            OFF
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, CAN_SPRINT, &[])),
            ON
        );
        assert_eq!(
            machine.read(objects.record.at(RECORD_EMOTE), DWORD),
            Ok(Value::Bits(u128::from(EMOTE)))
        );
        let emote = |machine: &mut Machine<'_, PlayerHost>| {
            low_byte(ctx_slot(machine, &objects, EMOTE_ENABLED, &[]))
        };
        assert_eq!(emote(&mut machine), OFF);
        machine.host.components.state.emote_allowed = Some(EMOTE);
        assert_eq!(emote(&mut machine), ON);
        let kind = machine.host.object();
        machine
            .host
            .fill(
                kind,
                BYTE,
                Value::Bits(u128::from(nw_messages::client_input::GATHER_KIND)),
            )
            .unwrap();
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INTERACTION_KIND_IS,
                &[Value::Address(kind)]
            )),
            ON
        );
    }

    /// The client's history entries read the records the server keeps: an input's number by
    /// its name CRC (through the ALC), the records it has been held for, whether it was pressed
    /// (turned on) in the last records, and the records since its last press.
    #[test]
    fn the_history_reads_the_records_the_server_keeps() {
        /// The ALC's interface entry that gives an input's number by its name CRC.
        const INPUT_NUMBER: i64 = 0x828;
        /// The history's entries: pressed in the last records (`FUN_146502a00`: the current
        /// record and the given number before it), held for (`FUN_1464fe290`), records since
        /// the press (`FUN_14651a5f0`).
        const PRESSED_IN_LAST: i64 = 0x30;
        const HELD_FOR: i64 = 0x60;
        const SINCE_PRESS: i64 = 0x70;
        const HELD_RECORDS: u128 = 3;
        const OFF_RECORDS: u128 = 2;
        const ATTACK_PRESS_NAME: &[u8] = b"attack_primary";
        let (mut machine, objects) = player_machine();
        let input = Value::Bits(u128::from(ATTACK_PRESS_INPUT));
        let crc = Value::Bits(u128::from(name_crc(ATTACK_PRESS_NAME)));
        assert_eq!(
            object_slot(
                &mut machine,
                objects.alc.at(ALC_INTERFACE),
                INPUT_NUMBER,
                &[crc]
            )
            .bits()
            .unwrap()
                & u128::from(u32::MAX),
            u128::from(ATTACK_PRESS_INPUT)
        );
        let history = objects.history;
        let pressed_in_last = |machine: &mut Machine<'_, PlayerHost>, records: u128| {
            low_byte(object_slot(
                machine,
                history,
                PRESSED_IN_LAST,
                &[input, Value::Bits(records)],
            ))
        };
        give_record(
            &mut machine,
            &objects,
            record_of(&[ATTACK_PRESS_INPUT]),
            CONTROL_FREE,
        )
        .unwrap();
        assert_eq!(pressed_in_last(&mut machine, 0), ON);
        for _ in 1..HELD_RECORDS {
            give_record(
                &mut machine,
                &objects,
                record_of(&[ATTACK_PRESS_INPUT]),
                CONTROL_FREE,
            )
            .unwrap();
        }
        assert_eq!(
            low_byte(object_slot(&mut machine, history, HELD_FOR, &[input])),
            HELD_RECORDS
        );
        assert_eq!(pressed_in_last(&mut machine, 0), OFF);
        assert_eq!(pressed_in_last(&mut machine, HELD_RECORDS - 2), OFF);
        assert_eq!(pressed_in_last(&mut machine, HELD_RECORDS - 1), ON);
        for _ in 0..OFF_RECORDS {
            give_record(&mut machine, &objects, record_of(&[]), CONTROL_FREE).unwrap();
        }
        let since_press = HELD_RECORDS + OFF_RECORDS - 1;
        assert_eq!(
            low_byte(object_slot(&mut machine, history, HELD_FOR, &[input])),
            OFF
        );
        assert_eq!(
            low_byte(object_slot(&mut machine, history, SINCE_PRESS, &[input])),
            since_press
        );
        assert_eq!(pressed_in_last(&mut machine, since_press - 1), OFF);
        assert_eq!(pressed_in_last(&mut machine, since_press), ON);
    }

    /// The ctx reads the body state the server fills through the client's own body entries: the
    /// state's time, the place, the ground, the water depth and the extra network data bits.
    #[test]
    fn the_ctx_reads_the_body_state_the_server_fills() {
        /// The ctx's slots (findings section 6): now, µs (`FUN_1448951b0`); the place
        /// (`FUN_144895000`, into its argument); the ground distance (`FUN_144893680`); the
        /// water depth (`FUN_1448952c0`); whether the ground is a character (`FUN_14489ee80`);
        /// bits 6 and 7 of the extra network data (`FUN_14489f0c0`, `FUN_14489f120`).
        const NOW: i64 = 0xa8;
        /// The state's number (`FUN_144892e30`).
        const STATE_NUMBER: i64 = 0xb0;
        const PLACE: i64 = 0x5c0;
        const GROUND_DISTANCE: i64 = 0x11f0;
        const WATER_DEPTH: i64 = 0x1018;
        const ON_CHARACTER: i64 = 0x1200;
        const EXTRA_BIT_6: i64 = 0xe90;
        const EXTRA_BIT_7: i64 = 0xe98;
        const US_PER_MS: u64 = 1_000;
        let (mut machine, objects) = player_machine();
        assert_eq!(
            ctx_slot(&mut machine, &objects, STATE_NUMBER, &[]),
            Value::Bits(u128::from(BODY.state_number))
        );
        assert_eq!(
            ctx_slot(&mut machine, &objects, NOW, &[]),
            Value::Bits(u128::from(
                BODY.time_anchor_us + u64::from(BODY.time_offset_ms) * US_PER_MS
            ))
        );
        let out = machine.host.object();
        ctx_slot(&mut machine, &objects, PLACE, &[Value::Address(out)]);
        let [x, y, z] = BODY.place;
        assert_eq!(machine.read(out, VECTOR), Ok(floats([x, y, z, z])));
        let mut call = Arguments::integers(&[Value::Address(objects.ctx)]);
        call.floats = [Value::Bits(0); 4];
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        let distance = machine
            .call(
                Target::Slot {
                    table,
                    slot: GROUND_DISTANCE,
                },
                &call,
            )
            .unwrap()
            .float;
        assert_eq!(
            distance.bits().unwrap() & u128::from(u32::MAX),
            u128::from(BODY.ground_distance_m.to_bits())
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, WATER_DEPTH, &[])),
            u128::from(BODY.water_depth)
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, ON_CHARACTER, &[])),
            OFF
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, EXTRA_BIT_6, &[])),
            OFF
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, EXTRA_BIT_7, &[])),
            ON
        );
    }

    /// The ALC's local velocity (its interface's entry `0x400`, `FUN_14483d440`) turns the body
    /// state's velocity into the frame of the transform the server fills from the yaw: x to the
    /// right, y forward.
    #[test]
    fn the_alc_s_local_velocity_turns_the_body_velocity_by_the_yaw() {
        const LOCAL_VELOCITY: i64 = 0x400;
        const CLOSE: f32 = 1e-5;
        let (mut machine, objects) = player_machine();
        let interface = objects.alc.at(ALC_INTERFACE);
        let table = machine.read(interface, QWORD).unwrap().address().unwrap();
        let out = machine.host.object();
        machine
            .call(
                Target::Slot {
                    table,
                    slot: LOCAL_VELOCITY,
                },
                &Arguments::integers(&[Value::Address(interface), Value::Address(out)]),
            )
            .unwrap();
        let ([forward_x, forward_y], [right_x, right_y]) = crate::character::yaw_axes(BODY.yaw);
        let [velocity_x, velocity_y, velocity_z] = BODY.velocity;
        let wanted = [
            velocity_x * right_x + velocity_y * right_y,
            velocity_x * forward_x + velocity_y * forward_y,
            velocity_z,
        ];
        for (lane, wanted) in (0..).zip(wanted) {
            let got = machine
                .read(out.at(lane * 4), DWORD)
                .unwrap()
                .bits()
                .unwrap();
            let got = f32::from_bits(u32::try_from(got).unwrap());
            assert!(
                (got - wanted).abs() < CLOSE,
                "lane {lane}: {got} for {wanted}"
            );
        }
    }

    /// The body's step of a record in which the script did `asks`.
    fn step_after(
        asks: impl FnOnce(&mut Machine<'_, PlayerHost>, &PlayerObjects),
    ) -> crate::slayer_script::motion::BodyStep {
        use crate::slayer_script::motion::{self, ClipStep};
        let (mut machine, objects) = player_machine();
        motion::make(&mut machine.host, &objects).unwrap();
        motion::reset(&mut machine.host, &objects, motion::rotation_of(BODY.yaw)).unwrap();
        asks(&mut machine, &objects);
        let motion = motion::take_motion(&mut machine, &objects, false, STEP_S).unwrap();
        motion.body_step(ClipStep::default(), STEP_S)
    }

    /// The time of one record of the client, s.
    const STEP_S: f32 = 1.0 / 30.0;

    /// The script's stop (ctx `0x928`, `FUN_144836ff0`, `FUN_142a24260`), with which a gather, a
    /// cannon and a drawn weapon start, stops the body in that record. The client trace of a play
    /// has it at once from a run (records 478, 8085 and 12180), and a fall starts again from rest
    /// (a bow shot in the air, client trace: 5.227 m/s in record 60064, 0.327 m/s in 60065).
    #[test]
    fn the_script_s_stop_stops_the_body_at_once() {
        const STOP: i64 = 0x928;
        let goes_on = step_after(|_, _| ());
        assert_ne!(goes_on.own_mps, [0.0; 3], "it brakes");
        assert_eq!(goes_on.fall_mps, BODY.fall_mps);
        let stopped = step_after(|machine, objects| {
            ctx_slot(machine, objects, STOP, &[]);
        });
        assert_eq!(stopped.own_mps, [0.0; 3]);
        assert_eq!(stopped.step.move_m, [0.0; 2]);
        assert_eq!(stopped.fall_mps, 0.0);
    }

    /// A kept velocity takes the place of the body's own one (`FUN_14484d4c0`): a horse that
    /// leaves the ground goes on at its speed, not at twice its speed (client trace, records
    /// 1569 and 3740).
    #[test]
    fn a_kept_velocity_takes_the_place_of_the_body_s_own() {
        const CLOSE_M: f32 = 0.05;
        let [x, y, _] = BODY.velocity;
        let went = step_after(|machine, objects| {
            let kept = objects.alc.at(crate::slayer_script::motion::KEPT);
            machine
                .write(kept, VECTOR, floats([x, y, 0.0, 0.0]))
                .unwrap();
        });
        assert_eq!(went.own_mps, [0.0; 3]);
        for (went_m, kept_mps) in went.step.move_m.into_iter().zip([x, y]) {
            assert!((went_m - kept_mps * STEP_S).abs() < CLOSE_M, "{went:?}");
        }
    }

    /// The paperdoll's equip load category (its interface's entry `0xf8`, which the ctx's entry
    /// `0x1090` asks) is the server's, in the client's numbers: 2 for a slow load.
    #[test]
    fn the_paperdoll_s_equip_load_category_is_the_server_s() {
        const CATEGORY: i64 = 0xf8;
        const SLOW: u128 = 2;
        let (mut machine, objects) = player_machine();
        let interface = objects.paperdoll.at(PAPERDOLL_INTERFACE);
        let table = machine.read(interface, QWORD).unwrap().address().unwrap();
        let category = machine
            .call(
                Target::Slot {
                    table,
                    slot: CATEGORY,
                },
                &Arguments::integers(&[Value::Address(interface)]),
            )
            .unwrap()
            .integer
            .bits()
            .unwrap();
        assert_eq!(category & u128::from(u8::MAX), SLOW);
    }

    /// Calls the ctx's entry `slot` with a name object of the id CRC `crc`, then `more`.
    fn named_ctx_slot(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        slot: i64,
        crc: u32,
        more: &[Value],
    ) -> Result<Returned, MachineError> {
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        let name = machine.host.object();
        machine
            .host
            .fill(
                name.at(STATUS_EFFECT_ID),
                DWORD,
                Value::Bits(u128::from(crc)),
            )
            .unwrap();
        let mut given = vec![Value::Address(objects.ctx), Value::Address(name)];
        given.extend(more);
        machine.call(Target::Slot { table, slot }, &windows_arguments(&given))
    }

    /// `equipload_ccdurreduction_heavy`.
    const HEAVY_EFFECT: u32 = 0x1e00_b1a1;
    /// `blunderbuss_mortarshotactivetimer`.
    const MORTAR_EFFECT: u32 = 0x535a_8993;
    /// The category `Stun`.
    const STUN_CATEGORY: u32 = 0xf374_d10e;

    /// The ctx's entry `0x5a0` (`FUN_144894ea0`) gives the entity id of the paperdoll's entity
    /// ref: the player's `Inventory` child.
    #[test]
    fn the_paperdoll_s_entity_is_the_player_s_inventory() {
        const PAPERDOLL_ENTITY: i64 = 0x5a0;
        let (mut machine, objects) = player_machine();
        let out = machine.host.object();
        ctx_slot(
            &mut machine,
            &objects,
            PAPERDOLL_ENTITY,
            &[Value::Address(out)],
        );
        assert_eq!(
            machine.read(out, QWORD).unwrap(),
            Value::Bits(u128::from(
                PLAYER_ENTITY ^ nw_messages::facet::component::INVENTORY_CHILD
            ))
        );
    }

    /// A player who places no structure has none in a valid place (the ctx's entry `0x13c8`,
    /// `FUN_14489a040`): the builder's facet's structure reference names no entity.
    #[test]
    fn a_player_who_places_nothing_has_no_structure_in_a_valid_place() {
        const STRUCTURE_IN_VALID_PLACE: i64 = 0x13c8;
        let (mut machine, objects) = player_machine();
        let valid = ctx_slot(&mut machine, &objects, STRUCTURE_IN_VALID_PLACE, &[]);
        assert_eq!(low_byte(valid), 0);
    }

    /// The ctx's entry `0x1498` (`FUN_144899de0`) reads a stack config variable from the
    /// server's layers, gives the client's default where no layer has it, and a value that is
    /// not true or false stops the run.
    #[test]
    fn the_script_reads_the_server_s_stack_config() {
        const STACK_CONFIG_FLAG_SLOT: i64 = 0x1498;
        const ROADS: &str = "javelin.enable-running-on-roads";
        const JUMP_PADS: &str = "javelin.jumppad-auto-enabled";
        const NOT_A_FLAG: &str = "javelin.not-a-flag";
        let layer = serde_json::json!({
            "javelin": { "enable-running-on-roads": false, "not-a-flag": 3 }
        });
        let stack = KeyStack::merge([layer.as_object().unwrap()]);
        let (mut machine, objects) = player_machine_with(stack);
        let roads = machine.host.text(ROADS).unwrap();
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                STACK_CONFIG_FLAG_SLOT,
                &[roads]
            )),
            0
        );
        let not_a_flag = machine.host.text(NOT_A_FLAG).unwrap();
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        let given = [Value::Address(objects.ctx), not_a_flag];
        let mut error = machine
            .call(
                Target::Slot {
                    table,
                    slot: STACK_CONFIG_FLAG_SLOT,
                },
                &Arguments::integers(&given),
            )
            .unwrap_err();
        while let MachineError::In { source, .. } = error {
            error = *source;
        }
        assert!(
            matches!(error, MachineError::StackVariableNotFlag(ref name) if name == NOT_A_FLAG),
            "{error:?}"
        );

        let (mut machine, objects) = player_machine();
        for (name, on) in [(ROADS, 1), (JUMP_PADS, 0)] {
            let asked = machine.host.text(name).unwrap();
            let slot = STACK_CONFIG_FLAG_SLOT;
            let answer = ctx_slot(&mut machine, &objects, slot, &[asked]);
            assert_eq!(low_byte(answer), on, "{name}");
        }
    }

    /// The script turns its stealth on and off (the ctx's entry `0x1810`): its own questions
    /// (`0x1818`, `0x1820`) follow at once and the server hears of each change once.
    #[test]
    fn the_script_sets_its_stealth() {
        const SET_STEALTH: i64 = 0x1810;
        const STEALTHED: i64 = 0x1818;
        const STEALTH_LOOK: i64 = 0x1820;
        let (mut machine, objects) = player_machine();
        for on in [ON, ON, OFF] {
            ctx_slot(&mut machine, &objects, SET_STEALTH, &[Value::Bits(on)]);
            for asked in [STEALTHED, STEALTH_LOOK] {
                assert_eq!(low_byte(ctx_slot(&mut machine, &objects, asked, &[])), on);
            }
        }
        let told: Vec<StepAction> = take_steps(&mut machine.host)
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(
            told,
            [StepAction::Stealth(true), StepAction::Stealth(false)]
        );
    }

    /// A barred emote ends, the server hears of it, and no emote may play until the bar is off.
    #[test]
    fn the_script_bars_the_emotes() {
        const START_EMOTE: i64 = 0x1300;
        const EMOTE_PLAYS: i64 = 0x12e0;
        const CTX_EMOTES: i64 = 0xf0;
        let (mut machine, objects) = player_machine();
        let emote = Value::Bits(u128::from(EMOTE));
        ctx_slot(&mut machine, &objects, START_EMOTE, &[emote]);
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, EMOTE_PLAYS, &[])),
            ON
        );
        take_steps(&mut machine.host);
        let emotes = machine.read(objects.ctx.at(CTX_EMOTES), QWORD).unwrap();
        let bar = Target::Code(Code::Function(crate::slayer_script::extras::EMOTE_BARRED));
        machine
            .call(bar, &Arguments::integers(&[emotes, Value::Bits(ON)]))
            .unwrap();
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, EMOTE_PLAYS, &[])),
            OFF
        );
        let told = take_steps(&mut machine.host);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].action, StepAction::Emote(None));
    }

    /// The ctx's entries that call its bus handlers give the server's values of the player: its
    /// abilities (`0x10f0`: learned for the held weapon, learned, on), the ability keys
    /// (`0x1100`), the game modes (`0x15b0`, `0x15b8`), the war (`0x1538`), a touched character (`0x13c0`), the auto traverse
    /// option (`0x1400`), a housing placement (`0x1410`), an unstuck (`0x1428`) and the gender
    /// (`0xea8`).
    #[test]
    fn the_script_reads_the_bus_handlers() {
        const HAS_ABILITY: i64 = 0x10f0;
        const ABILITY_INPUT: i64 = 0x1100;
        const IN_GAME_MODE: i64 = 0x15b0;
        const IN_OUTPOST_RUSH: i64 = 0x15b8;
        const IN_WAR: i64 = 0x1538;
        const GAME_MODE_FLAG: i64 = 0x15c8;
        const IN_FLAG: u32 = 10;
        const OUT_FLAG: u32 = 3;
        const TOUCHES: i64 = 0x13c0;
        const AUTO_TRAVERSE: i64 = 0x1400;
        const PLACING_HOUSING: i64 = 0x1410;
        const IN_HOUSING_PLOT: i64 = 0x13d0;
        const UNSTUCK: i64 = 0x1428;
        const IS_FEMALE: i64 = 0xea8;
        const HELD: &str = "Ability_Sword_Whirlwind";
        const OTHER: &str = "Ability_Bow_Multishot";
        const PASSIVE: &str = "Passive_Sword_Bleed";
        let crc = |name: &str| name_crc(name.as_bytes());
        let (mut machine, objects) = player_machine();
        let ask = |machine: &mut Machine<'_, PlayerHost>, slot, name: &str, rest: &[u128]| {
            let more: Vec<Value> = rest.iter().map(|value| Value::Bits(*value)).collect();
            let answer = named_ctx_slot(machine, &objects, slot, crc(name), &more).unwrap();
            low_byte(answer.integer)
        };
        let plain = |machine: &mut Machine<'_, PlayerHost>, slot, rest: &[u128]| {
            let arguments: Vec<Value> = rest.iter().map(|value| Value::Bits(*value)).collect();
            low_byte(ctx_slot(machine, &objects, slot, &arguments))
        };
        assert_eq!(ask(&mut machine, HAS_ABILITY, HELD, &[OFF, OFF]), OFF);
        assert_eq!(ask(&mut machine, IN_GAME_MODE, "Any", &[]), OFF);
        assert_eq!(plain(&mut machine, IN_OUTPOST_RUSH, &[]), OFF);
        assert_eq!(plain(&mut machine, IN_WAR, &[ON, ON]), OFF);
        assert_eq!(plain(&mut machine, TOUCHES, &[OFF, ON]), OFF);
        assert_eq!(plain(&mut machine, IN_HOUSING_PLOT, &[]), OFF);
        assert_eq!(plain(&mut machine, IS_FEMALE, &[]), OFF);
        machine
            .host
            .set_buses(PlayerBuses {
                abilities: buses::PlayerAbilities {
                    held: vec![crc(HELD)],
                    hits_in_a_row: std::collections::BTreeMap::new(),
                    learned: vec![crc(HELD), crc(OTHER)],
                    on: vec![crc(PASSIVE)],
                    mapped: [None, Some(crc(HELD)), Some(crc(OTHER))],
                    tracked_spell_lives: false,
                },
                placing_housing: true,
                in_housing_plot: true,
                auto_traverse: true,
                unstuck: true,
                ownership_messages: Vec::new(),
                mount_barred: false,
                interaction: buses::Interaction::Entity,
                game_modes: PlayerGameModes {
                    modes: vec!["OutpostRush".to_owned()],
                    warfare: Some(Warfare::Invasion),
                    flags: [0, 1 << (IN_FLAG % 8), 0, 0, 0, 0],
                },
                touches_character: true,
                female: true,
            })
            .unwrap();
        for (name, held, learned, on) in [
            (HELD, ON, ON, OFF),
            (OTHER, OFF, ON, OFF),
            (PASSIVE, OFF, OFF, ON),
        ] {
            assert_eq!(
                ask(&mut machine, HAS_ABILITY, name, &[OFF, OFF]),
                held,
                "{name}"
            );
            assert_eq!(
                ask(&mut machine, HAS_ABILITY, name, &[ON, OFF]),
                learned,
                "{name}"
            );
            assert_eq!(
                ask(&mut machine, HAS_ABILITY, name, &[OFF, ON]),
                on,
                "{name}"
            );
        }
        for (mode, inside) in [
            ("Any", ON),
            ("OutpostRush", ON),
            ("Invasion", ON),
            ("War", OFF),
        ] {
            assert_eq!(ask(&mut machine, IN_GAME_MODE, mode, &[]), inside, "{mode}");
        }
        assert_eq!(plain(&mut machine, IN_OUTPOST_RUSH, &[]), ON);
        for (pvp_war, invasion, inside) in [(ON, ON, ON), (OFF, ON, ON), (ON, OFF, OFF)] {
            let answer = plain(&mut machine, IN_WAR, &[pvp_war, invasion]);
            assert_eq!(answer, inside, "war {pvp_war}, invasion {invasion}");
        }
        for (flag, on) in [(IN_FLAG, ON), (OUT_FLAG, OFF)] {
            let number = machine.allocate();
            machine
                .write(number, QWORD, Value::Bits(u128::from(flag)))
                .unwrap();
            let answer = ctx_slot(
                &mut machine,
                &objects,
                GAME_MODE_FLAG,
                &[Value::Address(number)],
            );
            assert_eq!(low_byte(answer), on, "{flag}");
        }
        assert_eq!(plain(&mut machine, TOUCHES, &[OFF, ON]), ON);
        assert_eq!(plain(&mut machine, AUTO_TRAVERSE, &[]), ON);
        assert_eq!(plain(&mut machine, PLACING_HOUSING, &[]), ON);
        assert_eq!(plain(&mut machine, IN_HOUSING_PLOT, &[]), ON);
        assert_eq!(plain(&mut machine, UNSTUCK, &[]), ON);
        assert_eq!(plain(&mut machine, IS_FEMALE, &[]), ON);
        let pressed = record_of(&[nw_messages::abilities::ABILITY_KEYS[1]]);
        give_record(&mut machine, &objects, pressed, CONTROL_FREE).unwrap();
        assert_eq!(ask(&mut machine, ABILITY_INPUT, HELD, &[OFF, OFF, OFF]), ON);
        assert_eq!(
            ask(&mut machine, ABILITY_INPUT, OTHER, &[OFF, OFF, OFF]),
            OFF
        );
    }

    /// The ctx's entries read what the server's body, items and record hold: the output and the
    /// moved velocity (`0x5c8`, `0x5d0`), the ground's height and the body's height above it
    /// (`0x1020`, `0x1028`), the angle of the ground (`0xa50`), the loaded ammo (`0x10a8`),
    /// the use tests of an item (`0x1398`), a gathering tool (`0xe48`), a weapon that may be in the hand (`0x1430`) and the
    /// fishing state (`0x1518`); and the client flags no player has are clear (`0x1250`,
    /// `0x1698`).
    #[test]
    fn the_script_reads_the_body_and_the_items() {
        const OUTPUT_VELOCITY: i64 = 0x5c8;
        const MOVED_VELOCITY: i64 = 0x5d0;
        const GROUND: i64 = 0x1020;
        const GROUND_BELOW: i64 = 0x1028;
        const STEEPER_THAN: i64 = 0xa50;
        const HAS_LOADED: i64 = 0x10a8;
        const USABLE: i64 = 0x1398;
        const HAND_EQUIPPABLE: i64 = 0x1430;
        const FISHING_STATE: i64 = 0x1518;
        const KEEPS_OLD_GEAR: i64 = 0x1438;
        const HAS_TOOL: i64 = 0xe48;
        const IGNORED_BY_AI: i64 = 0x1250;
        const GROUND_ANGLE_DEGREES: f32 = 36.87;
        let (mut machine, objects) = player_machine();
        for (slot, velocity) in [
            (OUTPUT_VELOCITY, BODY.output_velocity),
            (MOVED_VELOCITY, BODY.moved_velocity),
        ] {
            let out = machine.host.object();
            ctx_slot(
                &mut machine,
                &objects,
                slot,
                &[Value::Address(out), Value::Bits(OFF)],
            );
            let [x, y, z] = velocity;
            let read = machine.read(out, VECTOR).unwrap();
            assert_eq!(read, floats([x, y, z, 0.0]), "{slot:#x}");
        }
        let number = |machine: &mut Machine<'_, PlayerHost>, slot| {
            let table = Value::Address(objects.ctx);
            let at = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
            let target = Target::Slot { table: at, slot };
            let answer = machine.call(target, &Arguments::integers(&[table]));
            answer.unwrap().float.float().unwrap()
        };
        let water = BODY.water_height_m.unwrap();
        assert_eq!(number(&mut machine, GROUND), water);
        assert_eq!(
            number(&mut machine, GROUND_BELOW),
            water - (BODY.place[2] - BODY.ground_distance_m)
        );
        for (degrees, steeper) in [
            (GROUND_ANGLE_DEGREES - 1.0, ON),
            (GROUND_ANGLE_DEGREES + 1.0, OFF),
        ] {
            let mut arguments = Arguments::integers(&[Value::Address(objects.ctx)]);
            arguments.floats[1] = float(degrees);
            let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
            let target = Target::Slot {
                table,
                slot: STEEPER_THAN,
            };
            let answer = machine.call(target, &arguments).unwrap();
            assert_eq!(low_byte(answer.integer), steeper, "{degrees}");
        }
        let ask = |machine: &mut Machine<'_, PlayerHost>, slot, rest: &[u128]| {
            let given: Vec<Value> = rest.iter().map(|value| Value::Bits(*value)).collect();
            low_byte(ctx_slot(machine, &objects, slot, &given))
        };
        assert_eq!(ask(&mut machine, IGNORED_BY_AI, &[]), OFF);
        for held in [FishingState::FishingUnequipped, FishingState::CastStart] {
            machine.host.components.state.fishing = held;
            for asked in [FishingState::FishingUnequipped, FishingState::CastStart] {
                let says = ask(&mut machine, FISHING_STATE, &[asked.value().into()]);
                assert_eq!(says, u128::from(held == asked), "{held:?} {asked:?}");
            }
        }
        assert_eq!(ask(&mut machine, HAS_LOADED, &[]), OFF);
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_2)).unwrap();
        assert_eq!(
            ask(&mut machine, HAS_LOADED, &[]),
            u128::from(LOADED_ARROWS)
        );
        let bow = u128::from(MAIN_HAND_2);
        assert_eq!(ask(&mut machine, HAND_EQUIPPABLE, &[bow]), ON);
        assert_eq!(ask(&mut machine, KEEPS_OLD_GEAR, &[]), OFF);
        assert_eq!(ask(&mut machine, USABLE, &[bow, OFF, OFF, OFF]), OFF);
        let skinning = name_crc(b"Skinning");
        let has_tool = |machine: &mut Machine<'_, PlayerHost>| {
            let answer = named_ctx_slot(machine, &objects, HAS_TOOL, skinning, &[]);
            low_byte(answer.unwrap().integer)
        };
        assert_eq!(has_tool(&mut machine), OFF);
        let mut usable = gear(MAIN_HAND_2);
        usable.worn[0].facts.gathers = vec![skinning];
        usable.worn[1].facts.usable = ItemUse {
            now: true,
            combat: false,
            mount: true,
            loot_limit: true,
        };
        usable.worn[1].facts.equippable = false;
        set_gear(&mut machine, &objects, &usable).unwrap();
        assert_eq!(has_tool(&mut machine), ON);
        assert_eq!(ask(&mut machine, USABLE, &[bow, OFF, ON, ON]), ON);
        assert_eq!(ask(&mut machine, USABLE, &[bow, ON, OFF, OFF]), OFF);
        assert_eq!(ask(&mut machine, HAND_EQUIPPABLE, &[bow]), OFF);
    }

    /// The ALC's interface entry `0x320` (`FUN_14484a120`) adds one to the collision ignore
    /// counts its flags name and takes one away again: ActorToActor and Terrain here.
    #[test]
    fn the_script_counts_collision_ignores() {
        const SET_COLLISION_IGNORES: i64 = 0x320;
        const ADD: u128 = 1;
        const TAKE: u128 = 0;
        const SOURCE: u128 = 0;
        let (mut machine, objects) = player_machine();
        assert_eq!(
            collision_ignores(&mut machine, &objects).unwrap(),
            CollisionIgnores::default()
        );
        let interface = objects.alc.at(ALC_INTERFACE);
        let table = machine.read(interface, QWORD).unwrap().address().unwrap();
        // The add flag, then one flag per kind: ActorToActor, Terrain (registers), and
        // PlayerToPlayer, TraversalAbility and the log's source (the stack).
        let count = |machine: &mut Machine<'_, PlayerHost>, add: u128| {
            let mut arguments = Arguments::integers(&[
                Value::Address(interface),
                Value::Bits(add),
                Value::Bits(1),
                Value::Bits(1),
            ]);
            arguments.stack = vec![Value::Bits(0), Value::Bits(0), Value::Bits(SOURCE)];
            machine
                .call(
                    Target::Slot {
                        table,
                        slot: SET_COLLISION_IGNORES,
                    },
                    &arguments,
                )
                .unwrap();
        };
        count(&mut machine, ADD);
        assert_eq!(
            collision_ignores(&mut machine, &objects).unwrap(),
            CollisionIgnores {
                actor_to_actor: 1,
                terrain: 1,
                ..CollisionIgnores::default()
            }
        );
        count(&mut machine, TAKE);
        assert_eq!(
            collision_ignores(&mut machine, &objects).unwrap(),
            CollisionIgnores::default()
        );
    }

    /// The tag and marker readers give the bits the client's own bit set code sets (slot
    /// `0x40`, set a bit to a value): the tag `Blocking` (76) and the marker 0x74, the one
    /// the script code sets.
    #[test]
    fn the_server_reads_the_script_s_tags_and_markers() {
        const BIT_SET_SET: i64 = 0x40;
        const BLOCKING: u32 = 76;
        const SCRIPT_MARKER: u32 = 0x74;
        let (mut machine, objects) = player_machine();
        let state = machine
            .read(objects.instance.at(INSTANCE_PLAYER_STATE), QWORD)
            .unwrap()
            .address()
            .unwrap();
        for (part, bit, read) in [
            (PLAYER_STATE_TAGS, BLOCKING, tag as BitReader),
            (PLAYER_STATE_MARKERS, SCRIPT_MARKER, marker as BitReader),
        ] {
            assert!(!read(&mut machine, &objects, bit).unwrap());
            let bits = state.at(part);
            object_slot(
                &mut machine,
                bits,
                BIT_SET_SET,
                &[Value::Bits(u128::from(bit)), Value::Bits(1)],
            );
            assert!(read(&mut machine, &objects, bit).unwrap());
            assert!(!read(&mut machine, &objects, bit + 1).unwrap());
        }
    }

    type BitReader =
        fn(&mut Machine<'_, PlayerHost>, &PlayerObjects, u32) -> Result<bool, MachineError>;

    /// The input record holds both sticks where the client's slots reader puts them, and the
    /// view rotation the client's record reader makes of the view yaw and pitch.
    #[test]
    fn the_input_record_holds_the_sticks_and_the_view_rotation() {
        const YAW: f32 = std::f32::consts::FRAC_PI_2;
        const PITCH: f32 = std::f32::consts::FRAC_PI_3;
        let (mut machine, objects) = player_machine();
        let floats = |machine: &mut Machine<'_, PlayerHost>, start: i64, count: usize| {
            (start..)
                .step_by(AXIS_BYTES as usize)
                .take(count)
                .map(|at| {
                    let bits = machine.read(objects.record.at(at), DWORD).unwrap();
                    f32::from_bits(bits.bits().unwrap() as u32)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(floats(&mut machine, RECORD_VIEW_ROTATION, 4), NO_ROTATION);
        let mut record = record_of(&[]);
        record.slots.bytes = [64, 255, 128, 0];
        record.bit_6 = Some([YAW, PITCH]);
        give_record(&mut machine, &objects, record, CONTROL_FREE).unwrap();
        assert_eq!(
            floats(&mut machine, RECORD_STICKS[0], 2),
            [-0.5, 0.992_187_5]
        );
        assert_eq!(floats(&mut machine, RECORD_STICKS[1], 2), [0.0, -1.0]);
        let (yaw_sin, yaw_cos) = (YAW * HALF).sin_cos();
        let (pitch_sin, pitch_cos) = (-PITCH * HALF).sin_cos();
        let expected = [
            yaw_cos * pitch_sin,
            yaw_sin * pitch_sin,
            yaw_sin * pitch_cos,
            yaw_cos * pitch_cos,
        ];
        for (got, want) in floats(&mut machine, RECORD_VIEW_ROTATION, 4)
            .into_iter()
            .zip(expected)
        {
            assert!((got - want).abs() < 1e-6, "{got} against {want}");
        }
    }

    /// A record with no input words, as a client sends while it loads, turns every input off
    /// (`FUN_142a23f30`), and the next key counts again.
    #[test]
    fn a_record_without_input_words_turns_every_input_off() {
        const KEY: u32 = 26;
        let (mut machine, objects) = player_machine();
        let mut on = |record| {
            give_record(&mut machine, &objects, record, CONTROL_FREE).unwrap();
            machine.host.states[KEY as usize].on
        };
        assert!(!on(InputRecord::default()));
        assert!(on(record_of(&[KEY])));
        assert!(!on(InputRecord::default()));
        assert!(on(record_of(&[KEY])));
    }

    /// The server's record is the record the client's reader makes of the one asked for: the
    /// older record takes the fields it leaves out from the newer one, and a record past the
    /// last is refused.
    #[test]
    fn the_input_record_is_the_one_the_client_s_reader_makes() {
        const NEWER: u16 = 41;
        const OLDER: u16 = 40;
        const FRAME_S: f32 = 0.034;
        let (mut machine, objects) = player_machine();
        let controls = ClientControls {
            device: InputDevice::Pad,
            ..ClientControls::default()
        };
        let camera = InputPosition::from_metres(1.0, 2.0, 3.0).unwrap();
        let record =
            |counter| InputRecord::frame(counter, FRAME_S, [0.0; 2], camera, &controls, &controls);
        let message = ClientInputMsg::history(vec![record(NEWER), record(OLDER)]);
        assert_eq!(
            message.records[1].bit_5, None,
            "the older record leaves it out"
        );
        let read = |machine: &mut Machine<'_, PlayerHost>, at: i64, size: u32| {
            machine
                .read(objects.record.at(at), size)
                .unwrap()
                .bits()
                .unwrap()
        };
        set_input(&mut machine, &objects, &message, 1, CONTROL_FREE).unwrap();
        assert_eq!(read(&mut machine, RECORD_COUNTER, 2), u128::from(OLDER));
        assert_eq!(
            read(&mut machine, RECORD_FLAGS, QWORD),
            u128::from(InputDevice::Pad.record_flags())
        );
        assert_eq!(
            read(&mut machine, RECORD_FRAME_TIME, DWORD),
            u128::from(FRAME_S.to_bits())
        );
        set_input(&mut machine, &objects, &message, 0, CONTROL_FREE).unwrap();
        assert_eq!(read(&mut machine, RECORD_COUNTER, 2), u128::from(NEWER));
        assert_eq!(
            set_input(&mut machine, &objects, &message, 2, CONTROL_FREE),
            Err(MachineError::NoRecord(2))
        );
    }

    /// The hand maps reader gives the paperdoll maps the server filled, and refuses a map with
    /// a bit past the slot ids.
    #[test]
    fn the_server_reads_the_script_s_hand_maps() {
        let (mut machine, objects) = player_machine();
        let worn = gear(MAIN_HAND_1);
        assert_eq!(
            hand_maps(&mut machine, &objects).unwrap(),
            HandMaps {
                active: worn.active,
                sheathed: worn.sheathed,
            }
        );
        let past_last = 1u64 << (SLOT_BITS_BYTES as u32 * u8::BITS);
        machine
            .write(
                objects.paperdoll.at(PAPERDOLL_ACTIVE),
                QWORD,
                Value::Bits(u128::from(past_last)),
            )
            .unwrap();
        assert_eq!(
            hand_maps(&mut machine, &objects),
            Err(MachineError::SlotPastLast(past_last))
        );
    }

    /// The ctx's entry `0x13b8` (`FUN_144899ae0`) reads the server's builder state: false for
    /// an idle builder, true for one who builds.
    #[test]
    fn the_script_reads_the_server_s_builder_state() {
        const BUILDING: i64 = 0x13b8;
        let (mut machine, objects) = player_machine();
        assert_eq!(low_byte(ctx_slot(&mut machine, &objects, BUILDING, &[])), 0);
        set_builder(&mut machine.host, &objects, nw_messages::BUILDER_BUILDING).unwrap();
        assert_eq!(low_byte(ctx_slot(&mut machine, &objects, BUILDING, &[])), 1);
    }

    /// A clone of a made player is a player of its own: what the server sets on the clone does
    /// not reach the first one.
    #[test]
    fn a_cloned_player_keeps_its_own_state() {
        const BUILDING: i64 = 0x13b8;
        let (mut machine, objects) = player_machine();
        let mut clone = machine.clone();
        set_builder(&mut clone.host, &objects, nw_messages::BUILDER_BUILDING).unwrap();
        assert_eq!(low_byte(ctx_slot(&mut clone, &objects, BUILDING, &[])), 1);
        assert_eq!(low_byte(ctx_slot(&mut machine, &objects, BUILDING, &[])), 0);
    }

    /// A status effect the script puts on (the ctx's entry `0xb58`) goes to the server's status
    /// effects by its id CRC.
    #[test]
    fn a_status_effect_the_script_puts_on_goes_to_the_server() {
        const PUT_ON: i64 = 0xb58;
        let (mut machine, objects) = player_machine();
        named_ctx_slot(&mut machine, &objects, PUT_ON, HEAVY_EFFECT, &[]).unwrap();
        assert_eq!(machine.host.take_status_effects(), [HEAVY_EFFECT]);
        assert!(machine.host.take_status_effects().is_empty());
    }

    /// The script's status effect questions (the ctx's entries `0x1340` and `0x1348`) answer
    /// from the effects the server holds, and refuse to answer for the entity's own effects.
    #[test]
    fn the_script_asks_the_server_s_held_status_effects() {
        const HELD: i64 = 0x1340;
        const CATEGORY_HELD: i64 = 0x1348;
        const STACKS: i64 = 0x1358;
        const HELD_STACKS: u8 = 3;
        const OWN: Value = Value::Bits(1);
        let (mut machine, objects) = player_machine();
        machine.host.set_status_effects(vec![HeldStatusEffect {
            id: MORTAR_EFFECT,
            categories: vec![STUN_CATEGORY],
            stacks: HELD_STACKS,
            jump: None,
            over: false,
        }]);
        let mut ask = |slot, crc| {
            low_byte(
                named_ctx_slot(&mut machine, &objects, slot, crc, &[Value::Bits(0)])
                    .unwrap()
                    .integer,
            )
        };
        assert_eq!(ask(HELD, MORTAR_EFFECT), ON);
        assert_eq!(ask(HELD, HEAVY_EFFECT), OFF);
        assert_eq!(ask(CATEGORY_HELD, STUN_CATEGORY), ON);
        assert_eq!(ask(CATEGORY_HELD, HEAVY_EFFECT), OFF);
        assert_eq!(ask(CATEGORY_HELD, NO_CATEGORY), OFF);
        assert_eq!(ask(STACKS, MORTAR_EFFECT), u128::from(HELD_STACKS));
        assert_eq!(ask(STACKS, HEAVY_EFFECT), OFF);
        assert!(matches!(
            named_ctx_slot(&mut machine, &objects, HELD, MORTAR_EFFECT, &[OWN]),
            Err(MachineError::Unanswered {
                function: STATUS_EFFECT_HELD,
                argument: STATUS_EFFECT_OWN_ARGUMENT,
            })
        ));
    }

    /// A predicted status effect counts in the record the script puts it on or ends it
    /// (`FUN_14401d530`, `FUN_14403d0a0`, `FUN_14403d230`), up to its most stacks; another
    /// effect waits for the server.
    #[test]
    fn a_predicted_status_effect_counts_at_once() {
        const PUT_ON: i64 = 0xb58;
        const END: i64 = 0xb60;
        const STACKS: i64 = 0x1358;
        const MOST_STACKS: u8 = 2;
        const ONE_STACK: [Value; 2] = [Value::Bits(0), Value::Bits(1)];
        let (mut machine, objects) = player_machine();
        let predicted = PredictedEffect {
            categories: vec![STUN_CATEGORY],
            most_stacks: MOST_STACKS,
            jump: None,
        };
        set_tables(
            &mut machine.host,
            Arc::new(ComponentTables {
                predicted_effects: [(MORTAR_EFFECT, predicted)].into(),
                ..ComponentTables::default()
            }),
        );
        let mut call = |slot, crc, more: &[Value]| {
            let answer = named_ctx_slot(&mut machine, &objects, slot, crc, more).unwrap();
            low_byte(answer.integer)
        };
        let mut stacks = Vec::new();
        for _ in 0..=MOST_STACKS {
            call(PUT_ON, MORTAR_EFFECT, &[]);
            stacks.push(call(STACKS, MORTAR_EFFECT, &[Value::Bits(0)]));
        }
        call(END, MORTAR_EFFECT, &ONE_STACK);
        stacks.push(call(STACKS, MORTAR_EFFECT, &[Value::Bits(0)]));
        call(END, MORTAR_EFFECT, &[Value::Bits(0), Value::Bits(0)]);
        stacks.push(call(STACKS, MORTAR_EFFECT, &[Value::Bits(0)]));
        call(PUT_ON, HEAVY_EFFECT, &[]);
        stacks.push(call(STACKS, HEAVY_EFFECT, &[Value::Bits(0)]));
        assert_eq!(stacks, [1, 2, 2, 1, 0, 0]);
    }

    /// A status effect end the script asks for (the ctx's entry `0xb60`) goes to the server's
    /// status effects, of one stack or of all.
    #[test]
    fn a_status_effect_end_the_script_asks_for_goes_to_the_server() {
        const END: i64 = 0xb60;
        let (mut machine, objects) = player_machine();
        for one_stack in [true, false] {
            let more = [Value::Bits(0), Value::Bits(u128::from(one_stack))];
            named_ctx_slot(&mut machine, &objects, END, MORTAR_EFFECT, &more).unwrap();
        }
        assert_eq!(
            machine.host.take_status_effect_ends(),
            [
                StatusEffectEnd {
                    id: MORTAR_EFFECT,
                    one_stack: true,
                },
                StatusEffectEnd {
                    id: MORTAR_EFFECT,
                    one_stack: false,
                },
            ]
        );
        assert!(machine.host.take_status_effect_ends().is_empty());
    }

    /// An input held through the toggle option (the ctx's entry `0x788`) is the input record's
    /// bit of the third argument's input, or of the second's when the fourth argument is true:
    /// the option is off, as the client's default has it.
    #[test]
    fn an_input_held_through_its_option_is_the_record_s_bit() {
        const HELD_THROUGH_OPTION: i64 = 0x788;
        let (mut machine, objects) = player_machine();
        give_record(
            &mut machine,
            &objects,
            record_of(&[ATTACK_PRESS_INPUT]),
            CONTROL_FREE,
        )
        .unwrap();
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        let held = u128::from(ATTACK_PRESS_INPUT);
        let mut ask = |fourth: u128| {
            let mut arguments = Arguments::integers(&[
                Value::Address(objects.ctx),
                Value::Bits(held + 1),
                Value::Bits(held),
                Value::Bits(fourth),
            ]);
            arguments.stack = vec![Value::Bits(0), Value::Bits(0)];
            low_byte(
                machine
                    .call(
                        Target::Slot {
                            table,
                            slot: HELD_THROUGH_OPTION,
                        },
                        &arguments,
                    )
                    .unwrap()
                    .integer,
            )
        };
        assert_eq!(ask(OFF), ON);
        assert_eq!(ask(ON), OFF);
    }

    /// The script's character resize (the ctx's entry `0xaf0`, which the step of a sequence's
    /// stance marker calls) gives the server's character the shape of its resize type and sets
    /// the body state's stance bits as the client's ALC does (`FUN_144848e20`: bit 6 for
    /// `Crouch`, bit 7 for `Prone`, bit 5 for `Mount`, none for `Default`).
    #[test]
    fn the_script_s_resize_sets_the_server_s_character_shape() {
        /// The ctx's entries: the resize, and bits 6 and 7 of the extra network data.
        const RESIZE: i64 = 0xaf0;
        const EXTRA_BIT_6: i64 = 0xe90;
        const EXTRA_BIT_7: i64 = 0xe98;
        /// The extra network data byte of the body state, and its bit 5.
        const EXTRA_AT: i64 = 0x452;
        const BIT_5: u128 = 0x20;
        let (mut machine, objects) = player_machine();
        assert_eq!(machine.host.shape(), CapsuleShape::Default);
        for (resize, shape, bit_6, bit_7, bit_5) in [
            (1, CapsuleShape::Crouch, ON, OFF, OFF),
            (2, CapsuleShape::Prone, OFF, ON, OFF),
            (3, CapsuleShape::Mount, OFF, OFF, BIT_5),
            (0, CapsuleShape::Default, OFF, OFF, OFF),
        ] {
            ctx_slot(&mut machine, &objects, RESIZE, &[Value::Bits(resize)]);
            assert_eq!(machine.host.shape(), shape);
            assert_eq!(
                low_byte(ctx_slot(&mut machine, &objects, EXTRA_BIT_6, &[])),
                bit_6
            );
            assert_eq!(
                low_byte(ctx_slot(&mut machine, &objects, EXTRA_BIT_7, &[])),
                bit_7
            );
            let extra = machine.read(objects.body.at(EXTRA_AT), BYTE).unwrap();
            assert_eq!(low_byte(extra) & BIT_5, bit_5);
        }
    }

    /// The script's weapon tests read the server's paperdoll as the client's read its own: the
    /// active weapon alias (0x32) gives the selected main-hand option with an item in it (the
    /// paperdoll's alias code on the active map), the item's classes come from its definition,
    /// and the sheathe test reads the sheathe map.
    #[test]
    fn the_weapon_tests_read_the_server_s_paperdoll() {
        /// The ctx's entries: whether a slot is sheathed (slot, then whether the facet
        /// predicts), and whether the item in a slot is a sword.
        const SHEATHED: i64 = 0xba0;
        const SWORD: i64 = 0xbc8;
        const ACTIVE_WEAPON: u128 = 0x32;
        const OWN_MAP: u128 = 0;
        let (mut machine, objects) = player_machine();
        for (drawn, sword, sheathed) in [(MAIN_HAND_1, ON, OFF), (MAIN_HAND_2, OFF, OFF)] {
            set_gear(&mut machine, &objects, &gear(drawn)).unwrap();
            let active = [Value::Bits(ACTIVE_WEAPON)];
            assert_eq!(
                low_byte(ctx_slot(&mut machine, &objects, SWORD, &active)),
                sword
            );
            let asked = [Value::Bits(ACTIVE_WEAPON), Value::Bits(OWN_MAP)];
            assert_eq!(
                low_byte(ctx_slot(&mut machine, &objects, SHEATHED, &asked)),
                sheathed
            );
        }
        let mut all_sheathed = gear(MAIN_HAND_2);
        all_sheathed.sheathed = SlotBits::of(MAIN_HAND_1..=OFF_HAND_1);
        set_gear(&mut machine, &objects, &all_sheathed).unwrap();
        let asked = [Value::Bits(ACTIVE_WEAPON), Value::Bits(OWN_MAP)];
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, SHEATHED, &asked)),
            ON
        );
        let bits = |machine: &mut Machine<'_, PlayerHost>, class: &str| {
            let mut worn = gear(MAIN_HAND_1);
            worn.worn[0].classes = vec![class.to_owned()];
            set_gear(machine, &objects, &worn).unwrap();
            low_byte(ctx_slot(
                machine,
                &objects,
                SWORD,
                &[Value::Bits(ACTIVE_WEAPON)],
            ))
        };
        assert_eq!(bits(&mut machine, "SWORD"), ON);
        assert_eq!(bits(&mut machine, "Axe"), OFF);
    }
}
