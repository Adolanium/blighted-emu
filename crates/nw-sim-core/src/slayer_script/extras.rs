// SPDX-License-Identifier: AGPL-3.0-or-later
//! What is left of the player's script: its stealth and its bar on emotes, which it sets
//! itself, the stacks of a status effect, the housing plot, and the parts of the ctx that only
//! draw, for which the server has nothing to do; and what the script tells the player's gauges,
//! which the server keeps ([`StepAction`]).
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use super::MachineError;
use super::buses::Interaction;
use super::components::{self, CACHE_HOMING, CACHE_MOUNT, MOUNT_INTERFACE, flag};
use super::facets::{CACHE_HOUSING, EMOTE_PLAYS, EMOTES_BLOCKED, FACET, OWN_LOOK, STEALTH_LOOK};
use super::layers::call_method;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::{
    FACETED_FACET, INSTANCE_PLAYER_STATE, NO_ENTITY, PlayerHost, make_component_alone,
};
use super::settings::JUMP_PAD_SCALAR;
use super::steps::{CTX_INSTANCE, StepAction, StepEvent, low_dword};
use super::value::{Address, BYTE, Code, DWORD, QWORD, Region, Value};
use nw_formats::objectstream::lowercase_crc32;

/// `FUN_14304e590`: (`EmoteControllerComponent`, on): bars the emotes and ends the one that
/// plays, or allows them again. A ctx entry (`0x14488c600`) jumps to it.
pub(super) const EMOTE_BARRED: u64 = 0x1_4304_e590;
/// `FUN_1440402e0`: (`StealthInvisibilityComponent`, on): the ctx's entry `0x1810` turns the
/// stealth on and off.
pub(super) const SET_STEALTH: u64 = 0x1_4404_02e0;

/// The interface of the `PlayerHousingComponent` at `+0x98` (its constructor `FUN_14356a2f0`
/// stores the table `0x1481f6000`), and its slot `0x8` (`0x143589fd0`, ctx `0x13d0`): a byte
/// the server's state of the component sets (`FUN_143588eb0`): the player is in a housing plot
/// (Inferred).
const HOUSING_INTERFACE: i64 = 0x98;
const HOUSING_IN_PLOT: (i64, u64) = (0x8, 0x1_4358_9fd0);

/// The cache field of the `StatusEffectsComponent`, and its interface at `+0x98` (its
/// constructor `FUN_144013840` stores the table `0x1482f8078`).
const CACHE_STATUS_EFFECTS: i64 = 0xc8;
const STATUS_EFFECTS_INTERFACE: i64 = 0x98;
/// Slot `0x120` of the interface: (interface, id CRC by address): the stacks of the status
/// effect (ctx `0x1358`; `FUN_14401d530` keeps the count under the row's `StackMax`).
const STATUS_EFFECT_STACKS: (i64, u64) = (0x120, 0x1_4402_8af0);
/// Where the template's ctx entry `0xb40` goes ([`super::template`]): (ctx, name, flag), a message
/// to the spells the player placed. The address is an unused one of ours. Observed: the names the
/// script gives it (`Enable_PylonBurst` in `FUN_141a7d010`, `Pylon_Dodge` in `FUN_1423ed7d0`,
/// `IcePylon_Manual_Destroy` in `FUN_142154530`) are those the pylon's slice listens to; the flag
/// is 0 in each call.
pub(super) const TELL_SPELLS: u64 = 0x1_42c4_1008;
/// Where the template's ctx entry `0xac0` goes: (ctx), a downed player gives up. The address is an
/// unused one of ours, as [`TELL_SPELLS`]. The script calls it in a record with the input
/// `give_up`, from 3 s after the player went down ([`StepAction::GiveUp`]).
pub(super) const GIVE_UP: u64 = 0x1_42c4_1010;
/// Where the template's ctx entry `0xac8` goes: (ctx, skips death's door, clears contributors);
/// the player dies ([`StepAction::Die`]). An unused address of ours too. The arguments are the
/// fields of the action lists' `Death` (Inferred); the script gives 1 and 0.
pub(super) const DIE: u64 = 0x1_42c4_1018;

/// The ctx's handler of the mount's bus (`FUN_142acfe30`), which is the interface of the
/// `MountComponent`: its entry `0x1668` asks it whether the mount dashes.
const CTX_MOUNT: i64 = 0x138;

/// The ctx's handlers that move the client's own view and its drawn meshes: the camera (bus
/// `FUN_14284fa20`, `JavCameraControllerRequestInterface`; entry `0x1460` asks whether it is in
/// a state), the camera limits (entry `0x898`), the lean of the body (entry `0x1750`) and the
/// mesh of the entity (entry `0x5f8`; bus `FUN_140cae050`). The entries do nothing, or say no,
/// without a handler, and the server draws nothing, so it has none (Inferred for the limits,
/// which ask only for the local player, and the lean, which goes with the pose blend).
const CTX_DRAWN: [i64; 4] = [0xc8, 0x118, 0x188, 0x198];
/// The ctx's entries that only draw: the word to the `IGameCameraManager` (`0x6f0`), and the
/// start and the stop of an animation of the held item's own mesh (`0x8f8`, `0x900`). The server
/// does nothing for them.
pub(super) const CAMERA_STATE: u64 = 0x1_4488_ba70;
pub(super) const ITEM_ANIMATION_STARTS: u64 = 0x1_448a_44d0;
pub(super) const ITEM_ANIMATION_STOPS: u64 = 0x1_448a_be20;
/// The ctx's entry `0x1638` (`FUN_14489c970`): the held item's mesh plays the animation. The
/// script asks it only before it starts the animation, and the server plays none.
pub(super) const ITEM_ANIMATION_PLAYS: u64 = 0x1_4489_c970;

/// The ctx's entries for the sounds of an item's change of hand: the name of the sound its row
/// gives it (`0x1790`, `FUN_1448943c0`: 0 for none), its start (`0x17b8`, `FUN_1448925f0`) and a
/// switch of it (`0x1770`, `FUN_144892160`). The server plays none.
pub(super) const ITEM_SOUND: u64 = 0x1_4489_43c0;
pub(super) const ITEM_SOUND_STARTS: u64 = 0x1_4489_25f0;
pub(super) const ITEM_SOUND_SWITCHES: u64 = 0x1_4489_2160;
/// The ctx's entry `0x12c8` (`FUN_1448a7940`): shows the aim mark. The ctx's entry `0x6a0`
/// (`FUN_144891f20`): (ctx, number, on); sets a flag of the game's data manager for the local
/// player (its entry `0x178`; that it is for the screen is Inferred). The ctx's entry `0xaa8`
/// (`0x14488c620`): (ctx, on); tells the client facet of the `StatusEffectsComponent` alone
/// (`FUN_144023d50`), which predicts. The server does nothing for them.
pub(super) const AIM_MARK_SHOWN: u64 = 0x1_448a_7940;
pub(super) const LOCAL_PLAYER_FLAG: u64 = 0x1_4489_1f20;
pub(super) const EFFECT_PREDICTION: u64 = 0x1_4488_c620;

/// The ctx's entries that end in the client's own screen: the word to the
/// `IJavelinCameraManager` (`0xab0`, `0x6f8`: `FUN_141026110`), two flags of the
/// `InteractorComponent`'s client facet (`0x690`, `FUN_1448a8d50`; that the component is this one
/// is Inferred), a flag and a length of the ALC's client facet, whose own frame casts a ray
/// with them (`0xfd8`, `FUN_14488c220`; `FUN_144870400`), the reload mark and the target at the
/// aim mark (`0x8e0`, `FUN_1448ab630`: `Hud.LocalPlayer.ReticleReloadState`; `0x12b8`,
/// `FUN_1448a7a80`: `Hud.LocalPlayer.HasReticleTarget`) and a particle effect (`0x17c0`,
/// `FUN_1448a99e0`: `SequenceEventParticleEffect`), and the rate at which the client takes in the
/// server's corrections of its own place (the ALC's slot `0x1b0`: `+0x1c14`, read by
/// `FUN_144870090`, "ApplyCorrectionSlowDownEnd", alone). Three more: the camera while the player
/// climbs (`0x700`, `FUN_1448913b0`: `IJavelinCameraManager`), the interaction the
/// input record names, told to the `InteractorComponent`'s client facet (`0x1258`:
/// `FUN_144911820`) and the action maps of the client's own keys (`0x938`, `FUN_14489b1c0`:
/// (ctx, name, on) for the local player; that they are action maps is Inferred). The server does
/// nothing for them.
pub(super) const CLIENT_SCREEN: [u64; 11] = [
    0x1_4489_13b0,
    0x1_4489_2550,
    0x1_4489_b1c0,
    0x1_4484_9970,
    0x1_4488_c640,
    0x1_4489_1360,
    0x1_448a_8d50,
    0x1_4488_c220,
    0x1_448a_b630,
    0x1_448a_7a80,
    0x1_448a_99e0,
];
/// The ctx's entry `0x310` (`0x14488bfc0`): (ctx, name); makes an event of the game's analytics
/// in the object at the ctx's `+0x180` (`FUN_143315710`, `FireAnalyticsManager`) and gives the
/// object, whose entry `0x18` (`0x143327aa0`) sends it. The server's object sends nothing.
pub(super) const ANALYTICS_EVENT: u64 = 0x1_4488_bfc0;
const CTX_ANALYTICS: i64 = 0x180;
pub(super) const ANALYTICS_SENDS: (i64, u64) = (0x18, 0x1_4332_7aa0);
/// The object's entry `0x10`: the event of a jump.
pub(super) const ANALYTICS_JUMP: (i64, u64) = (0x10, 0x1_4331_0dc0);
/// The ctx's entry `0x16a8` (`FUN_1448ab4b0`): (ctx); takes out the tool for the thing the
/// player gathers: `FUN_1448fe3b0` calls the paperdoll interface's entry `0x318`
/// ([`super::hands::tool_out`]) with the gathering type.
pub(super) const TOOL_OUT: u64 = 0x1_448a_b4b0;
/// The same entry of the paperdoll's interface (`FUN_1467e5bd0`): (interface, gathering type).
/// The ctx's entry `0xd68` calls it for the azoth staff (state 39, `FUN_1423eb6a0`).
pub(super) const PAPERDOLL_TOOL_OUT: u64 = 0x1_467e_5bd0;
/// The builder facet's structure interface, its entries `0x80` (`FUN_1447cd510`): (interface);
/// asks the server to place the camp the player places, and `0x88` (`0x1447d09a0`): (interface,
/// back); turns it. The player places it on its own screen alone (the byte `+0x9c` of the
/// builder, which `FUN_1447cd510` asks first, is clear here), so the server does nothing.
pub(super) const CAMP_PLACED: u64 = 0x1_447c_d510;
pub(super) const CAMP_TURNED: u64 = 0x1_447d_09a0;
/// The ALC interface's entry `0x678` (`FUN_14484d9b0`): starts the move that brings the bone
/// `grapple_bone` to the place an interaction's request names (the ctx's entry `0x1280`; one
/// retail request of about 400 names one, of kind 64). The server has no bones, so the body
/// stays where the keys and the clip bring it.
pub(super) const ALIGN_TO_INTERACTION: u64 = 0x1_4484_d9b0;
/// the ctx's entry `0xb90`: takes off the status effects that are over in this record
/// (`FUN_144036cd0`). the script asks for it in its update, so the record still starts with them
pub(super) const END_STATUS_EFFECTS: u64 = 0x1_448a_1090;
/// The ctx's entries that only the client's own parts carry out:
///
/// - `0x1270` (`0x1448a2a40`) and `0x1278` (`0x1448a26d0`) go to the client facet of the
///   `InteractorComponent`.
/// - `0x1298` (`0x144891110`) ends the client's repeat of its last craft.
/// - `0x1480` (`0x1448a22a0`) goes to the client's `LoreReader`.
/// - `0x1578` (`0x144890f40`) ends the client's own count of a summon; the server has its own.
/// - `0x1660` (`0x1448a01a0`) keeps the rider's walk key; the server reads it from the record.
/// - `0x16e8` (`0x1448a66b0`) names the steps of a cast (`Fishing: Action - CastStartAction`) to
///   the client facet of the `FishingComponent`, which tells the server itself.
pub(super) const CLIENT_PARTS: [u64; 7] = [
    0x1_448a_2a40,
    0x1_448a_26d0,
    0x1_4489_1110,
    0x1_448a_22a0,
    0x1_4489_0f40,
    0x1_448a_01a0,
    0x1_448a_66b0,
];
/// The ctx's entry `0x1360` (`FUN_1448a71c0`): (ctx, category name); a jump that starts on a jump
/// pad keeps the jump modifier of the held effects of the category in the script's data
/// ([`JUMP_SCALAR`], [`JUMP_KIND`]). The jump states `FUN_1423f5430` and `FUN_1423fa630` ask for
/// it when the client's record says that it jumps on a pad
/// ([`nw_messages::client_keys::JUMP_PAD_FLAG_BIT`]), scale the clip's root by it in each update,
/// and clear it at their end. The effects are the server's own: a record that says so with no
/// held effect keeps nothing and is a plain jump.
pub(super) const KEEP_JUMP_MODIFIER: u64 = 0x1_448a_71c0;
/// The jump modifier in the script's data: its scalar, and the CRC of its kind's name (0: none),
/// the key of the kind's vectors (`FUN_142150ae0`, `FUN_1421502f0`).
const JUMP_SCALAR: i64 = 0x280;
const JUMP_KIND: i64 = 0x284;
const NO_JUMP_KIND: u32 = 0;
/// The ctx's entry `0x868` (`0x144898940`): (ctx); whether the player is in a group
/// (`ActionConditionIfInGroup`, `FUN_14344a190`).
pub(super) const IN_GROUP: u64 = 0x1_4489_8940;
/// The ctx's entry `0x1858` (`0x144893260`): (ctx, attribute number); its value.
pub(super) const ATTRIBUTE: u64 = 0x1_4489_3260;
/// The ctx's entries on the performance the player plays in: `0x1510` (`0x1448994a0`): (ctx,
/// grade name), whether its score has the grade; `0x16e0` (`0x144894e40`): (ctx), the slot of
/// the instrument, or [`NO_INSTRUMENT`]; `0xe40` (`0x1448975a0`): (ctx, slot), whether it is the
/// instrument's.
pub(super) const PERFORMANCE_GRADE_IS: u64 = 0x1_4489_94a0;
pub(super) const INSTRUMENT: u64 = 0x1_4489_4e40;
pub(super) const INSTRUMENT_IS: u64 = 0x1_4489_75a0;
const NO_INSTRUMENT: u32 = 0x33;
/// The ctx's entry `0x10c8` (`0x144895390`): (ctx, amount, of the most); the heart rune's charge
/// gains the amount, or the amount times the most (`FUN_146836050`).
pub(super) const GAIN_CHARGE: u64 = 0x1_4489_5390;
const OF_THE_MOST: usize = 2;
/// The ctx's entry `0xf08` (`FUN_1448a6d60`): (ctx, open); the player's loadout window is open or
/// not (`PlayerComponent` `+0x27c`), and the local player tells the server.
pub(super) const SHOW_LOADOUT: u64 = 0x1_448a_6d60;
/// The ctx's entry `0x16d8` (`FUN_144895450`): (ctx, step); the steps of the client's action
/// `HandleMusicalPerformance` (`FUN_142b15f60`). Steps 1 and 3 do nothing.
pub(super) const MUSIC: u64 = 0x1_4489_5450;
const MUSIC_EVENT: u32 = 0;
const MUSIC_INSTRUMENT_OUT: u32 = 2;
const MUSIC_INSTRUMENT_AWAY: u32 = 4;
/// The ctx's entry `0x16d0` (`FUN_1448acfa0`): (ctx); the tool in the hands goes away
/// ([`super::hands::tool_away`]).
pub(super) const TOOL_AWAY: u64 = 0x1_448a_cfa0;
/// The ctx's entry `0x16b0` (`FUN_144892850`): (ctx); a gathering that stops puts its tool away.
/// `FUN_1448fe440` keeps the tool while the player holds a status effect of the category
/// `AzothStaff`: it asks the entity's bus `FUN_14265fdd0` with the entry `0x20`, as the ctx's
/// entry `0x1348` asks the `StatusEffectsComponent` (Inferred: the bus is that component's; the
/// effect rules' own category test `FUN_1467a1400` asks it the same way).
pub(super) const GATHERING_TOOL_AWAY: u64 = 0x1_4489_2850;
const KEEPS_TOOL_CATEGORY: &str = "AzothStaff";
/// The ctx's entry `0xf20` (`FUN_14488c9c0`): (ctx, cost id, 1); pays the mana of the cost row
/// (`FUN_1468029a0`, table `ManaCosts_Player`) at once (`FUN_1468a2610`). The third argument is
/// not read.
pub(super) const PAY_MANA: u64 = 0x1_4488_c9c0;
/// The ctx's entry `0x12b0` (`FUN_144893f60`): (ctx, name out); the name of the open crafting
/// station's animation tag ([`components::PlayerState::crafting_tag`]), its CRC alone; gives the
/// name's address.
pub(super) const CRAFTING_TAG: u64 = 0x1_4489_3f60;
/// The ctx's entry `0x16c8` (`FUN_144893ac0`): (ctx, name out); the name of the animation tag
/// of the gathering ([`components::PlayerState::gathering_tag`]). `FUN_1448fee10` picks it from
/// the `GatheringComponent`: the row's `GatheringFragment` (`+0xd8`) when one player is enough
/// or as many gather (`+0xe0`) as it needs (`+0xe4`), else its `IdleFragment` (`+0xdc`).
pub(super) const GATHERING_TAG: u64 = 0x1_4489_3ac0;
/// The ctx's entry `0x12d8` (`FUN_1448940c0`): (ctx, name out); the name of the animation tag of
/// the thing the player lies, sits or pets on: the `PlayerMannequinFragmentStartInteraction` of
/// the interaction animation the input record names, else the record's own text.
pub(super) const INTERACTION_TAG: u64 = 0x1_4489_40c0;
/// The record's interaction animation and its text of the tag: its bytes or, once they are more
/// than [`TEXT_INSIDE`], their address; then the count and the room.
const RECORD_ANIMATION: i64 = 0x268;
const RECORD_TAG: i64 = 0x1f0;
const TEXT_COUNT: i64 = 0x10;
const TEXT_ROOM: i64 = 0x18;
const TEXT_INSIDE: u128 = 0xf;
/// The ctx's entry `0x12a0` (`FUN_144891130`): (ctx); closes the crafting station that is open
/// (the byte `+0x2ed` of the `CraftingComponent`, which `FUN_142e6b210` clears).
pub(super) const LEAVE_CRAFTING: u64 = 0x1_4489_1130;
const NAME_TABLE: i64 = 0x1_47ef_9d90;
const NAME_TEXT_AT: i64 = 0xc;
const NAME_TEXT_BYTES: u32 = 0xb;
/// `FUN_1414259e0`: (out); a new entity id. The script makes one for each particle effect it
/// starts; the server makes no such entity, so it gives the id of none.
pub(super) const NEW_ENTITY_ID: u64 = 0x1_4142_59e0;

/// The ctx's entry `0x8c8` (`FUN_144890f60`): (ctx, slot, count); takes the count from the item
/// in the paperdoll slot (the paperdoll's entry `0x260`, `FUN_1467acae0`).
pub(super) const TAKE_ITEM: u64 = 0x1_4489_0f60;
/// The ctx's entry `0x8d8` (`FUN_1448a7660`): (ctx, count, full); the ammo loaded in the active
/// weapon is the count, or with the last argument the weapon state's byte `+0x30` (the
/// paperdoll interface's entry `0x340`: the most it holds, Inferred from the script, which asks
/// for it when the loaded ammo is 0). It is never more than the ammo the player carries
/// (`FUN_146929ec0`).
pub(super) const LOAD_AMMO: u64 = 0x1_448a_7660;
const LOAD_FULL: usize = 2;
/// The paperdoll's entry `0x298` (`0x146929e70`): (paperdoll, slot, count); loads the weapon of
/// the slot. The ctx's entry `0x8d0` (`FUN_14488bf20`) calls it with the active slot and the
/// loaded count plus the added one.
pub(super) const LOAD_SLOT_AMMO: u64 = 0x1_4692_9e70;
const SLOT_AMMO_COUNT: usize = 2;
/// The ctx's entry `0xf18` (`0x144891760`): (ctx, on); stops the mana's return, or lets it go on:
/// one more or one less in the `ManaComponent`'s count of stops (`+0x1cc`, its entry `0x128`
/// `0x14692bf50`; the return `FUN_14676cbb0` runs while the count is under 1).
pub(super) const MANA_STOPS: u64 = 0x1_4489_1760;
/// The ctx's entry `0xf98` (`0x144890ba0`): (ctx, ability); the hit count of the ability, if its
/// row counts hits, starts again from none (the `AbilityComponent`'s entry `0x128`,
/// `0x1467a3fe0`, and `FUN_146979360`).
pub(super) const HITS_FORGOTTEN: u64 = 0x1_4489_0ba0;

/// The ctx's entry `0xa78` (`0x144891720`): (ctx, on); bars the player's interactions, or lets
/// them go on: the `InteractorComponent`'s entry `0x108` (`FUN_144917c90`) sets
/// [`INTERACTOR_FREE`] to the opposite.
pub(super) const INTERACTION_BARRED: u64 = 0x1_4489_1720;
/// The ctx's entry `0x1268` (`FUN_144890d10`): (ctx); the local player ends its interaction: the
/// entry `0x28` (`FUN_14490ff60`) of the `InteractorComponent`'s interface at `+0x98` (table
/// `0x148399098`) clears it, or does nothing with none.
pub(super) const LEAVE_INTERACTION: u64 = 0x1_4489_0d10;
/// The ctx's entry `0x1260` (`FUN_144890d60`): (ctx); ends the local player's interaction when its
/// option is not available any more (`FUN_1442a9d70` on the `Availability` of the option's
/// `InteractOptionData`, `sharedassets/genericassets/ui/uidatabase.uidb`). Only eight options, all
/// of a war, have one other than 0, "always": the turret, the fire dropper, the horn, the raid
/// board, the two structure menus, the war's use and its armory. The client looks at the war's
/// phase and ends such an interaction by its own record, so the server does nothing.
pub(super) const INTERACTION_AVAILABLE: u64 = 0x1_4489_0d60;
/// The client's log: its core (`FUN_14615f200`: ()), a channel of it (`FUN_146162aa0`: (core,
/// name)), and the place of the line that the thread writes (`FUN_1407eb430`: ()), 0 for no line.
/// The server keeps no log of the client's code ([`super::player`]'s `LOG_TAKES`), and nothing
/// but the log reads the first two. `FUN_1416ae1a0` (window, text, …) writes a line of its own
/// with no question first.
pub(super) const LOG_CORE: u64 = 0x1_4615_f200;
pub(super) const LOG_CHANNEL: u64 = 0x1_4616_2aa0;
pub(super) const LOG_LINE: u64 = 0x1_407e_b430;
pub(super) const LOG_FORMAT: u64 = 0x1_416a_e1a0;
/// The ctx's entry `0xb08` (`0x1448919f0`): (ctx, on); stops the stamina's return, or lets it go
/// on: one more or one less in the `StaminaComponent`'s count of stops (its entry `0x118`,
/// `0x14692bf70`), the same count as the step `DisableStaminaRegen`'s.
pub(super) const STAMINA_STOPS: u64 = 0x1_4489_19f0;
/// The `StaminaComponent`'s entry `0x120`: (component, on); the stamina comes back at the rate of
/// a block, or at its own: one more or one less in its count (`+0x374`), which the return
/// `FUN_14676ccf0` reads. The ctx's entry `0xb18` (`0x1448a9000`) calls it.
pub(super) const BLOCK_REGEN_RATE: (i64, u64) = (0x120, 0x1_4692_def0);
/// The ctx's entry `0xb10` (`FUN_1448a8ca0`): (ctx, seconds); the seconds until the stamina comes
/// back (component `+0xbc`, which a spend sets to the delay of the vitals row,
/// `FUN_14694b160`). The client keeps its own value while it runs old records again; the server
/// does not.
pub(super) const STAMINA_DELAY: u64 = 0x1_448a_8ca0;
/// The ctx's entry `0xf80` (`FUN_14488ba20`): (ctx, on, slot alias); tells the
/// `DamageReceiverComponent` (cache `+0x160`, its entry `0x108`) that the item of the alias
/// guards. The block's start and end call it (`FUN_1423e9dd0`: with the off hand's alias for a
/// shield).
pub(super) const GUARD: u64 = 0x1_4488_ba20;
/// The ctx's entry `0xef8` (`0x1448a2c10`): (ctx); the grit is full again (`GritComponent` `+0xd8`
/// takes `+0xdc`, and `+0xe0` 0).
pub(super) const GRIT_FULL: u64 = 0x1_448a_2c10;
/// The ctx's entry `0xae8` (`FUN_1448a68b0`): (ctx, on, degrees by xmm2); a flag and the cosine of
/// an angle of the `CharacterControllerComponent`'s part at its handler's `+0xb0`
/// (`0x141784ef0`), whose contact step `FUN_141741b30` stops the body by them.
pub(super) const CONTROLLER_ARC: u64 = 0x1_448a_68b0;
const ARC_DEGREES: usize = 2;
const GUARD_ALIAS: usize = 2;
const DELAY_SECONDS: usize = 1;

/// The ALC interface's entry `0x68` (`FUN_144841d80`): a byte of the ALC's client facet
/// (`+0x408`), which the ctx's entry `0x848` asks. While it is set the script plays no effect of
/// a dodge and the ctx's entry `0xb10` keeps the stamina's delay, so it says that the client runs
/// old records again (Inferred). The server runs each record once.
pub(super) const RUNS_AGAIN: u64 = 0x1_4484_1d80;
/// The ctx's entry `0x12c0` (`FUN_1448a8310`): shows the loaded ammo at the aim mark.
pub(super) const AIM_MARK_AMMO: u64 = 0x1_448a_8310;

/// The ctx's entry `0xb28` (`FUN_1448a0970`): (ctx, cost, share, tag, multiplier, seconds); takes
/// the stamina of the cost row, by its name, times the multiplier, and times the seconds when
/// the share flag is set. The server knows the row, the abilities that change it and the equip
/// load.
pub(super) const PAY_STAMINA: u64 = 0x1_448a_0970;
/// The ALC interface's entry `0x310` (`FUN_144849dd0`): (interface, kind, add, source); one more
/// or one less on the collision ignore count of the kind. A count stays in 0..=255; past either
/// end the client writes a log line and keeps it.
pub(super) const COUNT_COLLISION_IGNORE: u64 = 0x1_4484_9dd0;
/// Where the interface has the first of the counts, one byte each.
const COLLISION_IGNORES_AT: i64 = 0xa8d;

/// The CRC in a name object.
const NAME_CRC_AT: i64 = 0x8;

/// The ctx's `InteractorComponent`, and its byte that says the player may interact.
const CTX_INTERACTOR: i64 = 0xd0;
pub(super) const INTERACTOR_FREE: i64 = 0xb0;

/// The argument after the object a function is called on.
const ASKED: usize = 1;

/// Fills the ctx at `ctx` and the components `component` finds by their cache field.
///
/// # Errors
///
/// Returns [`MachineError`] when an object cannot be written.
pub(super) fn make(
    host: &mut PlayerHost,
    ctx: Address,
    component: impl Fn(i64) -> Result<Address, MachineError>,
) -> Result<(), MachineError> {
    for field in CTX_DRAWN {
        host.fill(ctx.at(field), QWORD, Value::Bits(0))?;
    }
    let mount = component(CACHE_MOUNT)?.at(MOUNT_INTERFACE);
    host.fill(ctx.at(CTX_MOUNT), QWORD, Value::Address(mount))?;
    // The ctx's entry `0xb30` (`FUN_1448957c0`) tells the client facet to forget its target. The
    // server has none, and its homing looks for a target at each start ([`StepAction::Homing`]).
    host.fill(
        component(CACHE_HOMING)?.at(FACETED_FACET),
        QWORD,
        Value::Bits(0),
    )?;
    make_component_alone(host, component(components::CACHE_GATHERING)?)?;
    let analytics = host.object();
    components::make_table(host, analytics, &[ANALYTICS_SENDS, ANALYTICS_JUMP])?;
    host.fill(ctx.at(CTX_ANALYTICS), QWORD, Value::Address(analytics))?;
    let status_effects = component(CACHE_STATUS_EFFECTS)?;
    components::make_table(
        host,
        status_effects.at(STATUS_EFFECTS_INTERFACE),
        &[STATUS_EFFECT_STACKS],
    )?;
    components::make_table(
        host,
        component(CACHE_HOUSING)?.at(HOUSING_INTERFACE),
        &[HOUSING_IN_PLOT],
    )
}

/// The answer to a call of this module; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(function)) = target else {
        return None;
    };
    Some(match function {
        CAMERA_STATE
        | ITEM_ANIMATION_STARTS
        | ITEM_ANIMATION_STOPS
        | ITEM_ANIMATION_PLAYS
        | ITEM_SOUND
        | ITEM_SOUND_STARTS
        | ITEM_SOUND_SWITCHES
        | AIM_MARK_SHOWN
        | AIM_MARK_AMMO
        | LOCAL_PLAYER_FLAG
        | EFFECT_PREDICTION
        | CAMP_PLACED
        | CAMP_TURNED
        | ALIGN_TO_INTERACTION
        | INTERACTION_AVAILABLE
        | LOG_CORE
        | LOG_FORMAT
        | LOG_CHANNEL => Ok(Returned::integer(Value::Bits(0))),
        _ if CLIENT_SCREEN.contains(&function) || CLIENT_PARTS.contains(&function) => {
            Ok(Returned::integer(Value::Bits(0)))
        }
        END_STATUS_EFFECTS => {
            machine.host.held_status_effects.retain(|held| !held.over);
            Ok(Returned::integer(Value::Bits(0)))
        }
        KEEP_JUMP_MODIFIER => keep_jump_modifier(machine, arguments),
        IN_GROUP => Ok(flag(machine.host.components.state.in_group)),
        ATTRIBUTE => attribute(machine, arguments),
        PERFORMANCE_GRADE_IS => named(machine, arguments.integers[ASKED])
            .map(|grade| flag(machine.host.components.state.performance_grade == Some(grade))),
        INSTRUMENT => {
            let slot = machine.host.components.state.performance_instrument;
            let slot = slot.unwrap_or(NO_INSTRUMENT);
            Ok(Returned::integer(Value::Bits(u128::from(slot))))
        }
        INSTRUMENT_IS => low_dword(arguments.integers[ASKED])
            .map(|slot| flag(machine.host.components.state.performance_instrument == Some(slot))),
        GAIN_CHARGE => gain_charge(machine, arguments),
        LOG_LINE => {
            let line = machine.host.object();
            let empty = machine.host.fill(line, QWORD, Value::Bits(0));
            empty.map(|()| Returned::integer(Value::Address(line)))
        }
        NEW_ENTITY_ID => new_entity_id(machine, arguments),
        TAKE_ITEM => take_item(machine, arguments),
        SHOW_LOADOUT => {
            asked_on(arguments).map(|open| tell(machine, StepAction::ShowLoadout(open)))
        }
        MUSIC => music(machine, arguments),
        ANALYTICS_EVENT => arguments.integers[0]
            .address()
            .and_then(|ctx| machine.read(ctx.at(CTX_ANALYTICS), QWORD))
            .map(Returned::integer),
        _ if function == ANALYTICS_SENDS.1 || function == ANALYTICS_JUMP.1 => {
            Ok(Returned::integer(Value::Bits(0)))
        }
        TOOL_OUT => super::hands::paperdoll_of(machine, arguments)
            .and_then(|paperdoll| take_tool_out(machine, paperdoll)),
        PAPERDOLL_TOOL_OUT => arguments.integers[0].address().and_then(|interface| {
            take_tool_out(machine, interface.at(-super::player::PAPERDOLL_INTERFACE))
        }),
        TOOL_AWAY => super::hands::tool_away(machine, arguments)
            .map(|()| tell(machine, StepAction::ToolAway)),
        TELL_SPELLS => named(machine, arguments.integers[1])
            .map(|message| tell(machine, StepAction::TellSpells(message))),
        GIVE_UP => Ok(tell(machine, StepAction::GiveUp)),
        DIE => Ok(tell(machine, StepAction::Die)),
        LEAVE_INTERACTION => {
            if machine.host.buses.interaction != Interaction::None {
                tell(machine, StepAction::LeaveInteraction);
            }
            Ok(Returned::integer(Value::Bits(0)))
        }
        GATHERING_TOOL_AWAY => {
            let keeps = lowercase_crc32(KEEPS_TOOL_CATEGORY);
            if machine.host.holds_effect_of(keeps) {
                Ok(Returned::integer(Value::Bits(0)))
            } else {
                super::hands::tool_away(machine, arguments)
                    .map(|()| tell(machine, StepAction::ToolAway))
            }
        }
        PAY_MANA => pay_mana(machine, arguments),
        CRAFTING_TAG => {
            let tag = machine.host.components.state.crafting_tag;
            give_name(machine, arguments, tag.map(lowercase_crc32))
        }
        GATHERING_TAG => {
            let tag = machine.host.components.state.gathering_tag;
            give_name(machine, arguments, tag)
        }
        INTERACTION_TAG => interaction_tag(machine, arguments),
        LEAVE_CRAFTING => {
            if machine.host.components.state.at_station {
                tell(machine, StepAction::LeaveCrafting);
            }
            Ok(Returned::integer(Value::Bits(0)))
        }
        LOAD_AMMO => load_ammo(machine, arguments),
        LOAD_SLOT_AMMO => low_dword(arguments.integers[SLOT_AMMO_COUNT])
            .map(|count| tell(machine, StepAction::LoadAmmo(Some(count as u8)))),
        MANA_STOPS => asked_on(arguments).map(|on| tell(machine, StepAction::ManaRegen(!on))),
        HITS_FORGOTTEN => named(machine, arguments.integers[ASKED])
            .map(|ability| tell(machine, StepAction::HitsForgotten(ability))),
        EMOTE_BARRED => bar_emotes(machine, arguments),
        SET_STEALTH => set_stealth(machine, arguments),
        INTERACTION_BARRED => bar_interaction(machine, arguments),
        STAMINA_STOPS => asked_on(arguments).map(|on| tell(machine, StepAction::StaminaRegen(!on))),
        STAMINA_DELAY => arguments.floats[DELAY_SECONDS]
            .float()
            .map(|seconds| tell(machine, StepAction::StaminaDelay(seconds))),
        PAY_STAMINA => pay_stamina(machine, arguments),
        COUNT_COLLISION_IGNORE => count_collision_ignore(machine, arguments),
        GUARD => guard(machine, arguments),
        GRIT_FULL => {
            let grit = &mut machine.host.components.state.grit;
            grit.now = grit.most;
            Ok(tell(machine, StepAction::GritFull))
        }
        CONTROLLER_ARC => controller_arc(machine, arguments),
        _ if function == BLOCK_REGEN_RATE.1 => {
            asked_on(arguments).map(|on| tell(machine, StepAction::BlockRegenRate(on)))
        }
        _ if function == HOUSING_IN_PLOT.1 => Ok(flag(machine.host.buses.in_housing_plot)),
        _ if function == STATUS_EFFECT_STACKS.1 => status_effect_stacks(machine, arguments),
        _ => return None,
    })
}

/// Answers [`ATTRIBUTE`].
fn attribute(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let number = low_dword(arguments.integers[ASKED])?;
    let attributes = &machine.host.components.state.attributes;
    let value = attributes.get(number as usize).copied();
    let value = value.ok_or(MachineError::Offset(i64::from(number)))?;
    Ok(Returned::integer(Value::Bits(u128::from(value))))
}

/// Runs [`GAIN_CHARGE`].
fn gain_charge(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let amount = arguments.floats[ASKED].float()?;
    let scale = if truth_of(arguments.integers[OF_THE_MOST])? {
        machine.host.components.state.charge.most
    } else {
        1.0
    };
    Ok(tell(machine, StepAction::GainCharge(amount * scale)))
}

/// The tool of the player's work comes out of `paperdoll`.
fn take_tool_out(
    machine: &mut Machine<'_, PlayerHost>,
    paperdoll: Address,
) -> Result<Returned, MachineError> {
    super::hands::tool_out(machine, paperdoll)?;
    Ok(tell(machine, StepAction::ToolOut))
}

/// Whether the argument after the object is on.
fn asked_on(arguments: &Arguments) -> Result<bool, MachineError> {
    truth_of(arguments.integers[ASKED])
}

/// Whether a flag argument is on.
pub(super) fn truth_of(argument: Value) -> Result<bool, MachineError> {
    Ok(argument.bits()? & u128::from(u8::MAX) != 0)
}

/// The CRC in the name object `argument` points to.
pub(super) fn named(
    machine: &mut Machine<'_, PlayerHost>,
    argument: Value,
) -> Result<u32, MachineError> {
    low_dword(machine.read(argument.memory()?.at(NAME_CRC_AT), DWORD)?)
}

/// Runs [`NEW_ENTITY_ID`].
fn new_entity_id(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let out = arguments.integers[0];
    machine.write(out.memory()?, QWORD, Value::Bits(NO_ENTITY))?;
    Ok(Returned::integer(out))
}

/// Runs [`TAKE_ITEM`].
fn take_item(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [_, slot, count, _] = arguments.integers;
    let action = StepAction::TakeItem {
        slot: low_dword(slot)?,
        count: low_dword(count)?,
    };
    Ok(tell(machine, action))
}

/// Runs [`LOAD_AMMO`].
fn load_ammo(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let count = if truth_of(arguments.integers[LOAD_FULL])? {
        None
    } else {
        Some(low_dword(arguments.integers[ASKED])? as u8)
    };
    Ok(tell(machine, StepAction::LoadAmmo(count)))
}

/// Runs [`INTERACTION_BARRED`].
fn bar_interaction(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let free = u128::from(!asked_on(arguments)?);
    let ctx = arguments.integers[0].address()?;
    let interactor = machine.read(ctx.at(CTX_INTERACTOR), QWORD)?.address()?;
    machine.write(interactor.at(INTERACTOR_FREE), BYTE, Value::Bits(free))?;
    Ok(Returned::integer(Value::Bits(0)))
}

fn count_collision_ignore(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [interface, kind, add, _] = arguments.integers;
    let kind = kind.bits()? as u8;
    let at = interface
        .memory()?
        .at(COLLISION_IGNORES_AT + i64::from(kind));
    let count = machine.read(at, BYTE)?.bits()? as u8;
    let count = if add.bits()? & u128::from(u8::MAX) != 0 {
        count.saturating_add(1)
    } else {
        count.saturating_sub(1)
    };
    machine.write(at, BYTE, Value::Bits(count.into()))?;
    Ok(Returned::integer(Value::Bits(0)))
}

fn pay_stamina(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [_, cost, share, _] = arguments.integers;
    let cost = named(machine, cost)?;
    let stacked = |number: usize| {
        arguments
            .stack
            .get(number)
            .copied()
            .ok_or(MachineError::NoArgument(number as u8))?
            .part(0, DWORD)?
            .float()
    };
    let multiplier = stacked(0)?;
    let seconds = if share.bits()? & u128::from(u8::MAX) != 0 {
        Some(stacked(1)?)
    } else {
        None
    };
    Ok(tell(
        machine,
        StepAction::PayStamina {
            cost,
            multiplier,
            seconds,
        },
    ))
}

/// Runs [`GUARD`].
fn guard(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let alias = arguments.integers[GUARD_ALIAS].bits()? & u128::from(u32::MAX);
    let guards = asked_on(arguments)?.then_some(alias as u32);
    Ok(tell(machine, StepAction::Guard(guards)))
}

/// Runs [`CONTROLLER_ARC`].
fn controller_arc(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let degrees = arguments.floats[ARC_DEGREES].float()?;
    let arc = asked_on(arguments)?.then_some(degrees);
    Ok(tell(machine, StepAction::HaltArc(arc)))
}

/// Runs [`KEEP_JUMP_MODIFIER`]: the first effect gives the kind and the scalar, each other effect of
/// the same kind adds its scalar, and one of another kind clears both. A set
/// [`JUMP_PAD_SCALAR`] takes the place of the first scalar, and the others add nothing.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a scalar of 1 or less in the data"
)]
fn keep_jump_modifier(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let ctx = arguments.integers[0].address()?;
    let category = named(machine, arguments.integers[ASKED])?;
    let instance = call_method(machine, ctx, CTX_INSTANCE, &[])?
        .integer
        .address()?;
    let data = machine
        .read(instance.at(INSTANCE_PLAYER_STATE), QWORD)?
        .address()?;
    let mut scalar = machine.read(data.at(JUMP_SCALAR), DWORD)?.float()?;
    let mut kind = low_dword(machine.read(data.at(JUMP_KIND), DWORD)?)?;
    let set_scalar = machine.host.number_setting(JUMP_PAD_SCALAR)?;
    let held = &machine.host.held_status_effects;
    for effect in held
        .iter()
        .filter(|effect| effect.categories.contains(&category))
    {
        let (own_kind, own_scalar) = effect.jump.map_or((NO_JUMP_KIND, 0.0), |jump| {
            (lowercase_crc32(jump.kind.name()), jump.scalar as f32)
        });
        if kind == NO_JUMP_KIND {
            kind = own_kind;
            scalar = if set_scalar == 0.0 {
                own_scalar
            } else {
                set_scalar
            };
        } else if kind != own_kind {
            (kind, scalar) = (NO_JUMP_KIND, 0.0);
            break;
        } else if set_scalar == 0.0 {
            scalar += own_scalar;
        }
    }
    machine.write(data.at(JUMP_SCALAR), DWORD, Value::of_float(scalar))?;
    machine.write(data.at(JUMP_KIND), DWORD, Value::Bits(u128::from(kind)))?;
    Ok(Returned::integer(Value::Bits(0)))
}

/// Runs [`STATUS_EFFECT_STACKS`].
fn status_effect_stacks(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let id = arguments.integers[ASKED].memory()?;
    let id = machine.read(id, DWORD)?.bits()?;
    let held = &machine.host.held_status_effects;
    let stacks = held
        .iter()
        .filter(|effect| u128::from(effect.id) == id)
        .map(|effect| u128::from(effect.stacks))
        .sum();
    Ok(Returned::integer(Value::Bits(stacks)))
}

/// Runs [`EMOTE_BARRED`]: tells the server of the emote it ends.
fn bar_emotes(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let emotes = arguments.integers[0].memory()?;
    let on = asked_on(arguments)?;
    let barred = Value::Bits(u128::from(on));
    machine.write(emotes.at(EMOTES_BLOCKED), BYTE, barred)?;
    let plays = emotes.at(EMOTE_PLAYS);
    if on && machine.read(plays, DWORD)?.bits()? != 0 {
        machine.write(plays, DWORD, Value::Bits(0))?;
        tell(machine, StepAction::Emote(None));
    }
    Ok(Returned::integer(Value::Bits(0)))
}

/// Runs [`SET_STEALTH`]: tells the server of a change.
fn set_stealth(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let on = asked_on(arguments)?;
    let state = &mut machine.host.components.state;
    if state.stealthed != on {
        state.stealthed = on;
        let facet = arguments.integers[0].memory()?.at(FACET);
        let facet = machine.read(facet, QWORD)?.address()?;
        let look = Value::Bits(if on { OWN_LOOK } else { 0 });
        machine.write(facet.at(STEALTH_LOOK), BYTE, look)?;
        tell(machine, StepAction::Stealth(on));
    }
    Ok(Returned::integer(Value::Bits(0)))
}

/// Runs [`PAY_MANA`].
fn pay_mana(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let id = machine.c_string(arguments.integers[ASKED].memory()?)?;
    let action = StepAction::PayMana {
        cost: lowercase_crc32(&String::from_utf8_lossy(&id)),
        offhand: false,
    };
    Ok(tell(machine, action))
}

/// Runs [`MUSIC`].
fn music(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let action = match low_dword(arguments.integers[ASKED])? {
        MUSIC_EVENT => StepAction::MusicEvent,
        MUSIC_INSTRUMENT_OUT => {
            let paperdoll = super::hands::paperdoll_of(machine, arguments)?;
            super::hands::tool_out(machine, paperdoll)?;
            StepAction::InstrumentOut
        }
        MUSIC_INSTRUMENT_AWAY => {
            super::hands::tool_away(machine, arguments)?;
            StepAction::InstrumentAway
        }
        _ => return Ok(Returned::integer(Value::Bits(0))),
    };
    Ok(tell(machine, action))
}

/// Runs [`INTERACTION_TAG`].
fn interaction_tag(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let record = super::player::input_record(machine, arguments)?;
    let animation = low_dword(machine.read(record.at(RECORD_ANIMATION), DWORD)?)?;
    let fragments = &machine.host.components.tables.interaction_fragments;
    let tag = match fragments.get(&animation).copied() {
        Some(fragment) => fragment,
        None => {
            let mut text = record.at(RECORD_TAG);
            let room = machine.read(text.at(TEXT_ROOM), QWORD)?.bits()?;
            if machine.read(text.at(TEXT_COUNT), QWORD)?.bits()? == 0 {
                return give_name(machine, arguments, None);
            }
            if room > TEXT_INSIDE {
                text = machine.read(text, QWORD)?.address()?;
            }
            super::library::name_crc(&machine.c_string(text)?)
        }
    };
    give_name(machine, arguments, Some(tag))
}

/// Writes the name of `crc` alone where the second argument says, and gives that address.
pub(super) fn give_name(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    crc: Option<u32>,
) -> Result<Returned, MachineError> {
    let name = arguments.integers[ASKED].memory()?;
    let crc = crc.unwrap_or_default();
    let table = Address {
        region: Region::Program,
        offset: NAME_TABLE,
    };
    machine.write(name, QWORD, Value::Address(table))?;
    machine.write(name.at(NAME_CRC_AT), DWORD, Value::Bits(u128::from(crc)))?;
    machine.fill_bytes(name.at(NAME_TEXT_AT), 0, NAME_TEXT_BYTES)?;
    Ok(Returned::integer(Value::Address(name)))
}

/// Tells the server of `action`; the answer of a function that gives nothing.
pub(super) fn tell(machine: &mut Machine<'_, PlayerHost>, action: StepAction) -> Returned {
    components::steps(&mut machine.host).push(StepEvent { step: None, action });
    Returned::integer(Value::Bits(0))
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use nw_content::status_effects::{JUMP_PADS_CATEGORY, JumpKind, JumpModifier};

    use super::super::buses::PlayerBuses;
    use super::super::components::local_data_tests::{call, holds, name_of};
    use super::super::components::{GatheringWork, SpellPlace, set_gathering};
    use super::super::items::ItemFacts;
    use super::super::layers::local_data_tests::player;
    use super::super::player::local_data_tests::{LOADED_ARROWS, MAIN_HAND_1, MAIN_HAND_2, gear};
    use super::super::player::{ALC_INTERFACE, HeldStatusEffect, collision_ignores};
    use super::super::spells::set_spell_place;
    use super::super::steps::take_steps;
    use super::super::{PlayerGear, WornItem, set_gear};
    use super::*;

    /// A ctx entry with the integer and float arguments it gets.
    type ScriptCall<'a> = (i64, &'a [(usize, Value)], &'a [(usize, f32)]);

    const CTX_CAN_INTERACT: i64 = 0x1248;
    const CTX_BAR_INTERACTION: i64 = 0xa78;
    const CTX_STAMINA_STOPS: i64 = 0xb08;
    const CTX_STAMINA_DELAY: i64 = 0xb10;
    const CTX_BLOCK_REGEN_RATE: i64 = 0xb18;
    const CTX_GUARD: i64 = 0xf80;
    const CTX_GRIT_FULL: i64 = 0xef8;
    const OFF_HAND: u32 = 0x37;
    const ON: Value = Value::Bits(1);
    const OFF: Value = Value::Bits(0);

    /// A gathering that stops puts the tool away, but not while an azoth staff effect holds it.
    #[test]
    fn a_stopped_gathering_puts_the_tool_away() {
        const CTX_TOOL_OUT: i64 = 0x16a8;
        const CTX_GATHERING_TOOL_AWAY: i64 = 0x16b0;
        const EFFECT: u32 = 0x5678;
        let (mut machine, objects) = player();
        let mut told = |entry, categories: Vec<u32>| {
            machine.host.set_status_effects(vec![HeldStatusEffect {
                id: EFFECT,
                categories,
                stacks: 1,
                jump: None,
                over: false,
            }]);
            call(&mut machine, objects.ctx, entry, &[], &[]);
            let events = take_steps(&mut machine.host).into_iter();
            events.map(|event| event.action).collect::<Vec<_>>()
        };
        let staff = lowercase_crc32(KEEPS_TOOL_CATEGORY);
        assert_eq!(told(CTX_TOOL_OUT, vec![]), [StepAction::ToolOut]);
        assert_eq!(told(CTX_GATHERING_TOOL_AWAY, vec![staff]), []);
        assert_eq!(
            told(CTX_GATHERING_TOOL_AWAY, vec![]),
            [StepAction::ToolAway]
        );
    }

    /// an effect that is over is there until the script asks for the ends
    #[test]
    fn an_effect_that_is_over_goes_when_the_script_asks() {
        const CTX_END_STATUS_EFFECTS: i64 = 0xb90;
        const OVER: u32 = 0x1234;
        const STAYS: u32 = 0x5678;
        let (mut machine, objects) = player();
        let effect = |id| HeldStatusEffect {
            id,
            categories: vec![],
            stacks: 1,
            jump: None,
            over: id == OVER,
        };
        machine
            .host
            .set_status_effects([OVER, STAYS].map(effect).to_vec());
        call(&mut machine, objects.ctx, CTX_END_STATUS_EFFECTS, &[], &[]);
        assert_eq!(machine.host.held_status_effects, [effect(STAYS)]);
    }

    /// A jump on a jump pad keeps the kind and the scalar of the held effects of the category, as
    /// the client's `FUN_1448a71c0` does: the same kind adds up, two kinds keep none, and an
    /// effect of no such category counts for nothing.
    #[test]
    fn a_pad_jump_keeps_the_modifier_of_the_held_effects() {
        const CTX_KEEP_JUMP_MODIFIER: i64 = 0x1360;
        const OTHER_CATEGORY: u32 = 0x1234;
        /// The keys of the client's own jump table (`FUN_1418cb800`).
        const HIGH: u32 = 0xf105_e455;
        const LONG: u32 = 0x3b97_a968;
        const SCALAR: f32 = 0.5;
        let pads = lowercase_crc32(JUMP_PADS_CATEGORY);
        let kept = |held: &[(u32, JumpKind)]| {
            let (mut machine, objects) = player();
            let effect = |(category, kind): &(u32, JumpKind)| HeldStatusEffect {
                id: *category,
                categories: vec![*category],
                stacks: 1,
                jump: Some(JumpModifier {
                    kind: *kind,
                    scalar: f64::from(SCALAR),
                }),
                over: false,
            };
            machine
                .host
                .set_status_effects(held.iter().map(effect).collect());
            let name = name_of(&mut machine, pads);
            call(
                &mut machine,
                objects.ctx,
                CTX_KEEP_JUMP_MODIFIER,
                &[(ASKED, name)],
                &[],
            );
            let data = machine
                .read(objects.instance.at(INSTANCE_PLAYER_STATE), QWORD)
                .unwrap()
                .address()
                .unwrap();
            let kind = machine.read(data.at(JUMP_KIND), DWORD).unwrap();
            let scalar = machine.read(data.at(JUMP_SCALAR), DWORD).unwrap();
            (low_dword(kind).unwrap(), scalar.float().unwrap())
        };
        let high = (pads, JumpKind::High);
        let long = (pads, JumpKind::Long);
        assert_eq!(kept(&[]), (NO_JUMP_KIND, 0.0));
        assert_eq!(
            kept(&[(OTHER_CATEGORY, JumpKind::High)]),
            (NO_JUMP_KIND, 0.0)
        );
        assert_eq!(kept(&[high]), (HIGH, SCALAR));
        assert_eq!(kept(&[long]), (LONG, SCALAR));
        assert_eq!(kept(&[high, high]), (HIGH, SCALAR + SCALAR));
        assert_eq!(kept(&[high, long]), (NO_JUMP_KIND, 0.0));
    }

    /// The start of a gathering asks the tags of the tool that gathers the thing: the client copies
    /// the tool's tag list, short and long tags, and none of these is the tag it looks for.
    #[test]
    fn a_gathering_reads_the_tags_of_its_tool() {
        const CTX_TOOL_HAS_TAG: i64 = 0xe50;
        const BY_TYPE: Value = Value::Bits(0);
        const TYPE: &str = "Mining";
        const PICK_SLOT: u32 = 9;
        let (mut machine, objects) = player();
        for tags in [vec![], vec!["Pick", "A_Tag_Longer_Than_15"]] {
            let gear = PlayerGear {
                worn: vec![WornItem {
                    slot: PICK_SLOT,
                    facts: ItemFacts {
                        weapon: true,
                        equippable: true,
                        tags: tags.into_iter().map(str::to_owned).collect(),
                        gathers: vec![lowercase_crc32(TYPE)],
                        ..ItemFacts::default()
                    },
                    ..WornItem::default()
                }],
                ..PlayerGear::default()
            };
            set_gear(&mut machine, &objects, &gear).unwrap();
            let work = GatheringWork {
                action_tag: TYPE,
                kind: lowercase_crc32(TYPE),
                ..GatheringWork::default()
            };
            set_gathering(&mut machine.host, &objects.components, work).unwrap();
            assert!(!holds(&mut machine, &objects, CTX_TOOL_HAS_TAG, &[BY_TYPE]));
        }
    }

    /// The end of an interaction goes to the server, but not with none.
    #[test]
    fn the_script_ends_the_interaction() {
        const CTX_LEAVE_INTERACTION: i64 = 0x1268;
        let (mut machine, objects) = player();
        for (interaction, asked) in [
            (Interaction::None, vec![]),
            (Interaction::Entity, vec![StepAction::LeaveInteraction]),
        ] {
            let buses = PlayerBuses {
                interaction,
                ..PlayerBuses::default()
            };
            machine.host.set_buses(buses).unwrap();
            call(&mut machine, objects.ctx, CTX_LEAVE_INTERACTION, &[], &[]);
            let events = take_steps(&mut machine.host).into_iter();
            assert_eq!(events.map(|event| event.action).collect::<Vec<_>>(), asked);
        }
    }

    /// The message of the script to the spells the player placed goes to the server.
    #[test]
    fn the_script_tells_the_spells_it_placed() {
        const CTX_TELL_SPELLS: i64 = 0xb40;
        const MESSAGE: &str = "Enable_PylonBurst";
        const FLAG: (usize, Value) = (2, Value::Bits(0));
        let (mut machine, objects) = player();
        let name = name_of(&mut machine, lowercase_crc32(MESSAGE));
        let named = [(ASKED, name), FLAG];
        call(&mut machine, objects.ctx, CTX_TELL_SPELLS, &named, &[]);
        let events = take_steps(&mut machine.host);
        let message = lowercase_crc32(MESSAGE);
        assert_eq!(events[0].action, StepAction::TellSpells(message));
    }

    /// The give up and the death of a downed player go to the server.
    #[test]
    fn the_script_ends_a_downed_player() {
        const CTX_GIVE_UP: i64 = 0xac0;
        const CTX_DIE: i64 = 0xac8;
        let (mut machine, objects) = player();
        call(&mut machine, objects.ctx, CTX_GIVE_UP, &[], &[]);
        let skips_door = [(1, Value::Bits(1)), (2, Value::Bits(0))];
        call(&mut machine, objects.ctx, CTX_DIE, &skips_door, &[]);
        let events = take_steps(&mut machine.host).into_iter();
        let asked: Vec<_> = events.map(|event| event.action).collect();
        assert_eq!(asked, [StepAction::GiveUp, StepAction::Die]);
    }

    /// The script reads how the ray of the shown spell went as it set it (ctx `0xf40`
    /// `FUN_14488f4b0`: -1 for a failed ray, else 0; ctx `0x10d8` `FUN_14488b9c0`).
    #[test]
    fn the_script_reads_the_ray_it_showed() {
        const CTX_SHOW_RAY: i64 = 0xf40;
        const CTX_RAY_IS: i64 = 0x10d8;
        let (mut machine, objects) = player();
        for (place, shown) in [(SpellPlace::Failed, -1i32), (SpellPlace::Passed, 0)] {
            set_spell_place(&mut machine.host, place);
            call(&mut machine, objects.ctx, CTX_SHOW_RAY, &[], &[]);
            for ray in [-1i32, 0, SpellPlace::Passed as i32] {
                let asked = Value::Bits(u128::from(ray.cast_unsigned()));
                let is = call(
                    &mut machine,
                    objects.ctx,
                    CTX_RAY_IS,
                    &[(ASKED, asked)],
                    &[],
                );
                assert_eq!(
                    truth_of(is.integer).unwrap(),
                    ray == shown,
                    "{place:?} {ray}"
                );
            }
        }
    }

    /// The script asks for the weapon of a slot alias (ctx `0xbb0` `FUN_14489ebd0`) and whether its
    /// needs are met (ctx `0x1368` `FUN_144898560`): yes for the sword in the main hand, no for
    /// the empty off hand.
    #[test]
    fn the_script_reads_the_weapon_of_a_slot_alias() {
        const CTX_IS_WEAPON: i64 = 0xbb0;
        const CTX_NEEDS_MET: i64 = 0x1368;
        const MAIN_HAND: u32 = 0x34;
        let (mut machine, objects) = player();
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_1)).unwrap();
        for (alias, weapon) in [(MAIN_HAND, true), (OFF_HAND, false)] {
            for entry in [CTX_IS_WEAPON, CTX_NEEDS_MET] {
                let alias = [Value::Bits(u128::from(alias))];
                assert_eq!(holds(&mut machine, &objects, entry, &alias), weapon);
            }
        }
    }

    /// The mana of a cost row goes at once to the server, by the row's id.
    #[test]
    fn the_script_pays_the_mana_of_a_cost_row() {
        const CTX_PAY_MANA: i64 = 0xf20;
        const COST: &str = "IceMagic_IcePylon";
        let (mut machine, objects) = player();
        let id = machine.host.text(COST).unwrap();
        call(&mut machine, objects.ctx, CTX_PAY_MANA, &[(ASKED, id)], &[]);
        let events = take_steps(&mut machine.host);
        let cost = lowercase_crc32(COST);
        let offhand = false;
        assert_eq!(events[0].action, StepAction::PayMana { cost, offhand });
    }

    /// The ctx's entry `0x8d0` adds shots to the bow in the hand, as Claw Shot and Overload do.
    #[test]
    fn the_script_adds_loaded_ammo() {
        const CTX_ADD_AMMO: i64 = 0x8d0;
        const ADDED: u8 = 2;
        let (mut machine, objects) = player();
        set_gear(&mut machine, &objects, &gear(MAIN_HAND_2)).unwrap();
        take_steps(&mut machine.host);
        let added = Value::Bits(u128::from(ADDED));
        call(
            &mut machine,
            objects.ctx,
            CTX_ADD_AMMO,
            &[(ASKED, added)],
            &[],
        );
        let events = take_steps(&mut machine.host);
        assert_eq!(events.len(), 1, "{events:?}");
        let loaded = StepAction::LoadAmmo(Some(LOADED_ARROWS + ADDED));
        assert_eq!(events[0].action, loaded);
    }

    /// The end of a grapple finds a body that hangs on none.
    #[test]
    fn a_grapple_ends_for_a_player_on_none() {
        const CTX_GRAPPLE_ENDS: i64 = 0x1290;
        let (mut machine, objects) = player();
        super::super::motion::reset(&mut machine.host, &objects, [0.0, 1.0]).unwrap();
        call(&mut machine, objects.ctx, CTX_GRAPPLE_ENDS, &[], &[]);
        assert!(take_steps(&mut machine.host).is_empty());
    }

    /// The script reads the animation tags of the crafting station and of the gathering, and
    /// closes the station only while one is open.
    #[test]
    fn the_script_reads_the_work_tags_and_leaves_the_station() {
        const CTX_LEAVE_CRAFTING: i64 = 0x12a0;
        const CTX_CRAFTING_TAG: i64 = 0x12b0;
        const CTX_GATHERING_TAG: i64 = 0x16c8;
        const STATION: &str = "Smelter";
        const GATHERS: u32 = 0x1234;
        const NONE: u32 = 0;
        let (mut machine, objects) = player();
        let ctx = objects.ctx;
        let states = [
            (None, None, [NONE, NONE], vec![]),
            (
                Some(STATION),
                Some(GATHERS),
                [lowercase_crc32(STATION), GATHERS],
                vec![StepAction::LeaveCrafting],
            ),
        ];
        for (crafting_tag, gathering_tag, tags, asked) in states {
            let state = &mut machine.host.components.state;
            (state.crafting_tag, state.gathering_tag) = (crafting_tag, gathering_tag);
            state.at_station = crafting_tag.is_some();
            for (slot, crc) in [CTX_CRAFTING_TAG, CTX_GATHERING_TAG].into_iter().zip(tags) {
                let name = Value::Address(machine.host.object());
                let given = call(&mut machine, ctx, slot, &[(1, name)], &[]);
                assert_eq!(given.integer, name);
                let at = name.memory().unwrap().at(NAME_CRC_AT);
                let read = machine.read(at, DWORD).unwrap();
                assert_eq!(read, Value::Bits(u128::from(crc)), "slot {slot:#x}");
            }
            call(&mut machine, ctx, CTX_LEAVE_CRAFTING, &[], &[]);
            let events = take_steps(&mut machine.host).into_iter();
            assert_eq!(events.map(|event| event.action).collect::<Vec<_>>(), asked);
        }
    }

    /// An interaction gives the tag of its animation's row, or else the tag its record holds (a
    /// retail request of kind 64, a bed, holds `Interact_Bed`); an emote gives its fragment.
    #[test]
    fn an_interaction_and_an_emote_name_their_animation() {
        const CTX_INTERACTION_TAG: i64 = 0x12d8;
        const CTX_EMOTE_NAME: i64 = 0x12f8;
        const BED: &str = "Interact_Bed";
        const LONG_TEXT_ROOM: u128 = 31;
        const ANIMATION: (u32, u32) = (0x1234, 0x5678);
        const EMOTE: (u32, u32) = (0x2345, 0x6789);
        let (mut machine, objects) = player();
        machine.host.components.tables = std::sync::Arc::new(components::ComponentTables {
            interaction_fragments: [ANIMATION].into(),
            emote_fragments: [EMOTE].into(),
            ..components::ComponentTables::default()
        });
        let tag = objects.record.at(RECORD_TAG);
        let bed = machine.host.text(BED).unwrap();
        for (at, value) in [
            (0, bed),
            (TEXT_COUNT, Value::Bits(BED.len() as u128)),
            (TEXT_ROOM, Value::Bits(LONG_TEXT_ROOM)),
        ] {
            machine.host.fill(tag.at(at), QWORD, value).unwrap();
        }
        let mut named = |animation: u32, slot: i64, asked: u32| {
            let animation = Value::Bits(u128::from(animation));
            let at = objects.record.at(RECORD_ANIMATION);
            machine.host.fill(at, DWORD, animation).unwrap();
            let name = Value::Address(machine.host.object());
            let asked = [(ASKED, name), (ASKED + 1, Value::Bits(u128::from(asked)))];
            call(&mut machine, objects.ctx, slot, &asked, &[]);
            let crc = machine.read(name.memory().unwrap().at(NAME_CRC_AT), DWORD);
            low_dword(crc.unwrap()).unwrap()
        };
        assert_eq!(named(0, CTX_INTERACTION_TAG, 0), lowercase_crc32(BED));
        assert_eq!(named(ANIMATION.0, CTX_INTERACTION_TAG, 0), ANIMATION.1);
        assert_eq!(named(0, CTX_EMOTE_NAME, EMOTE.0), EMOTE.1);
    }

    /// The script reads the group, the attributes and the performance of the player: the results
    /// ask for the grade by its name (`FUN_1423fceb0`), and a flute is in slot 0x27.
    #[test]
    fn the_script_reads_the_group_the_attributes_and_the_performance() {
        const CTX_IN_GROUP: i64 = 0x868;
        const CTX_ATTRIBUTE: i64 = 0x1858;
        const CTX_GRADE_IS: i64 = 0x1510;
        const CTX_INSTRUMENT: i64 = 0x16e0;
        const CTX_INSTRUMENT_IS: i64 = 0xe40;
        const FOCUS: (u128, u32) = (1, 300);
        const AMAZING: u32 = 0xcbb9_d8d3;
        const FLUTE: u32 = 0x27;
        let (mut machine, objects) = player();
        let grade = [name_of(&mut machine, AMAZING)];
        let flute = [Value::Bits(u128::from(FLUTE))];
        let read = |machine: &mut Machine<'_, PlayerHost>| {
            let instrument = call(machine, objects.ctx, CTX_INSTRUMENT, &[], &[]);
            (
                holds(machine, &objects, CTX_IN_GROUP, &[]),
                holds(machine, &objects, CTX_GRADE_IS, &grade),
                holds(machine, &objects, CTX_INSTRUMENT_IS, &flute),
                low_dword(instrument.integer).unwrap(),
            )
        };
        assert_eq!(read(&mut machine), (false, false, false, NO_INSTRUMENT));
        let state = &mut machine.host.components.state;
        state.in_group = true;
        state.performance_grade = Some(AMAZING);
        state.performance_instrument = Some(FLUTE);
        state.attributes[FOCUS.0 as usize] = FOCUS.1;
        assert_eq!(read(&mut machine), (true, true, true, FLUTE));
        let asked = [(ASKED, Value::Bits(FOCUS.0))];
        let focus = call(&mut machine, objects.ctx, CTX_ATTRIBUTE, &asked, &[]);
        assert_eq!(low_dword(focus.integer).unwrap(), FOCUS.1);
    }

    /// The script bars the interactions, and lets them go on.
    #[test]
    fn the_script_bars_the_interactions() {
        let (mut machine, objects) = player();
        assert!(holds(&mut machine, &objects, CTX_CAN_INTERACT, &[]));
        for (barred, free) in [(ON, false), (OFF, true)] {
            call(
                &mut machine,
                objects.ctx,
                CTX_BAR_INTERACTION,
                &[(ASKED, barred)],
                &[],
            );
            assert_eq!(
                holds(&mut machine, &objects, CTX_CAN_INTERACT, &[]),
                free,
                "{barred:?}"
            );
        }
    }

    /// What the script does to the stamina, the guard and the grit comes to the server in order.
    #[test]
    fn the_script_tells_the_server_of_the_gauges_and_the_guard() {
        const DELAY_S: f32 = 1.5;
        let (mut machine, objects) = player();
        let alias = Value::Bits(u128::from(OFF_HAND));
        let calls: [ScriptCall<'_>; 7] = [
            (CTX_STAMINA_STOPS, &[(ASKED, ON)], &[]),
            (CTX_GUARD, &[(ASKED, ON), (GUARD_ALIAS, alias)], &[]),
            (CTX_BLOCK_REGEN_RATE, &[(ASKED, ON)], &[]),
            (CTX_GUARD, &[(ASKED, OFF), (GUARD_ALIAS, alias)], &[]),
            (CTX_STAMINA_STOPS, &[(ASKED, OFF)], &[]),
            (CTX_STAMINA_DELAY, &[], &[(DELAY_SECONDS, DELAY_S)]),
            (CTX_GRIT_FULL, &[], &[]),
        ];
        for (entry, integers, floats) in calls {
            call(&mut machine, objects.ctx, entry, integers, floats);
        }
        let told: Vec<StepAction> = take_steps(&mut machine.host)
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(
            told,
            [
                StepAction::StaminaRegen(false),
                StepAction::Guard(Some(OFF_HAND)),
                StepAction::BlockRegenRate(true),
                StepAction::Guard(None),
                StepAction::StaminaRegen(true),
                StepAction::StaminaDelay(DELAY_S),
                StepAction::GritFull,
            ]
        );
    }

    /// A collision ignore counts up and down for its own kind, and never under 0.
    #[test]
    fn a_collision_ignore_never_counts_under_zero() {
        const PLAYER_TO_PLAYER: Value = Value::Bits(1);
        let (mut machine, objects) = player();
        let interface = Value::Address(objects.alc.at(ALC_INTERFACE));
        let mut count = |on: Value| {
            let counter = Target::Code(Code::Function(COUNT_COLLISION_IGNORE));
            machine
                .call(
                    counter,
                    &Arguments::integers(&[interface, PLAYER_TO_PLAYER, on]),
                )
                .unwrap();
            let ignores = collision_ignores(&mut machine, &objects).unwrap();
            assert_eq!(ignores.actor_to_actor, 0);
            ignores.player_to_player
        };
        assert_eq!(
            [OFF, ON, ON, OFF, OFF, OFF].map(&mut count),
            [0, 1, 2, 1, 0, 0]
        );
    }
}
